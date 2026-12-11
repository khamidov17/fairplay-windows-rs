use fp_core::input::{key::*, *};

fn modifiers(bits: u8) -> Modifiers {
    Modifiers {
        ctrl: bits & 1 != 0,
        alt: bits & 2 != 0,
        shift: bits & 4 != 0,
        win: bits & 8 != 0,
    }
}

#[test]
fn windows_escape_chords_and_screenshots_are_blocked() {
    for bits in 0..16 {
        let mods = modifiers(bits);
        for key in [LWIN, RWIN, APPS, SNAPSHOT] {
            assert!(should_swallow(key, mods, true, false, false));
        }
        if mods.alt {
            for key in [TAB, ESCAPE, SPACE, F1, 0x73, F24] {
                assert!(should_swallow(key, mods, true, false, false));
            }
        }
        if mods.ctrl {
            assert!(should_swallow(ESCAPE, mods, true, false, false));
        }
        if mods.win {
            for key in *b"DERVGSL" {
                assert!(should_swallow(key, mods, true, false, false));
            }
        }
    }
}

/// Mac parity (docs/mac-parity-1212.md): the six per-user policy values (Task Manager, lock, change password,
/// Win keys, logoff, shutdown) are best effort, like Mac's kiosk presentation options; the keyboard hook is the
/// part a lock cannot do without. It already covers the Win keys and Ctrl+Shift+Esc whatever the other flags say.
#[test]
fn the_hook_covers_what_the_unwritable_policy_values_would_have() {
    let ctrl_shift = modifiers(1 | 4);
    for (copy_paste, native, reload) in [
        (false, false, false),
        (true, false, false),
        (true, true, true),
    ] {
        assert!(should_swallow(
            ESCAPE, ctrl_shift, copy_paste, native, reload
        ));
        assert!(should_swallow(
            ESCAPE,
            modifiers(1),
            copy_paste,
            native,
            reload
        ));
        assert!(should_swallow(
            LWIN,
            modifiers(0),
            copy_paste,
            native,
            reload
        ));
        assert!(should_swallow(
            RWIN,
            modifiers(0),
            copy_paste,
            native,
            reload
        ));
        assert!(should_swallow(
            b'D',
            modifiers(8),
            copy_paste,
            native,
            reload
        ));
        assert!(should_swallow(
            b'L',
            modifiers(8),
            copy_paste,
            native,
            reload
        ));
    }
}

#[test]
fn clipboard_policy_covers_legacy_chords_and_preserves_typing() {
    for key in [b'C', b'V', b'X', INSERT] {
        assert!(should_swallow(key, modifiers(1), false, false, false));
        assert!(!should_swallow(key, modifiers(1), true, false, false));
    }
    for key in [INSERT, DELETE] {
        assert!(should_swallow(key, modifiers(4), false, false, false));
        assert!(!should_swallow(key, modifiers(4), true, false, false));
    }
    assert!(!should_swallow(b'A', modifiers(1), false, false, false));
    for key in b'A'..=b'Z' {
        assert!(!should_swallow(key, modifiers(0), false, false, false));
    }
    for key in F1..=F24 {
        assert!(!should_swallow(key, modifiers(0), false, false, false));
    }
}

#[test]
fn accessibility_and_language_chords_are_identifiable_for_dispatch() {
    assert_eq!(
        accessibility_tool(RETURN, modifiers(9)),
        Some(AccessibilityTool::Narrator)
    );
    assert_eq!(
        accessibility_tool(b'O', modifiers(9)),
        Some(AccessibilityTool::OnScreenKeyboard)
    );
    assert_eq!(
        accessibility_tool(ADD, modifiers(8)),
        Some(AccessibilityTool::Magnifier)
    );
    assert!(accessibility_shortcut(SUBTRACT, modifiers(8)));
    assert_eq!(accessibility_tool(SUBTRACT, modifiers(8)), None);
    assert_eq!(input_language_step(SPACE, modifiers(8)), 1);
    assert_eq!(input_language_step(SPACE, modifiers(12)), -1);
    assert_eq!(input_language_step(SPACE, modifiers(9)), 0);
    assert_eq!(input_language_step(SPACE, modifiers(10)), 0);
    assert_eq!(next_layout_index(3, 2, true), Some(0));
    assert_eq!(next_layout_index(3, 0, false), Some(2));
    assert_eq!(next_layout_index(3, -1, false), Some(0));
    assert_eq!(next_layout_index(1, 0, true), None);
}

#[test]
fn native_reload_respects_vpn_window_and_modifiers() {
    for (key, bits, expected) in [
        (F5, 0, Reload::Soft),
        (F5, 1, Reload::Hard),
        (b'R', 1, Reload::Soft),
        (b'R', 5, Reload::Hard),
    ] {
        assert_eq!(reload_shortcut(key, modifiers(bits)), Some(expected));
        assert!(!should_swallow(key, modifiers(bits), false, true, true));
        assert!(should_swallow(key, modifiers(bits), false, true, false));
    }
    for bits in [2, 3, 8, 9, 15] {
        for key in [F5, b'R'] {
            assert!(reload_shortcut(key, modifiers(bits)).is_none());
            assert!(should_swallow(key, modifiers(bits), true, true, true));
        }
    }
    assert!(!should_swallow(b'R', modifiers(4), false, true, false));
    assert!(should_swallow(F5, modifiers(4), false, true, true));
}

#[test]
fn alt_gr_does_not_trigger_exit_or_bypass_hard_chords() {
    let ctrl_alt = modifiers(3);
    assert!(emergency_exit(b'E', ctrl_alt));
    assert!(!emergency_exit(b'E', ctrl_alt.for_alt_gr(b'E', true)));
    assert!(!should_swallow(
        b'C',
        ctrl_alt.for_alt_gr(b'C', true),
        false,
        false,
        false
    ));
    for key in [TAB, ESCAPE, SPACE, 0x73] {
        assert!(should_swallow(
            key,
            ctrl_alt.for_alt_gr(key, true),
            true,
            false,
            false
        ));
    }
}

#[test]
fn swallowed_press_keeps_repeats_and_release_blocked_after_modifier_release() {
    let mut held = SwallowedKeys::default();
    assert!(held.swallow(SPACE, 100));
    assert!(held.is_held_repeat(SPACE, 500));
    assert!(!held.swallow(SPACE, 700));
    assert!(held.release(SPACE));
    assert!(!held.release(SPACE));
    assert!(held.swallow(LWIN, 1000));
    assert!(!held.is_held_repeat(LWIN, 2500));
    assert!(held.swallow(LWIN, 2501));
    held.clear();
    assert!(!held.release(LWIN));
}
