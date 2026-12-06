use fp_core::connect::generic::*;
use serde_json::json;

const TYPES: [ExamType; 3] = [
    ExamType::Practice,
    ExamType::HomeGraded,
    ExamType::Supervised,
];
const SITES: [SiteState; 3] = [
    SiteState::Connected,
    SiteState::Registered,
    SiteState::Unregistered,
];

fn setups() -> Vec<Setup> {
    TYPES
        .into_iter()
        .flat_map(|kind| {
            SITES
                .into_iter()
                .map(move |site| Setup::for_attempt(kind, site))
        })
        .chain([Setup::SELF_STARTED])
        .collect()
}

#[test]
fn every_detection_is_bounded_by_quit_and_never_proves_completion() {
    let mut combinations = 0;
    for setup in setups() {
        for trigger in Trigger::ALL {
            let classifications = usize::from(trigger == Trigger::QuitButton)
                + usize::from(trigger.is_detection())
                + usize::from(trigger.is_proof());
            assert_eq!(classifications, 1);
            if trigger.is_detection() {
                let action = setup.action(trigger);
                assert!(action.strength() <= setup.quit_action().strength());
                assert!(!action.ends_exam());
                if trigger != Trigger::FinishPageSeen {
                    assert_eq!(action, Action::Stay);
                }
                combinations += 1;
            }
        }
    }
    assert_eq!(combinations, 70);
}

#[test]
fn teacher_controlled_exams_require_proof_for_every_type_and_trigger() {
    for setup in setups().into_iter().filter(|s| s.needs_teacher_way_out()) {
        for trigger in Trigger::ALL {
            let action = setup.action(trigger);
            if trigger.is_proof() {
                assert_eq!(action, Action::LeaveProven);
            } else {
                assert!(!action.allows_leaving());
            }
        }
    }
    for kind in TYPES {
        for site in [SiteState::Connected, SiteState::Registered] {
            let setup = Setup::for_attempt(kind, site);
            assert!(setup.refuses_quit());
            assert_eq!(setup.action(Trigger::QuitButton), Action::AskTeacher);
            assert_eq!(setup.action(Trigger::FinishPageSeen), Action::AskTeacher);
        }
    }
}

#[test]
fn unregistered_practice_waits_home_warns_and_supervised_refuses() {
    for (kind, expected) in TYPES.into_iter().zip([
        Action::LeaveAfterWait,
        Action::LeaveWithWarning,
        Action::AskTeacher,
    ]) {
        assert_eq!(
            Setup::for_attempt(kind, SiteState::Unregistered).quit_action(),
            expected
        );
    }
    assert_eq!(PRACTICE_WAIT.as_secs(), 3);
    assert_eq!(AUTO_QUIT_WAIT.as_secs(), 10);
    assert_eq!(SITE_STATUS_TIMEOUT.as_secs(), 3);
    for setup in setups() {
        for trigger in Trigger::ALL {
            assert_eq!(setup.auto_quit(trigger), trigger == Trigger::FinishPageSeen);
        }
    }
}

#[test]
fn setup_persistence_preserves_every_decision_without_network_input() {
    for setup in setups() {
        let restored = Setup::decode(&setup.encode()).unwrap();
        assert_eq!(restored, setup);
        for trigger in Trigger::ALL {
            assert_eq!(restored.action(trigger), setup.action(trigger));
        }
        assert_eq!(restored.crash_relocks(), !setup.self_started());
    }
    assert_eq!(
        String::from_utf8(Setup::SELF_STARTED.encode()).unwrap(),
        r#"{"type":"practice","site":"unregistered","selfStarted":true}"#
    );
    let old = br#"{"type":"home","site":"registered"}"#;
    assert_eq!(
        Setup::decode(old),
        Some(Setup::for_attempt(
            ExamType::HomeGraded,
            SiteState::Registered
        ))
    );
    let setup =
        Setup::decode(br#"{"type":"practice","site":"connected","selfStarted":false}"#).unwrap();
    assert_eq!(setup.action(Trigger::PageCrashed), Action::Stay);
    assert_eq!(setup.quit_action(), Action::AskTeacher);
    assert!(setup.crash_relocks());
}

#[test]
fn corrupt_unknown_ambiguous_and_oversize_saved_setups_fail_closed() {
    for raw in [
        "",
        "{",
        "null",
        "[]",
        r#"{"type":"new","site":"connected"}"#,
        r#"{"type":"practice","site":"connected","selfStarted":"true"}"#,
        r#"{"type":"practice","site":"connected","site":"unregistered"}"#,
        r#"{"type":"practice","site":"connected","unknown":true}"#,
    ] {
        let setup = Setup::decode(raw.as_bytes());
        assert!(setup.is_none(), "{raw}");
        assert_eq!(
            setup.unwrap_or(Setup::STRICT_RECOVERY).quit_action(),
            Action::AskTeacher
        );
    }
    assert!(Setup::decode(&vec![b' '; MAX_SETUP_BYTES + 1]).is_none());
}

#[test]
fn self_started_restore_is_canonical_and_never_relocks() {
    for kind in ["practice", "home", "supervised"] {
        for site in ["connected", "registered", "unregistered"] {
            let saved = json!({"type": kind, "site": site, "selfStarted": true});
            let setup = Setup::decode(&serde_json::to_vec(&saved).unwrap()).unwrap();
            assert_eq!(setup, Setup::SELF_STARTED);
            assert_eq!(setup.exam_type(), ExamType::Practice);
            assert_eq!(setup.site(), SiteState::Unregistered);
            assert!(!setup.crash_relocks());
            assert!(!setup.needs_teacher_way_out());
            assert_eq!(setup.quit_action(), Action::LeaveAfterWait);
        }
    }
}

#[test]
fn prelock_requires_usable_teacher_release_or_persisted_verifier() {
    for setup in setups() {
        for reachable in [false, true] {
            for stored in [false, true] {
                assert_eq!(
                    setup.may_lock(reachable, stored),
                    !setup.needs_teacher_way_out() || reachable || stored
                );
            }
        }
    }
}

#[test]
fn self_start_cannot_replace_any_running_saved_or_preview_lock() {
    for mask in 0..64 {
        let gate = SelfStartGate {
            locked: mask & 1 != 0,
            pre_locked: mask & 2 != 0,
            attempt_bound: mask & 4 != 0,
            native_lock_saved: mask & 8 != 0,
            external_active: mask & 16 != 0,
            device_preview: mask & 32 != 0,
        };
        assert_eq!(gate.may_start(), mask == 0);
    }
}

#[test]
fn student_status_errors_are_unregistered_and_cannot_update_saved_setup() {
    let saved = Setup::for_attempt(ExamType::Practice, SiteState::Connected);
    for status in [None, Some(200), Some(401), Some(429), Some(503)] {
        for signed_in in [false, true] {
            let answer =
                student_site_state(status, Some(&json!({"state": "connected"})), signed_in);
            assert_eq!(
                answer,
                if signed_in && status == Some(200) {
                    SiteState::Connected
                } else {
                    SiteState::Unregistered
                }
            );
            assert_eq!(saved.quit_action(), Action::AskTeacher);
        }
    }
    for body in [
        json!({}),
        json!([]),
        json!({"state": 3}),
        json!({"state": "admin"}),
    ] {
        assert_eq!(
            student_site_state(Some(200), Some(&body), true),
            SiteState::Unregistered
        );
    }
    assert_eq!(
        student_site_state(Some(200), None, true),
        SiteState::Unregistered
    );
    assert!(needs_popup(SiteState::Registered));
    assert!(needs_popup(SiteState::Unregistered));
    assert!(!needs_popup(SiteState::Connected));
}

#[test]
fn routing_keeps_connected_and_registered_students_in_attempt_flow() {
    let body = json!({"exam_id": "exam-123_X"});
    let url = "http://EXAM.example.test:8080/quiz?token=secret#fragment";
    assert_eq!(
        route(SiteState::Connected, Some(&body), true, url),
        Some(Route::ExamPage("exam-123_X".into()))
    );
    for state in SITES {
        assert_eq!(
            route(state, Some(&body), false, url),
            Some(Route::SelfStart)
        );
    }
    assert_eq!(
        route(SiteState::Unregistered, Some(&body), true, url),
        Some(Route::SelfStart)
    );
    for state in [SiteState::Connected, SiteState::Registered] {
        assert_eq!(
            route(state, None, true, url),
            Some(Route::ExamList {
                site: "http://exam.example.test:8080".into()
            })
        );
    }
    assert_eq!(
        route(SiteState::Registered, Some(&body), true, url),
        Some(Route::ExamList {
            site: "http://exam.example.test:8080".into()
        })
    );
}

#[test]
fn unsafe_ids_and_origins_never_reach_exam_routes() {
    for id in ["", "a b", "../exam", "a?secret=x", "é", &"a".repeat(129)] {
        assert_eq!(
            route(
                SiteState::Connected,
                Some(&json!({"exam_id": id})),
                true,
                "https://EXAM.test:443/p?secret=x"
            ),
            Some(Route::ExamList {
                site: "https://exam.test".into()
            })
        );
    }
    for url in [
        "file:///private",
        "https://user@exam.test",
        "https://exam.test:0",
        "https://exam.test\\@evil.test",
        "https://exam.test/\n",
    ] {
        assert!(route(SiteState::Connected, None, true, url).is_none());
    }
    assert_eq!(
        route(
            SiteState::Registered,
            None,
            true,
            "http://[::1]:80/p?secret=x"
        ),
        Some(Route::ExamList {
            site: "http://[::1]".into()
        })
    );
}
