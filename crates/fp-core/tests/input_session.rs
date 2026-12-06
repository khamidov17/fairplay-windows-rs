use fp_core::input::{AccessibilityTool, Modifiers, Reload, key};
use fp_core::input_session::{HookPolicy, InputSession, KeySample, KeyTransition, KeyboardEvent};

fn sample(vk: u8, down: bool, tick: u64, modifiers: Modifiers) -> KeySample {
    KeySample {
        virtual_key: u32::from(vk),
        transition: if down {
            KeyTransition::Down
        } else {
            KeyTransition::Up
        },
        modifiers,
        alt_gr: false,
        tick_ms: tick,
    }
}

#[test]
fn swallowed_chord_repeats_and_release_stay_blocked_after_modifier_release() {
    let mut session = InputSession::default();
    let policy = HookPolicy::default();
    let plain = Modifiers::default();
    assert!(
        session
            .process(sample(key::LWIN, true, 1, plain), policy)
            .swallow
    );
    assert_eq!(
        session
            .process(sample(key::SPACE, true, 2, plain), policy)
            .event,
        Some(KeyboardEvent::InputLanguage { forward: true })
    );
    assert!(
        session
            .process(sample(key::LWIN, false, 3, plain), policy)
            .swallow
    );
    let repeat = session.process(sample(key::SPACE, true, 4, plain), policy);
    assert!(repeat.swallow);
    assert!(repeat.event.is_none());
    assert!(
        session
            .process(sample(key::SPACE, false, 5, plain), policy)
            .swallow
    );
    assert!(
        !session
            .process(sample(key::SPACE, true, 6, plain), policy)
            .swallow
    );
}

#[test]
fn both_windows_keys_are_tracked_independently_and_stale_state_expires() {
    let mut session = InputSession::default();
    let policy = HookPolicy::default();
    let plain = Modifiers::default();
    session.process(sample(key::LWIN, true, 1, plain), policy);
    session.process(sample(key::RWIN, true, 2, plain), policy);
    session.process(sample(key::LWIN, false, 3, plain), policy);
    assert!(
        session
            .process(sample(b'D', true, 4, plain), policy)
            .swallow
    );
    assert!(
        !session
            .process(sample(b'A', true, 1002, plain), policy)
            .swallow
    );
    assert!(
        session
            .process(sample(key::RWIN, false, 1003, plain), policy)
            .swallow
    );
}

#[test]
fn altgr_text_never_opens_exit_but_navigation_stays_blocked() {
    let mut session = InputSession::default();
    let ctrl_alt = Modifiers {
        ctrl: true,
        alt: true,
        ..Modifiers::default()
    };
    let mut event = sample(b'E', true, 1, ctrl_alt);
    event.alt_gr = true;
    let decision = session.process(event, HookPolicy::default());
    assert!(!decision.swallow);
    assert!(decision.event.is_none());
    event.virtual_key = u32::from(key::TAB);
    assert!(session.process(event, HookPolicy::default()).swallow);
    event.virtual_key = u32::from(b'E');
    event.alt_gr = false;
    assert_eq!(
        session.process(event, HookPolicy::default()).event,
        Some(KeyboardEvent::EmergencyExit)
    );
    assert!(
        session
            .process(event, HookPolicy::default())
            .event
            .is_none()
    );
}

#[test]
fn accessibility_and_reverse_language_emit_once_without_reaching_explorer() {
    let mut session = InputSession::default();
    let policy = HookPolicy::default();
    let win_ctrl = Modifiers {
        win: true,
        ctrl: true,
        ..Modifiers::default()
    };
    let narrator = sample(key::RETURN, true, 1, win_ctrl);
    let decision = session.process(narrator, policy);
    assert!(decision.swallow);
    assert_eq!(
        decision.event,
        Some(KeyboardEvent::Accessibility(AccessibilityTool::Narrator))
    );
    assert!(session.process(narrator, policy).event.is_none());
    assert!(
        session
            .process(sample(key::RETURN, false, 2, Modifiers::default()), policy)
            .swallow
    );
    let win_shift = Modifiers {
        win: true,
        shift: true,
        ..Modifiers::default()
    };
    assert_eq!(
        session
            .process(sample(key::SPACE, true, 3, win_shift), policy)
            .event,
        Some(KeyboardEvent::InputLanguage { forward: false })
    );
    let minus = session.process(sample(key::SUBTRACT, true, 4, win_shift), policy);
    assert!(minus.swallow);
    assert!(minus.event.is_none());
}

#[test]
fn reload_is_throttled_and_vpn_policy_blocks_press_and_release() {
    let mut session = InputSession::default();
    let mut policy = HookPolicy {
        native_lock: true,
        reload_allowed: true,
        ..HookPolicy::default()
    };
    let ctrl = Modifiers {
        ctrl: true,
        ..Modifiers::default()
    };
    let decision = session.process(sample(key::F5, true, 0, ctrl), policy);
    assert!(!decision.swallow);
    assert_eq!(decision.event, Some(KeyboardEvent::Reload(Reload::Hard)));
    assert!(
        session
            .process(sample(key::F5, true, 400, ctrl), policy)
            .event
            .is_none()
    );
    assert_eq!(
        session.process(sample(b'R', true, 401, ctrl), policy).event,
        Some(KeyboardEvent::Reload(Reload::Soft))
    );
    policy.reload_allowed = false;
    assert!(
        session
            .process(sample(key::F5, true, 500, ctrl), policy)
            .swallow
    );
    policy.reload_allowed = true;
    assert!(
        session
            .process(sample(key::F5, true, 600, ctrl), policy)
            .swallow
    );
    assert!(
        session
            .process(sample(key::F5, false, 601, ctrl), policy)
            .swallow
    );
    assert!(
        !session
            .process(sample(key::F5, true, 900, ctrl), policy)
            .swallow
    );
}

#[test]
fn stale_missing_release_recovers_and_invalid_keys_cannot_index_state() {
    let mut session = InputSession::default();
    let ctrl = Modifiers {
        ctrl: true,
        ..Modifiers::default()
    };
    let policy = HookPolicy::default();
    assert!(session.process(sample(b'C', true, 0, ctrl), policy).swallow);
    assert!(
        session
            .process(sample(b'C', true, 1499, Modifiers::default()), policy)
            .swallow
    );
    assert!(
        !session
            .process(sample(b'C', true, 2999, Modifiers::default()), policy)
            .swallow
    );
    let mut invalid = sample(b'C', true, 3000, ctrl);
    invalid.virtual_key = u32::MAX;
    assert!(!session.process(invalid, policy).swallow);
    assert!(
        !session
            .process(
                sample(b'C', true, 3001, ctrl),
                HookPolicy {
                    allow_copy_paste: true,
                    ..policy
                }
            )
            .swallow
    );
}
