use std::time::Duration;

#[derive(Default)]
pub struct BrowserLifecycle {
    environment_pending: bool,
    controller_pending: bool,
    exit_required: bool,
    exited: bool,
    cleanup_pending: usize,
}

impl BrowserLifecycle {
    pub fn environment_requested(&mut self) {
        self.environment_pending = true;
        self.exit_required = true;
        self.exited = false;
    }

    pub fn environment_completed(&mut self) {
        self.environment_pending = false;
    }

    pub fn controller_requested(&mut self) {
        self.controller_pending = true;
        self.exit_required = true;
        self.exited = false;
    }

    pub fn controller_callback_started(&mut self) {
        self.controller_pending = true;
    }

    pub fn controller_completed(&mut self) {
        self.controller_pending = false;
    }

    pub fn browser_exited(&mut self) {
        self.exited = true;
    }

    pub fn cleanup_requested(&mut self) {
        self.cleanup_pending += 1;
    }

    pub fn cleanup_completed(&mut self) {
        self.cleanup_pending = self.cleanup_pending.saturating_sub(1);
    }

    pub fn settled(&self) -> bool {
        self.cleanup_pending == 0
            && !self.environment_pending
            && !self.controller_pending
            && (!self.exit_required || self.exited)
    }

    pub fn callbacks_pending(&self) -> bool {
        self.environment_pending || self.controller_pending || self.cleanup_pending != 0
    }

    pub fn pending_stage(&self) -> &'static str {
        if self.environment_pending {
            "environment completion"
        } else if self.controller_pending {
            "controller completion"
        } else if self.cleanup_pending != 0 {
            "private profile deletion"
        } else if self.exit_required && !self.exited {
            "browser process exit"
        } else {
            "none"
        }
    }
}

pub struct ShutdownBudget {
    started: Duration,
    exit_started: Option<Duration>,
}

impl ShutdownBudget {
    pub fn new(now: Duration) -> Self {
        Self {
            started: now,
            exit_started: None,
        }
    }

    pub fn expired(&mut self, lifecycle: &BrowserLifecycle, now: Duration) -> bool {
        if lifecycle.settled() {
            return false;
        }
        if lifecycle.callbacks_pending() {
            now.saturating_sub(self.started) >= Duration::from_secs(30)
        } else {
            let exit_started = *self.exit_started.get_or_insert(now);
            now.saturating_sub(exit_started) >= Duration::from_secs(5)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_controller_callback_preserves_observed_browser_exit() {
        let mut state = BrowserLifecycle::default();
        state.environment_requested();
        state.environment_completed();
        state.browser_exited();
        assert!(state.settled());
        state.controller_callback_started();
        assert!(state.callbacks_pending());
        assert!(!state.settled());
        state.controller_completed();
        assert!(state.settled());
    }

    #[test]
    fn browser_exit_waits_for_all_profile_cleanup_completions() {
        let mut state = BrowserLifecycle::default();
        state.cleanup_requested();
        state.cleanup_requested();
        state.browser_exited();
        assert!(!state.settled());
        assert!(state.callbacks_pending());
        assert_eq!(state.pending_stage(), "private profile deletion");
        state.cleanup_completed();
        assert!(!state.settled());
        state.cleanup_completed();
        assert!(state.settled());
    }

    #[test]
    fn early_close_requires_controller_completion_and_browser_exit() {
        let mut state = BrowserLifecycle::default();
        assert!(state.settled());
        state.environment_requested();
        assert!(!state.settled());
        assert_eq!(state.pending_stage(), "environment completion");
        state.environment_completed();
        assert!(!state.settled());
        state.controller_requested();
        assert_eq!(state.pending_stage(), "controller completion");
        state.controller_completed();
        assert!(!state.settled());
        assert_eq!(state.pending_stage(), "browser process exit");
        state.browser_exited();
        assert!(state.settled());
        assert_eq!(state.pending_stage(), "none");
    }

    #[test]
    fn exit_before_pending_callback_does_not_authorize_cleanup() {
        let mut state = BrowserLifecycle::default();
        state.environment_requested();
        state.browser_exited();
        assert!(!state.settled());
        state.environment_completed();
        state.controller_requested();
        assert!(!state.settled());
        state.browser_exited();
        assert!(!state.settled());
        state.controller_completed();
        assert!(state.settled());
    }

    #[test]
    fn failed_creation_without_observed_exit_remains_uncertain() {
        let mut state = BrowserLifecycle::default();
        state.environment_requested();
        state.environment_completed();
        assert!(!state.settled());
        assert_eq!(state.pending_stage(), "browser process exit");
    }

    #[test]
    fn cold_early_close_gets_initialization_budget_then_bounded_exit_wait() {
        let mut state = BrowserLifecycle::default();
        state.environment_requested();
        let mut budget = ShutdownBudget::new(Duration::ZERO);
        assert!(!budget.expired(&state, Duration::from_secs(6)));
        state.environment_completed();
        state.controller_requested();
        assert!(!budget.expired(&state, Duration::from_secs(29)));
        state.controller_completed();
        assert!(!budget.expired(&state, Duration::from_secs(29)));
        assert!(!budget.expired(&state, Duration::from_secs(33)));
        assert!(budget.expired(&state, Duration::from_secs(34)));
        assert!(!state.settled());
        state.browser_exited();
        assert!(!budget.expired(&state, Duration::from_secs(35)));
        assert!(state.settled());
    }

    #[test]
    fn normal_close_and_never_completed_creation_keep_separate_bounds() {
        let mut state = BrowserLifecycle::default();
        state.environment_requested();
        let mut pending = ShutdownBudget::new(Duration::ZERO);
        assert!(pending.expired(&state, Duration::from_secs(30)));
        state.environment_completed();
        state.controller_requested();
        state.controller_completed();
        let mut closing = ShutdownBudget::new(Duration::ZERO);
        assert!(!closing.expired(&state, Duration::ZERO));
        assert!(closing.expired(&state, Duration::from_secs(5)));
        assert!(!state.settled());
    }

    #[test]
    fn late_controller_creation_gets_a_bounded_shutdown_callback_budget() {
        let mut state = BrowserLifecycle::default();
        state.controller_requested();
        let mut budget = ShutdownBudget::new(Duration::from_secs(3_600));
        assert!(!budget.expired(&state, Duration::from_secs(3_600)));
        assert!(!budget.expired(&state, Duration::from_secs(3_629)));
        assert!(budget.expired(&state, Duration::from_secs(3_630)));
    }

    #[test]
    fn initialization_timeout_does_not_restart_when_shutdown_begins_late() {
        let mut state = BrowserLifecycle::default();
        state.environment_requested();
        let mut budget = ShutdownBudget::new(Duration::ZERO);
        assert!(budget.expired(&state, Duration::from_secs(30)));
        state.environment_completed();
        state.controller_requested();
        state.controller_completed();
        assert!(!budget.expired(&state, Duration::from_secs(30)));
        assert!(budget.expired(&state, Duration::from_secs(35)));
    }
}
