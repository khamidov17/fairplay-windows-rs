//! Native session polling (NativeRenewSchedule.cs, NativeReleasePoll.cs, NativePollDiag.cs):
//! renew pace with jittered backoff, the light state GET between renews, the hand-in progress
//! check, and the small limiters. All times are monotonic seconds passed in by the caller.

pub use fp_core::native_schedule::{
    HOLD_INTERVAL, JITTER_FRACTION, Kind, Outcome, POLICY_WINDOW, Pace, PollPlan, RENEW_INTERVAL,
    RETRY_AFTER_CAP, RenewSchedule, RetryAfter, UNSUPPORTED_AFTER_404S, WATCH_INTERVAL, interval,
    is_overloaded, policy_expiry,
};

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
