use fp_core::process_consent::{
    AppAction, ClosePolicy, PreLockChoice, ProcessConsent, ProcessId, ProcessMove,
};
use fp_core::process_policy::*;
use serde_json::json;

fn decision(name: &str, original: Option<&str>, window: bool, allowed: &str) -> AppAction {
    decide(
        name,
        original,
        window,
        &AllowedApps::parse(allowed),
        &[],
        None,
    )
}

#[test]
fn all_baseline_lists_have_exact_category_and_keep_precedence() {
    for (entries, kind) in [
        (REMOTE_CONTROL, Kind::RemoteControl),
        (SCREEN_CAPTURE, Kind::ScreenCapture),
        (MEETING_SHARE, Kind::ScreenCapture),
        (AI_ASSISTANTS, Kind::Ai),
        (LAUNCHERS, Kind::Launcher),
        (MESSAGING, Kind::Messaging),
        (VIRTUAL_MACHINES, Kind::Vm),
    ] {
        for name in entries {
            let spelling = format!(" {}.EXE ", name.to_uppercase());
            assert_eq!(match_kind(&spelling), kind, "{name}");
            assert!(is_denied(&spelling));
            assert_eq!(decision(&spelling, None, false, "[]"), AppAction::Kill);
        }
    }
    for entries in [SYSTEM_KEEP, ACCESSIBILITY_KEEP, VPN_KEEP] {
        for name in entries {
            assert!(is_kept(name, &[]));
            assert!(!is_denied(name));
            assert_eq!(decision(name, None, true, "[]"), AppAction::Keep);
        }
    }
    for name in THIRD_PARTY_IME {
        assert!(is_third_party_ime(name));
        assert!(!is_denied(name));
    }
    for name in [
        "Obsidian",
        "mobsync",
        "Outline",
        "QQPinyin",
        "swgedit",
        "svchost_anydesk",
        "action",
        "flow",
    ] {
        assert!(!is_denied(name), "{name}");
    }
    assert!(!is_kept("swgedit", &[]));
    assert!(!is_third_party_ime("ChsIME"));
    assert!(is_third_party_ime("sogou_unlisted_helper.exe"));
}

#[test]
fn denied_original_file_cannot_hide_behind_kept_teacher_or_development_name() {
    for name in ["notes", "explorer", "excel", "code"] {
        assert_eq!(
            decision(name, Some("AnyDesk.exe"), true, r#"["excel"]"#),
            AppAction::Kill
        );
        assert_eq!(
            decide(
                name,
                Some("AnyDesk.exe"),
                false,
                &AllowedApps::default(),
                &["notes", "code"],
                Some(&DevelopmentKeeps::from_explicit_extra("anydesk"))
            ),
            AppAction::Kill
        );
    }
    assert_eq!(
        decision("anydesk", None, true, r#"["anydesk"]"#),
        AppAction::Kill
    );
}

#[test]
fn window_background_teacher_and_development_decisions_follow_source() {
    let teacher = r#"["excel", "calc"]"#;
    for (name, original, window, expected) in [
        ("notepad", None, true, AppAction::Close),
        ("WINWORD", None, true, AppAction::Close),
        ("notepad", None, false, AppAction::Keep),
        ("OneDrive", None, false, AppAction::Keep),
        ("EXCEL.EXE", None, true, AppAction::Keep),
        ("excel_x64", Some("Excel.exe"), true, AppAction::Keep),
        ("", None, true, AppAction::Keep),
    ] {
        assert_eq!(decision(name, original, window, teacher), expected);
    }
    for name in DEV_KEEP {
        assert_eq!(
            decide(
                name,
                None,
                true,
                &AllowedApps::default(),
                &[],
                Some(&DevelopmentKeeps::from_explicit_extra(""))
            ),
            AppAction::Keep
        );
        assert_eq!(decision(name, None, true, "[]"), AppAction::Close);
    }
    let dev = DevelopmentKeeps::from_explicit_extra("MyTool.exe, ,other");
    assert_eq!(
        decide(
            "mytool",
            None,
            true,
            &AllowedApps::default(),
            &[],
            Some(&dev)
        ),
        AppAction::Keep
    );
    assert_eq!(decision("mytool", None, true, "[]"), AppAction::Close);
}

#[test]
fn teacher_never_allows_browsers_or_terminals_even_when_renamed_as_allowed_app() {
    for original in NEVER_ALLOWED {
        assert_eq!(
            decision(original, Some("excel.exe"), true, r#"["excel"]"#),
            AppAction::Close
        );
        assert_eq!(
            decision("excel", Some(original), true, r#"["excel"]"#),
            AppAction::Close
        );
    }
}

#[test]
fn teacher_parser_bounds_hostile_arrays_and_rejects_non_names() {
    let parsed = AllowedApps::parse(
        r#"["com.microsoft.Excel","EXCEL","com.apple.calculator","CalculatorApp","calc.exe",1,null,true,{"windows":["excel"]},["notepad"],"anydesk","cmd","chrome","ex/cel","..\\x","a*b","", "  ","  notepad.EXE  "]"#,
    );
    assert_eq!(
        parsed.names().collect::<Vec<_>>(),
        ["calc", "calculatorapp", "excel", "notepad"]
    );
    for raw in ["[", "{}", "\"excel\""] {
        assert_eq!(AllowedApps::parse(raw), AllowedApps::default());
    }
    assert_eq!(
        AllowedApps::parse(r#"["excel .exe"]"#),
        AllowedApps::default()
    );
    let lengths = json!(["a".repeat(65), "b".repeat(64)]);
    assert_eq!(
        AllowedApps::from_value(&lengths)
            .names()
            .collect::<Vec<_>>(),
        ["b".repeat(64)]
    );
    let many = json!((0..80).map(|i| format!("app{i}")).collect::<Vec<_>>());
    assert_eq!(AllowedApps::from_value(&many).names().count(), 50);
    let mut late = vec![json!(null); 200];
    late.push(json!("excel"));
    assert_eq!(
        AllowedApps::from_value(&json!(late)),
        AllowedApps::default()
    );
    let too_big = format!("[{}]", " ".repeat(65_536));
    assert_eq!(AllowedApps::parse(&too_big), AllowedApps::default());
}

#[test]
fn teacher_list_cannot_widen_or_clear_after_first_nonempty_locked_list() {
    let mut teacher = TeacherAllowedApps::default();
    assert!(teacher.update(AllowedApps::parse(r#"["excel"]"#), false));
    assert!(teacher.update(AllowedApps::parse(r#"["notepad"]"#), false));
    assert!(!teacher.update(AllowedApps::parse(r#"["notepad","winword"]"#), true));
    assert!(!teacher.update(AllowedApps::default(), true));
    assert_eq!(teacher.current().names().collect::<Vec<_>>(), ["notepad"]);
    teacher.clear();
    assert!(teacher.update(AllowedApps::default(), true));
    assert!(teacher.update(AllowedApps::parse(r#"["calc"]"#), true));
    assert!(!teacher.update(AllowedApps::parse(r#"["excel"]"#), true));
}

#[test]
fn readable_names_and_close_list_are_bounded_deduplicated_sorted_and_close_only() {
    assert_eq!(
        friendly_name("EXCEL", Some(" Microsoft Excel "), Some("Microsoft Office")),
        "Microsoft Excel"
    );
    assert_eq!(friendly_name("foo", Some(" "), Some("Foo Pro")), "Foo Pro");
    assert_eq!(friendly_name(" notepad ", None, None), "notepad");
    assert_eq!(friendly_name("x", Some(&"d".repeat(100)), None).len(), 80);
    assert_eq!(
        friendly_name("x", Some(&"🙂".repeat(50)), None)
            .encode_utf16()
            .count(),
        80
    );
    assert_eq!(
        apps_to_close([
            ("Notepad", AppAction::Close),
            ("Microsoft Excel", AppAction::Close),
            ("notepad", AppAction::Close),
            ("AnyDesk", AppAction::Kill),
            ("Explorer", AppAction::Keep),
            ("", AppAction::Close),
            ("  Word ", AppAction::Close),
        ]),
        ["Microsoft Excel", "Notepad", "Word"]
    );
}

#[test]
fn uwp_visible_frame_counts_app_children_but_other_window_children_do_not() {
    let children = [
        (300, CORE_WINDOW_CLASS.into()),
        (400, "Other".into()),
        (100, CORE_WINDOW_CLASS.into()),
        (0, CORE_WINDOW_CLASS.into()),
    ];
    assert_eq!(
        window_owner_pids(100, FRAME_CLASS, &children)
            .into_iter()
            .collect::<Vec<_>>(),
        [100, 300]
    );
    assert_eq!(
        window_owner_pids(5, "Notepad", &children)
            .into_iter()
            .collect::<Vec<_>>(),
        [5]
    );
    assert!(window_owner_pids(0, "Unknown", &[]).is_empty());
}

#[test]
fn polite_connect_consent_still_overrides_every_non_keep_action_without_force() {
    let id = ProcessId {
        pid: 1,
        started_ticks: 2,
    };
    let mut consent = ProcessConsent::default();
    consent.set_policy(ClosePolicy::Polite);
    let action = decision("AnyDesk", None, false, "[]");
    assert_eq!(consent.decide(action, id), ProcessMove::KeptOpen);
    consent.record(PreLockChoice::CloseListed, &[id]);
    assert_eq!(consent.decide(action, id), ProcessMove::AskToClose);
    assert!(!consent.may_force_quit());
}
