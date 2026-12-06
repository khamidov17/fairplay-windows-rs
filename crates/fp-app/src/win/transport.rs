//! `ApiTransport` over `fp_windows::transport`: a small pool of clients (each client allows one request at a
//! time), pinned TLS and the system proxy in a release build, plain loopback HTTP in a development build.

use crate::config::AppConfig;
use crate::ports::{ApiTransport, NetFailure};
use fp_core::http::{ApiRequest, ApiResponse};
use fp_windows::transport::{
    ApiClient, Cancellation, DevelopmentApiClient, TransportError, TransportResponse,
};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

/// More than the host's worker threads, so a free client always exists.
const POOL: usize = 6;
/// How long a request waits for a free client before giving up.
const WAIT: Duration = Duration::from_secs(5);

enum Clients {
    Release(Vec<ApiClient>),
    Development(Vec<DevelopmentApiClient>),
}

pub struct WinTransport {
    clients: Clients,
    /// Indices of the clients nobody is using. A client is taken before a request and given back after, so
    /// a client is never asked for two requests at once (`ApiRequest` is consumed, so `Busy` cannot be retried).
    free: Mutex<Vec<usize>>,
    freed: Condvar,
    cancel: Cancellation,
}

impl WinTransport {
    pub fn new(config: &AppConfig) -> Result<Self, TransportError> {
        let clients = match config {
            AppConfig::Release(release) => Clients::Release(
                (0..POOL)
                    .map(|_| ApiClient::from_release(release))
                    .collect(),
            ),
            AppConfig::Development(development) => Clients::Development(
                (0..POOL)
                    .map(|_| DevelopmentApiClient::from_development(development))
                    .collect::<Result<_, _>>()?,
            ),
        };
        Ok(Self {
            clients,
            free: Mutex::new((0..POOL).collect()),
            freed: Condvar::new(),
            cancel: Cancellation::default(),
        })
    }

    fn take(&self) -> Option<usize> {
        let deadline = Instant::now() + WAIT;
        let mut free = self.free.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if self.cancel.is_cancelled() {
                return None;
            }
            if let Some(index) = free.pop() {
                return Some(index);
            }
            let left = deadline.checked_duration_since(Instant::now())?;
            free = self
                .freed
                .wait_timeout(free, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    fn give_back(&self, index: usize) {
        self.free
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(index);
        self.freed.notify_one();
    }

    fn run(
        &self,
        index: usize,
        request: ApiRequest,
        cancel: &Cancellation,
    ) -> Result<TransportResponse, TransportError> {
        match &self.clients {
            Clients::Release(clients) => clients[index].execute(request, cancel),
            Clients::Development(clients) => clients[index].execute(request, cancel),
        }
    }
}

pub fn net_failure(error: TransportError) -> NetFailure {
    match error {
        TransportError::Timeout => NetFailure::Timeout,
        TransportError::Tls => NetFailure::Tls,
        TransportError::Cancelled => NetFailure::Cancelled,
        TransportError::InvalidRequest => NetFailure::Refused,
        TransportError::Busy
        | TransportError::Network
        | TransportError::Proxy
        | TransportError::ProxyAuthenticationRequired
        | TransportError::Response
        | TransportError::Worker => NetFailure::Unreachable,
    }
}

impl ApiTransport for WinTransport {
    fn cancel_all(&self) {
        let _free = self.free.lock().unwrap_or_else(|e| e.into_inner());
        self.cancel.cancel();
        self.freed.notify_all();
    }

    fn execute(&self, request: ApiRequest) -> Result<ApiResponse, NetFailure> {
        let Some(index) = self.take() else {
            return Err(if self.cancel.is_cancelled() {
                NetFailure::Cancelled
            } else {
                NetFailure::Unreachable
            });
        };
        let result = self.run(index, request, &self.cancel);
        self.give_back(index);
        match result {
            Ok(response) => Ok(response.into_response()),
            Err(error) => Err(net_failure(error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, mpsc};

    #[test]
    fn cancellation_wakes_a_waiter_and_refuses_all_later_requests() {
        let transport = Arc::new(WinTransport::new(&crate::testkit::config()).unwrap());
        transport.free.lock().unwrap().clear();
        let (waiting, observed) = mpsc::channel();
        let client = transport.clone();
        let worker = std::thread::spawn(move || {
            waiting.send(()).unwrap();
            client.execute(ApiRequest::new(
                fp_core::http::Method::Get,
                "api/health",
                crate::config::APP_VERSION,
            ))
        });
        observed.recv_timeout(Duration::from_secs(1)).unwrap();
        let began = Instant::now();
        transport.cancel_all();
        assert!(matches!(worker.join().unwrap(), Err(NetFailure::Cancelled)));
        assert!(began.elapsed() < Duration::from_secs(2));
        transport.give_back(0);
        assert!(matches!(
            transport.execute(ApiRequest::new(
                fp_core::http::Method::Get,
                "api/health",
                crate::config::APP_VERSION
            )),
            Err(NetFailure::Cancelled)
        ));
    }
}
