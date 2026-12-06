use fp_core::mouse::{Button, Counts, MouseSession, Sample, Transition};

fn sample(button: Option<Button>, transition: Transition, injected: bool) -> Sample {
    Sample {
        button,
        transition,
        injected,
    }
}

#[test]
fn locked_middle_and_both_side_buttons_are_blocked_on_all_transitions() {
    for button in [Button::Middle, Button::SideOne, Button::SideTwo] {
        let mut session = MouseSession::default();
        for transition in [Transition::Down, Transition::DoubleClick, Transition::Up] {
            assert!(session.observe(sample(Some(button), transition, false), true));
        }
        assert_eq!(
            session.counts(),
            Counts {
                synthetic: 0,
                blocked_down: 1
            }
        );
    }
}

#[test]
fn ordinary_pointer_activity_and_unlocked_buttons_remain_usable() {
    let mut session = MouseSession::default();
    for locked in [false, true] {
        for transition in [
            Transition::Down,
            Transition::Up,
            Transition::DoubleClick,
            Transition::Other,
        ] {
            assert!(!session.observe(sample(None, transition, false), locked));
        }
    }
    for button in [Button::Middle, Button::SideOne, Button::SideTwo] {
        for transition in [
            Transition::Down,
            Transition::Up,
            Transition::DoubleClick,
            Transition::Other,
        ] {
            assert!(!session.observe(sample(Some(button), transition, false), false));
        }
    }
    assert_eq!(session.counts(), Counts::default());
}

#[test]
fn swallowed_down_tracks_each_release_across_policy_changes() {
    let mut session = MouseSession::default();
    for button in [Button::Middle, Button::SideOne, Button::SideTwo] {
        assert!(session.observe(sample(Some(button), Transition::Down, false), true));
    }
    for button in [Button::SideTwo, Button::Middle, Button::SideOne] {
        assert!(session.observe(sample(Some(button), Transition::Up, false), false));
        assert!(!session.observe(sample(Some(button), Transition::Up, false), false));
    }
    assert_eq!(session.counts().blocked_down, 3);
}

#[test]
fn injection_counts_every_event_without_changing_the_button_policy() {
    let mut session = MouseSession::default();
    assert!(!session.observe(sample(None, Transition::Other, true), true));
    assert!(!session.observe(sample(Some(Button::Middle), Transition::Down, true), false));
    assert!(session.observe(sample(Some(Button::SideOne), Transition::Down, true), true));
    assert!(session.observe(sample(Some(Button::SideOne), Transition::Up, true), true));
    assert_eq!(
        session.counts(),
        Counts {
            synthetic: 4,
            blocked_down: 1
        }
    );
}

#[test]
fn isolated_double_click_retains_its_release_without_counting_a_down() {
    let mut session = MouseSession::default();
    for button in [
        Button::Middle,
        Button::SideOne,
        Button::SideTwo,
        Button::OtherSide,
    ] {
        assert!(session.observe(sample(Some(button), Transition::DoubleClick, false), true));
        assert!(session.observe(sample(Some(button), Transition::Up, false), false));
        assert!(!session.observe(sample(Some(button), Transition::Up, false), false));
    }
    assert_eq!(session.counts(), Counts::default());
}
