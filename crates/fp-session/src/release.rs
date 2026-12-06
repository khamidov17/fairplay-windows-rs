//! The instructor release, certificate renewal and claim retry (ExamRelease.cs, IdentityRenewal.cs).
//! The signed-answer verification itself is `fp_core::native_trust`; this decides what to do with it.

use fp_core::native_trust::{NativeSession, Request, SessionAction, SessionError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReleaseAction {
    None,
    ReleaseToFirstScreen,
    ClosedExamNotice,
}

/// `accepted` is the result of `NativeSession::accept` for a verified answer: `Ok(action)`, or `Err`
/// for anything refused. Only a verified, accepted terminal answer releases. A closed earlier attempt
/// is not a finish command for a browser that has only just joined.
pub fn decide(
    accepted: &Result<SessionAction, SessionError>,
    joining: bool,
    had_binding: bool,
) -> ReleaseAction {
    match accepted {
        Ok(SessionAction::ReleaseToFirstScreen) => {
            if joining && !had_binding {
                ReleaseAction::ClosedExamNotice
            } else {
                ReleaseAction::ReleaseToFirstScreen
            }
        }
        _ => ReleaseAction::None,
    }
}

/// With less than this left on the device certificate during a session it is enrolled again (6 h).
pub const SESSION_RENEW_BEFORE_SECONDS: i64 = 6 * 3600;
/// At prepare time the threshold is 24 hours.
pub const PREPARE_RENEW_BEFORE_SECONDS: i64 = 24 * 3600;

pub fn renewal_due(not_after_unix: i64, now_unix: i64, threshold_seconds: i64) -> bool {
    not_after_unix - now_unix < threshold_seconds
}

const PAUSES: [f64; 6] = [30.0, 60.0, 120.0, 300.0, 600.0, 900.0];

/// Single-flight background certificate renewal with a growing pause after failures (30 s ... 15 min).
#[derive(Debug, Default)]
pub struct IdentityRenewal {
    in_flight: bool,
    failures: u32,
    not_before: f64,
}

impl IdentityRenewal {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn in_flight(&self) -> bool {
        self.in_flight
    }
    pub fn failures(&self) -> u32 {
        self.failures
    }
    pub fn should_start(&self, monotonic_seconds: f64, not_after_unix: i64, now_unix: i64) -> bool {
        !self.in_flight
            && monotonic_seconds >= self.not_before
            && renewal_due(not_after_unix, now_unix, SESSION_RENEW_BEFORE_SECONDS)
    }
    pub fn started(&mut self) {
        self.in_flight = true;
    }
    pub fn succeeded(&mut self) {
        self.in_flight = false;
        self.failures = 0;
        self.not_before = 0.0;
    }
    pub fn failed(&mut self, monotonic_seconds: f64) {
        self.in_flight = false;
        let i = (self.failures as usize).min(PAUSES.len() - 1);
        self.not_before = monotonic_seconds + PAUSES[i];
        self.failures += 1;
    }
}

/// A refused claim is forgotten (so another exam can start) unless a saved binding exists; the same
/// exam is retried slowly while no other claim is in progress.
#[derive(Debug, Default)]
pub struct ClaimRetry {
    retry: Option<String>,
}

impl ClaimRetry {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn retry(&self) -> Option<&str> {
        self.retry.as_deref()
    }
    /// A refusal for `request`. A saved binding is never forgotten.
    pub fn refused(
        &mut self,
        session: &mut NativeSession,
        request: &Request,
        contest: &str,
    ) -> Result<(), SessionError> {
        if session.binding().is_some() {
            return Ok(());
        }
        self.retry = Some(contest.to_owned());
        session.reject_claim(request)
    }
    /// `session_has_contest` is whether a claim is currently in progress.
    pub fn due(&self, session_has_contest: bool) -> Option<&str> {
        if session_has_contest {
            None
        } else {
            self.retry.as_deref()
        }
    }
    pub fn opened(&mut self, contest: &str) {
        if self.retry.as_deref() != Some(contest) {
            self.retry = None;
        }
    }
    pub fn resolved(&mut self) {
        self.retry = None;
    }
}
