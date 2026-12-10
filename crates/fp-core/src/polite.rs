//! Polite-lock consent gate (C# `PoliteLock`), on top of the portable decision model in
//! `crate::process_consent`.
//!
//! Under the polite policy nothing is closed, hidden or killed without an explicit answer, and
//! nothing is ever forced. The answer is either "Close them and lock" (apps were in the way) or
//! the lock's own record that nothing was in the way (no question was asked). Either way an app
//! the lock blocks is asked to quit, also one that starts while the lock is on (owner decision
//! 2026-12-07: apps are closed, never kept). Without an answer the lock is hands-off. The default
//! policy (DKU) changes nothing for existing exams.

use crate::process_consent::{
    AppAction, ClosePolicy, PreLockChoice, ProcessConsent, ProcessId, ProcessMove,
};
use std::sync::{Mutex, MutexGuard};

pub const ASK_TITLE: &str = "Close other apps?";
pub const ASK_CLOSE: &str = "Close them and lock";
pub const ASK_CANCEL: &str = "Cancel";
pub const KEPT_OPEN_PREFIX: &str = "kept open by the student: ";

/// An app the lock would close, as listed on the question before the lock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppInWay {
    pub id: ProcessId,
    pub name: String,
}

/// Thread-safe consent state shared by the process guard, the window hider and the orchestrator.
#[derive(Debug, Default)]
pub struct PoliteLock {
    inner: Mutex<ProcessConsent>,
}

impl PoliteLock {
    pub fn new() -> Self {
        Self::default()
    }

    fn state(&self) -> MutexGuard<'_, ProcessConsent> {
        // A poisoned lock still holds a consistent value (every mutation is a single call).
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn policy(&self) -> ClosePolicy {
        self.state().policy()
    }

    /// Changing the policy forgets an earlier answer.
    pub fn set_policy(&self, policy: ClosePolicy) {
        self.state().set_policy(policy);
    }

    pub fn is_polite(&self) -> bool {
        self.policy() == ClosePolicy::Polite
    }

    pub fn may_force_quit(&self) -> bool {
        self.state().may_force_quit()
    }

    pub fn asks_first(&self) -> bool {
        self.is_polite()
    }

    /// The student said yes to closing the listed apps.
    pub fn consent(&self) -> bool {
        self.state().consent()
    }

    /// The apps that were listed when the student agreed (for the pre-lock close). A copy.
    pub fn agreed(&self) -> Vec<ProcessId> {
        self.state().agreed().collect()
    }

    /// Stores the answer. See [`ProcessConsent::record`]: only `CloseListed` for listed apps, or
    /// `NothingInTheWay` with none listed, gives the lock the authority to ask apps to quit; a
    /// process without a readable start time is never acted on.
    pub fn record(&self, choice: PreLockChoice, listed: &[AppInWay]) {
        let ids: Vec<ProcessId> = listed.iter().map(|app| app.id).collect();
        self.state().record(choice, &ids);
    }

    /// Forgets the answer (Cancel, no answer, the end of the lock).
    pub fn reset_consent(&self) {
        self.state().reset_consent();
    }

    /// The end of a lock: the answer is forgotten and the policy is back to the default.
    pub fn reset(&self) {
        self.state().reset();
    }

    /// May this process be asked to quit? Always under DKU; under Polite only with consent and a
    /// readable process identity.
    pub fn may_act(&self, id: ProcessId) -> bool {
        self.state().may_act(id)
    }

    /// DKU: exactly the old behaviour. Polite: never Kill; an agreed process is asked to close,
    /// any other process that would have been closed or killed is only reported.
    pub fn decide(&self, action: AppAction, id: ProcessId) -> ProcessMove {
        self.state().decide(action, id)
    }

    /// May the lock hide this process's windows? Always under DKU; under Polite only with consent
    /// and a readable process identity.
    pub fn may_hide_window(&self, id: ProcessId) -> bool {
        self.state().may_hide_window(id)
    }
}

/// The text of the question before the lock.
pub fn ask_text(names: &[&str]) -> String {
    format!(
        "To lock this PC, these apps must be closed: {}. Each app is asked to quit and may ask you to save. FairPlay never forces an app to quit, so nothing you did not save is lost.",
        names.join(", ")
    )
}

/// The teacher-facing text for an app the student kept open under the polite policy.
pub fn kept_open_text(name: &str) -> String {
    format!("{KEPT_OPEN_PREFIX}{name}")
}

/// The apps for the question, sorted by name (case-insensitive), one per process.
pub fn listing(found: &[AppInWay]) -> Vec<AppInWay> {
    let mut unique: Vec<AppInWay> = Vec::new();
    for app in found {
        if !unique.iter().any(|seen| seen.id == app.id) {
            unique.push(app.clone());
        }
    }
    unique.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.id.pid.cmp(&b.id.pid))
    });
    unique
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(pid: u32, start: u64) -> ProcessId {
        ProcessId {
            pid,
            started_ticks: start,
        }
    }
    fn app(pid: u32, start: u64, name: &str) -> AppInWay {
        AppInWay {
            id: id(pid, start),
            name: name.into(),
        }
    }
    const ALL: [AppAction; 3] = [AppAction::Keep, AppAction::Kill, AppAction::Close];

    fn polite() -> PoliteLock {
        let p = PoliteLock::new();
        p.set_policy(ClosePolicy::Polite);
        p
    }

    #[test]
    fn dku_default_behaves_as_before() {
        let p = PoliteLock::new();
        assert!(
            p.policy() == ClosePolicy::Dku
                && !p.consent()
                && p.agreed().is_empty()
                && !p.is_polite()
        );
        assert!(p.may_force_quit() && !p.asks_first());
        let x = id(5, 50);
        assert_eq!(p.decide(AppAction::Kill, x), ProcessMove::Kill);
        assert_eq!(p.decide(AppAction::Close, x), ProcessMove::AskToClose);
        assert_eq!(p.decide(AppAction::Keep, x), ProcessMove::Leave);
        assert!(p.may_act(x) && p.may_act(id(1, 0)));
    }

    #[test]
    fn polite_without_consent_acts_on_nothing() {
        let p = polite();
        assert!(!p.may_force_quit() && p.asks_first());
        for a in [AppAction::Kill, AppAction::Close] {
            assert_eq!(p.decide(a, id(5, 50)), ProcessMove::KeptOpen);
        }
        assert_eq!(p.decide(AppAction::Keep, id(5, 50)), ProcessMove::Leave);
        assert!(!p.may_act(id(5, 50)));
    }

    #[test]
    fn nothing_in_the_way_is_not_an_answer_when_apps_are_listed() {
        // There is no "lock without closing": with an app listed, the only answer that gives
        // authority is CloseListed. NothingInTheWay with a listed app is a refusal.
        let p = polite();
        p.record(PreLockChoice::NothingInTheWay, &[app(5, 50, "x")]);
        assert!(!p.consent() && p.agreed().is_empty());
        assert_eq!(p.decide(AppAction::Close, id(5, 50)), ProcessMove::KeptOpen);
        // "Close them" with nothing listed carries no authority either.
        p.record(PreLockChoice::CloseListed, &[]);
        assert!(!p.consent());
        assert!(!p.may_act(id(5, 50)));
    }

    #[test]
    fn nothing_in_the_way_gives_authority_for_apps_that_start_later() {
        let p = polite();
        p.record(PreLockChoice::NothingInTheWay, &[]);
        assert!(p.consent() && p.agreed().is_empty());
        // An app that starts while the lock is on is asked to quit, never forced.
        assert_eq!(
            p.decide(AppAction::Close, id(40, 4000)),
            ProcessMove::AskToClose
        );
        assert_eq!(
            p.decide(AppAction::Kill, id(41, 4100)),
            ProcessMove::AskToClose
        );
        assert_eq!(p.decide(AppAction::Keep, id(42, 4200)), ProcessMove::Leave);
        assert!(!p.may_force_quit());
        // A process whose identity cannot be read is never acted on.
        assert!(!p.may_act(id(43, 0)) && !p.may_act(id(0, 4300)));
        assert_eq!(p.decide(AppAction::Close, id(43, 0)), ProcessMove::KeptOpen);
    }

    #[test]
    fn polite_with_yes_covers_listed_and_later_started_apps_and_never_forces() {
        let p = polite();
        p.record(
            PreLockChoice::CloseListed,
            &[app(11, 100, "A"), app(12, 200, "B")],
        );
        let mut agreed = p.agreed();
        agreed.sort();
        assert_eq!(agreed, vec![id(11, 100), id(12, 200)]);
        assert!(p.consent());
        assert_eq!(
            p.decide(AppAction::Close, id(11, 100)),
            ProcessMove::AskToClose
        );
        assert_eq!(
            p.decide(AppAction::Kill, id(12, 200)),
            ProcessMove::AskToClose
        );
        // an app that started after the question is covered by the same answer
        assert_eq!(
            p.decide(AppAction::Close, id(13, 300)),
            ProcessMove::AskToClose
        );
        assert_eq!(
            p.decide(AppAction::Kill, id(13, 300)),
            ProcessMove::AskToClose
        );
        for a in ALL {
            for pid in [11u32, 12, 13] {
                assert_ne!(
                    p.decide(a, id(pid, u64::from(pid) * 100)),
                    ProcessMove::Kill
                );
            }
        }
    }

    #[test]
    fn unreadable_start_time_is_never_acted_on() {
        let p = polite();
        p.record(PreLockChoice::CloseListed, &[app(7, 0, "no start time")]);
        assert!(p.agreed().is_empty() && !p.may_act(id(7, 0)));
        assert_eq!(p.decide(AppAction::Close, id(7, 0)), ProcessMove::KeptOpen);
    }

    #[test]
    fn answers_are_forgotten_on_reset_paths() {
        let p = polite();
        let listed = [app(11, 100, "A")];
        p.record(PreLockChoice::CloseListed, &listed);
        p.record(PreLockChoice::NothingInTheWay, &listed);
        assert!(!p.consent() && p.agreed().is_empty());
        p.record(PreLockChoice::CloseListed, &listed);
        p.reset_consent();
        assert!(!p.consent() && p.agreed().is_empty());
        p.record(PreLockChoice::CloseListed, &listed);
        p.set_policy(ClosePolicy::Dku);
        assert!(!p.consent() && p.agreed().is_empty());
        p.set_policy(ClosePolicy::Polite);
        p.record(PreLockChoice::CloseListed, &listed);
        p.set_policy(ClosePolicy::Polite);
        assert!(p.consent() && p.agreed().len() == 1);
        p.reset();
        assert!(!p.consent() && p.agreed().is_empty() && p.policy() == ClosePolicy::Dku);
        // the empty answer is forgotten the same way
        let q = polite();
        q.record(PreLockChoice::NothingInTheWay, &[]);
        q.reset_consent();
        assert!(!q.consent() && !q.may_act(id(1, 10)));
    }

    #[test]
    fn agreed_is_a_copy() {
        let p = polite();
        let snapshot = p.agreed();
        p.record(PreLockChoice::CloseListed, &[app(1, 10, "x")]);
        assert!(snapshot.is_empty() && p.agreed().len() == 1);
    }

    #[test]
    fn windows_are_hidden_only_with_consent_under_polite() {
        let (a, b, unreadable) = (id(100, 5000), id(200, 6000), id(300, 0));
        let dku = PoliteLock::new();
        assert!(
            dku.may_hide_window(a) && dku.may_hide_window(b) && dku.may_hide_window(unreadable)
        );
        let p = polite();
        assert!(!p.may_hide_window(a) && !p.may_hide_window(b));
        p.record(PreLockChoice::NothingInTheWay, &[app(100, 5000, "Notepad")]);
        assert!(!p.may_hide_window(a));
        p.record(PreLockChoice::CloseListed, &[app(100, 5000, "Notepad")]);
        assert!(p.may_hide_window(a));
        // the same answer covers a window of an app that started later, but never an
        // unreadable identity
        assert!(p.may_hide_window(b) && !p.may_hide_window(unreadable));
        p.reset();
        assert!(!p.is_polite() && p.may_hide_window(b) && p.agreed().is_empty());
        let c = polite();
        c.record(PreLockChoice::CloseListed, &[app(100, 5000, "Notepad")]);
        c.reset_consent();
        assert!(!c.may_hide_window(a));
        assert!(kept_open_text("Notepad").starts_with(KEPT_OPEN_PREFIX));
    }

    #[test]
    fn listing_and_texts() {
        let list = listing(&[
            app(3, 1, "zebra"),
            app(1, 1, "Alpha"),
            app(3, 1, "zebra"),
            app(2, 1, "alpha"),
        ]);
        assert_eq!(
            list.iter().map(|a| a.id.pid).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        assert!(ask_text(&["Notes", "Mail"]).contains("Notes, Mail"));
        assert!(ask_text(&["Notes"]).contains("never forces"));
        assert_eq!(kept_open_text("Notes"), "kept open by the student: Notes");
        assert!(
            ASK_TITLE == "Close other apps?"
                && ASK_CLOSE == "Close them and lock"
                && ASK_CANCEL == "Cancel"
        );
    }
}
