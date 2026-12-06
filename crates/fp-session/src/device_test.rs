//! The "device test" preview and the "Test my device" round trip.
//! Port of `DeviceTest.cs` and `DevicePracticeRoute` (`NativeReleasePoll.cs`).

pub const MIN_SECONDS: i32 = 10;
pub const MAX_SECONDS: i32 = 90;
pub const DEFAULT_SECONDS: i32 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    Leave,
    Timeout,
    Refused,
    Error,
}

impl EndReason {
    pub fn wire(self) -> &'static str {
        match self {
            Self::Leave => "leave",
            Self::Timeout => "timeout",
            Self::Refused => "refused",
            Self::Error => "error",
        }
    }
}

pub fn clamp_seconds(seconds: Option<i32>) -> i32 {
    seconds.map_or(DEFAULT_SECONDS, |s| s.clamp(MIN_SECONDS, MAX_SECONDS))
}

/// The decision part of the full-screen preview. The shell owns the window and the hooks and
/// calls [`DeviceTest::end`] on every way out so each restores exactly once.
#[derive(Debug, Default)]
pub struct DeviceTest {
    deadline_ms: i64,
    running: bool,
    seconds: i32,
}

impl DeviceTest {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    pub fn seconds(&self) -> i32 {
        self.seconds
    }

    /// Start unless something forbids it: a test already running, an exam lock or bound attempt,
    /// a website/Canvas exam, or a message not from the exam server's own page.
    /// `now_ms` is a monotonic clock in milliseconds.
    pub fn try_start(
        &mut self,
        now_ms: i64,
        seconds: Option<i32>,
        from_exam_page: bool,
        exam_locked_or_bound: bool,
        website_mode: bool,
    ) -> bool {
        if self.running || !from_exam_page || exam_locked_or_bound || website_mode {
            return false;
        }
        self.seconds = clamp_seconds(seconds);
        self.deadline_ms = now_ms + i64::from(self.seconds) * 1000;
        self.running = true;
        true
    }

    pub fn remaining(&self, now_ms: i64) -> i32 {
        if !self.running {
            return 0;
        }
        ((self.deadline_ms - now_ms + 999) / 1000).max(0) as i32
    }

    /// Ends the test when its time is up. True once, at the moment it ends.
    pub fn expire(&mut self, now_ms: i64) -> bool {
        if !self.running || now_ms < self.deadline_ms {
            return false;
        }
        self.running = false;
        true
    }

    /// Ends a running test. False when none was running (nothing to restore or send).
    pub fn end(&mut self) -> bool {
        std::mem::replace(&mut self.running, false)
    }
}

/// The round trip of the native home screen: the exam server's test page is shown for a moment
/// and the student always returns to the home screen exactly once.
#[derive(Debug, Default)]
pub struct DevicePractice {
    generation: i32,
    active: bool,
}

impl DevicePractice {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn active(&self) -> bool {
        self.active
    }

    /// A round trip starts; the returned token belongs to it (for [`Self::gave_up`]).
    pub fn begin(&mut self) -> i32 {
        self.active = true;
        self.generation += 1;
        self.generation
    }

    /// The round trip is over. True only the first time after [`Self::begin`].
    pub fn end(&mut self) -> bool {
        std::mem::replace(&mut self.active, false)
    }

    /// The page never started the preview in time: only for the round trip that `token`
    /// names and only while no preview runs.
    pub fn gave_up(&self, token: i32, preview_running: bool) -> bool {
        self.active && token == self.generation && !preview_running
    }
}

pub const TEST_PATH: &str = "/student/device-test";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PracticeVerdict {
    Allow,
    EndToHome,
}

fn is_test_path(path: Option<&str>) -> bool {
    path.is_some_and(|p| p.trim_end_matches('/') == TEST_PATH)
}

/// A main-frame address seen while a round trip is active.
pub fn practice_for_address(
    practice_active: bool,
    is_server: bool,
    path: Option<&str>,
) -> PracticeVerdict {
    if !practice_active || (is_server && is_test_path(path)) {
        PracticeVerdict::Allow
    } else {
        PracticeVerdict::EndToHome
    }
}

/// The page view finished loading during a round trip: start the preview from the app when the
/// test page is shown and no preview runs yet.
pub fn practice_starts_preview(
    practice_active: bool,
    preview_running: bool,
    loaded: bool,
    is_server: bool,
    path: Option<&str>,
) -> bool {
    practice_active && !preview_running && loaded && is_server && is_test_path(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seconds_are_clamped() {
        assert_eq!(
            (
                clamp_seconds(None),
                clamp_seconds(Some(5)),
                clamp_seconds(Some(500)),
                clamp_seconds(Some(25))
            ),
            (60, 10, 90, 25)
        );
        assert_eq!(EndReason::Leave.wire(), "leave");
        assert_eq!(EndReason::Timeout.wire(), "timeout");
        assert_eq!(EndReason::Refused.wire(), "refused");
        assert_eq!(EndReason::Error.wire(), "error");
    }

    #[test]
    fn preview_lifecycle() {
        let mut t = DeviceTest::new();
        assert!(
            !t.try_start(0, None, false, false, false),
            "only from the exam page"
        );
        assert!(
            !t.try_start(0, None, true, true, false),
            "never during a lock or bound attempt"
        );
        assert!(
            !t.try_start(0, None, true, false, true),
            "never in website mode"
        );
        assert!(t.try_start(1_000, Some(25), true, false, false));
        assert!(
            !t.try_start(1_000, Some(25), true, false, false),
            "already running"
        );
        assert_eq!(t.seconds(), 25);
        assert_eq!(t.remaining(1_000), 25);
        assert_eq!(t.remaining(1_001), 25);
        assert_eq!(t.remaining(25_500), 1);
        assert!(!t.expire(25_999));
        assert!(t.expire(26_000) && !t.expire(26_001) && !t.is_running());
        assert_eq!(t.remaining(26_000), 0);
        assert!(!t.end(), "nothing to restore after expiry");
        assert!(t.try_start(0, None, true, false, false) && t.end() && !t.end());
    }

    #[test]
    fn practice_round_trip_ends_once() {
        let mut p = DevicePractice::new();
        assert!(!p.end());
        let a = p.begin();
        assert!(p.gave_up(a, false) && !p.gave_up(a, true));
        assert!(p.end() && !p.end() && !p.gave_up(a, false));
        let b = p.begin();
        assert!(!p.gave_up(a, false) && p.gave_up(b, false));
    }

    #[test]
    fn practice_route() {
        use PracticeVerdict::*;
        assert_eq!(practice_for_address(false, false, Some("/x")), Allow);
        assert_eq!(
            practice_for_address(true, true, Some("/student/device-test")),
            Allow
        );
        assert_eq!(
            practice_for_address(true, true, Some("/student/device-test/")),
            Allow
        );
        assert_eq!(
            practice_for_address(true, true, Some("/student/login")),
            EndToHome
        );
        assert_eq!(
            practice_for_address(true, false, Some("/student/device-test")),
            EndToHome
        );
        assert_eq!(practice_for_address(true, true, None), EndToHome);
        assert!(practice_starts_preview(
            true,
            false,
            true,
            true,
            Some("/student/device-test")
        ));
        assert!(!practice_starts_preview(
            true,
            true,
            true,
            true,
            Some("/student/device-test")
        ));
        assert!(!practice_starts_preview(
            true,
            false,
            false,
            true,
            Some("/student/device-test")
        ));
        assert!(!practice_starts_preview(
            false,
            false,
            true,
            true,
            Some("/student/device-test")
        ));
        assert!(!practice_starts_preview(
            true,
            false,
            true,
            false,
            Some("/student/device-test")
        ));
        assert!(!practice_starts_preview(
            true,
            false,
            true,
            true,
            Some("/student/login")
        ));
    }
}
