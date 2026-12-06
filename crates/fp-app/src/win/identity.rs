//! `DeviceIdentity` over `fp_windows::device_identity` and the CNG device key.
//!
//! A CNG key handle belongs to the thread that opened it, so it lives on a thread of its own and `sign` /
//! `public_key_der` are requests to it. The thread ends when the identity is dropped.

use crate::ports::DeviceIdentity;
use fp_core::crypto::CryptoError;
use fp_core::crypto::device::DeviceKey;
use fp_windows::device_identity::WindowsDeviceIdentity;
use fp_windows::runtime::ApplicationLease;
use std::sync::Mutex;
use std::sync::mpsc::{self, Sender};
use std::time::{SystemTime, UNIX_EPOCH};

enum Request {
    PublicKey(Sender<Result<Vec<u8>, CryptoError>>),
    Sign(Vec<u8>, Sender<Result<Vec<u8>, CryptoError>>),
}

struct KeyThread {
    requests: Mutex<Sender<Request>>,
}

impl KeyThread {
    fn ask<T>(
        &self,
        make: impl FnOnce(Sender<Result<T, CryptoError>>) -> Request,
    ) -> Result<T, CryptoError> {
        let (reply, answer) = mpsc::channel();
        self.requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .send(make(reply))
            .map_err(|_| CryptoError::InvalidKey)?;
        answer.recv().map_err(|_| CryptoError::InvalidKey)?
    }
}

impl DeviceKey for KeyThread {
    fn public_key_der(&self) -> Result<Vec<u8>, CryptoError> {
        self.ask(Request::PublicKey)
    }

    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let message = message.to_vec();
        self.ask(|reply| Request::Sign(message, reply))
    }
}

pub struct WinIdentity {
    device_id: String,
    key: Option<KeyThread>,
}

impl WinIdentity {
    /// Resolve this PC's identity under the application lease. A PC without a usable hardware key still gets
    /// an identity (`key()` is `None`; the app raises `device_key_unavailable`).
    pub fn open(lease: &'static ApplicationLease) -> Result<Self, String> {
        let lease = lease.identity();
        let (ready, resolved) =
            mpsc::channel::<Result<(String, Option<Sender<Request>>), String>>();
        std::thread::Builder::new()
            .name("fairplay-device-key".into())
            .spawn(move || {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0);
                let assertion = WindowsDeviceIdentity::open_with_identity(
                    lease.directory().to_path_buf(),
                    lease,
                )
                .and_then(|identity| identity.resolve(now));
                let assertion = match assertion {
                    Ok(assertion) => assertion,
                    Err(error) => {
                        let _ = ready.send(Err(format!("{error:?}")));
                        return;
                    }
                };
                let device_id = assertion.device_id.clone();
                let Some(key) = assertion.key else {
                    let _ = ready.send(Ok((device_id, None)));
                    return;
                };
                let (requests, inbox) = mpsc::channel::<Request>();
                if ready.send(Ok((device_id, Some(requests)))).is_err() {
                    return;
                }
                while let Ok(request) = inbox.recv() {
                    match request {
                        Request::PublicKey(reply) => {
                            let _ = reply.send(key.public_key_der());
                        }
                        Request::Sign(message, reply) => {
                            let _ = reply.send(key.sign(&message));
                        }
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        let (device_id, requests) = resolved
            .recv()
            .map_err(|_| "the key thread stopped".to_owned())??;
        Ok(Self {
            device_id,
            key: requests.map(|requests| KeyThread {
                requests: Mutex::new(requests),
            }),
        })
    }
}

impl DeviceIdentity for WinIdentity {
    fn device_id(&self) -> String {
        self.device_id.clone()
    }

    fn key(&self) -> Option<&dyn DeviceKey> {
        self.key.as_ref().map(|key| key as &dyn DeviceKey)
    }
}
