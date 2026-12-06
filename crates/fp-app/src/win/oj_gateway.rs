use crate::config::AppConfig;
use crate::oj_gateway::{OjGateway, OjIdentity, OjReply, OjRequest};
use crate::ports::{Clock, NetFailure};
use fp_core::crypto::signing;
use fp_core::native_profile::{
    EnrollmentRequest, NativeProfile, PREPARE_RENEW_BEFORE, SESSION_RENEW_BEFORE,
};
use fp_windows::native_identity::{NativeEnrollment, NativeIdentity};
use fp_windows::native_transport::{BrowserCredentials, NativeTransport};
use fp_windows::transport::{Cancellation, TransportError};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

pub struct NativeSession {
    pub cookies: Zeroizing<String>,
    pub csrf: Zeroizing<String>,
}

pub trait NativeBrowserSession: Send + Sync {
    fn cancel(&self);
    fn snapshot(&self, target: &str, timeout: Duration) -> Result<NativeSession, NetFailure>;
}

struct Renewal {
    preparing: bool,
    failures: usize,
    next: Instant,
}

impl Renewal {
    fn new() -> Self {
        Self {
            preparing: true,
            failures: 0,
            next: Instant::now(),
        }
    }

    fn due(&self, expiry: Option<i64>, now: i64, tick: Instant) -> bool {
        let before = if self.preparing {
            PREPARE_RENEW_BEFORE
        } else {
            SESSION_RENEW_BEFORE
        };
        tick >= self.next && expiry.is_none_or(|expiry| expiry.saturating_sub(now) < before)
    }

    fn completed(&mut self, success: bool, now: Instant) {
        if success {
            self.preparing = false;
            self.failures = 0;
            self.next = now;
        } else {
            let pauses = [30, 60, 120, 300, 600, 900];
            self.next = now + Duration::from_secs(pauses[self.failures.min(pauses.len() - 1)]);
            self.failures = self.failures.saturating_add(1);
        }
    }
}

struct Preparation {
    active: bool,
    in_flight: bool,
    requested: bool,
    completed: u64,
    error: NetFailure,
}

pub struct WinOjGateway {
    config: Arc<AppConfig>,
    clock: Arc<dyn Clock>,
    browser: Arc<dyn NativeBrowserSession>,
    profile: Arc<NativeProfile>,
    transport: NativeTransport,
    identity: Mutex<Option<NativeIdentity>>,
    preparation: Mutex<Preparation>,
    prepared: Condvar,
    cancel: Cancellation,
}

impl WinOjGateway {
    pub fn new(
        config: Arc<AppConfig>,
        clock: Arc<dyn Clock>,
        browser: Arc<dyn NativeBrowserSession>,
    ) -> Result<Arc<Self>, String> {
        if config.is_dev() || config.native_trust().is_none() {
            return Err("This build has no native browser enrollment authority".into());
        }
        let profile = Arc::new(NativeProfile::bundled().map_err(|e| e.to_string())?);
        let identity = NativeIdentity::load(&profile).map_err(|e| e.to_string())?;
        let gateway = Arc::new(Self {
            config,
            clock,
            browser,
            transport: NativeTransport::new(profile.clone()),
            profile,
            identity: Mutex::new(identity),
            preparation: Mutex::new(Preparation {
                active: false,
                in_flight: false,
                requested: false,
                completed: 0,
                error: NetFailure::Refused,
            }),
            prepared: Condvar::new(),
            cancel: Cancellation::default(),
        });
        let weak = Arc::downgrade(&gateway);
        std::thread::Builder::new()
            .name("fairplay-native-identity".into())
            .spawn(move || {
                let mut renewal = Renewal::new();
                loop {
                    let Some(gateway) = weak.upgrade() else {
                        break;
                    };
                    if gateway.cancel.is_cancelled() {
                        break;
                    }
                    let expiry = gateway.identity.lock().ok().and_then(|identity| {
                        identity.as_ref().map(NativeIdentity::expires_utc_seconds)
                    });
                    let now = gateway.clock.server_ms().div_euclid(1_000);
                    let mut prepare = match gateway.preparation.lock() {
                        Ok(value) => value,
                        Err(_) => break,
                    };
                    let requested = prepare.requested;
                    let due =
                        (prepare.active && renewal.due(expiry, now, Instant::now())) || requested;
                    if due {
                        prepare.requested = false;
                        prepare.in_flight = true;
                        drop(prepare);
                        let result = gateway.enroll();
                        let outcome = match result {
                            Ok(identity) if !gateway.cancel.is_cancelled() => {
                                match gateway.identity.lock() {
                                    Ok(mut current) => {
                                        *current = Some(identity);
                                        Ok(())
                                    }
                                    Err(_) => Err(NetFailure::Refused),
                                }
                            }
                            Ok(_) => Err(NetFailure::Cancelled),
                            Err(error) => Err(error),
                        };
                        if let Ok(mut prepare) = gateway.preparation.lock() {
                            prepare.in_flight = false;
                            prepare.completed = prepare.completed.saturating_add(1);
                            prepare.error = outcome.err().unwrap_or(NetFailure::Refused);
                            gateway.prepared.notify_all();
                        }
                        renewal.completed(outcome.is_ok(), Instant::now());
                    } else {
                        drop(prepare);
                        if renewal.preparing && expiry.is_some() {
                            renewal.preparing = false;
                        }
                    }
                    drop(gateway);
                    std::thread::sleep(Duration::from_millis(250));
                }
            })
            .map_err(|_| "The native identity worker could not start".to_owned())?;
        Ok(gateway)
    }

    pub fn profile(&self) -> &NativeProfile {
        &self.profile
    }

    pub fn certificate(&self) -> Option<NativeIdentity> {
        if self.cancel.is_cancelled() {
            return None;
        }
        self.identity
            .lock()
            .ok()?
            .as_ref()
            .filter(|identity| {
                identity.expires_utc_seconds() > self.clock.server_ms().div_euclid(1_000)
            })
            .cloned()
    }

    pub fn cancel(&self) {
        self.cancel.cancel();
        self.browser.cancel();
        self.prepared.notify_all();
    }

    fn prepare_identity(&self) -> Result<OjIdentity, NetFailure> {
        self.preparation
            .lock()
            .map_err(|_| NetFailure::Refused)?
            .active = true;
        if let Some(identity) = self.certificate()
            && identity
                .expires_utc_seconds()
                .saturating_sub(self.clock.server_ms().div_euclid(1_000))
                >= PREPARE_RENEW_BEFORE
        {
            return self.identity().ok_or(NetFailure::Tls);
        }
        let mut preparation = self.preparation.lock().map_err(|_| NetFailure::Refused)?;
        let completed = preparation.completed;
        if !preparation.in_flight {
            preparation.requested = true;
        }
        let deadline = Instant::now() + Duration::from_secs(45);
        loop {
            if self.cancel.is_cancelled() {
                return Err(NetFailure::Cancelled);
            }
            if preparation.completed != completed {
                let error = preparation.error;
                drop(preparation);
                return self.identity().ok_or(error);
            }
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                drop(preparation);
                return self.identity().ok_or(NetFailure::Timeout);
            };
            preparation = self
                .prepared
                .wait_timeout(preparation, left.min(Duration::from_millis(50)))
                .map_err(|_| NetFailure::Refused)?
                .0;
        }
    }

    fn enroll(&self) -> Result<NativeIdentity, NetFailure> {
        if self.cancel.is_cancelled() {
            return Err(NetFailure::Cancelled);
        }
        let key = NativeEnrollment::open().map_err(|_| NetFailure::Refused)?;
        let enrollment = EnrollmentRequest::new(key.csr_der()).map_err(|_| NetFailure::Refused)?;
        let challenge_body = Zeroizing::new(
            serde_json::to_vec(&enrollment.challenge_body()).map_err(|_| NetFailure::Refused)?,
        );
        let challenge = self
            .transport
            .enrollment("challenge", &challenge_body, &self.cancel)
            .map_err(failure)?
            .into_response();
        if !challenge.ok() {
            return Err(NetFailure::Refused);
        }
        let nonce =
            EnrollmentRequest::parse_challenge(&challenge.body).map_err(|_| NetFailure::Refused)?;
        let message = enrollment
            .signing_message(&nonce)
            .map_err(|_| NetFailure::Refused)?;
        let signature = Zeroizing::new(signing::sign(self.config.app_key(), &message));
        let certificate_body = Zeroizing::new(
            serde_json::to_vec(
                &enrollment
                    .certificate_body(&nonce, &signature)
                    .map_err(|_| NetFailure::Refused)?,
            )
            .map_err(|_| NetFailure::Refused)?,
        );
        let issued = self
            .transport
            .enrollment("certificate", &certificate_body, &self.cancel)
            .map_err(failure)?
            .into_response();
        if !issued.ok() || self.cancel.is_cancelled() {
            return Err(NetFailure::Refused);
        }
        let certificate =
            EnrollmentRequest::parse_certificate(&issued.body).map_err(|_| NetFailure::Refused)?;
        key.install(&self.profile, &certificate)
            .map_err(|_| NetFailure::Tls)
    }
}

impl Drop for WinOjGateway {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.browser.cancel();
        self.prepared.notify_all();
    }
}

impl OjGateway for WinOjGateway {
    fn prepare(&self) -> Result<OjIdentity, NetFailure> {
        let identity = self.prepare_identity()?;
        let certificate = self.certificate().ok_or(NetFailure::Tls)?;
        for (attempt, delay) in [1, 3, 6, 0].into_iter().enumerate() {
            let response = self
                .transport
                .probe(&certificate, &self.cancel)
                .map_err(failure);
            let error = match response {
                Ok(response)
                    if fp_modes::native_request::oj_reachable(
                        Some(response.response().status),
                        false,
                    ) =>
                {
                    return Ok(identity);
                }
                Ok(_) => NetFailure::Refused,
                Err(error) => error,
            };
            if error == NetFailure::Cancelled || attempt == 3 {
                return Err(error);
            }
            let until = Instant::now() + Duration::from_secs(delay);
            while Instant::now() < until {
                if self.cancel.is_cancelled() {
                    return Err(NetFailure::Cancelled);
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        }
        Err(NetFailure::Refused)
    }
    fn cancel(&self) {
        WinOjGateway::cancel(self);
    }

    fn prepare_abort(&self, session: &str) -> Result<(), NetFailure> {
        let path = format!("api/fairplay/native/session/{session}/abort");
        let url = self.transport.gateway_url(&path, true).map_err(failure)?;
        let certificate = self.certificate().ok_or(NetFailure::Tls)?;
        let browser = self
            .browser
            .snapshot(url.as_str(), Duration::from_secs(2))?;
        if self.cancel.is_cancelled() {
            return Err(NetFailure::Cancelled);
        }
        let mut nonce = [0u8; 16];
        rand_core::RngCore::try_fill_bytes(&mut rand_core::OsRng, &mut nonce)
            .map_err(|_| NetFailure::Refused)?;
        nonce[6] = (nonce[6] & 0x0f) | 0x40;
        nonce[8] = (nonce[8] & 0x3f) | 0x80;
        let nonce = hex::encode(nonce);
        let body = format!(
            "nonce={}-{}-{}-{}-{}",
            &nonce[..8],
            &nonce[8..12],
            &nonce[12..16],
            &nonce[16..20],
            &nonce[20..]
        );
        let transport = NativeTransport::new(self.profile.clone());
        std::thread::Builder::new()
            .name("fairplay-native-abort".into())
            .spawn(move || {
                let _ = transport.abort(
                    &path,
                    &body,
                    BrowserCredentials {
                        cookies: browser.cookies,
                        csrf: browser.csrf,
                    },
                    &certificate,
                );
            })
            .map_err(|_| NetFailure::Refused)?;
        Ok(())
    }

    fn identity(&self) -> Option<OjIdentity> {
        self.certificate().map(|identity| OjIdentity {
            policy_key: *self.profile.policy_key(),
            fingerprint: identity.fingerprint().to_owned(),
        })
    }

    fn send(&self, request: OjRequest) -> Result<OjReply, NetFailure> {
        if self.cancel.is_cancelled() {
            return Err(NetFailure::Cancelled);
        }
        let url = self
            .transport
            .gateway_url(&request.path, request.post)
            .map_err(failure)?;
        let certificate = self.certificate().ok_or(NetFailure::Tls)?;
        let session = self
            .browser
            .snapshot(url.as_str(), Duration::from_secs(8))?;
        if self.cancel.is_cancelled() {
            return Err(NetFailure::Cancelled);
        }
        let response = self
            .transport
            .gateway(
                &request.path,
                request.post,
                request.body.as_deref(),
                BrowserCredentials {
                    cookies: session.cookies,
                    csrf: session.csrf,
                },
                &certificate,
                &self.cancel,
            )
            .map_err(failure)?
            .into_response();
        if let Some(date) = response.date {
            self.clock
                .observe_server(date, response.received_local_time, response.received_tick);
        }
        Ok(OjReply {
            status: response.status,
            body: String::from_utf8(response.body.to_vec()).map_err(|_| NetFailure::Refused)?,
            retry_after: response.retry_after,
        })
    }
}

fn failure(error: TransportError) -> NetFailure {
    match error {
        TransportError::Cancelled => NetFailure::Cancelled,
        TransportError::Timeout => NetFailure::Timeout,
        TransportError::Tls => NetFailure::Tls,
        TransportError::InvalidRequest | TransportError::Response => NetFailure::Refused,
        _ => NetFailure::Unreachable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renewal_keeps_startup_and_session_thresholds_and_bounded_failure_backoff() {
        let start = Instant::now();
        let mut renewal = Renewal::new();
        renewal.next = start;
        assert!(!renewal.due(Some(100 + PREPARE_RENEW_BEFORE), 100, start));
        assert!(renewal.due(Some(100 + PREPARE_RENEW_BEFORE - 1), 100, start));
        renewal.completed(true, start);
        assert!(!renewal.due(Some(100 + SESSION_RENEW_BEFORE), 100, start));
        assert!(renewal.due(Some(100 + SESSION_RENEW_BEFORE - 1), 100, start));
        for seconds in [30, 60, 120, 300, 600, 900, 900] {
            renewal.completed(false, start);
            assert!(!renewal.due(None, 100, start + Duration::from_secs(seconds - 1)));
            assert!(renewal.due(None, 100, start + Duration::from_secs(seconds)));
        }
        renewal.completed(true, start);
        assert_eq!(renewal.failures, 0);
        assert!(renewal.due(None, 100, start));
    }
}
