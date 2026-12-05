use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{
    crypto::native_exit::{ITERATION_CEILING, Verifier},
    native_lock::{Binding, NativeLockState, StoreError},
};

pub const MAX_JSON: usize = 65_536;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct StateWire {
    #[serde(default = "version")]
    v: u32,
    #[serde(default)]
    r#gen: u64,
    lock_id: String,
    check: Option<VerifierWire>,
    verifier_signature: Option<String>,
    #[serde(default)]
    verifier_created: i64,
    last_context: Option<String>,
    device: Option<String>,
    created: f64,
    contest: Option<String>,
    saved_binding: Option<BindingWire>,
    #[serde(default)]
    wrong: u32,
    until: Option<f64>,
    #[serde(default)]
    unclean: bool,
    last_attempt: Option<f64>,
    #[serde(default)]
    attempts: u32,
    wait_boot: Option<String>,
    wait_mono: Option<f64>,
    #[serde(default)]
    secret_lost: bool,
    #[serde(default)]
    vpn_used: f64,
    guess_log: Option<String>,
    retry_not_before: Option<f64>,
    boot: Option<String>,
}

fn version() -> u32 {
    1
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct VerifierWire {
    salt: String,
    iterations: u32,
    hash: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct BindingWire {
    session: String,
    device: String,
    user: String,
    contest: String,
}

fn milliseconds(seconds: f64) -> Result<i64, StoreError> {
    if !seconds.is_finite() || !(-62_135_596_800.0..253_402_300_800.0).contains(&seconds) {
        return Err(StoreError);
    }
    Ok((seconds * 1000.0).round_ties_even() as i64)
}

pub fn decode(bytes: &[u8]) -> Result<NativeLockState, StoreError> {
    if bytes.len() > MAX_JSON {
        return Err(StoreError);
    }
    let wire: StateWire = serde_json::from_slice(bytes).map_err(|_| StoreError)?;
    if wire.v != 1
        || wire.r#gen > i32::MAX as u64
        || wire.wrong > i32::MAX as u32
        || wire.attempts > i32::MAX as u32
        || wire.wait_mono.is_some_and(|v| !v.is_finite() || v < 0.0)
        || !wire.vpn_used.is_finite()
        || wire.vpn_used < 0.0
        || wire.guess_log.as_ref().is_some_and(|v| v.len() > 4096)
    {
        return Err(StoreError);
    }
    let mut state =
        NativeLockState::new(wire.lock_id, milliseconds(wire.created)?).map_err(|_| StoreError)?;
    state.generation = wire.r#gen;
    state.verifier = wire
        .check
        .map(|check| {
            if !(1..=ITERATION_CEILING).contains(&check.iterations) {
                return Err(StoreError);
            }
            Ok(Verifier {
                salt: STANDARD
                    .decode(check.salt)
                    .map_err(|_| StoreError)?
                    .try_into()
                    .map_err(|_| StoreError)?,
                iterations: check.iterations,
                hash: STANDARD
                    .decode(check.hash)
                    .map_err(|_| StoreError)?
                    .try_into()
                    .map_err(|_| StoreError)?,
            })
        })
        .transpose()?;
    state.verifier_signature = wire.verifier_signature;
    state.verifier_created = wire.verifier_created;
    state.last_context = wire.last_context;
    state.device = wire.device;
    state.contest = wire.contest;
    state.binding = wire.saved_binding.map(|binding| Binding {
        session: binding.session,
        device: binding.device,
        user: binding.user,
        contest: binding.contest,
    });
    state.wrong = wire.wrong;
    state.until_ms = wire.until.map(milliseconds).transpose()?;
    state.unclean = wire.unclean;
    state.last_attempt_ms = wire.last_attempt.map(milliseconds).transpose()?;
    state.attempts = wire.attempts;
    state.wait_boot = wire.wait_boot;
    state.wait_mono = wire.wait_mono;
    state.secret_lost = wire.secret_lost;
    state.vpn_used = wire.vpn_used;
    state.guess_log = wire.guess_log;
    state.retry_not_before_ms = wire.retry_not_before.map(milliseconds).transpose()?;
    state.boot = wire.boot;
    Ok(state)
}

pub fn encode(state: &NativeLockState) -> Result<Zeroizing<Vec<u8>>, StoreError> {
    let wire = StateWire {
        v: 1,
        r#gen: state.generation,
        lock_id: state.lock_id.clone(),
        check: state.verifier.as_ref().map(|check| VerifierWire {
            salt: STANDARD.encode(check.salt),
            iterations: check.iterations,
            hash: STANDARD.encode(check.hash),
        }),
        verifier_signature: state.verifier_signature.clone(),
        verifier_created: state.verifier_created,
        last_context: state.last_context.clone(),
        device: state.device.clone(),
        created: state.created_ms as f64 / 1000.0,
        contest: state.contest.clone(),
        saved_binding: state.binding.as_ref().map(|binding| BindingWire {
            session: binding.session.clone(),
            device: binding.device.clone(),
            user: binding.user.clone(),
            contest: binding.contest.clone(),
        }),
        wrong: state.wrong,
        until: state.until_ms.map(|v| v as f64 / 1000.0),
        unclean: state.unclean,
        last_attempt: state.last_attempt_ms.map(|v| v as f64 / 1000.0),
        attempts: state.attempts,
        wait_boot: state.wait_boot.clone(),
        wait_mono: state.wait_mono,
        secret_lost: state.secret_lost,
        vpn_used: state.vpn_used,
        guess_log: state.guess_log.clone(),
        retry_not_before: state.retry_not_before_ms.map(|v| v as f64 / 1000.0),
        boot: state.boot.clone(),
    };
    let bytes = Zeroizing::new(serde_json::to_vec(&wire).map_err(|_| StoreError)?);
    if decode(&bytes)? != *state {
        return Err(StoreError);
    }
    Ok(bytes)
}
