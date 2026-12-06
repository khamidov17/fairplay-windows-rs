use std::time::Duration;

pub const MIN_SECONDS: u32 = 10;
pub const MAX_SECONDS: u32 = 90;
pub const STARTUP_LIMIT: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndReason {
    Leave,
    Timeout,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    New,
    Starting(Duration),
    Running(Duration),
    Ended(EndReason),
}

pub struct Preview {
    seconds: u32,
    phase: Phase,
    latest: Duration,
}

impl Preview {
    pub fn new(seconds: u32) -> Option<Self> {
        (MIN_SECONDS..=MAX_SECONDS)
            .contains(&seconds)
            .then_some(Self {
                seconds,
                phase: Phase::New,
                latest: Duration::ZERO,
            })
    }

    pub fn begin(&mut self, now: Duration) -> bool {
        if self.phase != Phase::New {
            return false;
        }
        self.latest = now;
        self.phase = Phase::Starting(now);
        true
    }

    pub fn observe(&mut self, now: Duration, covered: bool, healthy: bool) -> bool {
        if matches!(self.phase, Phase::New | Phase::Ended(_)) {
            return false;
        }
        if now < self.latest || !covered {
            self.end(EndReason::Error);
            return false;
        }
        self.latest = now;
        match self.phase {
            Phase::Starting(started) => {
                if now.saturating_sub(started) >= STARTUP_LIMIT {
                    self.end(EndReason::Error);
                } else if healthy {
                    if let Some(deadline) =
                        now.checked_add(Duration::from_secs(u64::from(self.seconds)))
                    {
                        self.phase = Phase::Running(deadline);
                        return true;
                    }
                    self.end(EndReason::Error);
                }
            }
            Phase::Running(deadline) => {
                if !healthy {
                    self.end(EndReason::Error);
                } else if now >= deadline {
                    self.end(EndReason::Timeout);
                }
            }
            _ => {}
        }
        false
    }

    pub fn end(&mut self, reason: EndReason) -> bool {
        if matches!(self.phase, Phase::Ended(_)) {
            return false;
        }
        self.phase = Phase::Ended(reason);
        true
    }

    pub fn reason(&self) -> Option<EndReason> {
        if let Phase::Ended(reason) = self.phase {
            Some(reason)
        } else {
            None
        }
    }

    pub fn remaining(&self, now: Duration) -> u64 {
        if let Phase::Running(deadline) = self.phase {
            let remaining = deadline.saturating_sub(now);
            remaining
                .as_secs()
                .saturating_add(u64::from(remaining.subsec_nanos() != 0))
                .min(u64::from(self.seconds))
        } else {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_duration_is_strict_and_readiness_requires_cover_and_both_native_probes() {
        for invalid in [0, 9, 91, u32::MAX] {
            assert!(Preview::new(invalid).is_none());
        }
        for seconds in [10, 60, 90] {
            assert!(Preview::new(seconds).is_some());
        }
        let mut preview = Preview::new(10).unwrap();
        assert!(preview.begin(Duration::ZERO));
        assert!(!preview.begin(Duration::ZERO));
        assert!(!preview.observe(Duration::from_millis(500), true, false));
        assert_eq!(preview.remaining(Duration::from_millis(500)), 0);
        assert!(preview.observe(Duration::from_millis(750), true, true));
        assert!(!preview.observe(Duration::from_millis(751), true, true));
        assert_eq!(preview.remaining(Duration::from_millis(751)), 10);
        assert_eq!(preview.remaining(Duration::from_millis(10_000)), 1);
        preview.observe(Duration::from_millis(10_750), true, true);
        assert_eq!(preview.reason(), Some(EndReason::Timeout));
        assert!(!preview.end(EndReason::Leave));
    }

    #[test]
    fn failed_cover_probe_timeout_and_live_health_loss_never_claim_success() {
        for (time, cover, health) in [(1, false, true), (3_000, true, false), (3_000, true, true)] {
            let mut preview = Preview::new(10).unwrap();
            preview.begin(Duration::ZERO);
            assert!(!preview.observe(Duration::from_millis(time), cover, health));
            assert_eq!(preview.reason(), Some(EndReason::Error));
        }
        let mut preview = Preview::new(10).unwrap();
        preview.begin(Duration::ZERO);
        assert!(preview.observe(Duration::from_millis(1), true, true));
        preview.observe(Duration::from_millis(2), true, false);
        assert_eq!(preview.reason(), Some(EndReason::Error));
    }

    #[test]
    fn leave_clock_reversal_and_repeated_end_are_single_transitions() {
        let mut preview = Preview::new(90).unwrap();
        preview.begin(Duration::from_secs(1));
        preview.observe(Duration::ZERO, true, true);
        assert_eq!(preview.reason(), Some(EndReason::Error));
        assert!(!preview.end(EndReason::Leave));
        let mut preview = Preview::new(90).unwrap();
        assert!(preview.end(EndReason::Leave));
        assert!(!preview.begin(Duration::ZERO));
        assert!(!preview.observe(Duration::ZERO, true, true));
        assert!(!preview.end(EndReason::Error));
        assert_eq!(preview.reason(), Some(EndReason::Leave));
    }
}

#[cfg(test)]
mod extreme_tests {
    use super::*;
    #[test]
    fn extreme_duration_and_regressed_remaining_cannot_overflow() {
        let mut preview = Preview::new(10).unwrap();
        let start = Duration::MAX - Duration::from_secs(10);
        assert!(preview.begin(start));
        assert!(preview.observe(start, true, true));
        assert_eq!(preview.remaining(Duration::ZERO), 10);
        assert_eq!(preview.remaining(Duration::MAX), 0);
    }
}

pub fn covers_screen(
    window: fp_core::screen::Rect,
    client: fp_core::screen::Rect,
    target: fp_core::screen::Rect,
) -> bool {
    fp_core::screen::covers(window, target) && fp_core::screen::covers(client, target)
}

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use fp_core::screen::Rect;
    #[test]
    fn covering_outer_window_does_not_hide_a_smaller_client_area() {
        let screen = Rect::new(-1920, 0, 3840, 1080).unwrap();
        let decorated_client = Rect::new(-1919, 30, 3838, 1049).unwrap();
        assert!(!covers_screen(screen, decorated_client, screen));
        assert!(covers_screen(screen, screen, screen));
    }
}
