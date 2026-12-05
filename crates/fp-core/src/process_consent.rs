use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ProcessId {
    pub pid: u32,
    pub started_ticks: u64,
}

impl ProcessId {
    pub fn known(self) -> bool {
        self.pid != 0 && self.started_ticks != 0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClosePolicy {
    #[default]
    Dku,
    Polite,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreLockChoice {
    CloseListed,
    KeepOpen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppAction {
    Keep,
    Close,
    Kill,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessMove {
    Leave,
    KeptOpen,
    AskToClose,
    Kill,
}

#[derive(Debug, Default)]
pub struct ProcessConsent {
    policy: ClosePolicy,
    consent: bool,
    agreed: BTreeSet<ProcessId>,
}

impl ProcessConsent {
    pub fn policy(&self) -> ClosePolicy {
        self.policy
    }

    pub fn set_policy(&mut self, policy: ClosePolicy) {
        if self.policy != policy {
            self.reset_consent();
            self.policy = policy;
        }
    }

    pub fn record(&mut self, choice: PreLockChoice, listed: &[ProcessId]) {
        self.reset_consent();
        if choice == PreLockChoice::CloseListed {
            self.agreed
                .extend(listed.iter().copied().filter(|id| id.known()));
            self.consent = true;
        }
    }

    pub fn consent(&self) -> bool {
        self.consent
    }

    pub fn agreed(&self) -> impl Iterator<Item = ProcessId> + '_ {
        self.agreed.iter().copied()
    }

    pub fn may_force_quit(&self) -> bool {
        self.policy == ClosePolicy::Dku
    }

    pub fn may_act(&self, id: ProcessId) -> bool {
        self.policy == ClosePolicy::Dku || (self.consent && id.known() && self.agreed.contains(&id))
    }

    pub fn may_hide_window(&self, id: ProcessId) -> bool {
        self.may_act(id)
    }

    pub fn decide(&self, action: AppAction, id: ProcessId) -> ProcessMove {
        match (action, self.policy) {
            (AppAction::Keep, _) => ProcessMove::Leave,
            (AppAction::Kill, ClosePolicy::Dku) => ProcessMove::Kill,
            (AppAction::Close, ClosePolicy::Dku) => ProcessMove::AskToClose,
            (_, ClosePolicy::Polite) if self.may_act(id) => ProcessMove::AskToClose,
            (_, ClosePolicy::Polite) => ProcessMove::KeptOpen,
        }
    }

    pub fn reset_consent(&mut self) {
        self.agreed.clear();
        self.consent = false;
    }

    pub fn reset(&mut self) {
        self.reset_consent();
        self.policy = ClosePolicy::Dku;
    }
}
