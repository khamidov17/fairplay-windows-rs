//! Wire format of the claim, recover, renew and abort requests to DKU OJ, and how their answers read (port of
//! `NativeBrowserRequest.cs` and `BrowserNavigation`; the server side is `judge/views/fairplay_native_session.py`).

use crate::util::{truncate_utf16, utf16_len};
use fp_core::crypto::native_exit::parse_lock_id;
use serde_json::Value;

pub const LOCK_CONFLICT_TEXT: &str = "This lock belongs to another exam or student. Your PC stays locked. Ask your instructor for help.";
pub const UNMATCHED_RECEIPT_TEXT: &str = "DKU OJ answered for this exam, but this PC has no saved record of it, so it stays locked. Ask your instructor to release your PC in DKU OJ.";
pub const REJECTED_TEXT: &str =
    "DKU OJ rejected this session. Your PC remains locked. Ask your instructor to release it.";
pub const MAX_REFUSAL_TEXT_LENGTH: usize = 200;
/// Shown for a claim or recover answered with a bare 4xx (no text from the OJ). Neutral: it blames nothing and promises nothing.
pub const BARE_REFUSAL_TEXT: &str = "DKU OJ did not accept this start request. Check that you are signed in with your student account and that the exam is open for you, then try again, or ask your instructor.";
/// Shown when a 200 answer cannot be verified (wrong signature, nonce, device or expiry).
pub const UNVERIFIED_TEXT: &str = "DKU OJ's answer could not be verified, so nothing changed. Your PC remains locked. Try again, or ask your instructor.";
/// Shown when the OJ could not be asked at all or answered with a server error; the request is retried.
pub const BUSY_TEXT: &str = "DKU OJ is busy or cannot be reached right now. FairPlay will try again. Your PC remains locked.";
/// `StartMessages.Tls` of the C# app: a certificate or pin refusal says the VPN is not the problem.
pub const TLS_TEXT: &str = "A secure connection to DKU OJ could not be verified (certificate or security gateway). The VPN is not the problem. Your PC is still unlocked; ask your instructor or IT for help.";

/// The kinds of network failure the C# `FailureClassifier` tells apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkFailureKind {
    Network,
    Timeout,
    Tls,
    Proxy,
    Other,
}

/// Only claim and recover carry the lock id the OJ binds to the student's exam.
pub fn sends_lock(path: &str) -> bool {
    path.starts_with("claim/") || path.starts_with("recover/")
}

pub fn body(nonce: &str, unclean: bool, lock_id: Option<&str>) -> String {
    let mut b = format!("nonce={nonce}&confirm=1");
    if unclean {
        b.push_str("&unclean=1");
    }
    if let Some(id) = lock_id.and_then(parse_lock_id) {
        b.push_str("&lock=");
        b.push_str(&id);
    }
    b
}

pub fn is_lock_conflict(status: Option<u16>, body: Option<&str>) -> bool {
    let (Some(409), Some(body)) = (status, body) else {
        return false;
    };
    if utf16_len(body) > 4096 {
        return false;
    }
    let Ok(Value::Object(o)) = serde_json::from_str::<Value>(body) else {
        return false;
    };
    o.get("error").and_then(Value::as_str).is_some_and(|t| {
        t.contains("Mac code belongs to another") || t.contains("This lock belongs to another")
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Instructor,
    NotOpen,
    NotFairplay,
    OtherDevice,
    HandedIn,
    OnHold,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenerRefusal {
    pub reason: Refusal,
    pub text: String,
}

impl OpenerRefusal {
    /// Seconds before the next try: slowly for an instructor or a non-FairPlay exam, the normal renew pace
    /// (`None`) while the exam is not open yet.
    pub fn fixed_delay_seconds(&self) -> Option<f64> {
        if self.reason == Refusal::NotOpen {
            None
        } else {
            Some(30.0)
        }
    }
}

/// The OJ gateway counts as reachable when anything below a server error answered, as on the Mac; a transport
/// error or 5xx does not.
pub fn oj_reachable(status: Option<u16>, failed: bool) -> bool {
    !failed && status.is_some_and(|s| s < 500)
}

/// A certificate or pin refusal on a native call: the OJ was reached, so it is not a VPN problem.
pub fn notice_for(kind: NetworkFailureKind) -> &'static str {
    if kind == NetworkFailureKind::Tls {
        TLS_TEXT
    } else {
        BUSY_TEXT
    }
}

fn strip_controls(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_owned()
}

/// The OJ's own text of an error answer (`{"error": "..."}`), control characters stripped, at most 200
/// characters; `None` when there is none.
pub fn oj_text(body: Option<&str>) -> Option<String> {
    let body = body?;
    if body.len() > 65536 {
        return None;
    }
    let Ok(Value::Object(o)) = serde_json::from_str::<Value>(body) else {
        return None;
    };
    let text = strip_controls(o.get("error")?.as_str()?);
    if text.is_empty() {
        None
    } else {
        Some(truncate_utf16(&text, MAX_REFUSAL_TEXT_LENGTH))
    }
}

/// A claim or recover answered with a 4xx that carries no text of the OJ's own.
pub fn is_bare_refusal(path: &str, status: Option<u16>, body: Option<&str>) -> bool {
    sends_lock(path) && status.is_some_and(|s| (400..500).contains(&s)) && oj_text(body).is_none()
}

/// The notice for a native request that ended without an accepted context, or `None` to leave the notice
/// alone. Never the OJ's text replaced, never a "could not confirm".
pub fn failure_notice(path: &str, status: Option<u16>, body: Option<&str>) -> Option<String> {
    if let Some(text) = oj_text(body)
        && sends_lock(path)
        && status.is_some_and(|s| (400..500).contains(&s))
    {
        return Some(text);
    }
    if is_bare_refusal(path, status, body) {
        return Some(BARE_REFUSAL_TEXT.to_owned());
    }
    match status {
        None => Some(BUSY_TEXT.to_owned()),
        Some(s) if s >= 500 => Some(BUSY_TEXT.to_owned()),
        _ => None,
    }
}

/// The OJ's unsigned 403 for claim or recover when the opener is the exam's instructor, FairPlay is off for
/// the exam, or the exam is not open: `{"error": text, "reason": ...}`. The text is for display only (control
/// characters stripped) and can never unlock or change the lock; anything that does not have exactly this
/// shape is not a refusal.
pub fn parse_opener_refusal(
    path: &str,
    status: Option<u16>,
    body: Option<&str>,
) -> Option<OpenerRefusal> {
    let body = body?;
    if !sends_lock(path) || status != Some(403) || body.len() > 4096 {
        return None;
    }
    let Ok(Value::Object(o)) = serde_json::from_str::<Value>(body) else {
        return None;
    };
    let reason = o.get("reason")?.as_str()?;
    let raw = o.get("error")?.as_str()?;
    let which = match reason {
        "instructor" => Refusal::Instructor,
        "not_open" => Refusal::NotOpen,
        "not_fairplay" => Refusal::NotFairplay,
        "other_device" => Refusal::OtherDevice,
        "handed_in" => Refusal::HandedIn,
        "on_hold" => Refusal::OnHold,
        _ => return None,
    };
    if utf16_len(raw) > MAX_REFUSAL_TEXT_LENGTH {
        return None;
    }
    let text = strip_controls(raw);
    if text.is_empty() {
        None
    } else {
        Some(OpenerRefusal {
            reason: which,
            text,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    LockConflict,
    OpenerRefusal,
    Recover,
    Other,
}

/// What a failed claim, recover or renew means, in the order the browser checks it. An opener refusal never
/// reaches the recover fallback.
pub fn classify(path: &str, status: Option<u16>, body: Option<&str>) -> FailureKind {
    if sends_lock(path) && is_lock_conflict(status, body) {
        FailureKind::LockConflict
    } else if parse_opener_refusal(path, status, body).is_some() {
        FailureKind::OpenerRefusal
    } else if should_recover(path, status) {
        FailureKind::Recover
    } else {
        FailureKind::Other
    }
}

/// A refusal that may be followed by the recover request (never a lock conflict).
pub fn should_recover(path: &str, status: Option<u16>) -> bool {
    (path.starts_with("claim/") || path.ends_with("/renew"))
        && matches!(status, Some(400 | 401 | 403 | 404 | 409))
}

/// Where the browser's main page stands, so Reload does what Chrome's does (current page, or the failed address).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Loading,
    Ready,
    Failed,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReloadAction {
    None,
    ReloadCurrent,
    LoadRequested,
}

#[derive(Debug, Clone)]
pub struct BrowserNavigation {
    state: Phase,
    current_url: String,
    requested_url: String,
}

impl BrowserNavigation {
    pub fn new(start_url: &str) -> Self {
        Self {
            state: Phase::Loading,
            current_url: start_url.to_owned(),
            requested_url: start_url.to_owned(),
        }
    }

    pub fn state(&self) -> Phase {
        self.state
    }

    pub fn current_url(&self) -> &str {
        &self.current_url
    }

    pub fn requested_url(&self) -> &str {
        &self.requested_url
    }

    pub fn requested(&mut self, url: &str) {
        if self.state != Phase::Unavailable {
            self.requested_url = url.to_owned();
        }
    }

    pub fn started(&mut self) {
        if self.state != Phase::Unavailable {
            self.state = Phase::Loading;
        }
    }

    pub fn committed(&mut self, url: &str) {
        if self.state != Phase::Unavailable {
            self.current_url = url.to_owned();
            self.requested_url = url.to_owned();
        }
    }

    pub fn finished(&mut self) {
        if self.state != Phase::Unavailable {
            self.state = Phase::Ready;
        }
    }

    pub fn failed(&mut self) {
        if self.state != Phase::Unavailable {
            self.state = Phase::Failed;
        }
    }

    pub fn discarded(&mut self) {
        self.state = Phase::Unavailable;
    }

    pub fn can_reload(&self) -> bool {
        matches!(self.state, Phase::Ready | Phase::Failed)
    }

    /// After a first-load failure there is no committed page, so the permitted request is loaded again.
    pub fn plan_reload(
        &self,
        host_allowed: &dyn Fn(&str) -> bool,
    ) -> (ReloadAction, Option<String>) {
        if !self.can_reload() {
            return (ReloadAction::None, None);
        }
        let failed = self.state == Phase::Failed;
        let target = if failed {
            &self.requested_url
        } else {
            &self.current_url
        };
        if !host_allowed(target) {
            return (ReloadAction::None, None);
        }
        let action = if failed {
            ReloadAction::LoadRequested
        } else {
            ReloadAction::ReloadCurrent
        };
        (action, Some(target.clone()))
    }
}
