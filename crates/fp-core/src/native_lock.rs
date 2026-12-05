use std::sync::Mutex;

use crate::crypto::{
    CryptoError,
    native_exit::{self, Verifier},
};

pub const MAX_WRONG: u32 = 5;
pub const WAIT_SECONDS: i64 = 300;
pub const PENALTY_ATTEMPT_CAP: u32 = 15;
pub const HOURLY_GUESS_CAP: usize = 15;
pub const GUESS_WINDOW_SECONDS: i64 = 3600;

#[derive(Clone, Debug, PartialEq)]
pub struct Monotonic {
    pub boot: String,
    pub seconds: f64,
}

impl Monotonic {
    fn valid(&self) -> bool {
        self.seconds.is_finite()
            && (0.0..=100_000_000_000.0).contains(&self.seconds)
            && self.boot.len() <= 128
            && !self.boot.chars().any(char::is_control)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    pub session: String,
    pub device: String,
    pub user: String,
    pub contest: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NativeLockState {
    pub generation: u64,
    pub lock_id: String,
    pub verifier: Option<Verifier>,
    pub verifier_signature: Option<String>,
    pub verifier_created: i64,
    pub last_context: Option<String>,
    pub device: Option<String>,
    pub created_ms: i64,
    pub contest: Option<String>,
    pub binding: Option<Binding>,
    pub wrong: u32,
    pub until_ms: Option<i64>,
    pub unclean: bool,
    pub last_attempt_ms: Option<i64>,
    pub attempts: u32,
    pub wait_boot: Option<String>,
    pub wait_mono: Option<f64>,
    pub secret_lost: bool,
    pub vpn_used: f64,
    pub guess_log: Option<String>,
    pub retry_not_before_ms: Option<i64>,
    pub boot: Option<String>,
}

impl NativeLockState {
    pub fn new(lock_id: String, created_ms: i64) -> Result<Self, CryptoError> {
        if !native_exit::is_lock_id(&lock_id) {
            return Err(CryptoError::InvalidInput);
        }
        Ok(Self {
            generation: 0,
            lock_id,
            verifier: None,
            verifier_signature: None,
            verifier_created: 0,
            last_context: None,
            device: None,
            created_ms,
            contest: None,
            binding: None,
            wrong: 0,
            until_ms: None,
            unclean: false,
            last_attempt_ms: None,
            attempts: 0,
            wait_boot: None,
            wait_mono: None,
            secret_lost: false,
            vpn_used: 0.0,
            guess_log: None,
            retry_not_before_ms: None,
            boot: None,
        })
    }

    pub fn without_verifier(&self) -> Self {
        Self {
            verifier: None,
            verifier_signature: None,
            verifier_created: 0,
            boot: None,
            ..self.clone()
        }
    }

    pub fn is_from_earlier_boot(&self, boot: Option<&str>) -> bool {
        matches!((self.boot.as_deref(), boot), (Some(saved), Some(current)) if !saved.is_empty() && !current.is_empty() && saved != current)
    }

    fn valid(&self) -> bool {
        native_exit::is_lock_id(&self.lock_id)
            && self.wait_mono.is_none_or(f64::is_finite)
            && self.vpn_used.is_finite()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct GuessStamp {
    pub wall_seconds: i64,
    pub boot: String,
    pub mono_seconds: f64,
}

fn clean_boot(boot: &str) -> String {
    boot.replace(['|', ';'], "_")
}

pub fn parse_guess_log(log: Option<&str>) -> Vec<GuessStamp> {
    let Some(log) = log.filter(|s| s.len() <= 4096) else {
        return Vec::new();
    };
    log.split(';')
        .filter_map(|part| {
            let fields: Vec<_> = part.split('|').collect();
            if fields.len() != 3 {
                return None;
            }
            let wall_seconds: i64 = fields[0].trim().parse().ok()?;
            let mono_seconds: f64 = fields[2].trim().parse().ok()?;
            if !(0..100_000_000_000).contains(&wall_seconds) || !mono_seconds.is_finite() {
                return None;
            }
            Some(GuessStamp {
                wall_seconds,
                boot: fields[1].to_owned(),
                mono_seconds,
            })
        })
        .collect()
}

pub fn format_guess_log(mut stamps: Vec<GuessStamp>) -> Option<String> {
    stamps.retain(|g| (0..100_000_000_000).contains(&g.wall_seconds) && g.mono_seconds.is_finite());
    stamps.sort_by(|a, b| {
        a.wall_seconds
            .cmp(&b.wall_seconds)
            .then_with(|| a.boot.cmp(&b.boot))
            .then_with(|| a.mono_seconds.total_cmp(&b.mono_seconds))
    });
    stamps.dedup_by(|a, b| {
        a.wall_seconds == b.wall_seconds && a.boot == b.boot && a.mono_seconds == b.mono_seconds
    });
    let start = stamps.len().saturating_sub(HOURLY_GUESS_CAP);
    let output = stamps[start..]
        .iter()
        .map(|g| {
            format!(
                "{}|{}|{}",
                g.wall_seconds,
                clean_boot(&g.boot),
                g.mono_seconds
            )
        })
        .collect::<Vec<_>>()
        .join(";");
    (!output.is_empty()).then_some(output)
}

fn repeats_guess(log: Option<&str>, now_ms: i64, mono: &Monotonic) -> bool {
    let wall_seconds = now_ms.div_euclid(1000);
    let boot = clean_boot(&mono.boot);
    parse_guess_log(log)
        .iter()
        .any(|g| g.wall_seconds == wall_seconds && g.boot == boot && g.mono_seconds == mono.seconds)
}

pub fn add_guess(log: Option<&str>, now_ms: i64, mono: &Monotonic) -> Result<String, StoreError> {
    if !mono.valid()
        || !(0..100_000_000_000).contains(&now_ms.div_euclid(1000))
        || repeats_guess(log, now_ms, mono)
    {
        return Err(StoreError);
    }
    let mut stamps = parse_guess_log(log);
    stamps.push(GuessStamp {
        wall_seconds: now_ms.div_euclid(1000),
        boot: clean_boot(&mono.boot),
        mono_seconds: mono.seconds,
    });
    format_guess_log(stamps).ok_or(StoreError)
}

fn plus_seconds(now_ms: i64, seconds: f64) -> i64 {
    now_ms.saturating_add((seconds * 1000.0).ceil() as i64)
}

fn guess_end(stamp: &GuessStamp, now_ms: i64, mono: &Monotonic) -> i64 {
    let mut end = stamp
        .wall_seconds
        .saturating_add(GUESS_WINDOW_SECONDS)
        .saturating_mul(1000);
    if !stamp.boot.is_empty()
        && stamp.boot == clean_boot(&mono.boot)
        && mono.seconds >= stamp.mono_seconds
    {
        end = end.max(plus_seconds(
            now_ms,
            stamp.mono_seconds + GUESS_WINDOW_SECONDS as f64 - mono.seconds,
        ));
    }
    end
}

pub fn active_guesses(state: &NativeLockState, now_ms: i64, mono: &Monotonic) -> usize {
    parse_guess_log(state.guess_log.as_deref())
        .iter()
        .filter(|g| guess_end(g, now_ms, mono) > now_ms)
        .count()
}

pub fn guess_blocked_until(state: &NativeLockState, now_ms: i64, mono: &Monotonic) -> Option<i64> {
    let ends: Vec<_> = parse_guess_log(state.guess_log.as_deref())
        .iter()
        .map(|g| guess_end(g, now_ms, mono))
        .filter(|&end| end > now_ms)
        .collect();
    (ends.len() >= HOURLY_GUESS_CAP)
        .then(|| ends.into_iter().min())
        .flatten()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EffectiveWait {
    pub until_ms: i64,
    pub changed: bool,
    pub reanchor: bool,
}

pub fn effective_until(
    state: &NativeLockState,
    now_ms: i64,
    mono: &Monotonic,
) -> Option<EffectiveWait> {
    let mut until_ms = state.until_ms?;
    let mut changed = false;
    let mut reanchor = false;
    if let Some(last) = state.last_attempt_ms
        && now_ms < last
    {
        until_ms = until_ms.saturating_add(last.saturating_sub(now_ms));
        changed = true;
    }
    if state.wait_boot.as_deref() == Some(mono.boot.as_str())
        && let Some(end) = state.wait_mono
    {
        let left = end - mono.seconds;
        if left > 0.0 {
            until_ms = until_ms.max(plus_seconds(now_ms, left));
        }
    } else {
        until_ms = until_ms.max(now_ms.saturating_add(WAIT_SECONDS * 1000));
        changed = true;
        reanchor = true;
    }
    Some(EffectiveWait {
        until_ms,
        changed,
        reanchor,
    })
}

pub fn penalised(state: &NativeLockState, now_ms: i64, mono: &Monotonic) -> NativeLockState {
    let until_ms = state
        .until_ms
        .unwrap_or(i64::MIN)
        .max(now_ms.saturating_add(WAIT_SECONDS * 1000));
    NativeLockState {
        until_ms: Some(until_ms),
        wait_boot: Some(mono.boot.clone()),
        wait_mono: Some(mono.seconds + until_ms.saturating_sub(now_ms) as f64 / 1000.0),
        last_attempt_ms: Some(state.last_attempt_ms.unwrap_or(now_ms).max(now_ms)),
        wrong: 0,
        attempts: state
            .attempts
            .saturating_add(MAX_WRONG)
            .min(PENALTY_ATTEMPT_CAP),
        secret_lost: true,
        ..state.without_verifier()
    }
}

pub fn merged(primary: &NativeLockState, secondary: &NativeLockState) -> NativeLockState {
    let later = if secondary.until_ms > primary.until_ms {
        secondary
    } else {
        primary
    };
    let mut guesses = parse_guess_log(primary.guess_log.as_deref());
    guesses.extend(parse_guess_log(secondary.guess_log.as_deref()));
    let state = NativeLockState {
        generation: primary.generation.max(secondary.generation),
        wrong: primary.wrong.max(secondary.wrong),
        until_ms: primary.until_ms.max(secondary.until_ms),
        wait_boot: later.wait_boot.clone(),
        wait_mono: later.wait_mono,
        attempts: primary.attempts.max(secondary.attempts),
        last_attempt_ms: primary.last_attempt_ms.max(secondary.last_attempt_ms),
        unclean: primary.unclean || secondary.unclean,
        last_context: primary
            .last_context
            .clone()
            .or_else(|| secondary.last_context.clone()),
        vpn_used: primary.vpn_used.max(secondary.vpn_used),
        guess_log: format_guess_log(guesses),
        retry_not_before_ms: primary
            .retry_not_before_ms
            .max(secondary.retry_not_before_ms),
        secret_lost: primary.secret_lost
            || (primary.lock_id == secondary.lock_id && secondary.secret_lost),
        ..primary.clone()
    };
    if state.secret_lost {
        state.without_verifier()
    } else {
        state
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reconciliation {
    pub state: Option<NativeLockState>,
    pub repair_primary: Option<NativeLockState>,
    pub repair_secondary: Option<NativeLockState>,
}

pub fn reconcile(
    primary: Option<&NativeLockState>,
    secondary: Option<&NativeLockState>,
    now_ms: i64,
    mono: &Monotonic,
) -> Result<Reconciliation, StoreError> {
    if !mono.valid() || primary.is_some_and(|s| !s.valid()) || secondary.is_some_and(|s| !s.valid())
    {
        return Err(StoreError);
    }
    let mut result = Reconciliation {
        state: None,
        repair_primary: None,
        repair_secondary: None,
    };
    match (primary, secondary) {
        (None, None) => {}
        (Some(p), None) => {
            result.state = Some(p.clone());
            result.repair_secondary = Some(p.without_verifier());
        }
        (None, Some(s)) if s.secret_lost => {
            result.state = Some(s.without_verifier());
        }
        (None, Some(s)) => {
            let penalised = penalised(s, now_ms, mono);
            result.repair_secondary = Some(penalised.without_verifier());
            result.state = Some(penalised);
        }
        (Some(p), Some(s))
            if p.lock_id != s.lock_id && (p.verifier.is_none() || p.generation <= s.generation) =>
        {
            let penalised = penalised(s, now_ms, mono);
            result.repair_secondary = Some(penalised.without_verifier());
            result.state = Some(penalised);
        }
        (Some(p), Some(s)) => {
            let merged = merged(p, s);
            if &merged != p {
                result.repair_primary = Some(merged.clone());
            }
            if &merged.without_verifier() != s {
                result.repair_secondary = Some(merged.without_verifier());
            }
            result.state = Some(merged);
        }
    }
    Ok(result)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoreError;

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("native lock state is unavailable or invalid")
    }
}
impl std::error::Error for StoreError {}

pub trait NativeLockStore {
    fn load(&mut self) -> Result<Option<NativeLockState>, StoreError>;
    fn save(&mut self, state: NativeLockState) -> Result<(), StoreError>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttemptResult {
    Accepted,
    Wrong { remaining: u32 },
    Wait { until_ms: i64 },
    Malformed,
    Untrusted,
    Stale,
    NoLock,
    StoreUnavailable,
    ClockNotAdvanced,
}

pub struct NativeExitEngine<S> {
    store: Mutex<S>,
}

impl<S: NativeLockStore> NativeExitEngine<S> {
    pub fn new(store: S) -> Self {
        Self {
            store: Mutex::new(store),
        }
    }

    pub fn with_store<T>(&self, action: impl FnOnce(&mut S) -> T) -> Result<T, StoreError> {
        let mut store = self.store.lock().map_err(|_| StoreError)?;
        Ok(action(&mut store))
    }

    pub fn attempt(
        &self,
        typed: &str,
        now_ms: i64,
        mono: &Monotonic,
        trusts: impl Fn(&NativeLockState) -> bool,
    ) -> AttemptResult {
        if typed.len() != 6 || !typed.bytes().all(|b| b.is_ascii_digit()) {
            return AttemptResult::Malformed;
        }
        if !mono.valid() {
            return AttemptResult::StoreUnavailable;
        }
        let (counted, miss) = {
            let Ok(mut store) = self.store.lock() else {
                return AttemptResult::StoreUnavailable;
            };
            let mut state = match store.load() {
                Ok(Some(s)) => s,
                Ok(None) => return AttemptResult::NoLock,
                Err(_) => return AttemptResult::StoreUnavailable,
            };
            if !state.valid() {
                return AttemptResult::StoreUnavailable;
            }
            if !trusts(&state) {
                return AttemptResult::Untrusted;
            }
            if let Some(effective) = effective_until(&state, now_ms, mono) {
                if effective.changed {
                    state.until_ms = Some(effective.until_ms);
                    if effective.reanchor {
                        state.wait_boot = Some(mono.boot.clone());
                        state.wait_mono = Some(
                            mono.seconds
                                + effective.until_ms.saturating_sub(now_ms).max(0) as f64 / 1000.0,
                        );
                    }
                    if state.last_attempt_ms.is_some_and(|last| now_ms < last) {
                        state.last_attempt_ms = Some(now_ms);
                    }
                    let _ = store.save(state.clone());
                }
                if now_ms < effective.until_ms {
                    return AttemptResult::Wait {
                        until_ms: effective.until_ms,
                    };
                }
                state.until_ms = None;
                state.wait_boot = None;
                state.wait_mono = None;
                state.wrong = 0;
            }
            if let Some(until_ms) = guess_blocked_until(&state, now_ms, mono) {
                return AttemptResult::Wait { until_ms };
            }
            if repeats_guess(state.guess_log.as_deref(), now_ms, mono) {
                return AttemptResult::ClockNotAdvanced;
            }
            let last = state.last_attempt_ms.unwrap_or(now_ms).max(now_ms);
            state.wrong = state.wrong.saturating_add(1);
            state.attempts = state.attempts.saturating_add(1);
            state.guess_log = Some(match add_guess(state.guess_log.as_deref(), now_ms, mono) {
                Ok(log) => log,
                Err(_) => return AttemptResult::StoreUnavailable,
            });
            state.last_attempt_ms = Some(last);
            if state.wrong >= MAX_WRONG {
                state.until_ms = Some(last.saturating_add(WAIT_SECONDS * 1000));
                state.wait_boot = Some(mono.boot.clone());
                state.wait_mono = Some(mono.seconds + WAIT_SECONDS as f64);
                state.wrong = 0;
            }
            let miss = if let Some(until_ms) = state.until_ms {
                AttemptResult::Wait { until_ms }
            } else {
                AttemptResult::Wrong {
                    remaining: MAX_WRONG.saturating_sub(state.wrong),
                }
            };
            if store.save(state.clone()).is_err() {
                return miss;
            }
            (state, miss)
        };
        if !trusts(&counted)
            || !counted
                .verifier
                .as_ref()
                .is_some_and(|v| v.verifies(typed, &counted.lock_id))
        {
            return miss;
        }
        let Ok(mut store) = self.store.lock() else {
            return AttemptResult::StoreUnavailable;
        };
        let Ok(Some(mut latest)) = store.load() else {
            return AttemptResult::Stale;
        };
        if latest.lock_id != counted.lock_id
            || latest.generation != counted.generation
            || latest.verifier != counted.verifier
            || latest.verifier_signature != counted.verifier_signature
            || latest.verifier_created != counted.verifier_created
            || latest.device != counted.device
            || latest.binding != counted.binding
            || latest.contest != counted.contest
            || latest.created_ms != counted.created_ms
            || latest.boot != counted.boot
            || latest.secret_lost != counted.secret_lost
            || !latest.valid()
            || !trusts(&latest)
        {
            return AttemptResult::Stale;
        }
        latest.wrong = 0;
        latest.until_ms = None;
        latest.wait_boot = None;
        latest.wait_mono = None;
        let _ = store.save(latest);
        AttemptResult::Accepted
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Relaunch {
    Normal,
    Relock {
        state: Box<NativeLockState>,
        verifier_trusted: bool,
    },
    Rebooted(Box<NativeLockState>),
}

pub fn relaunch(
    state: Option<&NativeLockState>,
    relock_requested: bool,
    now_ms: i64,
    boot: Option<&str>,
    trusts: impl Fn(&NativeLockState) -> bool,
) -> Result<Relaunch, CryptoError> {
    let Some(state) = state else {
        if !relock_requested {
            return Ok(Relaunch::Normal);
        }
        let mut fresh = NativeLockState::new(native_exit::new_lock_id()?, now_ms)?;
        fresh.unclean = true;
        fresh.boot = boot.map(str::to_owned);
        return Ok(Relaunch::Relock {
            state: Box::new(fresh),
            verifier_trusted: false,
        });
    };
    if !state.valid() {
        return Err(CryptoError::InvalidInput);
    }
    if !relock_requested && state.is_from_earlier_boot(boot) {
        return Ok(Relaunch::Rebooted(Box::new(state.clone())));
    }
    let mut state = state.clone();
    state.unclean = true;
    let verifier_trusted = trusts(&state);
    Ok(Relaunch::Relock {
        state: Box::new(state),
        verifier_trusted,
    })
}
