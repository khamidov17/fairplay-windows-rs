use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signature, VerifyingKey};
use rand_core::{OsRng, RngCore};
use serde::Deserialize;

use crate::{
    crypto::{
        is_safe_token,
        native_exit::{self, SignedVerifierReply},
    },
    native_lock::{Binding, NativeLockState},
};

pub const CLOCK_SKEW_SECONDS: i64 = 120;
pub const TERMINAL_CLOCK_SKEW_SECONDS: i64 = 365 * 86_400;
pub const MAX_ENVELOPE_BYTES: usize = 24_000;
pub const MAX_PAYLOAD_BYTES: usize = 16_384;

fn valid_time(seconds: i64) -> bool {
    (-62_135_596_800..=253_402_300_799).contains(&seconds)
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ContextState {
    Active,
    Finishing,
    Completed,
    Released,
    Rejected,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Context {
    v: u32,
    nonce: String,
    expires: i64,
    session: String,
    device: String,
    user: String,
    contest: String,
    participation: String,
    state: ContextState,
    lease_until: i64,
    sites: Option<Vec<String>>,
    resources: Option<Vec<String>>,
    assets: Option<Vec<String>>,
    hold: Option<bool>,
    lock: Option<String>,
    deadline: Option<i64>,
}

impl Context {
    pub fn binding(&self) -> Binding {
        Binding {
            session: self.session.clone(),
            device: self.device.clone(),
            user: self.user.clone(),
            contest: self.contest.clone(),
        }
    }

    pub fn state(&self) -> ContextState {
        self.state
    }

    pub fn expires(&self) -> i64 {
        self.expires
    }

    pub fn lease_until(&self) -> i64 {
        self.lease_until
    }

    pub fn lock_id(&self) -> Option<&str> {
        self.lock.as_deref()
    }

    pub fn deadline(&self) -> Option<i64> {
        self.deadline
    }

    pub fn on_hold(&self) -> bool {
        self.hold == Some(true)
    }

    pub fn sites(&self) -> &[String] {
        self.sites.as_deref().unwrap_or_default()
    }

    pub fn resources(&self) -> &[String] {
        self.resources.as_deref().unwrap_or_default()
    }

    pub fn assets(&self) -> &[String] {
        self.assets.as_deref().unwrap_or_default()
    }

    fn live_time(&self, now: i64, skew: i64) -> bool {
        i128::from(self.expires) > i128::from(now) - i128::from(skew)
            && i128::from(self.expires) <= i128::from(now) + 60 + i128::from(skew)
    }
}

#[derive(Clone, Debug)]
pub struct LiveContext {
    context: Context,
    request: Request,
}

impl LiveContext {
    pub fn context(&self) -> &Context {
        &self.context
    }
}

#[derive(Clone, Debug)]
pub struct StoredContext(Context);

impl StoredContext {
    pub fn context(&self) -> &Context {
        &self.0
    }
}

#[derive(Deserialize)]
struct Envelope {
    payload: String,
    signature: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextError {
    InvalidInput,
    InvalidEnvelope,
    InvalidSignature,
    InvalidFields,
    WrongNonce,
    WrongDevice,
    ClockWindow,
}

fn valid_uuid(s: &str) -> bool {
    let s = s.trim();
    let s = s
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .or_else(|| s.strip_prefix('(').and_then(|s| s.strip_suffix(')')))
        .unwrap_or(s);
    if s.len() == 32 {
        return s.bytes().all(|b| b.is_ascii_hexdigit());
    }
    if s.len() == 36 {
        return s.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        });
    }
    let compact: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    let parts: Vec<_> = compact.split(',').collect();
    if parts.len() != 11 {
        return false;
    }
    parts.iter().enumerate().all(|(i, part)| {
        let part = if i == 3 {
            part.strip_prefix('{').unwrap_or("")
        } else if i == 10 {
            part.strip_suffix('}').unwrap_or("")
        } else {
            part
        };
        let Some(hex) = part.strip_prefix("0x").or_else(|| part.strip_prefix("0X")) else {
            return false;
        };
        let width = match i {
            0 => 8,
            1 | 2 => 4,
            _ => 2,
        };
        hex.len() == width && hex.bytes().all(|b| b.is_ascii_hexdigit())
    })
}

fn valid_list(list: Option<&[String]>, max: usize) -> bool {
    list.is_none_or(|list| {
        list.len() <= max && list.iter().all(|s| s.encode_utf16().count() <= 2048)
    })
}

fn decode_context(
    envelope: &str,
    public_key: &[u8; 32],
    device: &str,
) -> Result<Context, ContextError> {
    if envelope.len() > MAX_ENVELOPE_BYTES
        || device.len() != 64
        || !device
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(ContextError::InvalidInput);
    }
    let envelope: Envelope =
        serde_json::from_str(envelope).map_err(|_| ContextError::InvalidEnvelope)?;
    let payload = STANDARD
        .decode(envelope.payload)
        .map_err(|_| ContextError::InvalidEnvelope)?;
    let signature = STANDARD
        .decode(envelope.signature)
        .map_err(|_| ContextError::InvalidEnvelope)?;
    if payload.len() > MAX_PAYLOAD_BYTES || signature.len() != 64 {
        return Err(ContextError::InvalidEnvelope);
    }
    let key = VerifyingKey::from_bytes(public_key).map_err(|_| ContextError::InvalidSignature)?;
    let signature =
        Signature::from_slice(&signature).map_err(|_| ContextError::InvalidSignature)?;
    key.verify_strict(&payload, &signature)
        .map_err(|_| ContextError::InvalidSignature)?;
    let value: Context =
        serde_json::from_slice(&payload).map_err(|_| ContextError::InvalidFields)?;
    if value.device != device {
        return Err(ContextError::WrongDevice);
    }
    if value.v != 2
        || !valid_uuid(&value.session)
        || value.user.is_empty()
        || value.user.encode_utf16().count() > 128
        || value.contest.is_empty()
        || value.contest.encode_utf16().count() > 128
        || value.participation.encode_utf16().count() > 128
        || !valid_list(value.sites.as_deref(), 32)
        || !valid_list(value.resources.as_deref(), 64)
        || !valid_list(value.assets.as_deref(), 64)
        || value.lease_until < 0
        || value.lease_until > value.expires
        || value
            .lock
            .as_deref()
            .is_some_and(|s| !native_exit::is_lock_id(s))
        || value.deadline.is_some_and(|deadline| {
            deadline < 0 || i128::from(deadline) > i128::from(value.expires) + 3_153_600_000
        })
    {
        return Err(ContextError::InvalidFields);
    }
    Ok(value)
}

pub fn verify_live(
    envelope: &str,
    public_key: &[u8; 32],
    request: &Request,
    device: &str,
    binding: Option<&Binding>,
    now_seconds: i64,
) -> Result<LiveContext, ContextError> {
    if !valid_time(now_seconds) {
        return Err(ContextError::InvalidInput);
    }
    let context = decode_context(envelope, public_key, device)?;
    if context.nonce != request.nonce {
        return Err(ContextError::WrongNonce);
    }
    if !context.live_time(now_seconds, CLOCK_SKEW_SECONDS)
        && !(matches!(
            context.state,
            ContextState::Completed | ContextState::Released
        ) && binding.is_some_and(|binding| *binding == context.binding())
            && context.live_time(now_seconds, TERMINAL_CLOCK_SKEW_SECONDS))
    {
        return Err(ContextError::ClockWindow);
    }
    Ok(LiveContext {
        context,
        request: request.clone(),
    })
}

pub fn verify_stored(
    envelope: &str,
    public_key: &[u8; 32],
    device: &str,
    now_seconds: i64,
    max_age_seconds: i64,
) -> Result<StoredContext, ContextError> {
    if !valid_time(now_seconds)
        || !(0..=native_exit::VERIFIER_HARD_MAX_SECONDS).contains(&max_age_seconds)
    {
        return Err(ContextError::InvalidInput);
    }
    let context = decode_context(envelope, public_key, device)?;
    if i128::from(now_seconds) - i128::from(context.expires) > i128::from(max_age_seconds)
        || i128::from(context.expires)
            > i128::from(now_seconds) + 60 + i128::from(CLOCK_SKEW_SECONDS)
    {
        return Err(ContextError::ClockWindow);
    }
    Ok(StoredContext(context))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    nonce: String,
    owner: [u8; 16],
    generation: u64,
}

impl Request {
    pub fn nonce(&self) -> &str {
        &self.nonce
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionError {
    InvalidClaim,
    InvalidLock,
    StaleRequest,
    ContestMismatch,
    LockMismatch,
    BindingMismatch,
    Rejected,
    TerminalWithoutBinding,
    RandomnessUnavailable,
    GenerationExhausted,
    ClockWindow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionAction {
    RetainLock,
    ReleaseToFirstScreen,
}

#[derive(Debug)]
pub struct NativeSession {
    owner: [u8; 16],
    generation: u64,
    pending: Option<Request>,
    expected_lock: Option<String>,
    contest: Option<String>,
    binding: Option<Binding>,
    accepted: Option<LiveContext>,
}

impl NativeSession {
    pub fn new(expected_lock: Option<&str>) -> Result<Self, SessionError> {
        Self::restore(None, None, expected_lock)
    }

    pub fn restore(
        contest: Option<&str>,
        binding: Option<Binding>,
        expected_lock: Option<&str>,
    ) -> Result<Self, SessionError> {
        if expected_lock.is_some_and(|s| !native_exit::is_lock_id(s)) {
            return Err(SessionError::InvalidLock);
        }
        if contest.is_some_and(|s| !is_safe_token(s, 1, 128))
            || binding
                .as_ref()
                .is_some_and(|b| Some(b.contest.as_str()) != contest)
        {
            return Err(SessionError::InvalidClaim);
        }
        let mut owner = [0; 16];
        OsRng
            .try_fill_bytes(&mut owner)
            .map_err(|_| SessionError::RandomnessUnavailable)?;
        Ok(Self {
            owner,
            generation: 0,
            pending: None,
            expected_lock: expected_lock.map(str::to_owned),
            contest: contest.map(str::to_owned),
            binding,
            accepted: None,
        })
    }

    pub fn begin_claim(&mut self, contest: &str) -> Result<(), SessionError> {
        if !is_safe_token(contest, 1, 128)
            || self
                .contest
                .as_deref()
                .is_some_and(|current| current != contest)
        {
            return Err(SessionError::InvalidClaim);
        }
        self.contest = Some(contest.to_owned());
        Ok(())
    }

    pub fn request(&mut self) -> Result<Request, SessionError> {
        let generation = self
            .generation
            .checked_add(1)
            .ok_or(SessionError::GenerationExhausted)?;
        let mut nonce = [0; 16];
        OsRng
            .try_fill_bytes(&mut nonce)
            .map_err(|_| SessionError::RandomnessUnavailable)?;
        nonce[6] = (nonce[6] & 0x0f) | 0x40;
        nonce[8] = (nonce[8] & 0x3f) | 0x80;
        let encoded = hex::encode(nonce);
        let nonce = format!(
            "{}-{}-{}-{}-{}",
            &encoded[..8],
            &encoded[8..12],
            &encoded[12..16],
            &encoded[16..20],
            &encoded[20..]
        );
        let request = Request {
            nonce,
            owner: self.owner,
            generation,
        };
        self.generation = generation;
        self.pending = Some(request.clone());
        Ok(request)
    }

    pub fn is_current_request(&self, request: &Request) -> bool {
        self.pending.as_ref() == Some(request)
    }

    pub fn binding(&self) -> Option<&Binding> {
        self.binding.as_ref()
    }

    pub fn accepted_context(&self) -> Option<&LiveContext> {
        self.accepted.as_ref()
    }

    pub(crate) fn deadline_observation(&self) -> ([u8; 16], Option<(u64, &Context)>) {
        (
            self.owner,
            self.accepted
                .as_ref()
                .map(|accepted| (accepted.request.generation, &accepted.context)),
        )
    }

    pub fn on_hold(&self) -> bool {
        self.accepted.as_ref().is_some_and(|c| {
            c.context.on_hold()
                && !matches!(
                    c.context.state,
                    ContextState::Completed | ContextState::Released
                )
        })
    }

    pub fn reject_claim(&mut self, request: &Request) -> Result<(), SessionError> {
        if self.pending.as_ref() != Some(request) {
            return Err(SessionError::StaleRequest);
        }
        self.pending = None;
        if self.binding.is_none() {
            self.contest = None;
            self.accepted = None;
        }
        Ok(())
    }

    pub fn accept(
        &mut self,
        value: LiveContext,
        now_seconds: i64,
    ) -> Result<SessionAction, SessionError> {
        if self.pending.as_ref() != Some(&value.request) {
            return Err(SessionError::StaleRequest);
        }
        self.pending = None;
        let context = &value.context;
        if !valid_time(now_seconds)
            || (!context.live_time(now_seconds, CLOCK_SKEW_SECONDS)
                && !(matches!(
                    context.state,
                    ContextState::Completed | ContextState::Released
                ) && self
                    .binding
                    .as_ref()
                    .is_some_and(|b| *b == context.binding())
                    && context.live_time(now_seconds, TERMINAL_CLOCK_SKEW_SECONDS)))
        {
            return Err(SessionError::ClockWindow);
        }
        if self.contest.as_deref() != Some(context.contest.as_str()) {
            return Err(SessionError::ContestMismatch);
        }
        if context
            .lock
            .as_ref()
            .zip(self.expected_lock.as_ref())
            .is_some_and(|(actual, expected)| actual != expected)
        {
            return Err(SessionError::LockMismatch);
        }
        if let Some(binding) = &self.binding {
            if context.state == ContextState::Rejected {
                return Err(SessionError::Rejected);
            }
            if *binding != context.binding() {
                return Err(SessionError::BindingMismatch);
            }
        } else if !matches!(
            context.state,
            ContextState::Active | ContextState::Finishing
        ) {
            return Err(SessionError::TerminalWithoutBinding);
        } else {
            self.binding = Some(context.binding());
        }
        let action = if matches!(
            context.state,
            ContextState::Completed | ContextState::Released
        ) {
            SessionAction::ReleaseToFirstScreen
        } else {
            SessionAction::RetainLock
        };
        self.accepted = Some(value);
        Ok(action)
    }
}

pub struct VerifierTrust<'a> {
    pub signing_key: &'a [u8; 32],
    pub device_id: &'a str,
    pub policy_key: Option<&'a [u8; 32]>,
    pub fingerprint: Option<&'a str>,
    pub now_seconds: i64,
    pub session: Option<&'a NativeSession>,
}

impl VerifierTrust<'_> {
    pub fn trusts(&self, state: &NativeLockState) -> bool {
        let (Some(verifier), Some(signature), Some(device)) =
            (&state.verifier, &state.verifier_signature, &state.device)
        else {
            return false;
        };
        if !valid_time(self.now_seconds)
            || device != self.device_id
            || !(1..=253_402_300_799).contains(&state.verifier_created)
        {
            return false;
        }
        let Ok(signature) = STANDARD.decode(signature) else {
            return false;
        };
        let Ok(signature) = signature.try_into() else {
            return false;
        };
        let reply = SignedVerifierReply {
            created: state.verifier_created,
            verifier: verifier.clone(),
            signature,
        };
        if !reply.verifies_signature(self.signing_key, &state.lock_id, device) {
            return false;
        }
        let mut reference = state.verifier_created;
        let mut stored_lock = None;
        let mut deadline = None;
        let stored = state
            .last_context
            .as_deref()
            .zip(self.policy_key)
            .zip(self.fingerprint)
            .and_then(|((envelope, key), fingerprint)| {
                verify_stored(
                    envelope,
                    key,
                    fingerprint,
                    self.now_seconds,
                    native_exit::VERIFIER_HARD_MAX_SECONDS,
                )
                .ok()
            });
        if let Some(context) = stored.as_ref().map(StoredContext::context)
            && (context.lock_id() == Some(state.lock_id.as_str())
                || i128::from(self.now_seconds) - i128::from(context.expires)
                    <= i128::from(native_exit::VERIFIER_MAX_AGE_SECONDS))
        {
            stored_lock = context.lock_id();
            if stored_lock == Some(state.lock_id.as_str()) {
                deadline = context.deadline;
            }
            reference = reference.max(context.expires);
        }
        reference = reference.min(self.now_seconds);
        if i128::from(self.now_seconds) - i128::from(reference)
            > i128::from(native_exit::allowed_verifier_age(reference, deadline))
        {
            return false;
        }
        let live_lock = self
            .session
            .and_then(NativeSession::accepted_context)
            .and_then(|c| c.context.lock_id());
        live_lock
            .or(stored_lock)
            .is_none_or(|lock| lock == state.lock_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn captured_oj_active_and_release_complete_request_bound_flow() {
        let vectors: Value =
            serde_json::from_str(include_str!("../../../fixtures/native-oj-vectors.json")).unwrap();
        let public: [u8; 32] = STANDARD
            .decode(vectors["OjPublicKey"].as_str().unwrap())
            .unwrap()
            .try_into()
            .unwrap();
        let now = vectors["OjNow"].as_i64().unwrap();
        let mut session = NativeSession::new(Some("ABCD2345")).unwrap();
        session.begin_claim("fpexam").unwrap();
        for (name, nonce_name, expected) in [
            ("OjActive", "OjActiveNonce", SessionAction::RetainLock),
            (
                "OjReleased",
                "OjReleasedNonce",
                SessionAction::ReleaseToFirstScreen,
            ),
        ] {
            let mut request = session.request().unwrap();
            request.nonce = vectors[nonce_name].as_str().unwrap().to_owned();
            session.pending = Some(request.clone());
            let value = verify_live(
                vectors[name].as_str().unwrap(),
                &public,
                &request,
                &"a".repeat(64),
                session.binding(),
                now,
            )
            .unwrap();
            assert_eq!(session.accept(value, now), Ok(expected));
        }
    }
}
