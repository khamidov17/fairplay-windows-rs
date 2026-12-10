use fp_core::process_consent::{
    AppAction, ClosePolicy, PreLockChoice, ProcessConsent, ProcessId, ProcessMove,
};

fn id(pid: u32, started_ticks: u64) -> ProcessId {
    ProcessId { pid, started_ticks }
}

fn polite() -> ProcessConsent {
    let mut policy = ProcessConsent::default();
    policy.set_policy(ClosePolicy::Polite);
    policy
}

#[test]
fn dku_preserves_force_and_close_policy_without_consent() {
    let policy = ProcessConsent::default();
    assert_eq!(policy.policy(), ClosePolicy::Dku);
    assert!(!policy.consent());
    assert_eq!(policy.agreed().count(), 0);
    assert!(policy.may_force_quit());
    assert!(policy.may_act(id(5, 0)));
    assert_eq!(
        policy.decide(AppAction::Keep, id(5, 50)),
        ProcessMove::Leave
    );
    assert_eq!(
        policy.decide(AppAction::Close, id(5, 50)),
        ProcessMove::AskToClose
    );
    assert_eq!(policy.decide(AppAction::Kill, id(5, 50)), ProcessMove::Kill);
}

#[test]
fn no_answer_or_a_refused_nothing_in_the_way_never_closes_kills_or_hides() {
    let mut policy = polite();
    // There is no "lock without closing": NothingInTheWay with an app listed carries no authority.
    for choice in [None, Some(PreLockChoice::NothingInTheWay)] {
        if let Some(choice) = choice {
            policy.record(choice, &[id(5, 50)]);
        }
        assert!(!policy.consent());
        assert!(!policy.may_force_quit());
        assert!(!policy.may_hide_window(id(5, 50)));
        assert_eq!(
            policy.decide(AppAction::Keep, id(5, 50)),
            ProcessMove::Leave
        );
        for action in [AppAction::Close, AppAction::Kill] {
            assert_eq!(policy.decide(action, id(5, 50)), ProcessMove::KeptOpen);
        }
    }
    // "Close them" with no app listed is not an answer either.
    policy.record(PreLockChoice::CloseListed, &[]);
    assert!(!policy.consent() && !policy.may_act(id(5, 50)));
}

#[test]
fn nothing_in_the_way_asks_later_blocked_apps_to_quit_and_never_forces() {
    let mut policy = polite();
    policy.record(PreLockChoice::NothingInTheWay, &[]);
    assert!(policy.consent());
    assert_eq!(policy.agreed().count(), 0);
    assert!(!policy.may_force_quit());
    for action in [AppAction::Close, AppAction::Kill] {
        assert_eq!(policy.decide(action, id(40, 4000)), ProcessMove::AskToClose);
    }
    assert_eq!(
        policy.decide(AppAction::Keep, id(40, 4000)),
        ProcessMove::Leave
    );
    // An unreadable identity is never acted on.
    assert_eq!(
        policy.decide(AppAction::Close, id(40, 0)),
        ProcessMove::KeptOpen
    );
}

#[test]
fn yes_covers_listed_and_later_apps_with_a_readable_identity_and_never_forces() {
    let mut policy = polite();
    policy.record(
        PreLockChoice::CloseListed,
        &[id(11, 100), id(12, 200), id(11, 100)],
    );
    assert!(policy.consent());
    assert_eq!(
        policy.agreed().collect::<Vec<_>>(),
        vec![id(11, 100), id(12, 200)]
    );
    for process in [id(11, 100), id(12, 200), id(11, 101), id(13, 300)] {
        assert!(policy.may_act(process));
        assert!(policy.may_hide_window(process));
        assert!(!policy.may_force_quit());
        for action in [AppAction::Keep, AppAction::Close, AppAction::Kill] {
            let movement = policy.decide(action, process);
            assert_ne!(movement, ProcessMove::Kill);
            assert_eq!(
                movement,
                if action == AppAction::Keep {
                    ProcessMove::Leave
                } else {
                    ProcessMove::AskToClose
                }
            );
        }
    }
}

#[test]
fn missing_creation_time_or_zero_pid_is_never_acted_on() {
    let mut policy = polite();
    policy.record(PreLockChoice::CloseListed, &[id(7, 0), id(0, 10)]);
    assert_eq!(policy.agreed().count(), 0);
    assert!(!policy.may_act(id(7, 0)));
    assert!(!policy.may_act(id(0, 10)));
    assert!(!policy.may_hide_window(id(7, 0)));
}

#[test]
fn consent_is_forgotten_on_new_answer_policy_change_and_release() {
    let mut policy = polite();
    policy.record(PreLockChoice::CloseListed, &[id(11, 100)]);
    policy.record(PreLockChoice::NothingInTheWay, &[id(11, 100)]);
    assert!(!policy.may_act(id(11, 100)));
    policy.record(PreLockChoice::CloseListed, &[id(11, 100)]);
    policy.reset_consent();
    assert!(!policy.may_act(id(11, 100)));
    policy.record(PreLockChoice::CloseListed, &[id(11, 100)]);
    policy.set_policy(ClosePolicy::Dku);
    policy.set_policy(ClosePolicy::Polite);
    assert!(!policy.may_act(id(11, 100)));
    policy.record(PreLockChoice::NothingInTheWay, &[]);
    policy.set_policy(ClosePolicy::Polite);
    assert!(policy.may_act(id(11, 100)));
    policy.reset();
    assert_eq!(policy.policy(), ClosePolicy::Dku);
    assert!(!policy.consent());
    assert_eq!(policy.agreed().count(), 0);
}
