//! Native session polling (NativeRenewSchedule.cs, NativeReleasePoll.cs, NativePollDiag.cs):
//! renew pace with jittered backoff, the light state GET between renews, the hand-in progress
//! check, and the small limiters. All times are monotonic seconds passed in by the caller.

pub const RENEW_INTERVAL: f64 = 20.0;
pub const HOLD_POLL_INTERVAL: f64 = 10.0;
pub const WATCH_INTERVAL: f64 = 5.0;
pub const JITTER_FRACTION: f64 = 0.2;
pub const RETRY_AFTER_CAP: f64 = 30.0;
pub const POLICY_WINDOW: f64 = 90.0;

/// NativeBackoff: 2, 4, 8, 16 then 30 seconds.
pub mod backoff {
    const STEPS: [f64; 4] = [2.0, 4.0, 8.0, 16.0];
    pub const CAP: f64 = 30.0;
    pub fn step(failure_count: u32) -> f64 {
        if (failure_count as usize) <= STEPS.len() {
            STEPS[(failure_count.max(1) - 1) as usize].min(CAP)
        } else {
            CAP
        }
    }
    pub fn equal_jitter(step: f64, random: f64) -> f64 {
        step / 2.0 + random.clamp(0.0, 1.0) * step / 2.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pace {
    Renew,
    Hold,
    Watch,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    Success,
    Overloaded(Option<f64>),
    Other,
}

/// `random` yields a value in 0..=1 (clamped).
pub struct NativeRenewSchedule<R: FnMut() -> f64> {
    random: R,
    failures: u32,
}

impl<R: FnMut() -> f64> NativeRenewSchedule<R> {
    pub fn new(random: R) -> Self {
        Self {
            random,
            failures: 0,
        }
    }
    pub fn failures(&self) -> u32 {
        self.failures
    }
    /// 429, 5xx, a lost answer and any transport failure back the pace off; 401/403/409 do not.
    pub fn is_overloaded(status: Option<u16>, transport_failed: bool) -> bool {
        transport_failed || matches!(status, None | Some(429) | Some(500..=599))
    }
    /// Seconds only; an HTTP date, a negative or a non-finite value is ignored.
    pub fn parse_retry_after(header: Option<&str>) -> Option<f64> {
        let s: f64 = header?.trim().parse().ok()?;
        (s.is_finite() && s >= 0.0).then_some(s)
    }
    /// Approved sites last at least 90 s after a late answer.
    pub fn policy_expiry(signed_expires: i64, received_at: i64) -> i64 {
        signed_expires.max(received_at + POLICY_WINDOW as i64)
    }
    fn jittered(&mut self, base: f64) -> f64 {
        let r = (self.random)().clamp(0.0, 1.0);
        base * (1.0 + JITTER_FRACTION * (2.0 * r - 1.0))
    }
    pub fn interval(&mut self, pace: Pace) -> f64 {
        let base = match pace {
            Pace::Renew => RENEW_INTERVAL,
            Pace::Watch => WATCH_INTERVAL,
            Pace::Hold => HOLD_POLL_INTERVAL,
        };
        self.jittered(base)
    }
    pub fn next(&mut self, outcome: Outcome, pace: Pace) -> f64 {
        match outcome {
            Outcome::Success => {
                self.failures = 0;
                self.interval(pace)
            }
            Outcome::Overloaded(retry_after) => {
                self.failures += 1;
                let r = (self.random)();
                let wait = backoff::equal_jitter(backoff::step(self.failures), r);
                match retry_after {
                    Some(ra) => wait.max(ra.min(RETRY_AFTER_CAP)),
                    None => wait,
                }
            }
            Outcome::Other => self.interval(pace),
        }
    }
    pub fn reset(&mut self) {
        self.failures = 0;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PollKind {
    Renew,
    State,
}

/// Renew every 20 s; the light state GET in between. A renew that fails never extends the lease.
#[derive(Debug)]
pub struct NativePollPlan {
    last_renew: Option<f64>,
    renew_due: bool,
    state_unsupported: bool,
    not_found: u32,
}

impl Default for NativePollPlan {
    fn default() -> Self {
        Self {
            last_renew: None,
            renew_due: true,
            state_unsupported: false,
            not_found: 0,
        }
    }
}

pub const UNSUPPORTED_AFTER_404S: u32 = 3;

impl NativePollPlan {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn state_unsupported(&self) -> bool {
        self.state_unsupported
    }
    pub fn next(&self, now: f64) -> PollKind {
        match self.last_renew {
            Some(last)
                if !self.state_unsupported
                    && !self.renew_due
                    && now - last < RENEW_INTERVAL
                    && now >= last =>
            {
                PollKind::State
            }
            _ => PollKind::Renew,
        }
    }
    pub fn renew_succeeded(&mut self, now: f64) {
        self.last_renew = Some(now);
        self.renew_due = false;
    }
    pub fn renew_failed(&mut self) {
        self.renew_due = true;
    }
    /// A successful state GET is not a renew, so it never resets the renew backoff.
    pub fn schedule_outcome(kind: PollKind, outcome: Outcome) -> Outcome {
        if kind == PollKind::State && outcome == Outcome::Success {
            Outcome::Other
        } else {
            outcome
        }
    }
    /// 405/501 mean unavailable at once; three 404s in a row too; any other failure ends a 404 run.
    pub fn state_failed(&mut self, status: Option<u16>) -> bool {
        match status {
            Some(405) | Some(501) => self.state_unsupported = true,
            Some(404) => {
                self.not_found += 1;
                if self.not_found >= UNSUPPORTED_AFTER_404S {
                    self.state_unsupported = true;
                }
            }
            _ => self.not_found = 0,
        }
        self.state_unsupported
    }
    pub fn state_succeeded(&mut self) {
        self.not_found = 0;
    }
    pub fn bound_pace(&self) -> Pace {
        if self.state_unsupported {
            Pace::Renew
        } else {
            Pace::Watch
        }
    }
    pub fn state_path(session: &str) -> String {
        format!("session/{session}")
    }
    pub fn is_state_path(path: &str) -> bool {
        path.strip_prefix("session/")
            .is_some_and(|rest| !rest.contains('/'))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandInPhase {
    Idle,
    Checking,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandInSignal {
    None,
    Started,
    Failed,
    Left,
}

pub const HAND_IN_FOLLOW_UPS: [f64; 3] = [0.0, 2.0, 5.0];
pub const HAND_IN_RETRY_INTERVAL: f64 = 3.0;
pub const HAND_IN_TIMEOUT_SECONDS: f64 = 60.0;
pub const COMPLETION_TITLE: &str = "Exam submitted";
pub const NOT_COMPLETE_TITLE: &str = "Hand-in not complete";
pub const CHECKING_TITLE: &str = "Checking your answers";
pub const CHECKING_TEXT: &str = "Checking that your answers reached DKU OJ\u{2026} This PC unlocks by itself when DKU OJ confirms.";
pub const RECEIVING_TEXT: &str =
    "DKU OJ is receiving your answers\u{2026} This PC unlocks by itself when it is done.";
pub const TIMEOUT_TEXT: &str = "DKU OJ has not confirmed your hand-in yet. Your PC stays locked. Choose Try again, or go back to the exam and press Leave there again.";
pub const REFUSED_TEXT: &str = "DKU OJ says the hand-in did not finish. Go back to the exam and press Leave again, or choose Try again. Your PC stays locked.";

/// The hand-in progress banner. Only asks; never sends a finish request, never says the unlock itself.
#[derive(Debug)]
pub struct HandInCheck {
    state: HandInPhase,
    text: &'static str,
    asked: usize,
    started_at: f64,
    page_checking: bool,
}

impl Default for HandInCheck {
    fn default() -> Self {
        Self {
            state: HandInPhase::Idle,
            text: "",
            asked: 0,
            started_at: 0.0,
            page_checking: false,
        }
    }
}

impl HandInCheck {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn state(&self) -> HandInPhase {
        self.state
    }
    pub fn text(&self) -> &str {
        self.text
    }
    pub fn asked(&self) -> usize {
        self.asked
    }
    pub fn checking(&self) -> bool {
        self.state == HandInPhase::Checking
    }
    pub fn page_checking(&self) -> bool {
        self.page_checking
    }

    pub fn looks_like_hand_in(
        url: Option<&str>,
        title: Option<&str>,
        contest: Option<&str>,
    ) -> bool {
        if let Some(t) = title
            && (t.starts_with(COMPLETION_TITLE)
                || t.starts_with(NOT_COMPLETE_TITLE)
                || t.starts_with(CHECKING_TITLE))
        {
            return true;
        }
        let (Some(contest), Some(url)) = (contest.filter(|c| !c.is_empty()), url) else {
            return false;
        };
        let Ok(u) = url::Url::parse(url) else {
            return false;
        };
        u.path().trim_end_matches('/') == format!("/contest/{contest}/leave")
    }
    pub fn says_not_complete(title: Option<&str>) -> bool {
        title.is_some_and(|t| t.starts_with(NOT_COMPLETE_TITLE))
    }
    pub fn is_checking_page(title: Option<&str>) -> bool {
        title.is_some_and(|t| t.starts_with(CHECKING_TITLE))
    }

    /// A page of the bound exam finished loading.
    pub fn page(
        &mut self,
        url: Option<&str>,
        title: Option<&str>,
        contest: Option<&str>,
        now: f64,
    ) -> HandInSignal {
        if !Self::looks_like_hand_in(url, title, contest) {
            self.page_checking = false;
            if self.state == HandInPhase::Failed && title.is_some_and(|t| !t.is_empty()) {
                self.reset();
                return HandInSignal::Left;
            }
            return HandInSignal::None;
        }
        if Self::says_not_complete(title) {
            self.page_checking = false;
            if self.state == HandInPhase::Failed {
                return HandInSignal::None;
            }
            self.not_complete();
            return HandInSignal::Failed;
        }
        self.page_checking = Self::is_checking_page(title);
        if self.state == HandInPhase::Checking {
            return HandInSignal::None;
        }
        // After a failure only a titled hand-in page restarts the progress; the bare /leave address
        // with no title yet keeps a failure that is already shown.
        if self.state == HandInPhase::Failed
            && !self.page_checking
            && !title.unwrap_or("").starts_with(COMPLETION_TITLE)
        {
            return HandInSignal::None;
        }
        self.begin(now);
        HandInSignal::Started
    }

    pub fn begin(&mut self, now: f64) -> bool {
        if self.state == HandInPhase::Checking {
            return false;
        }
        self.state = HandInPhase::Checking;
        self.text = CHECKING_TEXT;
        self.asked = 0;
        self.started_at = now;
        true
    }

    pub fn not_complete(&mut self) {
        self.state = HandInPhase::Failed;
        self.text = REFUSED_TEXT;
    }

    pub fn next_delay(&self) -> f64 {
        HAND_IN_FOLLOW_UPS
            .get(self.asked)
            .copied()
            .unwrap_or(HAND_IN_RETRY_INTERVAL)
    }

    /// The state the server answered (`completed`/`released` end it). True means "unlock now".
    pub fn answered(&mut self, state: Option<&str>, now: f64) -> bool {
        let terminal = matches!(state, Some("completed") | Some("released"));
        if self.state != HandInPhase::Checking {
            return terminal;
        }
        self.asked += 1;
        if terminal {
            self.state = HandInPhase::Idle;
            self.text = "";
            return true;
        }
        if state == Some("finishing") {
            self.text = RECEIVING_TEXT;
        }
        if now - self.started_at >= HAND_IN_TIMEOUT_SECONDS && !self.page_checking {
            self.state = HandInPhase::Failed;
            self.text = TIMEOUT_TEXT;
        }
        false
    }

    pub fn reset(&mut self) {
        self.state = HandInPhase::Idle;
        self.text = "";
        self.asked = 0;
        self.page_checking = false;
    }
}

/// Writes a poll diagnostic line when it changed or a minute has passed.
#[derive(Debug, Default)]
pub struct PollLogLimiter {
    last: Option<String>,
    at: f64,
}

pub const POLL_LOG_INTERVAL: f64 = 60.0;

impl PollLogLimiter {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn should_log(&mut self, line: &str, now: f64) -> bool {
        if self.last.as_deref() == Some(line) && now >= self.at && now - self.at < POLL_LOG_INTERVAL
        {
            return false;
        }
        self.last = Some(line.to_owned());
        self.at = now;
        true
    }
}

/// Release retry backoff: 2, 5, 10, then 30 s.
pub fn release_retry_delay(failures: u32) -> f64 {
    const STEPS: [f64; 4] = [2.0, 5.0, 10.0, 30.0];
    STEPS[(failures.max(1) as usize - 1).min(STEPS.len() - 1)]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchdogAction {
    Poll,
    Stop,
    WaitForOwnership,
}

pub const POLL_WATCHDOG_INTERVAL: f64 = 15.0;

pub fn poll_watchdog(disposed: bool, owns_lock: bool, has_key: bool) -> WatchdogAction {
    if disposed || !has_key {
        WatchdogAction::Stop
    } else if owns_lock {
        WatchdogAction::Poll
    } else {
        WatchdogAction::WaitForOwnership
    }
}
