//! Exit-code entry: the offline challenge/response, input validation and the user-facing outcomes
//! (OfflineExit.cs, ExitCodeInput.cs). The online check itself is the shell's HTTP call; its
//! result is passed in as an [`ExitKind`].

use fp_core::crypto::signing::{constant_time_equals, offline_exit_code};
use rand_core::{OsRng, RngCore};
use std::time::{Duration, Instant};

const ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
pub const MAX_WRONG: u32 = 5;
pub const WAIT_AFTER_WRONG: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OfflineResult {
    Ok,
    Wrong,
    TooMany,
    Unavailable,
}

/// The offline exit: an 8-character challenge the student reads to the invigilator, answered by an
/// 8-digit code derived from the exam key. Five wrong codes lock it for five minutes.
pub struct OfflineExit<K: Fn() -> Option<Vec<u8>>, N: Fn() -> Instant> {
    key_provider: K,
    dev_fixed_code: Option<String>,
    now: N,
    current: Option<String>,
    wrong: u32,
    locked_until: Option<Instant>,
}

impl<K: Fn() -> Option<Vec<u8>>> OfflineExit<K, fn() -> Instant> {
    pub fn new(key_provider: K, dev_fixed_code: Option<&str>) -> Self {
        OfflineExit::with_clock(key_provider, dev_fixed_code, Instant::now)
    }
}

impl<K: Fn() -> Option<Vec<u8>>, N: Fn() -> Instant> OfflineExit<K, N> {
    pub fn with_clock(key_provider: K, dev_fixed_code: Option<&str>, now: N) -> Self {
        Self {
            key_provider,
            dev_fixed_code: dev_fixed_code.filter(|c| !c.is_empty()).map(str::to_owned),
            now,
            current: None,
            wrong: 0,
            locked_until: None,
        }
    }

    pub fn challenge(&mut self) -> String {
        if let Some(c) = &self.current {
            return c.clone();
        }
        let mut c = String::with_capacity(8);
        while c.len() < 8 {
            let mut b = [0u8; 1];
            OsRng.fill_bytes(&mut b);
            // reject the biased tail so every letter is equally likely
            let limit = 256 - (256 % ALPHABET.len());
            if (b[0] as usize) < limit {
                c.push(ALPHABET[b[0] as usize % ALPHABET.len()] as char);
            }
        }
        self.current = Some(c.clone());
        c
    }

    pub fn challenge_for_display(&mut self) -> String {
        let c = self.challenge();
        format!("{}-{}", &c[..4], &c[4..])
    }

    pub fn is_available(&self) -> bool {
        (self.key_provider)().is_some() || self.dev_fixed_code.is_some()
    }

    pub fn reset(&mut self) {
        self.current = None;
        self.wrong = 0;
        self.locked_until = None;
    }

    pub fn lockout_seconds_left(&self) -> u64 {
        let now = (self.now)();
        match self.locked_until {
            Some(until) if now < until => (until - now).as_secs_f64().ceil() as u64,
            _ => 0,
        }
    }

    pub fn check(&mut self, typed: &str) -> OfflineResult {
        let now = (self.now)();
        if self.locked_until.is_some_and(|u| now < u) {
            return OfflineResult::TooMany;
        }
        let digits: String = typed
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '-')
            .collect();
        if let Some(dev) = &self.dev_fixed_code
            && constant_time_equals(digits.as_bytes(), dev.as_bytes())
        {
            return OfflineResult::Ok;
        }
        let Some(key) = (self.key_provider)() else {
            return OfflineResult::Unavailable;
        };
        let challenge = self.challenge();
        if constant_time_equals(
            digits.as_bytes(),
            offline_exit_code(&key, &challenge).as_bytes(),
        ) {
            return OfflineResult::Ok;
        }
        self.wrong += 1;
        if self.wrong >= MAX_WRONG {
            self.wrong = 0;
            self.locked_until = Some(now + WAIT_AFTER_WRONG);
            return OfflineResult::TooMany;
        }
        OfflineResult::Wrong
    }
}

/// AppSession.ExitKind: what the exam server answered to an invigilator code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitKind {
    Ok,
    Wrong,
    TooMany,
    Unreachable,
    NoSession,
    ServerError,
}

pub const ONLINE_LENGTH: usize = 6;
pub const OFFLINE_LENGTH: usize = 8;
pub const DEFAULT_WAIT_SECONDS: i64 = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    None,
    Empty,
    NotDigits,
    WrongLength,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExitOutcome {
    pub unlocked: bool,
    pub message: Option<String>,
    pub wait_seconds: i64,
    pub go_offline: bool,
}

impl ExitOutcome {
    fn unlocked() -> Self {
        Self {
            unlocked: true,
            message: None,
            wait_seconds: 0,
            go_offline: false,
        }
    }
    fn refused(message: &str, go_offline: bool) -> Self {
        Self {
            unlocked: false,
            message: Some(message.to_owned()),
            wait_seconds: 0,
            go_offline,
        }
    }
}

pub fn normalize(raw: Option<&str>) -> String {
    raw.map(|r| {
        r.chars()
            .filter(|c| !c.is_whitespace() && *c != '-')
            .collect()
    })
    .unwrap_or_default()
}

/// ASCII digits only, at most `length` of them (the entry box filter).
pub fn digits_only(raw: Option<&str>, length: usize) -> String {
    raw.map(|r| {
        r.chars()
            .filter(char::is_ascii_digit)
            .take(length)
            .collect()
    })
    .unwrap_or_default()
}

pub fn can_submit(raw: Option<&str>, length: usize) -> bool {
    digits_only(raw, length).len() == length
}

/// `allow_dev_code` accepts "0000" for the online code (dev builds only).
pub fn validate(raw: Option<&str>, length: usize, allow_dev_code: bool) -> Problem {
    let s = normalize(raw);
    if s.is_empty() {
        return Problem::Empty;
    }
    if allow_dev_code && length == ONLINE_LENGTH && s == "0000" {
        return Problem::None;
    }
    if !s.chars().all(|c| c.is_ascii_digit()) {
        return Problem::NotDigits;
    }
    if s.chars().count() == length {
        Problem::None
    } else {
        Problem::WrongLength
    }
}

pub fn describe(problem: Problem, length: usize) -> Option<String> {
    match problem {
        Problem::Empty => Some(format!("Type the {length}-digit code.")),
        Problem::NotDigits => Some("The code has digits only.".to_owned()),
        Problem::WrongLength => Some(format!("The code has exactly {length} digits.")),
        Problem::None => None,
    }
}

pub fn wait_text(seconds: Option<i64>) -> String {
    let s = match seconds {
        Some(v) if v > 0 => v.min(3600),
        _ => DEFAULT_WAIT_SECONDS,
    };
    if s < 60 {
        return if s == 1 {
            "1 second".to_owned()
        } else {
            format!("{s} seconds")
        };
    }
    let (m, r) = (s / 60, s % 60);
    let mins = if m == 1 {
        "1 minute".to_owned()
    } else {
        format!("{m} minutes")
    };
    if r == 0 {
        return mins;
    }
    format!("{mins} {r} {}", if r == 1 { "second" } else { "seconds" })
}

fn too_many(seconds: Option<i64>) -> ExitOutcome {
    let wait = match seconds {
        Some(v) if v > 0 => v.min(3600),
        _ => DEFAULT_WAIT_SECONDS,
    };
    ExitOutcome {
        unlocked: false,
        message: Some(format!(
            "Too many wrong codes. Wait {}, then try again.",
            wait_text(Some(wait))
        )),
        wait_seconds: wait,
        go_offline: false,
    }
}

pub fn from_online(kind: ExitKind, retry_after: Option<i64>) -> ExitOutcome {
    match kind {
        ExitKind::Ok => ExitOutcome::unlocked(),
        ExitKind::Wrong => ExitOutcome::refused("Wrong code. Check it and try again.", false),
        ExitKind::TooMany => too_many(retry_after),
        _ => ExitOutcome::refused(
            "The exam server could not confirm the code. Use the offline code.",
            true,
        ),
    }
}

pub fn from_offline(result: OfflineResult, lockout_seconds_left: i64) -> ExitOutcome {
    match result {
        OfflineResult::Ok => ExitOutcome::unlocked(),
        OfflineResult::Wrong => ExitOutcome::refused("Wrong code. Check it and try again.", false),
        OfflineResult::TooMany => too_many(Some(lockout_seconds_left)),
        OfflineResult::Unavailable => {
            ExitOutcome::refused("Offline exit is not available for this exam.", false)
        }
    }
}
