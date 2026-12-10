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

/// The only answers that give a polite lock the authority to ask apps to quit (owner decision
/// 2026-12-07: apps in the way are closed, never kept; there is no "lock without closing").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreLockChoice {
    /// The student pressed "Close them and lock" for the apps that were listed.
    CloseListed,
    /// No app was in the way, so nothing was asked. Counts only when the listed apps are empty;
    /// with any app listed this answer carries no authority (it is a refusal).
    NothingInTheWay,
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

    /// Stores the answer. Consent (the authority to ask blocked apps to quit, also apps that start
    /// later while the lock is on) exists only after `CloseListed` for a non-empty list, or
    /// `NothingInTheWay` for an empty one. Anything else leaves the lock hands-off.
    pub fn record(&mut self, choice: PreLockChoice, listed: &[ProcessId]) {
        self.reset_consent();
        match choice {
            PreLockChoice::CloseListed if !listed.is_empty() => {
                self.agreed
                    .extend(listed.iter().copied().filter(|id| id.known()));
                self.consent = true;
            }
            PreLockChoice::NothingInTheWay if listed.is_empty() => self.consent = true,
            _ => {}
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

    /// May this process be asked to quit? Always under DKU. Under Polite only after consent, and
    /// only for a process whose identity (pid and start time) is readable: the consent covers
    /// every app the lock itself classifies as blocked, also one that started after the question,
    /// but never a process that cannot be told apart from a reused pid. Never a forced end.
    pub fn may_act(&self, id: ProcessId) -> bool {
        self.policy == ClosePolicy::Dku || (self.consent && id.known())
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
