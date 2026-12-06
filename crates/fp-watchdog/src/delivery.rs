use fp_core::config::ReleaseConfig;
use fp_core::outbox::Event;
use fp_core::watchdog_report::{DIRECT_DELIVERY_RESERVATION_MS, NoticeId, request};
use fp_windows::outbox_store::{FILE_NAME, WindowsOutboxStore};
use fp_windows::transport::{ApiClient, Cancellation};
use fp_windows::watchdog_report::current_millis;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/embedded.rs"));
}

const DEADLINE: Duration = Duration::from_secs(10);

enum Endpoint {
    Release(ApiClient),
    #[cfg(test)]
    Loopback(fp_windows::transport::DevelopmentApiClient),
}

impl Endpoint {
    fn send(&self, request: fp_core::http::ApiRequest, cancel: &Cancellation) -> bool {
        match self {
            Self::Release(client) => client.execute(request, cancel),
            #[cfg(test)]
            Self::Loopback(client) => client.execute(request, cancel),
        }
        .is_ok_and(|response| response.response().ok())
    }
}

fn release_endpoint(raw: Option<&str>) -> Option<Arc<Endpoint>> {
    ReleaseConfig::from_embedded_json(raw)
        .ok()
        .map(|config| Arc::new(Endpoint::Release(ApiClient::from_release(&config))))
}

struct Flight {
    id: NoticeId,
    event: Event,
    cancel: Cancellation,
    started: Instant,
    receiver: mpsc::Receiver<bool>,
    finished: Option<bool>,
}

impl Drop for Flight {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

pub struct Delivery {
    client: Option<Arc<Endpoint>>,
    directory: PathBuf,
    flight: Option<Flight>,
}

impl Delivery {
    pub fn new(directory: PathBuf) -> Self {
        Self {
            client: release_endpoint(embedded::EMBEDDED_RELEASE_JSON),
            directory,
            flight: None,
        }
    }

    pub fn reserved_until(&self, now: i64) -> i64 {
        if self.client.is_some() && self.flight.is_none() {
            now.saturating_add(DIRECT_DELIVERY_RESERVATION_MS)
        } else {
            0
        }
    }

    pub fn start(&mut self, id: NoticeId, event: Event) {
        if self.flight.is_some() {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let Some(request) = request(&event, embedded::EMBEDDED_APP_VERSION) else {
            return;
        };
        let cancel = Cancellation::default();
        let task_cancel = cancel.clone();
        let (sender, receiver) = mpsc::sync_channel(1);
        let spawned = std::thread::Builder::new()
            .name("watchdog-report".to_owned())
            .spawn(move || {
                let delivered = client.send(request, &task_cancel);
                let _ = sender.send(delivered);
            });
        self.flight = Some(Flight {
            id,
            event,
            cancel,
            started: Instant::now(),
            receiver,
            finished: spawned.err().map(|_| false),
        });
    }

    pub fn poll(&mut self) -> io::Result<bool> {
        let Some(flight) = self.flight.as_mut() else {
            return Ok(true);
        };
        if flight.started.elapsed() >= DEADLINE {
            flight.cancel.cancel();
        }
        if flight.finished.is_none() {
            flight.finished = match flight.receiver.try_recv() {
                Ok(delivered) => Some(delivered),
                Err(mpsc::TryRecvError::Disconnected) => Some(false),
                Err(mpsc::TryRecvError::Empty) => None,
            };
        }
        let Some(delivered) = flight.finished else {
            return Ok(false);
        };
        let now = current_millis()?;
        WindowsOutboxStore::open(self.directory.join(FILE_NAME))
            .and_then(|mut store| {
                store.finish_watchdog_notice(flight.id, &flight.event, delivered, now)
            })
            .map_err(|_| io::Error::other("watchdog delivery acknowledgment was not durable"))?;
        self.flight = None;
        Ok(true)
    }

    pub fn finish_bounded(&mut self) -> bool {
        let deadline = Instant::now() + DEADLINE + Duration::from_secs(1);
        loop {
            match self.poll() {
                Ok(true) => return true,
                Err(_) if Instant::now() >= deadline => return false,
                Ok(false) if Instant::now() >= deadline => return false,
                _ => std::thread::sleep(Duration::from_millis(25)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fp_core::outbox::{Outbox, Store};
    use fp_core::recovery::Owner;
    use rand_core::{OsRng, RngCore};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let directory = std::env::temp_dir().join(format!(
                "fairplay-watchdog-delivery-{}-{}",
                std::process::id(),
                OsRng.next_u64()
            ));
            std::fs::create_dir(&directory).unwrap();
            Self(directory)
        }
        fn store(&self) -> WindowsOutboxStore {
            WindowsOutboxStore::open(self.0.join(FILE_NAME)).unwrap()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn report() -> (NoticeId, Event) {
        (
            NoticeId::killed(Owner {
                pid: 12,
                creation_filetime: 34,
                generation: 56,
            }),
            Event {
                attempt_id: "test-attempt".to_owned(),
                token: "private-test-token".to_owned(),
                session: Some("private-test-session".to_owned()),
                kind: "watchdog_app_killed".to_owned(),
                detail: "FairPlay was force-quit while locked".to_owned(),
                client_time: "2026-12-06T00:00:00Z".to_owned(),
            },
        )
    }

    fn endpoint(
        fixture: &Fixture,
        status: Option<u16>,
    ) -> (
        Delivery,
        std::thread::JoinHandle<Vec<u8>>,
        mpsc::Receiver<()>,
    ) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (sender, receiver) = mpsc::sync_channel(1);
        let server = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        assert!(
                            Instant::now() < deadline,
                            "report connection did not arrive"
                        );
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("loopback accept failed: {error}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            stream
                .set_write_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = Vec::new();
            let mut byte = [0];
            loop {
                stream.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
                assert!(request.len() < 32_768);
                if request.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            let header = String::from_utf8(request.clone()).unwrap();
            let length: usize = header
                .lines()
                .find_map(|line| line.strip_prefix("Content-Length: "))
                .unwrap()
                .parse()
                .unwrap();
            let mut body = vec![0; length];
            stream.read_exact(&mut body).unwrap();
            request.extend_from_slice(&body);
            sender.send(()).unwrap();
            if let Some(status) = status {
                stream
                    .write_all(
                        format!("HTTP/1.1 {status} Status\r\nContent-Length: 2\r\n\r\n{{}}")
                            .as_bytes(),
                    )
                    .unwrap();
            } else {
                let _ = stream.read(&mut byte);
            }
            request
        });
        let config = fp_core::config::DevelopmentConfig::from_environment(|name| {
            (name == "FAIRPLAY_SERVER").then(|| format!("http://127.0.0.1:{port}"))
        })
        .unwrap();
        let client =
            fp_windows::transport::DevelopmentApiClient::from_development(&config).unwrap();
        (
            Delivery {
                client: Some(Arc::new(Endpoint::Loopback(client))),
                directory: fixture.0.clone(),
                flight: None,
            },
            server,
            receiver,
        )
    }

    #[test]
    fn direct_success_acks_only_the_durable_notice_and_failure_releases_it_for_app_retry() {
        for status in [200, 503, 401, 302] {
            let fixture = Fixture::new();
            let (mut delivery, server, received) = endpoint(&fixture, Some(status));
            let (id, event) = report();
            let now = current_millis().unwrap();
            fixture
                .store()
                .record_watchdog_notice(id, event.clone(), delivery.reserved_until(now))
                .unwrap();
            delivery.start(id, event.clone());
            received.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(delivery.finish_bounded());
            let wire = String::from_utf8(server.join().unwrap()).unwrap();
            assert!(
                wire.starts_with("POST /api/student/attempts/test-attempt/events HTTP/1.1\r\n")
            );
            assert!(wire.contains("Authorization: Bearer private-test-token\r\n"));
            assert!(wire.contains("X-FairPlay-Session: private-test-session\r\n"));
            let snapshot = fixture.store().load().unwrap();
            assert_eq!(snapshot.pending(), usize::from(status != 200));
            if status == 200 {
                assert_eq!(
                    snapshot.record_watchdog_notice(id, event, 0).unwrap(),
                    snapshot
                );
            } else {
                assert!(
                    Outbox::open(fixture.store())
                        .unwrap()
                        .next_request(current_millis().unwrap())
                        .unwrap()
                        .is_some()
                );
            }
        }
    }

    #[test]
    fn stalled_direct_delivery_can_be_cancelled_without_blocking_parent_monitor_ticks() {
        let fixture = Fixture::new();
        let (mut delivery, server, received) = endpoint(&fixture, None);
        let (id, event) = report();
        let now = current_millis().unwrap();
        fixture
            .store()
            .record_watchdog_notice(id, event.clone(), delivery.reserved_until(now))
            .unwrap();
        delivery.start(id, event);
        received.recv_timeout(Duration::from_secs(5)).unwrap();
        let began = Instant::now();
        assert!(!delivery.poll().unwrap());
        assert!(began.elapsed() < Duration::from_millis(250));
        delivery.flight.as_mut().unwrap().started = Instant::now() - DEADLINE;
        assert!(delivery.finish_bounded());
        assert!(began.elapsed() < Duration::from_secs(2));
        assert_eq!(fixture.store().load().unwrap().pending(), 1);
        server.join().unwrap();
    }

    #[test]
    fn missing_or_invalid_embedded_config_never_creates_an_unpinned_fallback() {
        assert!(release_endpoint(None).is_none());
        assert!(release_endpoint(Some("{}")).is_none());
        assert!(release_endpoint(Some(r#"{"ServerUrl":"http://127.0.0.1/","AppKey":"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx","Pins":["AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="]}"#)).is_none());
    }
}
