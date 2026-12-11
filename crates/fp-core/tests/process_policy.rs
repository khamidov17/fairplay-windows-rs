use fp_core::process_consent::{
    AppAction, ClosePolicy, PreLockChoice, ProcessConsent, ProcessId, ProcessMove,
};
use fp_core::process_policy::*;
use fp_core::process_trust::{Identity, Trust};
use serde_json::json;

fn unverified() -> Identity {
    Identity::default()
}

/// The identity a keep-listed name has to prove.
fn proven(name: &str) -> Identity {
    Identity {
        trust: required_trust(name).unwrap_or_default(),
        newcomer: false,
    }
}

fn decision(name: &str, original: Option<&str>, window: bool, allowed: &str) -> AppAction {
    decide(
        name,
        original,
        window,
        &AllowedApps::parse(allowed),
        &[],
        None,
        unverified(),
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
            assert_eq!(
                decide(
                    name,
                    None,
                    true,
                    &AllowedApps::default(),
                    &[],
                    None,
                    proven(name)
                ),
                AppAction::Keep,
                "{name}"
            );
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
                Some(&DevelopmentKeeps::from_explicit_extra("anydesk")),
                proven(name)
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
                Some(&DevelopmentKeeps::from_explicit_extra("")),
                unverified()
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
            Some(&dev),
            unverified()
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

fn with(name: &str, window: bool, extra: &[&str], identity: Identity) -> AppAction {
    decide(
        name,
        None,
        window,
        &AllowedApps::default(),
        extra,
        None,
        identity,
    )
}

#[test]
fn a_system_name_is_kept_only_with_the_matching_verified_identity() {
    for name in SYSTEM_KEEP
        .iter()
        .chain(MICROSOFT_ACCESSIBILITY)
        .chain(FAIRPLAY_NAMES)
    {
        let required = required_trust(name).expect("system names require an identity");
        for trust in [
            Trust::Unverified,
            Trust::MicrosoftSystem,
            Trust::FairPlay,
            Trust::WebView2,
            Trust::FairPlayChild,
        ] {
            let identity = Identity {
                trust,
                newcomer: false,
            };
            let expected = if trust == required {
                AppAction::Keep
            } else {
                // a window of an unproven "system" process is an app like any other (never Kill)
                AppAction::Close
            };
            assert_eq!(
                with(name, true, &[], identity),
                expected,
                "{name} {trust:?}"
            );
            assert_eq!(is_kept_as(name, &[], trust), trust == required);
        }
    }
    assert_eq!(required_trust("msedgewebview2.exe"), Some(Trust::WebView2));
    assert_eq!(required_trust("svchost"), Some(Trust::MicrosoftSystem));
    assert_eq!(required_trust("fairplay.watchdog"), Some(Trust::FairPlay));
    // third-party tools and the explicit extra list stay name-based
    for name in ["openvpn", "nvda", "jaws"] {
        assert_eq!(required_trust(name), None);
        assert_eq!(with(name, true, &[], unverified()), AppAction::Keep);
    }
    assert_eq!(
        with("mytool", true, &["mytool"], unverified()),
        AppAction::Keep
    );
}

#[test]
fn a_renamed_program_called_svchost_is_never_kept_and_never_killed_for_its_name() {
    assert_eq!(with("svchost", true, &[], unverified()), AppAction::Close);
    assert_eq!(
        with("svchost.EXE", false, &[], unverified()),
        AppAction::Keep
    );
    // an unverified "svchost" hiding a denied original is still denied
    assert_eq!(
        decide(
            "svchost",
            Some("anydesk.exe"),
            true,
            &AllowedApps::default(),
            &[],
            None,
            unverified()
        ),
        AppAction::Kill
    );
}

#[test]
fn a_windowless_newcomer_is_an_app_in_the_way_unless_verified_or_kept_by_choice() {
    let newcomer = |trust| Identity {
        trust,
        newcomer: true,
    };
    assert_eq!(
        with("helper", false, &[], newcomer(Trust::Unverified)),
        AppAction::Close
    );
    assert_eq!(
        with(
            "helper",
            false,
            &[],
            Identity {
                trust: Trust::Unverified,
                newcomer: false
            }
        ),
        AppAction::Keep
    );
    for trust in [
        Trust::MicrosoftSystem,
        Trust::FairPlay,
        Trust::WebView2,
        Trust::FairPlayChild,
    ] {
        assert_eq!(with("helper", false, &[], newcomer(trust)), AppAction::Keep);
    }
    assert_eq!(
        with("svchost", false, &[], newcomer(Trust::Unverified)),
        AppAction::Close
    );
    assert_eq!(
        with("svchost", false, &[], newcomer(Trust::MicrosoftSystem)),
        AppAction::Keep
    );
    assert_eq!(
        with("openvpn", false, &[], newcomer(Trust::Unverified)),
        AppAction::Keep
    );
    assert_eq!(
        with("mytool", false, &["mytool"], newcomer(Trust::Unverified)),
        AppAction::Keep
    );
    // teacher-allowed apps stay allowed without a window
    assert_eq!(
        decide(
            "excel",
            None,
            false,
            &AllowedApps::parse(r#"["excel"]"#),
            &[],
            None,
            newcomer(Trust::Unverified)
        ),
        AppAction::Keep
    );
    assert_eq!(
        with("anydesk", false, &[], newcomer(Trust::Unverified)),
        AppAction::Kill
    );
}
