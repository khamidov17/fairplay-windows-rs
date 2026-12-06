use super::transport::{StopHandle, connect_socket, proxy_route};
use crate::download::{ByteSource, Opened, SourceError};
use crate::httphead::{ChunkedReader, build_get, read_head};
use crate::public_release::{MAX_REDIRECTS, initial_url_allowed, redirect_allowed};
use fp_core::proxy_auth::open_tunnel;
use fp_windows::proxy::ProxyRoute;
use fp_windows::proxy_credentials::WindowsDefaultCredentials;
use schannel::schannel_cred::{Direction, Protocol, SchannelCred};
use schannel::tls_stream::Builder;
use std::io::{self, BufReader, Read, Write};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use url::Url;

pub struct PublicSource {
    stop: StopHandle,
}
impl PublicSource {
    pub fn new() -> Self {
        Self {
            stop: StopHandle::default(),
        }
    }
    pub fn stop_handle(&self) -> StopHandle {
        self.stop.clone()
    }
    pub(super) fn connect(
        &self,
        url: &Url,
        start: u64,
    ) -> Result<(crate::httphead::Head, Box<dyn Read>), SourceError> {
        if self.stop.is_stopped() {
            return Err(SourceError::Cancelled);
        }
        let host = url
            .host_str()
            .ok_or(SourceError::Refused)?
            .trim_matches(['[', ']']);
        let route = proxy_route(&self.stop, url)?;
        self.connect_route(url, start, host, &route)
    }
    fn connect_route(
        &self,
        url: &Url,
        start: u64,
        host: &str,
        route: &ProxyRoute,
    ) -> Result<(crate::httphead::Head, Box<dyn Read>), SourceError> {
        let mut stream = connect_socket(
            &self.stop,
            host,
            url.port_or_known_default().ok_or(SourceError::Refused)?,
            route,
        )?;
        if let ProxyRoute::HttpConnect { host: proxy, .. } = route {
            let port = url.port_or_known_default().ok_or(SourceError::Refused)?;
            let authority = if host.contains(':') {
                format!("[{host}]:{port}")
            } else {
                format!("{host}:{port}")
            };
            open_tunnel(
                &mut stream,
                &authority,
                proxy,
                &mut WindowsDefaultCredentials,
            )
            .map_err(|_| SourceError::Refused)?;
        }
        let mut builder = Builder::new();
        let verified = Arc::new(AtomicBool::new(false));
        let accepted = verified.clone();
        let stop = self.stop.clone();
        builder
            .domain(host)
            .request_application_protocols(&[b"http/1.1"]);
        builder.verify_callback(move |result| {
            if stop.is_stopped() {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
            result.result()?;
            accepted.store(true, Ordering::Release);
            Ok(())
        });
        let credentials = SchannelCred::builder()
            .enabled_protocols(&[Protocol::Tls12, Protocol::Tls13])
            .acquire(Direction::Outbound)
            .map_err(|_| SourceError::Refused)?;
        let mut tls = builder.connect(credentials, stream).map_err(|_| {
            if self.stop.is_stopped() {
                SourceError::Cancelled
            } else {
                SourceError::Refused
            }
        })?;
        if !verified.load(Ordering::Acquire) {
            return Err(SourceError::Refused);
        }
        if self.stop.is_stopped() {
            return Err(SourceError::Cancelled);
        }
        let request = build_get(url, start).ok_or(SourceError::Refused)?;
        tls.write_all(request.as_bytes())
            .and_then(|()| tls.flush())
            .map_err(|_| SourceError::Transient)?;
        let mut reader = BufReader::new(tls);
        let head = read_head(&mut reader).map_err(|_| SourceError::Refused)?;
        let body: Box<dyn Read> = if head.chunked {
            Box::new(ChunkedReader::new(reader))
        } else {
            Box::new(reader)
        };
        Ok((head, body))
    }
}
impl Default for PublicSource {
    fn default() -> Self {
        Self::new()
    }
}
impl ByteSource for PublicSource {
    fn open(&self, url: &Url, start: u64) -> Result<Opened, SourceError> {
        if !initial_url_allowed(url) {
            return Err(SourceError::Refused);
        }
        let mut current = url.clone();
        for hops in 0..=MAX_REDIRECTS {
            if self.stop.is_stopped() {
                return Err(SourceError::Cancelled);
            }
            let (head, reader) = self.connect(&current, start)?;
            if matches!(head.status, 301 | 302 | 303 | 307 | 308) {
                let target = current
                    .join(head.location.as_deref().ok_or(SourceError::Refused)?)
                    .map_err(|_| SourceError::Refused)?;
                if !redirect_allowed(url, &current, &target, hops) {
                    return Err(SourceError::Refused);
                }
                current = target;
                continue;
            }
            return Ok(Opened {
                status: head.status,
                content_length: head.content_length,
                content_range: head.content_range,
                reader,
            });
        }
        Err(SourceError::Refused)
    }
}

pub struct Sources<'a> {
    pub pinned: &'a dyn ByteSource,
    pub public: &'a PublicSource,
}
impl ByteSource for Sources<'_> {
    fn open(&self, url: &Url, start: u64) -> Result<Opened, SourceError> {
        if initial_url_allowed(url) {
            self.public.open(url, start)
        } else {
            self.pinned.open(url, start)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead;
    use std::process::{Command, Stdio};
    use std::time::Duration;

    #[test]
    fn platform_tls_rejects_private_fixture_before_any_http_request() {
        let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tools/update-public-tls-fixture.py");
        let mut process = Command::new("python")
            .arg("-B")
            .arg(script)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let output = process.stdout.take().unwrap();
        struct Child(std::process::Child);
        impl Drop for Child {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let _child = Child(process);
        let (sender, receiver) = std::sync::mpsc::sync_channel(2);
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(output).lines().take(2) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        let port: u16 = receiver
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .unwrap()
            .parse()
            .unwrap();
        let source = PublicSource::new();
        let url = Url::parse(crate::public_release::LATEST_API).unwrap();
        let result = source.connect_route(
            &url,
            0,
            "api.github.com",
            &ProxyRoute::HttpConnect {
                host: "127.0.0.1".into(),
                port,
            },
        );
        assert_eq!(result.err(), Some(SourceError::Refused));
        let seen: serde_json::Value = serde_json::from_str(
            &receiver
                .recv_timeout(Duration::from_secs(10))
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(seen["request"], "");
        assert!(
            seen["tunnel"]
                .as_str()
                .unwrap()
                .starts_with("CONNECT api.github.com:443 HTTP/1.1\r\n")
        );
        assert!(
            !seen["tunnel"]
                .as_str()
                .unwrap()
                .to_ascii_lowercase()
                .contains("authorization")
        );
        reader.join().unwrap();
    }

    #[test]
    fn unknown_origins_and_cancelled_fixed_endpoints_never_connect() {
        let source = PublicSource::new();
        for value in [
            "https://example.invalid/releases/latest",
            "https://github.com/attacker/project/releases/download/1.2.3/releases.win.json",
            "http://api.github.com/repos/avazbekkhamidovedu-creator/fairplay-download/releases/latest",
        ] {
            assert_eq!(
                source.open(&Url::parse(value).unwrap(), 0).err(),
                Some(SourceError::Refused)
            );
        }
        source.stop_handle().stop();
        assert_eq!(
            source
                .open(&Url::parse(crate::public_release::LATEST_API).unwrap(), 0)
                .err(),
            Some(SourceError::Cancelled)
        );
    }
}
