//! Network for the updater on the pinned transport.
//!
//! * [`PinnedApi`] asks `/api/app/update` through `fp_windows::transport::ApiClient` (pinned TLS, system proxy,
//!   bounded 1 MiB body): the exam-server API client the rest of the app uses.
//! * [`PinnedSource`] streams larger files (the feed, the package) with Range support over the same pinned TLS:
//!   `fp_windows::transport` buffers whole responses up to 1 MiB, so it cannot carry a package. The trust decision is
//!   the same code (`ServerCertificateVerifier` and the schannel verify callback); no redirect is ever followed; the
//!   request carries no credentials; the URL must be on the configured server's own origin.

use crate::check::{ApiReply, ApiSource};
use crate::download::{ByteSource, Opened, SourceError};
use crate::httphead::{ChunkedReader, build_get, read_head};
use fp_core::config::{DevelopmentConfig, ReleaseConfig, ServerAddress};
use fp_core::http::{ApiRequest, Method, read_connect_response};
use fp_windows::proxy::{ProxyRoute, resolve_proxy};
use fp_windows::tls::ServerCertificateVerifier;
use fp_windows::transport::{ApiClient, Cancellation, DevelopmentApiClient};
use schannel::schannel_cred::{Direction, Protocol, SchannelCred};
use schannel::tls_stream::{Builder, CertValidationResult};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::Duration;
use url::Url;
use zeroize::Zeroizing;

const MAX_BLOCKING_WORKERS: usize = 16;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// No bytes for this long = the connection is dead.
const IDLE_TIMEOUT: Duration = Duration::from_secs(25);

pub enum Client {
    Release(ApiClient),
    Development(DevelopmentApiClient),
}

pub struct PinnedApi {
    client: Client,
    version: String,
    cancel: Cancellation,
    last_error: std::sync::Mutex<Option<String>>,
}

impl PinnedApi {
    /// Why the last request got no reply (for the diagnostic log).
    pub fn last_error(&self) -> Option<String> {
        self.last_error.lock().ok().and_then(|e| e.clone())
    }

    pub fn cancel_handle(&self) -> Cancellation {
        self.cancel.clone()
    }

    pub fn from_release(config: &ReleaseConfig, version: &str) -> Self {
        Self {
            client: Client::Release(ApiClient::from_release(config)),
            version: version.to_owned(),
            cancel: Cancellation::default(),
            last_error: std::sync::Mutex::new(None),
        }
    }

    pub fn from_development(config: &DevelopmentConfig, version: &str) -> Option<Self> {
        Some(Self {
            client: Client::Development(DevelopmentApiClient::from_development(config).ok()?),
            version: version.to_owned(),
            cancel: Cancellation::default(),
            last_error: std::sync::Mutex::new(None),
        })
    }
}

impl ApiSource for PinnedApi {
    fn cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }
    fn get(&self, path: &str, if_none_match: Option<&str>) -> Option<ApiReply> {
        let mut request = ApiRequest::new(Method::Get, path, &self.version);
        if let Some(tag) = if_none_match {
            request
                .extra_headers
                .push(("If-None-Match".to_owned(), Zeroizing::new(tag.to_owned())));
        }
        if self.cancel.is_cancelled() {
            return None;
        }
        let response = match &self.client {
            Client::Release(c) => c.execute(request, &self.cancel),
            Client::Development(c) => c.execute(request, &self.cancel),
        }
        .map_err(|error| {
            if let Ok(mut last) = self.last_error.lock() {
                *last = Some(error.to_string());
            }
        })
        .ok()?
        .into_response();
        Some(ApiReply {
            status: response.status,
            body: response.body.to_vec(),
            etag: response.etag.clone(),
        })
    }
}

/// Stops a running download from another thread (an exam started): shuts the socket down at once.
#[derive(Clone, Default)]
pub struct StopHandle {
    flag: Arc<AtomicBool>,
    socket: Arc<Mutex<Option<Arc<TcpStream>>>>,
}

impl StopHandle {
    pub fn stop(&self) {
        self.flag.store(true, Ordering::Release);
        if let Ok(guard) = self.socket.lock()
            && let Some(socket) = guard.as_ref()
        {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }

    pub fn is_stopped(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }
}

pub(super) struct IdleStream {
    socket: Arc<TcpStream>,
    stop: StopHandle,
}

impl Read for IdleStream {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        // Wait in short slices: a shutdown from another thread does not reliably wake a blocked read on Windows,
        // so the stop flag is polled between slices. The idle limit applies to the whole wait.
        let started = std::time::Instant::now();
        loop {
            if self.stop.is_stopped() {
                return Err(io::Error::new(io::ErrorKind::ConnectionAborted, "stopped"));
            }
            let left = IDLE_TIMEOUT.saturating_sub(started.elapsed());
            if left.is_zero() {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "idle timeout"));
            }
            self.socket
                .set_read_timeout(Some(left.min(Duration::from_millis(100))))?;
            match (&*self.socket).read(out) {
                Ok(n) => {
                    // A shutdown by the stop handle can surface as a clean end of stream.
                    if self.stop.is_stopped() {
                        return Err(io::Error::new(io::ErrorKind::ConnectionAborted, "stopped"));
                    }
                    return Ok(n);
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    continue;
                }
                Err(e) => return Err(e),
            }
        }
    }
}

impl Write for IdleStream {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        if self.stop.is_stopped() {
            return Err(io::Error::new(io::ErrorKind::ConnectionAborted, "stopped"));
        }
        self.socket.set_write_timeout(Some(IDLE_TIMEOUT))?;
        (&*self.socket).write(input)
    }

    fn flush(&mut self) -> io::Result<()> {
        (&*self.socket).flush()
    }
}

pub struct PinnedSource {
    server: ServerAddress,
    verifier: Option<Arc<ServerCertificateVerifier>>,
    route: Option<ProxyRoute>,
    stop: StopHandle,
}

impl PinnedSource {
    pub fn from_release(config: &ReleaseConfig) -> Self {
        Self {
            server: config.server().clone(),
            verifier: Some(Arc::new(ServerCertificateVerifier::from_release(config))),
            route: None,
            stop: StopHandle::default(),
        }
    }

    /// Development builds only: plain HTTP to a loopback server.
    pub fn from_development(config: &DevelopmentConfig) -> Option<Self> {
        let url = config.server().url();
        let loopback = url.scheme() == "http"
            && url
                .host_str()
                .and_then(|h| h.trim_matches(['[', ']']).parse::<std::net::IpAddr>().ok())
                .is_some_and(|ip| ip.is_loopback());
        loopback.then(|| Self {
            server: config.server().clone(),
            verifier: None,
            route: Some(ProxyRoute::Direct),
            stop: StopHandle::default(),
        })
    }

    pub fn stop_handle(&self) -> StopHandle {
        self.stop.clone()
    }
}

fn verify_chain(
    verifier: &ServerCertificateVerifier,
    result: CertValidationResult,
) -> io::Result<()> {
    let refused = || io::Error::new(io::ErrorKind::PermissionDenied, "TLS verification refused");
    let chain = result.chain().ok_or_else(refused)?;
    if chain.is_empty() || chain.len() > fp_core::transport_policy::MAX_CHAIN_CERTIFICATES {
        return Err(refused());
    }
    let certs: Vec<_> = chain.certificates().collect();
    if certs.iter().any(|c| {
        c.to_der().is_empty() || c.to_der().len() > fp_core::transport_policy::MAX_CERTIFICATE_BYTES
    }) {
        return Err(refused());
    }
    let issuers: Vec<_> = certs.iter().skip(1).map(|c| c.to_der()).collect();
    verifier
        .verify(certs[0].to_der(), &issuers)
        .map_err(|_| refused())?;
    Ok(())
}

impl PinnedSource {
    fn on_origin(&self, url: &Url) -> bool {
        self.server.same_origin(url)
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
    }
}

pub(super) fn interruptible<T: Send + 'static>(
    stop: &StopHandle,
    work: impl FnOnce() -> Result<T, SourceError> + Send + 'static,
) -> Result<T, SourceError> {
    static WORKERS: OnceLock<Arc<AtomicUsize>> = OnceLock::new();
    interruptible_with_gate(
        stop,
        WORKERS
            .get_or_init(|| Arc::new(AtomicUsize::new(0)))
            .clone(),
        work,
    )
}
fn interruptible_with_gate<T: Send + 'static>(
    stop: &StopHandle,
    workers: Arc<AtomicUsize>,
    work: impl FnOnce() -> Result<T, SourceError> + Send + 'static,
) -> Result<T, SourceError> {
    if stop.is_stopped() {
        return Err(SourceError::Cancelled);
    }
    let mut count = workers.load(Ordering::Acquire);
    loop {
        if count >= MAX_BLOCKING_WORKERS {
            return Err(SourceError::Transient);
        }
        match workers.compare_exchange_weak(count, count + 1, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => break,
            Err(current) => count = current,
        }
    }
    struct Ticket(Arc<AtomicUsize>);
    impl Drop for Ticket {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::AcqRel);
        }
    }
    let ticket = Ticket(workers);
    let (sender, receiver) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("fairplay-update-network".into())
        .spawn(move || {
            let _ticket = ticket;
            let _ = sender.send(work());
        })
        .map_err(|_| SourceError::Transient)?;
    loop {
        if stop.is_stopped() {
            return Err(SourceError::Cancelled);
        }
        match receiver.recv_timeout(Duration::from_millis(50)) {
            Ok(result) => {
                return if stop.is_stopped() {
                    Err(SourceError::Cancelled)
                } else {
                    result
                };
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(SourceError::Transient),
        }
    }
}

pub(super) fn proxy_route(stop: &StopHandle, url: &Url) -> Result<ProxyRoute, SourceError> {
    let url = url.to_string();
    interruptible(stop, move || {
        resolve_proxy(&url).map_err(|_| SourceError::Transient)
    })
}

pub(super) fn connect_socket(
    stop: &StopHandle,
    host: &str,
    port: u16,
    route: &ProxyRoute,
) -> Result<IdleStream, SourceError> {
    let host = host.to_owned();
    let route = route.clone();
    let work_stop = stop.clone();
    interruptible(stop, move || {
        let stop = work_stop;
        let (host, port) = match &route {
            ProxyRoute::Direct => (host.as_str(), port),
            ProxyRoute::HttpConnect { host, port } => (host.as_str(), *port),
        };
        let addresses = (host, port)
            .to_socket_addrs()
            .map_err(|_| SourceError::Transient)?;
        for address in addresses.take(32) {
            if stop.is_stopped() {
                return Err(SourceError::Cancelled);
            }
            if let Ok(socket) = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT) {
                // One handle shared by the reader and the stopping thread. Never `try_clone`: Winsock duplicates a
                // socket by opening this process with PROCESS_DUP_HANDLE, which the hardened process DACL refuses.
                let socket = Arc::new(socket);
                let mut pending = stop.socket.lock().map_err(|_| SourceError::Transient)?;
                if stop.is_stopped() {
                    return Err(SourceError::Cancelled);
                }
                *pending = Some(socket.clone());
                drop(pending);
                return Ok(IdleStream {
                    socket,
                    stop: stop.clone(),
                });
            }
        }
        Err(SourceError::Transient)
    })
}

impl ByteSource for PinnedSource {
    fn open(&self, url: &Url, start: u64) -> Result<Opened, SourceError> {
        if self.stop.is_stopped() {
            return Err(SourceError::Cancelled);
        }
        if !self.on_origin(url) {
            return Err(SourceError::Refused);
        }
        let request = build_get(url, start).ok_or(SourceError::Refused)?;
        let route = match &self.route {
            Some(route) => route.clone(),
            None => proxy_route(&self.stop, url)?,
        };
        let host = url
            .host_str()
            .ok_or(SourceError::Refused)?
            .trim_matches(['[', ']']);
        let port = url.port_or_known_default().ok_or(SourceError::Refused)?;
        let mut stream = connect_socket(&self.stop, host, port, &route)?;
        let classify = |stop: &StopHandle, fallback| {
            if stop.is_stopped() {
                SourceError::Cancelled
            } else {
                fallback
            }
        };
        if let ProxyRoute::HttpConnect { .. } = route {
            if self.verifier.is_none() {
                return Err(SourceError::Refused);
            }
            let authority = if host.contains(':') {
                format!("[{host}]:{port}")
            } else {
                format!("{host}:{port}")
            };
            let tunnel = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n");
            stream
                .write_all(tunnel.as_bytes())
                .map_err(|_| classify(&self.stop, SourceError::Transient))?;
            stream
                .flush()
                .map_err(|_| classify(&self.stop, SourceError::Transient))?;
            let mut reader = BufReader::with_capacity(1, &mut stream);
            match read_connect_response(&mut reader)
                .map_err(|_| classify(&self.stop, SourceError::Transient))?
            {
                200 => {}
                _ => return Err(SourceError::Refused),
            }
        }
        let body: Box<dyn Read> = match &self.verifier {
            Some(verifier) => {
                let refused = Arc::new(AtomicBool::new(false));
                let verified = Arc::new(AtomicBool::new(false));
                let (cb_refused, cb_verified, cb_verifier) =
                    (refused.clone(), verified.clone(), verifier.clone());
                let mut builder = Builder::new();
                builder
                    .domain(host)
                    .request_application_protocols(&[b"http/1.1"]);
                builder.verify_callback(move |result| match verify_chain(&cb_verifier, result) {
                    Ok(()) => {
                        cb_verified.store(true, Ordering::Release);
                        Ok(())
                    }
                    Err(e) => {
                        cb_refused.store(true, Ordering::Release);
                        Err(e)
                    }
                });
                let credentials = SchannelCred::builder()
                    .enabled_protocols(&[Protocol::Tls12, Protocol::Tls13])
                    .acquire(Direction::Outbound)
                    .map_err(|_| SourceError::Refused)?;
                let mut tls = builder.connect(credentials, stream).map_err(|_| {
                    if refused.load(Ordering::Acquire) {
                        SourceError::Refused
                    } else {
                        classify(&self.stop, SourceError::Transient)
                    }
                })?;
                if !verified.load(Ordering::Acquire) {
                    return Err(SourceError::Refused);
                }
                tls.write_all(request.as_bytes())
                    .map_err(|_| classify(&self.stop, SourceError::Transient))?;
                tls.flush()
                    .map_err(|_| classify(&self.stop, SourceError::Transient))?;
                Box::new(BufReader::new(tls))
            }
            None => {
                stream
                    .write_all(request.as_bytes())
                    .map_err(|_| classify(&self.stop, SourceError::Transient))?;
                stream
                    .flush()
                    .map_err(|_| classify(&self.stop, SourceError::Transient))?;
                Box::new(BufReader::new(stream))
            }
        };
        finish(body, &self.stop)
    }
}

/// `Read` that can also hand out its internal buffer as a `BufRead` for the head parser.
fn finish(body: Box<dyn Read>, stop: &StopHandle) -> Result<Opened, SourceError> {
    let mut buffered = BufReader::with_capacity(16 * 1024, body);
    let head = read_head(&mut buffered).map_err(|e| match e {
        crate::httphead::HeadError::Refused => SourceError::Refused,
        crate::httphead::HeadError::Malformed => {
            if stop.is_stopped() {
                SourceError::Cancelled
            } else {
                SourceError::Transient
            }
        }
    })?;
    let reader: Box<dyn Read> = if head.chunked {
        Box::new(ChunkedReader::new(buffered))
    } else {
        Box::new(buffered)
    };
    Ok(Opened {
        status: head.status,
        content_range: head.content_range,
        content_length: head.content_length,
        reader,
    })
}

#[allow(dead_code)]
fn _assert_bufread<T: BufRead>() {}

#[cfg(test)]
mod tests {
    use super::*;
    use fp_core::config::DevelopmentConfig;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn cancelled_resolution_returns_promptly_and_keeps_bounded_slot_until_worker_finishes() {
        let workers = Arc::new(AtomicUsize::new(0));
        let gate = workers.clone();
        let stop = StopHandle::default();
        let cancel = stop.clone();
        let (entered, started) = mpsc::sync_channel(1);
        let (release, wait) = mpsc::sync_channel(1);
        let caller = thread::spawn(move || {
            interruptible_with_gate(&stop, gate, move || {
                entered.send(()).unwrap();
                wait.recv().unwrap();
                Ok(())
            })
        });
        started.recv_timeout(Duration::from_secs(2)).unwrap();
        let now = std::time::Instant::now();
        cancel.stop();
        assert_eq!(caller.join().unwrap(), Err(SourceError::Cancelled));
        assert!(now.elapsed() < Duration::from_secs(1));
        assert_eq!(workers.load(Ordering::Acquire), 1);
        release.send(()).unwrap();
        let until = std::time::Instant::now() + Duration::from_secs(2);
        while workers.load(Ordering::Acquire) != 0 {
            assert!(std::time::Instant::now() < until);
            thread::sleep(Duration::from_millis(5));
        }
        let occupied = Arc::new(AtomicUsize::new(MAX_BLOCKING_WORKERS));
        let refused: Result<(), SourceError> =
            interruptible_with_gate(&StopHandle::default(), occupied, || {
                panic!("exhausted gate spawned work")
            });
        assert_eq!(refused, Err(SourceError::Transient));
    }

    #[test]
    fn api_cancellation_aborts_pending_response_and_refuses_followup() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (seen, received) = std::sync::mpsc::sync_channel(1);
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            let mut request = Vec::new();
            let mut byte = [0u8; 1];
            while !request.ends_with(b"\r\n\r\n") {
                if stream.read(&mut byte).unwrap_or(0) == 0 {
                    break;
                }
                request.push(byte[0]);
            }
            seen.send(()).unwrap();
            let _ = stream.read(&mut byte);
        });
        let cfg = DevelopmentConfig::from_environment(|name| {
            (name == "FAIRPLAY_SERVER").then(|| format!("http://127.0.0.1:{port}"))
        })
        .unwrap();
        let api = PinnedApi::from_development(&cfg, "1.0.0").unwrap();
        let cancel = api.cancel_handle();
        let worker = thread::spawn(move || {
            let reply = api.get("api/app/update", None);
            assert!(reply.is_none());
            assert!(api.cancelled());
            assert!(api.get("api/app/update", None).is_none());
        });
        received.recv_timeout(Duration::from_secs(5)).unwrap();
        let started = std::time::Instant::now();
        cancel.cancel();
        worker.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(2));
        server.join().unwrap();
    }

    fn dev_source(port: u16) -> PinnedSource {
        let cfg = DevelopmentConfig::from_environment(|n| {
            (n == "FAIRPLAY_SERVER").then(|| format!("http://127.0.0.1:{port}"))
        })
        .unwrap();
        PinnedSource::from_development(&cfg).unwrap()
    }

    fn serve(responses: Vec<Vec<u8>>) -> (u16, thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = thread::spawn(move || {
            let mut seen = Vec::new();
            for response in responses {
                let (mut s, _) = listener.accept().unwrap();
                s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut request = Vec::new();
                let mut byte = [0u8; 1];
                while !request.ends_with(b"\r\n\r\n") {
                    if s.read(&mut byte).unwrap_or(0) == 0 {
                        break;
                    }
                    request.push(byte[0]);
                }
                seen.push(String::from_utf8_lossy(&request).into_owned());
                let _ = s.write_all(&response);
                let _ = s.shutdown(Shutdown::Both);
            }
            seen
        });
        (port, handle)
    }

    fn url(port: u16, path: &str) -> Url {
        Url::parse(&format!("http://127.0.0.1:{port}{path}")).unwrap()
    }

    #[test]
    fn full_and_ranged_downloads_over_http_loopback() {
        let body = b"0123456789".to_vec();
        let full = [
            b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n".as_slice(),
            &body,
        ]
        .concat();
        let part = [b"HTTP/1.1 206 Partial Content\r\nContent-Length: 6\r\nContent-Range: bytes 4-9/10\r\n\r\n".as_slice(), &body[4..]].concat();
        let (port, server) = serve(vec![full, part]);
        let source = dev_source(port);
        let mut opened = source.open(&url(port, "/app/windows/x.nupkg"), 0).unwrap();
        assert_eq!((opened.status, opened.content_length), (200, Some(10)));
        let mut got = Vec::new();
        opened.reader.read_to_end(&mut got).unwrap();
        assert_eq!(got, body);
        let mut opened = source.open(&url(port, "/app/windows/x.nupkg"), 4).unwrap();
        assert_eq!(
            (opened.status, opened.content_range),
            (206, Some((4, 9, 10)))
        );
        let mut got = Vec::new();
        opened.reader.read_to_end(&mut got).unwrap();
        assert_eq!(got, &body[4..]);
        let seen = server.join().unwrap();
        assert!(
            seen[0].starts_with("GET /app/windows/x.nupkg HTTP/1.1\r\n")
                && !seen[0].contains("Range")
        );
        assert!(seen[1].contains("Range: bytes=4-\r\n"));
        assert!(!seen[1].to_lowercase().contains("authorization"));
    }

    #[test]
    fn chunked_bodies_and_redirects_and_foreign_origins() {
        let chunked =
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n"
                .to_vec();
        let redirect =
            b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/x\r\nContent-Length: 0\r\n\r\n"
                .to_vec();
        let encoded =
            b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: 1\r\n\r\nx".to_vec();
        let (port, server) = serve(vec![chunked, redirect, encoded]);
        let source = dev_source(port);
        let mut o = source.open(&url(port, "/c"), 0).unwrap();
        let mut text = String::new();
        o.reader.read_to_string(&mut text).unwrap();
        assert_eq!(text, "hello");
        // the redirect is returned as a status, never followed (the download layer refuses a 3xx)
        assert_eq!(source.open(&url(port, "/r"), 0).unwrap().status, 302);
        assert_eq!(
            source.open(&url(port, "/e"), 0).err(),
            Some(SourceError::Refused)
        );
        server.join().unwrap();
        // another host or port is refused before any connection
        assert_eq!(
            source
                .open(&Url::parse("http://127.0.0.1:1/x").unwrap(), 0)
                .err(),
            Some(SourceError::Refused)
        );
        assert_eq!(
            source
                .open(&Url::parse("http://example.com/x").unwrap(), 0)
                .err(),
            Some(SourceError::Refused)
        );
        assert_eq!(
            source
                .open(
                    &Url::parse(&format!("http://user:pw@127.0.0.1:{port}/x")).unwrap(),
                    0
                )
                .err(),
            Some(SourceError::Refused)
        );
    }

    #[test]
    fn a_refused_connection_is_transient_and_a_stopped_source_is_cancelled() {
        let port = {
            let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            l.local_addr().unwrap().port()
        };
        let source = dev_source(port);
        assert_eq!(
            source.open(&url(port, "/x"), 0).err(),
            Some(SourceError::Transient)
        );
        source.stop_handle().stop();
        assert_eq!(
            source.open(&url(port, "/x"), 0).err(),
            Some(SourceError::Cancelled)
        );
    }

    #[test]
    fn stopping_aborts_a_download_that_is_in_progress() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf);
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\n\r\nabc")
                .unwrap();
            thread::sleep(Duration::from_secs(3)); // never sends the rest
        });
        let source = dev_source(port);
        let stop = source.stop_handle();
        let mut opened = source.open(&url(port, "/slow"), 0).unwrap();
        let started = std::time::Instant::now();
        let killer = thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            stop.stop();
        });
        let mut sink = Vec::new();
        assert!(opened.reader.read_to_end(&mut sink).is_err());
        assert!(started.elapsed() < Duration::from_secs(2));
        killer.join().unwrap();
        server.join().unwrap();
    }

    #[test]
    fn development_source_refuses_non_loopback_and_https() {
        let cfg = DevelopmentConfig::from_environment(|n| {
            (n == "FAIRPLAY_SERVER").then(|| "http://example.com".to_owned())
        });
        assert!(cfg.map_or(true, |c| PinnedSource::from_development(&c).is_none()));
    }

    #[test]
    fn download_layer_works_end_to_end_over_the_real_socket_source() {
        use crate::download::{Options, ThreadSleeper, download_verified};
        use sha2::{Digest, Sha256};
        let body: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let hash = hex::encode(Sha256::digest(&body));
        // first connection dies after 50 000 bytes, the second serves the rest as a 206
        let cut = [
            format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes(),
            body[..50_000].to_vec(),
        ]
        .concat();
        let rest = [
            format!("HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes 50000-{}/{}\r\n\r\n", body.len() - 50_000, body.len() - 1, body.len()).into_bytes(),
            body[50_000..].to_vec(),
        ]
        .concat();
        let (port, server) = serve(vec![cut, rest]);
        let source = dev_source(port);
        let dir = std::env::temp_dir().join(format!("fp-update-dl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dest = dir.join("p.nupkg");
        let mut progress = |_: u64, _: u64| {};
        let mut options = Options {
            sleeper: &ThreadSleeper,
            keep_going: &|| true,
            progress: &mut progress,
        };
        download_verified(
            &source,
            &url(port, "/p.nupkg"),
            &dest,
            body.len() as u64,
            &hash,
            &mut options,
        )
        .unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body);
        let seen = server.join().unwrap();
        assert!(seen[1].contains("Range: bytes=50000-"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
