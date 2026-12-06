use std::time::Duration;

pub const IDLE_HOLD: Duration = Duration::from_secs(15);

#[derive(Default)]
pub struct IdleMeasurement {
    ready_at: Option<Duration>,
}

impl IdleMeasurement {
    pub fn observe_ready(&mut self, loaded: bool, message: bool, now: Duration) -> bool {
        if !loaded || !message || self.ready_at.is_some() {
            return false;
        }
        self.ready_at = Some(now);
        true
    }

    pub fn complete(&self, now: Duration) -> bool {
        self.ready_at
            .is_some_and(|started| now.saturating_sub(started) >= IDLE_HOLD)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measurement_requires_both_browser_signals_and_never_restarts_the_hold() {
        let mut state = IdleMeasurement::default();
        assert!(!state.complete(Duration::MAX));
        assert!(!state.observe_ready(false, true, Duration::from_secs(1)));
        assert!(!state.observe_ready(true, false, Duration::from_secs(2)));
        assert!(state.observe_ready(true, true, Duration::from_secs(3)));
        assert!(!state.complete(Duration::from_millis(17_999)));
        assert!(!state.observe_ready(true, true, Duration::from_secs(10)));
        assert!(state.complete(Duration::from_secs(18)));
        assert!(!state.complete(Duration::from_secs(2)));
    }
}
