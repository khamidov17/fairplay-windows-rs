#[derive(Default)]
pub struct BrowserLifecycle {
    environment_pending: bool,
    controller_pending: bool,
    exit_required: bool,
    exited: bool,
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

    pub fn controller_completed(&mut self) {
        self.controller_pending = false;
    }

    pub fn browser_exited(&mut self) {
        self.exited = true;
    }

    pub fn settled(&self) -> bool {
        !self.environment_pending
            && !self.controller_pending
            && (!self.exit_required || self.exited)
    }

    pub fn pending_stage(&self) -> &'static str {
        if self.environment_pending {
            "environment completion"
        } else if self.controller_pending {
            "controller completion"
        } else if self.exit_required && !self.exited {
            "browser process exit"
        } else {
            "none"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
