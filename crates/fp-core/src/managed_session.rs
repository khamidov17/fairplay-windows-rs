use crate::{
    config::{DevelopmentConfig, ReleaseConfig},
    crypto::{
        device::{self, DeviceKey},
        signing,
    },
    http::{ApiRequest, Method},
};
use rand_core::{OsRng, RngCore};
use serde_json::{Value, json};
use zeroize::{Zeroize, Zeroizing};

const REQUEST_TIMEOUT_MS: u64 = 20_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionError {
    Invalid,
    Busy,
    NotDue,
    NoSession,
    Clock,
    Randomness,
    Stale,
}

struct Exam {
    attempt: String,
    session: String,
    token: Zeroizing<String>,
}

impl Drop for Exam {
    fn drop(&mut self) {
        self.session.zeroize();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestKind {
    Beat,
    OfflineKey,
    HandIn,
    ExitCode,
}

impl RequestKind {
    fn index(self) -> usize {
        self as usize
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestId {
    owner: [u8; 16],
    serial: u64,
    binding: u64,
    lock: u64,
    kind: RequestKind,
}

struct Pending {
    id: RequestId,
    nonce: String,
    timestamp: i64,
    started: u64,
    expires: u64,
}

pub struct ManagedRequest {
    pub id: RequestId,
    pub request: ApiRequest,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BeatObservation {
    pub status: Option<String>,
    pub approval: Option<String>,
    pub should_check_hand_in: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseReason {
    Submitted,
    Gone,
    Moved,
    Invigilator,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ReleasePermit {
    owner: [u8; 16],
    binding: u64,
    lock: u64,
    reason: ReleaseReason,
}

impl ReleasePermit {
    pub fn reason(&self) -> ReleaseReason {
        self.reason
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum HandInResult {
    Confirmed(ReleasePermit),
    NotYet,
    Unreachable,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ExitResult {
    Accepted(ReleasePermit),
    Wrong,
    TooMany(Option<u32>),
    Unreachable,
    ServerError,
}

pub struct ManagedSession {
    owner: [u8; 16],
    device: String,
    version: String,
    app_key: Zeroizing<Vec<u8>>,
    signed_verdicts: bool,
    exam: Option<Exam>,
    locked: bool,
    locked_attempt: Option<String>,
    binding: u64,
    lock_generation: u64,
    serial: u64,
    last_timestamp: i64,
    requests: [Option<Pending>; 4],
    beat_due: u64,
    offline_due: u64,
    offline_tries: u8,
    offline_refused: bool,
    offline_key: Option<Zeroizing<[u8; 32]>>,
}

impl ManagedSession {
    pub fn from_release(
        config: &ReleaseConfig,
        device: &str,
        version: &str,
    ) -> Result<Self, SessionError> {
        Self::new(
            config.app_key(),
            config.require_signed_verdicts(),
            device,
            version,
        )
    }

    pub fn from_development(
        config: &DevelopmentConfig,
        device: &str,
        version: &str,
    ) -> Result<Self, SessionError> {
        Self::new(config.app_key(), false, device, version)
    }

    fn new(
        key: &[u8],
        signed_verdicts: bool,
        device: &str,
        version: &str,
    ) -> Result<Self, SessionError> {
        if !signing::is_safe_token(device, 8, 64)
            || version.is_empty()
            || version.len() > 64
            || !version.bytes().all(|v| v.is_ascii_graphic())
        {
            return Err(SessionError::Invalid);
        }
        let mut owner = [0; 16];
        OsRng
            .try_fill_bytes(&mut owner)
            .map_err(|_| SessionError::Randomness)?;
        Ok(Self {
            owner,
            device: device.into(),
            version: version.into(),
            app_key: Zeroizing::new(key.to_vec()),
            signed_verdicts,
            exam: None,
            locked: false,
            locked_attempt: None,
            binding: 0,
            lock_generation: 0,
            serial: 0,
            last_timestamp: 0,
            requests: std::array::from_fn(|_| None),
            beat_due: 0,
            offline_due: 0,
            offline_tries: 0,
            offline_refused: false,
            offline_key: None,
        })
    }

    pub fn set_exam(
        &mut self,
        attempt: &str,
        token: &str,
        session: &str,
        now: u64,
    ) -> Result<(), SessionError> {
        if !signing::is_safe_token(attempt, 3, 32)
            || !signing::is_safe_token(session, 8, 64)
            || token.is_empty()
            || token.len() >= 4_000
            || !token.bytes().all(|c| (0x20..=0x7e).contains(&c))
        {
            return Err(SessionError::Invalid);
        }
        if self.locked
            && self
                .locked_attempt
                .as_deref()
                .is_some_and(|old| old != attempt)
        {
            return Err(SessionError::Invalid);
        }
        let moved = self
            .exam
            .as_ref()
            .is_none_or(|old| old.attempt != attempt || old.session != session);
        let changed = moved
            || self
                .exam
                .as_ref()
                .is_some_and(|old| old.token.as_str() != token);
        if moved {
            self.binding = self.binding.checked_add(1).ok_or(SessionError::Clock)?;
            self.requests = std::array::from_fn(|_| None);
            self.offline_key = None;
            self.offline_due = now;
            self.offline_tries = 0;
            self.offline_refused = false;
        }
        if changed {
            self.beat_due = now;
        }
        if self.locked && self.locked_attempt.is_none() {
            self.locked_attempt = Some(attempt.into());
        }
        self.exam = Some(Exam {
            attempt: attempt.into(),
            session: session.into(),
            token: Zeroizing::new(token.into()),
        });
        Ok(())
    }

    pub fn begin_lock(&mut self) -> Result<(), SessionError> {
        if self.locked {
            return Ok(());
        }
        self.lock_generation = self
            .lock_generation
            .checked_add(1)
            .ok_or(SessionError::Clock)?;
        self.requests[RequestKind::HandIn.index()] = None;
        self.requests[RequestKind::ExitCode.index()] = None;
        self.locked = true;
        self.beat_due = 0;
        self.locked_attempt = self.exam.as_ref().map(|exam| exam.attempt.clone());
        Ok(())
    }

    pub fn accepts_relock(&self, attempt: Option<&str>) -> bool {
        !self.locked
            || attempt.is_none()
            || self.locked_attempt.is_none()
            || attempt == self.locked_attempt.as_deref()
    }

    pub fn end_lock(&mut self) {
        self.locked = false;
        self.beat_due = 0;
        self.locked_attempt = None;
        self.requests = std::array::from_fn(|_| None);
    }

    pub fn clear_exam(&mut self) {
        self.end_lock();
        self.exam = None;
        self.offline_key = None;
        self.offline_refused = false;
        self.offline_tries = 0;
    }

    pub fn locked_attempt(&self) -> Option<&str> {
        self.locked_attempt.as_deref()
    }
    pub fn offline_key(&self) -> Option<&[u8; 32]> {
        self.offline_key.as_deref()
    }

    pub fn accepts_release(&self, permit: &ReleasePermit) -> bool {
        self.locked
            && self.exam.is_some()
            && permit.owner == self.owner
            && permit.binding == self.binding
            && permit.lock == self.lock_generation
    }

    pub fn attestation(
        &self,
        nonce: &str,
        build: &str,
        key: Option<&dyn DeviceKey>,
    ) -> Result<Value, SessionError> {
        if !signing::is_safe_token(nonce, 8, 128) || !signing::is_safe_token(build, 1, 32) {
            return Err(SessionError::Invalid);
        }
        let message = signing::start_message(nonce, &self.device);
        let mut result = json!({"type":"attestation", "nonce":nonce, "device_id":self.device,
            "signature":signing::sign(&self.app_key, &message), "version":self.version, "build":build, "platform":"windows"});
        if let Some(proof) = key.and_then(|key| device::prove(key, &message).ok()) {
            result["device_pub"] = proof.device_pub.into();
            result["device_sig"] = proof.device_sig.into();
        }
        Ok(result)
    }

    pub fn begin_beat(
        &mut self,
        now: u64,
        server_ms: i64,
        real_locked: bool,
        checks: &str,
    ) -> Result<ManagedRequest, SessionError> {
        if now < self.beat_due {
            return Err(SessionError::NotDue);
        }
        self.begin_beat_now(now, server_ms, real_locked, checks)
    }

    pub fn begin_beat_now(
        &mut self,
        now: u64,
        server_ms: i64,
        real_locked: bool,
        checks: &str,
    ) -> Result<ManagedRequest, SessionError> {
        let checks: String = checks
            .chars()
            .scan(0usize, |len, c| {
                *len += c.len_utf16();
                (*len <= 200).then_some(c)
            })
            .collect();
        let request = self.begin(RequestKind::Beat, now, server_ms, String::new(), |exam, device, key, timestamp, _| {
            let message = Zeroizing::new(signing::beat_message(&exam.attempt, &exam.session, device, timestamp, real_locked, &checks));
            let signature = signing::sign(key, &message);
            (Method::Post, format!("api/student/attempts/{}/app-beat", exam.attempt), json!({"session":exam.session, "device_id":device, "ts":timestamp, "locked":real_locked, "checks":checks, "signature":signature}))
        })?;
        self.beat_due = now.saturating_add(5_000);
        Ok(request)
    }

    pub fn complete_beat(
        &mut self,
        id: RequestId,
        now: u64,
        status: Option<u16>,
        body: &Value,
    ) -> Result<BeatObservation, SessionError> {
        self.take(id, RequestKind::Beat, now)?;
        let status_text = if matches!(status, Some(404 | 409)) {
            Some("session_gone".into())
        } else if success(status) {
            bounded_string(body, "status", 64).map(str::to_owned)
        } else {
            None
        };
        let approval = if success(status) {
            bounded_string(body, "approval", 64)
                .map(str::to_owned)
                .or_else(|| {
                    (body.get("needs_approval").and_then(Value::as_bool) == Some(true))
                        .then(|| "pending".into())
                })
        } else {
            None
        };
        let should_check_hand_in =
            matches!(status_text.as_deref(), Some("submitted" | "session_gone"));
        Ok(BeatObservation {
            status: status_text,
            approval,
            should_check_hand_in,
        })
    }

    pub fn begin_offline_key(
        &mut self,
        now: u64,
        server_ms: i64,
    ) -> Result<ManagedRequest, SessionError> {
        if self.offline_key.is_some()
            || self.offline_refused
            || self.offline_tries >= 30
            || now < self.offline_due
        {
            return Err(SessionError::NotDue);
        }
        let request = self.begin(RequestKind::OfflineKey, now, server_ms, String::new(), |exam, device, key, timestamp, _| {
            let message = Zeroizing::new(signing::offline_key_message(&exam.attempt, &exam.session, device, timestamp));
            let signature = signing::sign(key, &message);
            (Method::Post, format!("api/student/attempts/{}/offline-key", exam.attempt), json!({"session":exam.session, "device_id":device, "ts":timestamp, "signature":signature}))
        })?;
        self.offline_tries += 1;
        Ok(request)
    }

    pub fn complete_offline_key(
        &mut self,
        id: RequestId,
        now: u64,
        status: Option<u16>,
        body: &Value,
    ) -> Result<bool, SessionError> {
        let pending = self.take(id, RequestKind::OfflineKey, now)?;
        let exam = self.exam.as_ref().ok_or(SessionError::NoSession)?;
        let mut accepted = false;
        if success(status)
            && let Some(raw) = bounded_string(body, "key", 64).filter(|raw| raw.len() == 64)
        {
            let mut bytes = Zeroizing::new([0; 32]);
            let message = Zeroizing::new(signing::offline_key_response_message(
                &exam.attempt,
                &exam.session,
                raw,
                pending.timestamp,
            ));
            if hex::decode_to_slice(raw, bytes.as_mut()).is_ok() && self.proof(body, &message) {
                self.offline_key = Some(bytes);
                accepted = true;
            }
        }
        self.offline_refused = matches!(status, Some(403 | 404 | 409));
        self.offline_due = now.saturating_add(10_000);
        Ok(accepted)
    }

    pub fn begin_hand_in(&mut self, now: u64) -> Result<ManagedRequest, SessionError> {
        self.begin(
            RequestKind::HandIn,
            now,
            0,
            nonce()?,
            |exam, device, _, _, nonce| {
                (
                    Method::Get,
                    format!(
                        "api/student/attempts/{}/handin?nonce={nonce}&device={device}",
                        exam.attempt
                    ),
                    Value::Null,
                )
            },
        )
    }

    pub fn complete_hand_in(
        &mut self,
        id: RequestId,
        now: u64,
        status: Option<u16>,
        body: &Value,
    ) -> Result<HandInResult, SessionError> {
        let pending = self.take(id, RequestKind::HandIn, now)?;
        if status.is_none() {
            return Ok(HandInResult::Unreachable);
        }
        if !success(status) {
            return Ok(HandInResult::NotYet);
        }
        let Some(state) = bounded_string(body, "status", 32) else {
            return Ok(HandInResult::NotYet);
        };
        let exam = self.exam.as_ref().ok_or(SessionError::NoSession)?;
        let message = Zeroizing::new(signing::hand_in_message(
            &exam.attempt,
            &exam.session,
            state,
            &pending.nonce,
        ));
        let genuine = body
            .get("proofs")
            .and_then(Value::as_array)
            .filter(|items| items.len() <= 32)
            .is_some_and(|proofs| {
                proofs.iter().any(|proof| {
                    proof
                        .as_str()
                        .is_some_and(|proof| signing::verify_hmac(&self.app_key, &message, proof))
                })
            });
        let reason = match state {
            "submitted" => ReleaseReason::Submitted,
            "gone" => ReleaseReason::Gone,
            "moved" => ReleaseReason::Moved,
            _ => return Ok(HandInResult::NotYet),
        };
        Ok(if genuine && self.locked {
            HandInResult::Confirmed(self.permit(reason))
        } else {
            HandInResult::NotYet
        })
    }

    pub fn begin_exit_code(
        &mut self,
        now: u64,
        code: &str,
    ) -> Result<ManagedRequest, SessionError> {
        if code.len() > 128 || code.chars().any(char::is_control) {
            return Err(SessionError::Invalid);
        }
        let code = Zeroizing::new(code.chars().take(16).collect::<String>());
        self.begin(
            RequestKind::ExitCode,
            now,
            0,
            nonce()?,
            |exam, _, _, _, nonce| {
                (
                    Method::Post,
                    format!("api/student/attempts/{}/exit-code", exam.attempt),
                    json!({"code":code.as_str(), "nonce":nonce}),
                )
            },
        )
    }

    pub fn complete_exit_code(
        &mut self,
        id: RequestId,
        now: u64,
        status: Option<u16>,
        body: &Value,
        retry_after: Option<u32>,
    ) -> Result<ExitResult, SessionError> {
        let pending = self.take(id, RequestKind::ExitCode, now)?;
        Ok(match status {
            Some(200) => {
                let exam = self.exam.as_ref().ok_or(SessionError::NoSession)?;
                let message = Zeroizing::new(signing::exit_verdict_message(
                    &exam.attempt,
                    &exam.session,
                    true,
                    &pending.nonce,
                ));
                if self.locked
                    && body.get("ok").and_then(Value::as_bool) == Some(true)
                    && self.proof(body, &message)
                {
                    ExitResult::Accepted(self.permit(ReleaseReason::Invigilator))
                } else {
                    ExitResult::Wrong
                }
            }
            Some(403) => ExitResult::Wrong,
            Some(429) => ExitResult::TooMany(retry_after.map(|seconds| seconds.min(3_600))),
            None => ExitResult::Unreachable,
            _ => ExitResult::ServerError,
        })
    }

    fn permit(&self, reason: ReleaseReason) -> ReleasePermit {
        ReleasePermit {
            owner: self.owner,
            binding: self.binding,
            lock: self.lock_generation,
            reason,
        }
    }

    fn proof(&self, body: &Value, message: &str) -> bool {
        !self.signed_verdicts
            || bounded_string(body, "proof", 64)
                .is_some_and(|proof| signing::verify_hmac(&self.app_key, message, proof))
    }

    fn begin(
        &mut self,
        kind: RequestKind,
        now: u64,
        server_ms: i64,
        nonce: String,
        build: impl FnOnce(&Exam, &str, &[u8], i64, &str) -> (Method, String, Value),
    ) -> Result<ManagedRequest, SessionError> {
        if self.requests[kind.index()].is_some() {
            return Err(SessionError::Busy);
        }
        let exam = self.exam.as_ref().ok_or(SessionError::NoSession)?;
        let expires = now
            .checked_add(REQUEST_TIMEOUT_MS)
            .ok_or(SessionError::Clock)?;
        let serial = self.serial.checked_add(1).ok_or(SessionError::Clock)?;
        let timestamp = if matches!(kind, RequestKind::Beat | RequestKind::OfflineKey) {
            if server_ms < 0 {
                return Err(SessionError::Clock);
            }
            self.last_timestamp
                .checked_add(1)
                .ok_or(SessionError::Clock)?
                .max(server_ms)
        } else {
            0
        };
        let (method, endpoint, mut body) =
            build(exam, &self.device, &self.app_key, timestamp, &nonce);
        let mut request = ApiRequest::new(method, endpoint, &self.version);
        request.bearer = exam.token.clone();
        request.session.push_str(&exam.session);
        if !body.is_null() {
            let encoded = serde_json::to_vec(&body);
            wipe_json(&mut body);
            request.body = Zeroizing::new(encoded.map_err(|_| SessionError::Invalid)?);
        }
        let id = RequestId {
            owner: self.owner,
            serial,
            binding: self.binding,
            lock: self.lock_generation,
            kind,
        };
        self.serial = serial;
        if timestamp != 0 {
            self.last_timestamp = timestamp;
        }
        self.requests[kind.index()] = Some(Pending {
            id,
            nonce,
            timestamp,
            started: now,
            expires,
        });
        Ok(ManagedRequest { id, request })
    }

    fn take(
        &mut self,
        id: RequestId,
        kind: RequestKind,
        now: u64,
    ) -> Result<Pending, SessionError> {
        if id.kind != kind
            || id.owner != self.owner
            || id.binding != self.binding
            || (matches!(kind, RequestKind::HandIn | RequestKind::ExitCode)
                && id.lock != self.lock_generation)
            || self.requests[kind.index()]
                .as_ref()
                .is_none_or(|pending| pending.id != id)
        {
            return Err(SessionError::Stale);
        }
        let pending = self.requests[kind.index()]
            .take()
            .ok_or(SessionError::Stale)?;
        if now < pending.started || now >= pending.expires {
            if kind == RequestKind::OfflineKey {
                self.offline_due = now.saturating_add(10_000);
            }
            return Err(SessionError::Stale);
        }
        Ok(pending)
    }

    pub fn expire(&mut self, now: u64) {
        for (index, slot) in self.requests.iter_mut().enumerate() {
            if slot.as_ref().is_some_and(|pending| now >= pending.expires) {
                *slot = None;
                if index == RequestKind::OfflineKey.index() {
                    self.offline_due = now.saturating_add(10_000);
                }
            }
        }
    }
}

fn nonce() -> Result<String, SessionError> {
    let mut bytes = [0; 16];
    OsRng
        .try_fill_bytes(&mut bytes)
        .map_err(|_| SessionError::Randomness)?;
    Ok(hex::encode(bytes))
}

fn bounded_string<'a>(body: &'a Value, key: &str, limit: usize) -> Option<&'a str> {
    body.get(key)?
        .as_str()
        .filter(|text| text.len() <= limit && !text.chars().any(char::is_control))
}

fn success(status: Option<u16>) -> bool {
    status.is_some_and(|code| (200..300).contains(&code))
}

fn wipe_json(value: &mut Value) {
    match value {
        Value::String(text) => text.zeroize(),
        Value::Array(items) => items.iter_mut().for_each(wipe_json),
        Value::Object(fields) => fields.values_mut().for_each(wipe_json),
        _ => {}
    }
}
