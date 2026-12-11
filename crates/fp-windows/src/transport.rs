use crate::proxy::{ProxyRoute, resolve_proxy};
use crate::proxy_credentials::WindowsDefaultCredentials;
use crate::tls::ServerCertificateVerifier;
use fp_core::config::{DevelopmentConfig, ReleaseConfig, ServerAddress};
use fp_core::http::{ApiRequest, ApiResponse, Method, read_response_limited};
use fp_core::proxy_auth::{TunnelError, open_tunnel};
use fp_core::transport_policy::{MAX_CERTIFICATE_BYTES, MAX_CHAIN_CERTIFICATES, REQUEST_TIMEOUT};
use schannel::cert_context::CertContext;
use schannel::schannel_cred::{Direction, Protocol, SchannelCred};
use schannel::tls_stream::{Builder, CertValidationResult, HandshakeError};
use std::fmt;
use std::io::{self, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant, SystemTime};
use zeroize::Zeroizing;

#[derive(Clone, Default)]
pub struct Cancellation(Arc<AtomicBool>);

impl Cancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportError {
    InvalidRequest,
    Busy,
    Cancelled,
    Timeout,
    Network,
    Tls,
    Proxy,
    ProxyAuthenticationRequired,
    Response,
    Worker,
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidRequest => "API request was refused",
            Self::Busy => "API transport has an operation still in progress",
            Self::Cancelled => "API request was cancelled",
            Self::Timeout => "API request exceeded its deadline",
            Self::Network => "API network connection failed",
            Self::Tls => "API TLS identity, trust or pin was refused",
            Self::Proxy => "API proxy route or tunnel failed",
            Self::ProxyAuthenticationRequired => "API proxy requires authentication",
            Self::Response => "API response was refused",
            Self::Worker => "API worker failed",
        })
    }
}

impl std::error::Error for TransportError {}

pub struct TransportResponse {
    response: ApiResponse,
    observation: Option<(SystemTime, SystemTime, Instant)>,
    authenticated: bool,
}

impl TransportResponse {
    pub fn response(&self) -> &ApiResponse {
        &self.response
    }

    pub fn into_response(self) -> ApiResponse {
        self.response
    }

    pub fn observe_server_clock(&self, clock: &mut fp_core::clock::ServerClock) {
        if let Some((date, local, tick)) = self.observation {
            clock.observe(date, local, tick);
        }
    }

    pub fn observe_server_reach(&self, reach: &mut fp_core::network::ServerReach) {
        if self.authenticated {
            reach.note(self.response.received_tick);
        }
    }
}

pub struct ApiClient {
    server: ServerAddress,
    verifier: Arc<ServerCertificateVerifier>,
    busy: Arc<AtomicBool>,
}

pub struct DevelopmentApiClient {
    server: ServerAddress,
    busy: Arc<AtomicBool>,
}

impl ApiClient {
    pub fn from_release(config: &ReleaseConfig) -> Self {
        Self {
            server: config.server().clone(),
            verifier: Arc::new(ServerCertificateVerifier::from_release(config)),
            busy: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn execute(
        &self,
        request: ApiRequest,
        cancel: &Cancellation,
    ) -> Result<TransportResponse, TransportError> {
        execute(
            &self.server,
            Some(self.verifier.clone()),
            self.busy.clone(),
            request,
            cancel,
            REQUEST_TIMEOUT,
            None,
        )
    }
}

impl DevelopmentApiClient {
    pub fn from_development(config: &DevelopmentConfig) -> Result<Self, TransportError> {
        if config.server().url().scheme() != "http"
            || config
                .server()
                .url()
                .host_str()
                .and_then(|host| {
                    host.trim_matches(['[', ']'])
                        .parse::<std::net::IpAddr>()
                        .ok()
                })
                .is_none_or(|ip| !ip.is_loopback())
        {
            return Err(TransportError::InvalidRequest);
        }
        Ok(Self {
            server: config.server().clone(),
            busy: Arc::new(AtomicBool::new(false)),
        })
    }

    pub fn execute(
        &self,
        request: ApiRequest,
        cancel: &Cancellation,
    ) -> Result<TransportResponse, TransportError> {
        execute(
            &self.server,
            None,
            self.busy.clone(),
            request,
            cancel,
            REQUEST_TIMEOUT,
            Some(ProxyRoute::Direct),
        )
    }
}

struct Operation {
    external: Cancellation,
    cancelled: AtomicBool,
    deadline: Instant,
    socket: Mutex<Option<Arc<TcpStream>>>,
}

impl Operation {
    fn check(&self) -> Result<Duration, TransportError> {
        if self.external.is_cancelled() || self.cancelled.load(Ordering::Acquire) {
            return Err(TransportError::Cancelled);
        }
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or(TransportError::Timeout)
    }

    fn abort(&self) {
        self.cancelled.store(true, Ordering::Release);
        if let Ok(socket) = self.socket.lock()
            && let Some(socket) = socket.as_ref()
        {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }

    fn io_check(&self) -> io::Result<Duration> {
        self.check()
            .map_err(|error| io::Error::new(io::ErrorKind::TimedOut, error))
    }

    fn classify(&self, fallback: TransportError) -> TransportError {
        self.check().err().unwrap_or(fallback)
    }

    fn classify_io(&self, error: io::Error, fallback: TransportError) -> TransportError {
        self.classify(
            if matches!(
                error.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
            ) {
                TransportError::Timeout
            } else {
                fallback
            },
        )
    }
}

struct BusyGuard(Arc<AtomicBool>);

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

const MAX_API_WORKERS: usize = 16;

struct WorkerSlot(Arc<AtomicUsize>);

impl WorkerSlot {
    fn acquire(workers: Arc<AtomicUsize>) -> Result<Self, TransportError> {
        let mut count = workers.load(Ordering::Acquire);
        loop {
            if count >= MAX_API_WORKERS {
                return Err(TransportError::Busy);
            }
            match workers.compare_exchange_weak(
                count,
                count + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Ok(Self(workers)),
                Err(current) => count = current,
            }
        }
    }
}

impl Drop for WorkerSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn spawn_with_slot(
    slot: WorkerSlot,
    work: impl FnOnce() + Send + 'static,
    spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> io::Result<()>,
) -> io::Result<()> {
    spawn(Box::new(move || {
        let _slot = slot;
        work();
    }))
}

pub(crate) enum TlsPolicy {
    Pinned(Arc<ServerCertificateVerifier>),
    Platform,
    Native(Arc<fp_core::native_profile::NativeProfile>),
}

impl TlsPolicy {
    fn verify(&self, result: CertValidationResult) -> io::Result<()> {
        match self {
            Self::Pinned(verifier) => verify_chain(verifier, result),
            Self::Platform => result.result(),
            Self::Native(profile) => {
                let chain = result.chain().ok_or_else(tls_refused)?;
                let leaf = chain.certificates().next().ok_or_else(tls_refused)?;
                crate::tls::verify_native_certificate(profile, leaf.to_der(), true)
                    .map_err(|_| tls_refused())
            }
        }
    }
}

pub(crate) struct WireOperation {
    pub url: url::Url,
    pub wire: Zeroizing<Vec<u8>>,
    pub head: bool,
    pub policy: Option<TlsPolicy>,
    pub certificate: Option<CertContext>,
    pub maximum_body: usize,
}

fn execute(
    server: &ServerAddress,
    verifier: Option<Arc<ServerCertificateVerifier>>,
    busy: Arc<AtomicBool>,
    request: ApiRequest,
    cancel: &Cancellation,
    timeout: Duration,
    route_override: Option<ProxyRoute>,
) -> Result<TransportResponse, TransportError> {
    if cancel.is_cancelled() {
        return Err(TransportError::Cancelled);
    }
    let url = server
        .request_url(&request.endpoint)
        .map_err(|_| TransportError::InvalidRequest)?;
    let wire = request
        .encode(server)
        .map_err(|_| TransportError::InvalidRequest)?;
    let head = request.method == Method::Head;
    drop(request);
    execute_wire(
        WireOperation {
            url,
            wire,
            head,
            policy: verifier.map(TlsPolicy::Pinned),
            certificate: None,
            maximum_body: fp_core::transport_policy::MAX_RESPONSE_BYTES,
        },
        busy,
        cancel,
        timeout,
        route_override,
    )
}

pub(crate) fn execute_wire(
    request: WireOperation,
    busy: Arc<AtomicBool>,
    cancel: &Cancellation,
    timeout: Duration,
    route_override: Option<ProxyRoute>,
) -> Result<TransportResponse, TransportError> {
    let WireOperation {
        url,
        wire,
        head,
        policy: verifier,
        certificate,
        maximum_body,
    } = request;
    if cancel.is_cancelled() {
        return Err(TransportError::Cancelled);
    }
    if busy
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(TransportError::Busy);
    }
    let guard = BusyGuard(busy);
    static WORKERS: OnceLock<Arc<AtomicUsize>> = OnceLock::new();
    let slot = WorkerSlot::acquire(
        WORKERS
            .get_or_init(|| Arc::new(AtomicUsize::new(0)))
            .clone(),
    )?;
    let operation = Arc::new(Operation {
        external: cancel.clone(),
        cancelled: AtomicBool::new(false),
        deadline: Instant::now()
            .checked_add(timeout)
            .ok_or(TransportError::InvalidRequest)?,
        socket: Mutex::new(None),
    });
    let task_operation = operation.clone();
    let (sender, receiver) = mpsc::sync_channel(1);
    spawn_with_slot(
        slot,
        move || {
            let _guard = guard;
            let result = (|| {
                task_operation.check()?;
                let route = match route_override {
                    Some(route) => route,
                    None => resolve_proxy(url.as_str()).map_err(|error| {
                        crate::diagnostic_log::note("net", &format!("proxy: {error}"));
                        TransportError::Proxy
                    })?,
                };
                task_operation.check()?;
                let host = url
                    .host_str()
                    .ok_or(TransportError::InvalidRequest)?
                    .trim_matches(['[', ']']);
                let port = url
                    .port_or_known_default()
                    .ok_or(TransportError::InvalidRequest)?;
                let mut stream = connect(host, port, &route, task_operation.clone())?;
                if let ProxyRoute::HttpConnect { .. } = route {
                    if verifier.is_none() {
                        return Err(TransportError::Proxy);
                    }
                    let authority = if host.contains(':') {
                        format!("[{host}]:{port}")
                    } else {
                        format!("{host}:{port}")
                    };
                    let proxy_host = match &route {
                        ProxyRoute::HttpConnect { host, .. } => host.as_str(),
                        ProxyRoute::Direct => return Err(TransportError::Proxy),
                    };
                    open_tunnel(
                        &mut stream,
                        &authority,
                        proxy_host,
                        &mut WindowsDefaultCredentials,
                    )
                    .map_err(|error| match error {
                        TunnelError::Io(error) => {
                            task_operation.classify_io(error, TransportError::Proxy)
                        }
                        TunnelError::AuthenticationRequired => {
                            TransportError::ProxyAuthenticationRequired
                        }
                        TunnelError::Refused => TransportError::Proxy,
                    })?;
                }
                if let Some(verifier) = verifier {
                    let verified = Arc::new(AtomicBool::new(false));
                    let callback_verified = verified.clone();
                    let callback_operation = task_operation.clone();
                    let mut builder = Builder::new();
                    builder
                        .domain(host)
                        .request_application_protocols(&[b"http/1.1"]);
                    builder.verify_callback(move |result| {
                        callback_operation.io_check()?;
                        verifier.verify(result)?;
                        callback_operation.io_check()?;
                        callback_verified.store(true, Ordering::Release);
                        Ok(())
                    });
                    let mut credentials = SchannelCred::builder();
                    credentials.enabled_protocols(&[Protocol::Tls12, Protocol::Tls13]);
                    if let Some(certificate) = certificate {
                        credentials.cert(certificate);
                    }
                    let credentials = credentials
                        .acquire(Direction::Outbound)
                        .map_err(|_| TransportError::Tls)?;
                    let mut tls =
                        builder
                            .connect(credentials, stream)
                            .map_err(|error| match error {
                                HandshakeError::Failure(error) => {
                                    task_operation.classify_io(error, TransportError::Tls)
                                }
                                HandshakeError::Interrupted(_) => {
                                    task_operation.classify(TransportError::Timeout)
                                }
                            })?;
                    if !verified.load(Ordering::Acquire) {
                        return Err(TransportError::Tls);
                    }
                    task_operation.check()?;
                    tls.write_all(&wire).map_err(|error| {
                        task_operation.classify_io(error, TransportError::Network)
                    })?;
                    tls.flush().map_err(|error| {
                        task_operation.classify_io(error, TransportError::Network)
                    })?;
                    let response =
                        read_response_limited(&mut BufReader::new(tls), head, maximum_body)
                            .map_err(|error| {
                                task_operation.classify_io(error, TransportError::Response)
                            })?;
                    task_operation.check()?;
                    let observation = response
                        .date
                        .map(|date| (date, response.received_local_time, response.received_tick));
                    Ok(TransportResponse {
                        response,
                        observation,
                        authenticated: true,
                    })
                } else {
                    task_operation.check()?;
                    stream.write_all(&wire).map_err(|error| {
                        task_operation.classify_io(error, TransportError::Network)
                    })?;
                    stream.flush().map_err(|error| {
                        task_operation.classify_io(error, TransportError::Network)
                    })?;
                    let mut response =
                        read_response_limited(&mut BufReader::new(stream), head, maximum_body)
                            .map_err(|error| {
                                task_operation.classify_io(error, TransportError::Response)
                            })?;
                    response.date = None;
                    task_operation.check()?;
                    Ok(TransportResponse {
                        response,
                        observation: None,
                        authenticated: false,
                    })
                }
            })();
            drop(_guard);
            if let Err(error) = &result {
                crate::diagnostic_log::note("net", &format!("request failed: {error:?}"));
            }
            let _ = sender.send(result);
        },
        |work| {
            std::thread::Builder::new()
                .name("fairplay-api".into())
                .spawn(work)
                .map(|_| ())
        },
    )
    .map_err(|error| {
        crate::diagnostic_log::note(
            "net",
            &format!(
                "worker thread: {:?} os={:?}",
                error.kind(),
                error.raw_os_error()
            ),
        );
        TransportError::Worker
    })?;
    loop {
        let left = match operation.check() {
            Ok(left) => left,
            Err(error) => {
                operation.abort();
                return Err(error);
            }
        };
        match receiver.recv_timeout(left.min(Duration::from_millis(25))) {
            Ok(result) => {
                operation.check()?;
                return result;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(TransportError::Worker),
        }
    }
}

fn verify_chain(
    verifier: &ServerCertificateVerifier,
    result: CertValidationResult,
) -> io::Result<()> {
    let chain = result.chain().ok_or_else(tls_refused)?;
    if chain.is_empty() || chain.len() > MAX_CHAIN_CERTIFICATES {
        return Err(tls_refused());
    }
    let certs: Vec<_> = chain.certificates().collect();
    if certs
        .iter()
        .any(|cert| cert.to_der().is_empty() || cert.to_der().len() > MAX_CERTIFICATE_BYTES)
    {
        return Err(tls_refused());
    }
    let issuers: Vec<_> = certs.iter().skip(1).map(|cert| cert.to_der()).collect();
    verifier
        .verify(certs[0].to_der(), &issuers)
        .map_err(|_| tls_refused())?;
    Ok(())
}

fn tls_refused() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "TLS verification refused")
}

struct DeadlineStream {
    socket: Arc<TcpStream>,
    operation: Arc<Operation>,
}

impl Read for DeadlineStream {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        let left = self.operation.io_check()?;
        self.socket.set_read_timeout(Some(left))?;
        (&*self.socket).read(output)
    }
}

impl Write for DeadlineStream {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        let left = self.operation.io_check()?;
        self.socket.set_write_timeout(Some(left))?;
        (&*self.socket).write(input)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.operation.io_check()?;
        (&*self.socket).flush()
    }
}

fn connect(
    host: &str,
    port: u16,
    route: &ProxyRoute,
    operation: Arc<Operation>,
) -> Result<DeadlineStream, TransportError> {
    let (host, port) = match route {
        ProxyRoute::Direct => (host, port),
        ProxyRoute::HttpConnect { host, port } => (host.as_str(), *port),
    };
    operation.check()?;
    let addresses = (host, port).to_socket_addrs().map_err(|error| {
        crate::diagnostic_log::note(
            "net",
            &format!(
                "resolve {host}:{port}: {:?} os={:?}",
                error.kind(),
                error.raw_os_error()
            ),
        );
        operation.classify_io(error, TransportError::Network)
    })?;
    let mut last_error = TransportError::Network;
    for address in addresses.take(32) {
        let left = operation.check()?;
        match TcpStream::connect_timeout(&address, left) {
            Ok(socket) => {
                // One handle shared by the worker and the aborting thread. Never `try_clone`: Winsock duplicates a
                // socket by opening this process with PROCESS_DUP_HANDLE, which the hardened process DACL refuses.
                let socket = Arc::new(socket);
                let shared = socket.clone();
                *operation
                    .socket
                    .lock()
                    .map_err(|_| TransportError::Worker)? = Some(shared);
                operation.check()?;
                return Ok(DeadlineStream { socket, operation });
            }
            Err(error) => {
                crate::diagnostic_log::note(
                    "net",
                    &format!(
                        "connect {address}: {:?} os={:?}",
                        error.kind(),
                        error.raw_os_error()
                    ),
                );
                last_error = operation.classify_io(error, TransportError::Network);
            }
        }
    }
    Err(operation.classify(last_error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fp_core::config::CertificatePins;
    use schannel::cert_context::CertContext;
    use schannel::cert_store::{CertStore, PfxImportOptions};
    use std::net::TcpListener;

    const ROOT: &[u8] = include_bytes!("../tests/fixtures/transport/root.der");
    const VALID: &[u8] = include_bytes!("../tests/fixtures/transport/valid.pfx");
    const WRONG_HOST: &[u8] = include_bytes!("../tests/fixtures/transport/wrong-host.pfx");
    const EXPIRED: &[u8] = include_bytes!("../tests/fixtures/transport/expired.pfx");

    #[test]
    fn process_worker_budget_is_shared_across_independent_clients() {
        let workers = Arc::new(AtomicUsize::new(0));
        let slots: Vec<_> = (0..MAX_API_WORKERS)
            .map(|_| WorkerSlot::acquire(workers.clone()).unwrap())
            .collect();
        for _ in 0..2 {
            let client = Arc::new(AtomicBool::new(true));
            let guard = BusyGuard(client.clone());
            assert!(matches!(
                WorkerSlot::acquire(workers.clone()),
                Err(TransportError::Busy)
            ));
            drop(guard);
            assert!(!client.load(Ordering::Acquire));
        }
        drop(slots);
        assert_eq!(workers.load(Ordering::Acquire), 0);
        drop(WorkerSlot::acquire(workers.clone()).unwrap());
        assert_eq!(workers.load(Ordering::Acquire), 0);
    }

    #[test]
    fn rejected_spawn_releases_worker_slot_and_client_guard() {
        let workers = Arc::new(AtomicUsize::new(0));
        let client = Arc::new(AtomicBool::new(true));
        let guard = BusyGuard(client.clone());
        let result = spawn_with_slot(
            WorkerSlot::acquire(workers.clone()).unwrap(),
            move || drop(guard),
            |_| Err(io::Error::other("injected spawn failure")),
        );
        assert!(result.is_err());
        assert_eq!(workers.load(Ordering::Acquire), 0);
        assert!(!client.load(Ordering::Acquire));
    }

    #[test]
    fn abandoned_worker_retains_process_slot_until_it_returns() {
        let workers = Arc::new(AtomicUsize::new(0));
        let (release, wait) = mpsc::channel();
        let (finished, done) = mpsc::channel();
        spawn_with_slot(
            WorkerSlot::acquire(workers.clone()).unwrap(),
            move || {
                let _ = wait.recv();
            },
            |work| {
                std::thread::Builder::new()
                    .spawn(move || {
                        work();
                        let _ = finished.send(());
                    })
                    .map(|_| ())
            },
        )
        .unwrap();
        assert_eq!(workers.load(Ordering::Acquire), 1);
        release.send(()).unwrap();
        done.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(workers.load(Ordering::Acquire), 0);
    }

    fn pin() -> String {
        let value: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/transport/manifest.json"))
                .unwrap();
        value["root_pin"].as_str().unwrap().to_owned()
    }

    fn server_address(port: u16, tls: bool) -> ServerAddress {
        let scheme = if tls { "https" } else { "http" };
        DevelopmentConfig::from_environment(|name| {
            (name == "FAIRPLAY_SERVER").then(|| format!("{scheme}://127.0.0.1:{port}"))
        })
        .unwrap()
        .server()
        .clone()
    }

    struct ServerIdentity {
        credentials: SchannelCred,
        certificate: Option<CertContext>,
        _store: CertStore,
    }

    impl Drop for ServerIdentity {
        fn drop(&mut self) {
            if let Some(certificate) = self.certificate.take() {
                delete_persisted_key(&certificate);
            }
        }
    }

    /// Schannel runs the inbound handshake in LSASS, which cannot reach a key that only exists in
    /// this process (`NO_PERSIST_KEY`), so the public test key is persisted and deleted again here.
    fn delete_persisted_key(certificate: &CertContext) {
        use schannel::RawPointer;
        use windows_sys::Win32::Security::Cryptography::{
            CERT_KEY_PROV_INFO_PROP_ID, CRYPT_DELETEKEYSET, CRYPT_KEY_PROV_INFO,
            CertGetCertificateContextProperty, CryptAcquireContextW, NCryptDeleteKey,
            NCryptFreeObject, NCryptOpenKey, NCryptOpenStorageProvider,
        };
        // SAFETY: the pointer is only used while `certificate` is borrowed.
        let context = unsafe { certificate.as_ptr() }.cast();
        let mut size = 0u32;
        // SAFETY: `context` is a live certificate context; the size query writes only `size`.
        if unsafe {
            CertGetCertificateContextProperty(
                context,
                CERT_KEY_PROV_INFO_PROP_ID,
                std::ptr::null_mut(),
                &mut size,
            )
        } == 0
        {
            return;
        }
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        // SAFETY: the buffer is at least `size` bytes and 8-byte aligned for CRYPT_KEY_PROV_INFO.
        if unsafe {
            CertGetCertificateContextProperty(
                context,
                CERT_KEY_PROV_INFO_PROP_ID,
                buffer.as_mut_ptr().cast(),
                &mut size,
            )
        } == 0
        {
            return;
        }
        // SAFETY: a successful property read fills the buffer with a CRYPT_KEY_PROV_INFO whose
        // strings live inside the same buffer.
        let info = unsafe { &*(buffer.as_ptr().cast::<CRYPT_KEY_PROV_INFO>()) };
        if info.dwProvType == 0 {
            let mut provider = 0;
            let mut key = 0;
            // SAFETY: the names come from the property above and the handles are local.
            unsafe {
                if NCryptOpenStorageProvider(&mut provider, info.pwszProvName, 0) != 0 {
                    return;
                }
                if NCryptOpenKey(
                    provider,
                    &mut key,
                    info.pwszContainerName,
                    info.dwKeySpec,
                    info.dwFlags & 0x20,
                ) == 0
                {
                    // On success the key handle is consumed by the delete.
                    NCryptDeleteKey(key, 0);
                }
                NCryptFreeObject(provider);
            }
        } else {
            let mut provider = 0;
            // SAFETY: CRYPT_DELETEKEYSET removes the named container and returns no usable handle.
            unsafe {
                CryptAcquireContextW(
                    &mut provider,
                    info.pwszContainerName,
                    info.pwszProvName,
                    info.dwProvType,
                    CRYPT_DELETEKEYSET,
                );
            }
        }
    }

    fn credentials(pfx: &[u8]) -> ServerIdentity {
        let store = PfxImportOptions::new()
            .password("fairplay-public-test")
            .import(pfx)
            .expect("public test PKCS12 import must succeed");
        assert_eq!(store.certs().count(), 2);
        let leaf = store
            .certs()
            .find(|cert| cert.to_der() != ROOT)
            .expect("fixture must contain a leaf distinct from its public test root");
        let credentials = SchannelCred::builder()
            .enabled_protocols(&[Protocol::Tls12])
            .cert(leaf.clone())
            .acquire(Direction::Inbound)
            .expect("Schannel must acquire the fixture's server key");
        ServerIdentity {
            credentials,
            certificate: Some(leaf),
            _store: store,
        }
    }

    fn request() -> ApiRequest {
        let mut request = ApiRequest::new(Method::Post, "api/test?value=%2F", "0.9.0");
        request.bearer.push_str("private-bearer-sentinel");
        request.session.push_str("private-session-sentinel");
        request.body.extend_from_slice(b"{}");
        request
    }

    fn native_tls_case(
        mode: &str,
    ) -> (Result<TransportResponse, TransportError>, serde_json::Value) {
        use std::io::BufRead;
        use std::process::{Command, Stdio};
        let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tools/native-mtls-fixture.py");
        let mut child = Command::new("python")
            .arg("-B")
            .arg(script)
            .arg(mode)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("Python is required for the native mTLS fixture");
        let output = child.stdout.take().unwrap();
        let (sender, receiver) = mpsc::sync_channel(2);
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(output).lines().take(2) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        struct Stop(std::process::Child);
        impl Drop for Stop {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let mut child = Stop(child);
        let port: u16 = receiver
            .recv_timeout(Duration::from_secs(10))
            .expect("fixture startup deadline")
            .unwrap()
            .parse()
            .unwrap();
        let store = PfxImportOptions::new()
            .password("fairplay-public-test")
            .import(include_bytes!("../tests/fixtures/native/client.pfx"))
            .unwrap();
        let certificate = store
            .certs()
            .find(|cert| cert.to_der() == include_bytes!("../tests/fixtures/native/client.der"))
            .expect("client fixture");
        struct DeleteKey(CertContext);
        impl Drop for DeleteKey {
            fn drop(&mut self) {
                delete_persisted_key(&self.0);
            }
        }
        let certificate = DeleteKey(certificate);
        let profile = Arc::new(
            fp_core::native_profile::NativeProfile::parse(include_bytes!(
                "../tests/fixtures/native/profile.json"
            ))
            .unwrap(),
        );
        let result = execute_wire(WireOperation {
            url: url::Url::parse("https://10.200.31.64:8443/api/fairplay/native/session/test?nonce=abc").unwrap(),
            wire: Zeroizing::new(b"GET /api/fairplay/native/session/test?nonce=abc HTTP/1.1\r\nHost: 10.200.31.64:8443\r\nCookie: private-cookie-sentinel\r\nX-CSRFToken: private-csrf-sentinel\r\nConnection: close\r\n\r\n".to_vec()),
            head: false,
            policy: Some(if mode == "platform" { TlsPolicy::Platform } else { TlsPolicy::Native(profile) }),
            certificate: (!matches!(mode, "no-client" | "platform")).then(|| certificate.0.clone()),
            maximum_body: 24_000,
        }, Arc::new(AtomicBool::new(false)), &Cancellation::default(), Duration::from_secs(8), Some(ProxyRoute::HttpConnect { host: "127.0.0.1".into(), port }));
        let observed: serde_json::Value = serde_json::from_str(
            &receiver
                .recv_timeout(Duration::from_secs(10))
                .expect("fixture result deadline")
                .unwrap(),
        )
        .unwrap();
        assert!(child.0.wait().unwrap().success());
        reader.join().unwrap();
        (result, observed)
    }

    #[test]
    fn native_mutual_tls_sends_client_identity_and_cookies_only_to_verified_gateway() {
        use sha2::{Digest, Sha256};
        let (result, observed) = native_tls_case("valid");
        assert_eq!(result.unwrap().response().status, 200);
        let digest = Sha256::digest(include_bytes!("../tests/fixtures/native/client.der"));
        let expected: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(observed["peer"].as_str(), Some(expected.as_str()));
        assert!(
            observed["request"].as_str().unwrap().contains(
                "Cookie: private-cookie-sentinel\r\nX-CSRFToken: private-csrf-sentinel\r\n"
            )
        );
        for mode in ["wrong-host", "no-client", "platform"] {
            let (result, observed) = native_tls_case(mode);
            assert!(result.is_err(), "{mode}");
            assert_eq!(observed["request"], "", "{mode}");
        }
    }

    #[test]
    fn socket_timeouts_keep_their_classification_before_deadline_rounding_and_cancellation_wins() {
        let operation = Operation {
            external: Cancellation::default(),
            cancelled: AtomicBool::new(false),
            deadline: Instant::now() + Duration::from_secs(10),
            socket: Mutex::new(None),
        };
        for kind in [io::ErrorKind::TimedOut, io::ErrorKind::WouldBlock] {
            assert_eq!(
                operation.classify_io(kind.into(), TransportError::Response),
                TransportError::Timeout
            );
        }
        assert_eq!(
            operation.classify_io(io::ErrorKind::InvalidData.into(), TransportError::Response),
            TransportError::Response
        );
        assert_eq!(
            operation.classify_io(io::ErrorKind::PermissionDenied.into(), TransportError::Tls),
            TransportError::Tls
        );
        operation.external.cancel();
        assert_eq!(
            operation.classify_io(io::ErrorKind::TimedOut.into(), TransportError::Tls),
            TransportError::Cancelled
        );
    }

    fn read_request(stream: &mut impl Read) -> io::Result<Vec<u8>> {
        let mut reader = BufReader::with_capacity(1, stream);
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            reader.read_exact(&mut byte)?;
            request.push(byte[0]);
            if request.len() > 32768 {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        if request.starts_with(b"POST ") {
            let mut body = [0; 2];
            reader.read_exact(&mut body)?;
            request.extend_from_slice(&body);
        }
        Ok(request)
    }

    fn capture_request(stream: &mut impl Read) -> Vec<u8> {
        let mut received = Vec::new();
        while !received.ends_with(b"\r\n\r\n") && received.len() <= 32768 {
            let mut byte = [0];
            if stream.read_exact(&mut byte).is_err() {
                return received;
            }
            received.push(byte[0]);
        }
        if received.starts_with(b"POST ") {
            for _ in 0..2 {
                let mut byte = [0];
                if stream.read_exact(&mut byte).is_err() {
                    return received;
                }
                received.push(byte[0]);
            }
        }
        received
    }

    fn accept(listener: TcpListener) -> TcpStream {
        listener.set_nonblocking(true).unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(3)))
                        .unwrap();
                    stream
                        .set_write_timeout(Some(Duration::from_secs(3)))
                        .unwrap();
                    return stream;
                }
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < until =>
                {
                    std::thread::sleep(Duration::from_millis(10))
                }
                Err(error) => panic!("loopback accept failed: {error}"),
            }
        }
    }

    fn tls_case(
        pfx: &[u8],
        pin_value: String,
        response: &'static [u8],
        proxy: bool,
    ) -> (Result<TransportResponse, TransportError>, Vec<u8>) {
        let identity = credentials(pfx);
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let server_identity = identity;
            let mut tcp = accept(listener);
            if proxy {
                let tunnel = read_request(&mut tcp).unwrap();
                let text = std::str::from_utf8(&tunnel).unwrap();
                assert!(text.starts_with("CONNECT 127.0.0.1:"));
                assert!(!text.contains("private-"));
                assert!(!text.to_ascii_lowercase().contains("authorization"));
                tcp.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    .unwrap();
            }
            match Builder::new().accept(server_identity.credentials.clone(), tcp) {
                Ok(mut stream) => {
                    let received = capture_request(&mut stream);
                    if !received.is_empty() {
                        let _ = stream.write_all(response);
                        let _ = stream.flush();
                        let _ = stream.shutdown();
                    }
                    received
                }
                Err(_) => Vec::new(),
            }
        });
        let verifier = ServerCertificateVerifier::for_transport_test(
            "127.0.0.1",
            CertificatePins::parse(&[pin_value]).unwrap(),
            ROOT,
        );
        let route = if proxy {
            ProxyRoute::HttpConnect {
                host: "127.0.0.1".into(),
                port,
            }
        } else {
            ProxyRoute::Direct
        };
        let result = execute(
            &server_address(port, true),
            Some(Arc::new(verifier)),
            Arc::new(AtomicBool::new(false)),
            request(),
            &Cancellation::default(),
            Duration::from_secs(8),
            Some(route),
        );
        (result, server.join().unwrap())
    }

    #[test]
    fn live_tls_sends_credentials_only_after_native_pin_validation_and_observes_clock() {
        let (result, received) = tls_case(VALID, pin(), b"HTTP/1.1 200 OK\r\nDate: Sun, 06 Dec 2026 00:00:00 GMT\r\nContent-Length: 2\r\n\r\n{}", false);
        let response = result.unwrap();
        assert_eq!(response.response().status, 200);
        assert!(
            std::str::from_utf8(&received)
                .unwrap()
                .contains("Authorization: Bearer private-bearer-sentinel\r\n")
        );
        let mut clock = fp_core::clock::ServerClock::default();
        response.observe_server_clock(&mut clock);
        let mut reach = fp_core::network::ServerReach::default();
        response.observe_server_reach(&mut reach);
        assert!(reach.recently(Instant::now()));
        assert!(
            clock
                .estimate(SystemTime::now(), Instant::now())
                .unwrap()
                .from_server
        );
    }

    #[test]
    fn wrong_pin_hostname_and_expired_certificate_never_receive_http_credentials() {
        let wrong_pin = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".to_owned();
        for (pfx, configured_pin) in [(VALID, wrong_pin), (WRONG_HOST, pin()), (EXPIRED, pin())] {
            let (result, received) = tls_case(pfx, configured_pin, b"", false);
            assert!(matches!(result, Err(TransportError::Tls)));
            assert!(received.is_empty());
        }
    }

    #[test]
    fn proxy_tunnel_still_requires_tls_and_redirects_are_not_followed() {
        let (result, received) = tls_case(
            VALID,
            pin(),
            b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/leak\r\nContent-Length: 0\r\n\r\n",
            true,
        );
        let response = result.unwrap();
        assert_eq!(response.response().status, 302);
        let mut reach = fp_core::network::ServerReach::default();
        response.observe_server_reach(&mut reach);
        assert!(reach.recently(Instant::now()));
        let mut clock = fp_core::clock::ServerClock::default();
        response.observe_server_clock(&mut clock);
        assert!(
            !clock
                .estimate(SystemTime::now(), Instant::now())
                .unwrap()
                .from_server
        );
        assert!(received.starts_with(b"POST /api/test?value=%2F HTTP/1.1"));
    }

    #[test]
    fn proxy_authentication_challenge_gets_no_app_credentials() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let mut stream = accept(listener);
            let request = read_request(&mut stream).unwrap();
            stream
                .write_all(
                    b"HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\n\r\n",
                )
                .unwrap();
            request
        });
        let verifier = ServerCertificateVerifier::for_transport_test(
            "127.0.0.1",
            CertificatePins::parse(&[pin()]).unwrap(),
            ROOT,
        );
        let result = execute(
            &server_address(port, true),
            Some(Arc::new(verifier)),
            Arc::new(AtomicBool::new(false)),
            request(),
            &Cancellation::default(),
            Duration::from_secs(5),
            Some(ProxyRoute::HttpConnect {
                host: "127.0.0.1".into(),
                port,
            }),
        );
        assert!(matches!(
            result,
            Err(TransportError::ProxyAuthenticationRequired)
        ));
        assert!(
            !std::str::from_utf8(&server.join().unwrap())
                .unwrap()
                .contains("private-")
        );
    }

    #[test]
    fn ntlm_challenge_is_answered_with_default_credentials_only_and_a_bad_continuation_stops() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let mut stream = accept(listener);
            let first = read_request(&mut stream).unwrap();
            stream
                .write_all(
                    b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"x\"\r\nProxy-Authenticate: NTLM\r\nContent-Length: 0\r\n\r\n",
                )
                .unwrap();
            let second = read_request(&mut stream).unwrap();
            stream
                .write_all(
                    b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: NTLM AAAA\r\nContent-Length: 0\r\n\r\n",
                )
                .unwrap();
            (first, second)
        });
        let verifier = ServerCertificateVerifier::for_transport_test(
            "127.0.0.1",
            CertificatePins::parse(&[pin()]).unwrap(),
            ROOT,
        );
        let result = execute(
            &server_address(port, true),
            Some(Arc::new(verifier)),
            Arc::new(AtomicBool::new(false)),
            request(),
            &Cancellation::default(),
            Duration::from_secs(5),
            Some(ProxyRoute::HttpConnect {
                host: "127.0.0.1".into(),
                port,
            }),
        );
        assert!(matches!(
            result,
            Err(TransportError::ProxyAuthenticationRequired)
        ));
        let (first, second) = server.join().unwrap();
        let first = String::from_utf8(first).unwrap();
        let second = String::from_utf8(second).unwrap();
        assert!(!first.contains("Proxy-Authorization"));
        assert!(
            second.contains("Proxy-Authorization: NTLM TlRMTVNTUAAB"),
            "{second}"
        );
        assert!(!second.contains("Basic") && !second.contains("private-"));
    }

    #[test]
    fn plain_http_development_is_loopback_only_and_cannot_observe_server_clock() {
        for server in [
            "http://example.test/",
            "https://127.0.0.1/",
            "http://localhost/",
        ] {
            let config = DevelopmentConfig::from_environment(|name| {
                (name == "FAIRPLAY_SERVER").then(|| server.to_owned())
            })
            .unwrap();
            assert!(DevelopmentApiClient::from_development(&config).is_err());
        }
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let mut stream = accept(listener);
            let request = read_request(&mut stream).unwrap();
            stream.write_all(b"HTTP/1.1 200 OK\r\nDate: Sun, 06 Dec 2026 00:00:00 GMT\r\nContent-Length: 2\r\n\r\n{}").unwrap();
            request
        });
        let config = DevelopmentConfig::from_environment(|name| {
            (name == "FAIRPLAY_SERVER").then(|| format!("http://127.0.0.1:{port}"))
        })
        .unwrap();
        let client = DevelopmentApiClient::from_development(&config).unwrap();
        let response = client.execute(request(), &Cancellation::default()).unwrap();
        assert_eq!(response.response().status, 200);
        assert!(response.response().date.is_none());
        let mut clock = fp_core::clock::ServerClock::default();
        response.observe_server_clock(&mut clock);
        let mut reach = fp_core::network::ServerReach::default();
        response.observe_server_reach(&mut reach);
        assert!(!reach.recently(Instant::now()));
        assert!(
            !clock
                .estimate(SystemTime::now(), Instant::now())
                .unwrap()
                .from_server
        );
        assert!(!server.join().unwrap().is_empty());
    }

    #[test]
    fn completed_requests_release_busy_gate_before_sequential_call_returns() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            for _ in 0..16 {
                let mut stream = accept(listener.try_clone().unwrap());
                read_request(&mut stream).unwrap();
                stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                    .unwrap();
            }
        });
        let config = DevelopmentConfig::from_environment(|name| {
            (name == "FAIRPLAY_SERVER").then(|| format!("http://127.0.0.1:{port}"))
        })
        .unwrap();
        let client = DevelopmentApiClient::from_development(&config).unwrap();
        for _ in 0..16 {
            assert_eq!(
                client
                    .execute(request(), &Cancellation::default())
                    .unwrap()
                    .response()
                    .status,
                200
            );
            assert!(!client.busy.load(Ordering::Acquire));
        }
        server.join().unwrap();
    }

    #[test]
    fn deadline_and_cancellation_interrupt_stalled_response_and_release_busy_gate() {
        for cancel_during in [false, true] {
            let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            let (received_sender, received_receiver) = mpsc::sync_channel(1);
            let server = std::thread::spawn(move || {
                let mut stream = accept(listener);
                read_request(&mut stream).unwrap();
                received_sender.send(()).unwrap();
                let mut data = [0];
                let _ = stream.read(&mut data);
            });
            let server_address = server_address(port, false);
            let busy = Arc::new(AtomicBool::new(false));
            let task_busy = busy.clone();
            let cancel = Cancellation::default();
            let task_cancel = cancel.clone();
            let task_server = server_address.clone();
            let request_thread = std::thread::spawn(move || {
                execute(
                    &task_server,
                    None,
                    task_busy,
                    request(),
                    &task_cancel,
                    Duration::from_secs(2),
                    Some(ProxyRoute::Direct),
                )
            });
            received_receiver
                .recv_timeout(Duration::from_secs(3))
                .unwrap();
            assert!(matches!(
                execute(
                    &server_address,
                    None,
                    busy.clone(),
                    request(),
                    &Cancellation::default(),
                    Duration::from_secs(1),
                    Some(ProxyRoute::Direct)
                ),
                Err(TransportError::Busy)
            ));
            if cancel_during {
                cancel.cancel();
            }
            let result = request_thread.join().unwrap();
            assert!(
                matches!(result, Err(TransportError::Cancelled)) && cancel_during
                    || matches!(result, Err(TransportError::Timeout)) && !cancel_during
            );
            server.join().unwrap();
            let until = Instant::now() + Duration::from_secs(2);
            while busy.load(Ordering::Acquire) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(!busy.load(Ordering::Acquire));
        }
    }
}
