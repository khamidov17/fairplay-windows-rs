//! The Session router: origin gate, lock / pre-lock / relock rules, held events, buffered sends,
//! device test, university gating. Mirrors the shell behaviour of MainWindow.xaml.cs.

use fp_session::device_test::EndReason;
use fp_session::session::*;
use serde_json::{Value, json};
use url::Url;

const SRC: &str = "https://exam.test/student";
const T: i64 = 1_000_000;

fn new() -> Session {
    let mut s = Session::new(Url::parse("https://exam.test").unwrap(), "1.2.3");
    s.set_web_ready(true);
    s.set_page_source(Some(PageSource {
        is_server: true,
        path: "/student".into(),
    }));
    s
}

fn msg(s: &mut Session, v: Value) -> Vec<Command> {
    s.on_page_message(&v.to_string(), SRC, T)
}

fn sent(cmds: &[Command]) -> Vec<Value> {
    cmds.iter()
        .filter_map(|c| {
            if let Command::SendToPage(v) = c {
                Some(v.clone())
            } else {
                None
            }
        })
        .collect()
}

fn types_of(cmds: &[Command]) -> Vec<String> {
    sent(cmds)
        .iter()
        .map(|v| v["type"].as_str().unwrap_or("").to_owned())
        .collect()
}

fn has(cmds: &[Command], f: impl Fn(&Command) -> bool) -> bool {
    cmds.iter().any(f)
}

fn lock_msg(attempt: &str) -> Value {
    json!({"action":"lock","attempt_id":attempt,"token":"tok","session":"session-0001"})
}

fn locked(s: &mut Session, attempt: &str) {
    let c = msg(s, lock_msg(attempt));
    assert!(has(&c, |c| matches!(c, Command::ExecuteLock)));
    s.lock_result(true);
    assert!(s.is_locked());
}

#[test]
fn foreign_origin_is_rejected() {
    let mut s = new();
    for src in [
        "https://evil.test/student",
        "http://exam.test/student",
        "https://exam.test:8443/x",
        "not a url",
        "https://exam.test.evil.test/",
    ] {
        let c = s.on_page_message(&lock_msg("att-001").to_string(), src, T);
        assert!(!has(&c, |c| matches!(c, Command::ExecuteLock)), "{src}");
        assert!(sent(&c).is_empty());
    }
    assert!(s.binding.current().is_none());
    let c = s.on_page_message(
        &lock_msg("att-001").to_string(),
        "HTTPS://EXAM.TEST/student",
        T,
    );
    assert!(has(&c, |c| matches!(c, Command::ExecuteLock)));
}

#[test]
fn garbage_is_ignored() {
    let mut s = new();
    assert!(s.on_page_message("not json", SRC, T).is_empty());
    assert!(s.on_page_message("{\"x\":1}", SRC, T).is_empty());
}

#[test]
fn hello_answers_state_and_flushes_buffered_sends() {
    let mut s = Session::new(Url::parse("https://exam.test").unwrap(), "1.2.3");
    s.set_page_source(Some(PageSource {
        is_server: true,
        path: "/student".into(),
    }));
    assert!(s.send_to_page(json!({"type":"early"})).is_empty());
    assert_eq!(s.pending_sends(), 1);
    s.set_web_ready(true);
    let c = msg(&mut s, json!({"action":"hello"}));
    assert_eq!(types_of(&c), ["state", "early"]);
    assert_eq!(s.pending_sends(), 0);
    let state = &sent(&c)[0];
    assert_eq!(state["locked"], false);
    assert_eq!(state["version"], "1.2.3");
}

#[test]
fn pending_sends_are_capped() {
    let mut s = Session::new(Url::parse("https://exam.test").unwrap(), "1");
    for i in 0..200 {
        s.send_to_page(json!({"type":"m","i":i}));
    }
    assert_eq!(s.pending_sends(), PENDING_SENDS_MAX);
}

#[test]
fn nothing_is_sent_to_a_third_party_page() {
    let mut s = new();
    s.set_page_source(Some(PageSource {
        is_server: false,
        path: "/".into(),
    }));
    assert!(s.send_to_page(json!({"type":"x"})).is_empty());
    s.set_page_source(None);
    assert_eq!(s.send_to_page(json!({"type":"x"})).len(), 1);
}

#[test]
fn lock_binds_and_reports_locked() {
    let mut s = new();
    let c = msg(&mut s, lock_msg("att-001"));
    assert!(has(&c, |c| matches!(c, Command::WipeSite)));
    assert!(has(&c, |c| matches!(c, Command::ExecuteLock)));
    assert!(!s.is_locked());
    assert_eq!(s.lock_session(), 1);
    let c = s.lock_result(true);
    assert!(s.is_locked());
    assert_eq!(s.binding.locked_attempt(), Some("att-001"));
    assert_eq!(types_of(&c), ["locked"]);
    for want in [
        has(&c, |c| matches!(c, Command::WriteMarker)),
        has(&c, |c| {
            matches!(c, Command::StartWatchdog { pre_lock: false })
        }),
        has(&c, |c| matches!(c, Command::BeatNow)),
        has(&c, |c| matches!(c, Command::ResetOfflineExit)),
    ] {
        assert!(want);
    }
}

#[test]
fn lock_hook_failure_reports_lock_failed() {
    let mut s = new();
    msg(&mut s, lock_msg("att-001"));
    let c = s.lock_result(false);
    assert!(!s.is_locked());
    assert_eq!(sent(&c)[0]["reason"], "hook");
    assert_eq!(types_of(&c), ["lockFailed"]);
}

#[test]
fn lock_with_bad_session_never_locks() {
    let mut s = new();
    let c = msg(
        &mut s,
        json!({"action":"lock","attempt_id":"a","token":"t","session":"x"}),
    );
    assert!(!has(&c, |c| matches!(c, Command::ExecuteLock)));
    assert_eq!(sent(&c)[0]["reason"], "bad_session");
}

#[test]
fn offline_start_has_no_attempt_and_clears_a_stale_one() {
    let mut s = new();
    s.binding
        .set_exam(Some("att-old"), Some("t"), Some("session-old1"));
    let c = msg(&mut s, json!({"action":"lock","offline":true}));
    assert!(has(&c, |c| matches!(c, Command::ExecuteLock)));
    assert!(s.binding.current().is_none());
    s.lock_result(true);
    assert!(s.binding.locked_attempt().is_none());
    // the first session adopts the lock
    msg(
        &mut s,
        json!({"action":"session","attempt_id":"att-new","token":"t","session":"session-new1"}),
    );
    assert_eq!(s.binding.locked_attempt(), Some("att-new"));
    assert!(has(
        &msg(
            &mut s,
            json!({"action":"session","attempt_id":"att-new","token":"t","session":"session-new1"})
        ),
        |c| matches!(c, Command::WriteMarker)
    ));
}

#[test]
fn locked_attempt_cannot_be_switched_by_session_or_lock() {
    let mut s = new();
    locked(&mut s, "att-001");
    let c = msg(
        &mut s,
        json!({"action":"session","attempt_id":"att-002","token":"t","session":"session-0002"}),
    );
    assert!(!has(&c, |c| matches!(c, Command::WriteMarker)));
    assert_eq!(s.binding.current().unwrap().attempt_id, "att-001");
    let c = msg(&mut s, lock_msg("att-002"));
    assert_eq!(types_of(&c), ["lockFailed"]);
    assert!(!has(&c, |c| matches!(c, Command::ExecuteLock)));
    assert_eq!(s.binding.current().unwrap().attempt_id, "att-001");
}

#[test]
fn relock_same_attempt_is_acknowledged_and_rotates_session() {
    let mut s = new();
    locked(&mut s, "att-001");
    let c = msg(
        &mut s,
        json!({"action":"lock","attempt_id":"att-001","token":"t2","session":"session-0002"}),
    );
    assert_eq!(types_of(&c), ["locked"]);
    assert!(has(&c, |c| matches!(c, Command::WriteMarker)));
    assert!(!has(&c, |c| matches!(c, Command::ExecuteLock)));
    assert_eq!(s.binding.current().unwrap().session, "session-0002");
}

#[test]
fn repeated_offline_lock_never_clears_the_bound_session() {
    let mut s = new();
    locked(&mut s, "att-001");
    let c = msg(&mut s, json!({"action":"lock","offline":true}));
    assert_eq!(types_of(&c), ["locked"]);
    assert_eq!(s.binding.current().unwrap().attempt_id, "att-001");
    assert_eq!(s.binding.locked_attempt(), Some("att-001"));
}

#[test]
fn pre_lock_then_exam_lock_promotes_without_relocking() {
    let mut s = new();
    let c = msg(&mut s, json!({"action":"prelock"}));
    assert!(has(&c, |c| matches!(c, Command::WritePreLockMarker)));
    assert!(has(&c, |c| matches!(c, Command::ExecutePreLock { .. })));
    assert!(s.is_pre_locked());
    let c = s.pre_lock_result(true);
    assert_eq!(sent(&c)[0]["prelock"], true);
    assert!(has(&c, |c| matches!(
        c,
        Command::StartWatchdog { pre_lock: true }
    )));
    assert!(s.is_locked());
    // state while pre-locked reports prelock
    assert_eq!(s.state_message()["prelock"], true);

    let c = msg(&mut s, lock_msg("att-001"));
    assert!(
        !has(&c, |c| matches!(c, Command::ExecuteLock)),
        "the lock is kept, never redone"
    );
    assert_eq!(types_of(&c), ["locked"]);
    assert!(!s.is_pre_locked());
    assert_eq!(s.binding.locked_attempt(), Some("att-001"));
    for want in [
        has(&c, |c| matches!(c, Command::RemovePreLockMarker)),
        has(&c, |c| matches!(c, Command::RestartWatchdogForExam)),
        has(&c, |c| matches!(c, Command::RestartReporting)),
        has(&c, |c| matches!(c, Command::WriteMarker)),
    ] {
        assert!(want);
    }
    assert_eq!(s.state_message()["prelock"], false);
}

#[test]
fn session_message_promotes_a_pre_lock() {
    let mut s = new();
    msg(&mut s, json!({"action":"prelock"}));
    s.pre_lock_result(true);
    let c = msg(
        &mut s,
        json!({"action":"session","attempt_id":"att-001","token":"t","session":"session-0001"}),
    );
    assert!(!s.is_pre_locked());
    assert!(has(&c, |c| matches!(c, Command::RestartWatchdogForExam)));
}

#[test]
fn pre_lock_with_bad_session_stays_pre_locked() {
    let mut s = new();
    msg(&mut s, json!({"action":"prelock"}));
    s.pre_lock_result(true);
    let c = msg(
        &mut s,
        json!({"action":"lock","attempt_id":"a","token":"t","session":"x"}),
    );
    assert_eq!(sent(&c)[0]["reason"], "bad_session");
    assert!(s.is_pre_locked() && s.is_locked());
}

#[test]
fn pre_lock_requests_are_idempotent_and_never_touch_an_exam_lock() {
    let mut s = new();
    msg(&mut s, json!({"action":"prelock"}));
    s.pre_lock_result(true);
    let c = msg(&mut s, json!({"action":"prelock"}));
    assert_eq!(sent(&c)[0]["prelock"], true);
    assert!(!has(&c, |c| matches!(c, Command::ExecutePreLock { .. })));

    let mut s = new();
    locked(&mut s, "att-001");
    let c = msg(&mut s, json!({"action":"prelock"}));
    assert_eq!(sent(&c)[0]["prelock"], false);
    assert!(!has(&c, |c| matches!(c, Command::ExecutePreLock { .. })));
    assert!(s.is_locked() && !s.is_pre_locked());
}

#[test]
fn pre_lock_hook_failure_clears_the_flag_and_marker() {
    let mut s = new();
    msg(&mut s, json!({"action":"prelock"}));
    let c = s.pre_lock_result(false);
    assert!(!s.is_pre_locked() && !s.is_locked());
    assert!(has(&c, |c| matches!(c, Command::RemovePreLockMarker)));
    assert_eq!(types_of(&c), ["lockFailed"]);
}

#[test]
fn pre_unlock_rules() {
    // not locked
    let mut s = new();
    let c = msg(&mut s, json!({"action":"preunlock"}));
    assert_eq!(types_of(&c), ["unlocked", "state"]);
    // a pure pre-lock may be released
    let mut s = new();
    msg(&mut s, json!({"action":"prelock"}));
    s.pre_lock_result(true);
    let c = msg(&mut s, json!({"action":"preunlock"}));
    assert!(has(&c, |c| matches!(c, Command::ExecutePreUnlock)));
    let c = s.pre_unlock_done();
    assert_eq!(types_of(&c), ["unlocked", "state"]);
    assert!(!s.is_locked() && !s.is_pre_locked());
    // the exam lock is never released by the page
    let mut s = new();
    locked(&mut s, "att-001");
    let c = msg(&mut s, json!({"action":"preunlock"}));
    assert_eq!(types_of(&c), ["preunlockRefused"]);
    assert!(!has(&c, |c| matches!(c, Command::ExecutePreUnlock)));
}

#[test]
fn pre_unlock_refused_when_an_attempt_is_bound_or_website_exam() {
    let mut s = new();
    msg(&mut s, json!({"action":"prelock"}));
    s.pre_lock_result(true);
    s.binding
        .set_exam(Some("att-001"), Some("t"), Some("session-0001"));
    assert_eq!(
        types_of(&msg(&mut s, json!({"action":"preunlock"}))),
        ["preunlockRefused"]
    );
    let mut s = new();
    msg(&mut s, json!({"action":"prelock"}));
    s.pre_lock_result(true);
    s.set_external_active(true);
    assert_eq!(
        types_of(&msg(&mut s, json!({"action":"preunlock"}))),
        ["preunlockRefused"]
    );
}

#[test]
fn unlock_message_requests_unlock_with_retry() {
    let mut s = new();
    locked(&mut s, "att-001");
    let c = msg(&mut s, json!({"action":"unlock"}));
    assert!(has(&c, |c| matches!(
        c,
        Command::RequestUnlock { start_retry: true }
    )));
    let c = s.unlocked();
    assert_eq!(types_of(&c), ["unlocked"]);
    assert!(!s.is_locked());
    assert!(s.binding.current().is_none());
}

#[test]
fn allowed_sites_follow_the_message_and_unlock_clears_them() {
    let mut s = new();
    let c = msg(
        &mut s,
        json!({"action":"session","attempt_id":"att-001","token":"t","session":"session-0001","allowed_sites":["Python.org","python.org","https://bad..","*.github.io"]}),
    );
    assert!(has(
        &c,
        |c| matches!(c, Command::AllowedSitesChanged(v) if v == &vec!["python.org".to_string()])
    ));
    assert_eq!(s.allowed_sites(), ["python.org"]);
    // absent key: unchanged
    msg(
        &mut s,
        json!({"action":"session","attempt_id":"att-001","token":"t","session":"session-0001"}),
    );
    assert_eq!(s.allowed_sites().len(), 1);
    // same list: no change command
    let c = msg(
        &mut s,
        json!({"action":"session","attempt_id":"att-001","token":"t","session":"session-0001","allowed_sites":["python.org"]}),
    );
    assert!(!has(&c, |c| matches!(c, Command::AllowedSitesChanged(_))));
    // explicit empty list
    let c = msg(
        &mut s,
        json!({"action":"session","attempt_id":"att-001","token":"t","session":"session-0001","allowed_sites":[]}),
    );
    assert!(has(
        &c,
        |c| matches!(c, Command::AllowedSitesChanged(v) if v.is_empty())
    ));
    msg(
        &mut s,
        json!({"action":"session","attempt_id":"att-001","token":"t","session":"session-0001","allowed_sites":["a.com"]}),
    );
    let c = s.unlocked();
    assert!(has(
        &c,
        |c| matches!(c, Command::AllowedSitesChanged(v) if v.is_empty())
    ));
    assert!(s.allowed_sites().is_empty());
}

#[test]
fn teacher_allowed_list_is_passed_with_the_lock_state() {
    let mut s = new();
    let c = msg(
        &mut s,
        json!({"action":"preflight","allowed_apps":["excel"]}),
    );
    assert!(has(&c, |c| matches!(
        c,
        Command::UpdateTeacherAllowed {
            exam_locked: false,
            ..
        }
    )));
    assert!(has(&c, |c| matches!(c, Command::Preflight)));
    locked(&mut s, "att-001");
    let c = msg(&mut s, json!({"action":"quitApps","allowed_apps":["word"]}));
    assert!(has(&c, |c| matches!(
        c,
        Command::UpdateTeacherAllowed {
            exam_locked: true,
            ..
        }
    )));
    assert!(has(&c, |c| matches!(c, Command::QuitApps)));
    // a pre-lock message without a list does not touch the one preflight set
    let mut s = new();
    let c = msg(&mut s, json!({"action":"prelock"}));
    assert!(!has(&c, |c| matches!(
        c,
        Command::UpdateTeacherAllowed { .. }
    )));
    // while pre-locked the exam lock may still replace it
    s.pre_lock_result(true);
    let c = msg(
        &mut s,
        json!({"action":"lock","attempt_id":"att-001","token":"t","session":"session-0001","allowed_apps":["x"]}),
    );
    assert!(has(&c, |c| matches!(
        c,
        Command::UpdateTeacherAllowed {
            exam_locked: false,
            ..
        }
    )));
}

// ---- events ----

fn exam_session(attempt: &str) -> Session {
    let mut s = new();
    locked(&mut s, attempt);
    s
}

#[test]
fn event_goes_to_the_page_when_ready() {
    let mut s = exam_session("att-001");
    s.set_page_source(Some(PageSource {
        is_server: true,
        path: "/student/exam/1".into(),
    }));
    s.on_page_message(&json!({"action":"flushEvents"}).to_string(), SRC, T);
    let c = s.on_guard_event("focus_lost", "d", "2026-01-01T00:00:00Z");
    let e = &sent(&c)[0];
    assert_eq!(e["type"], "event");
    assert_eq!(e["event"]["type"], "focus_lost");
    assert_eq!(e["event"]["client_time"], "2026-01-01T00:00:00Z");
}

#[test]
fn event_is_held_until_the_page_asks_then_flushed_in_order() {
    let mut s = exam_session("att-001");
    s.set_page_source(Some(PageSource {
        is_server: true,
        path: "/student/exam/1".into(),
    }));
    s.navigation_starting(1);
    s.content_loading();
    assert!(sent(&s.on_guard_event("a", "1", "t1")).is_empty());
    assert!(sent(&s.on_guard_event("b", "2", "t2")).is_empty());
    assert_eq!(s.queued_events(), 2);
    let c = msg(&mut s, json!({"action":"flushEvents"}));
    let kinds: Vec<_> = sent(&c)
        .iter()
        .map(|v| v["event"]["type"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(kinds, ["a", "b"]);
    assert_eq!(s.queued_events(), 0);
}

#[test]
fn external_exam_pages_forward_without_asking() {
    let mut s = exam_session("att-001");
    s.set_page_source(Some(PageSource {
        is_server: true,
        path: "/student/external/abc".into(),
    }));
    s.navigation_starting(1);
    s.content_loading();
    assert_eq!(sent(&s.on_guard_event("a", "1", "t")).len(), 1);
}

#[test]
fn held_events_are_capped_oldest_first() {
    let mut s = exam_session("att-001");
    s.set_page_source(Some(PageSource {
        is_server: true,
        path: "/student/exam/1".into(),
    }));
    s.navigation_starting(1);
    s.content_loading();
    for i in 0..(EVENT_QUEUE_MAX + 25) {
        s.on_guard_event("e", &i.to_string(), "t");
    }
    assert_eq!(s.queued_events(), EVENT_QUEUE_MAX);
    let c = msg(&mut s, json!({"action":"flushEvents"}));
    assert_eq!(sent(&c)[0]["event"]["detail"], "25");
}

#[test]
fn website_exam_posts_events_to_the_server_never_the_page() {
    let mut s = exam_session("att-001");
    s.set_external_active(true);
    s.set_page_source(Some(PageSource {
        is_server: false,
        path: "/".into(),
    }));
    let c = s.on_guard_event("focus_lost", "d", "t");
    assert!(sent(&c).is_empty());
    assert!(has(
        &c,
        |c| matches!(c, Command::PostEvent { exam, kind, .. } if exam.attempt_id == "att-001" && kind == "focus_lost")
    ));
}

#[test]
fn website_exam_settles_what_was_held_before() {
    let mut s = exam_session("att-001");
    s.set_page_source(Some(PageSource {
        is_server: true,
        path: "/student/exam/1".into(),
    }));
    s.navigation_starting(1);
    s.content_loading();
    s.on_guard_event("old", "1", "t");
    s.set_external_active(true);
    let c = s.on_guard_event("new", "2", "t");
    let posted: Vec<_> = c
        .iter()
        .filter_map(|c| {
            if let Command::PostEvent { kind, .. } = c {
                Some(kind.as_str())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(posted, ["old", "new"]);
    assert_eq!(s.queued_events(), 0);
}

#[test]
fn events_of_an_earlier_lock_without_attempt_are_dropped_but_attempt_events_go_to_the_server() {
    // offline-start lock: no attempt
    let mut s = new();
    msg(&mut s, json!({"action":"lock","offline":true}));
    s.lock_result(true);
    s.set_page_source(Some(PageSource {
        is_server: true,
        path: "/student/exam/1".into(),
    }));
    s.navigation_starting(1);
    s.content_loading();
    s.on_guard_event("held", "1", "t");
    assert_eq!(s.queued_events(), 1);
    // unlock, then a new lock: the held event belonged to the earlier lock
    s.unlocked();
    msg(&mut s, lock_msg("att-009"));
    s.lock_result(true);
    let c = msg(&mut s, json!({"action":"flushEvents"}));
    assert!(sent(&c).is_empty());
    assert!(has(
        &c,
        |c| matches!(c, Command::Log { text, .. } if text.contains("dropped"))
    ));

    // an event tagged with attempt A is posted under A even when B is current
    let mut s = exam_session("att-001");
    s.set_page_source(Some(PageSource {
        is_server: true,
        path: "/student/exam/1".into(),
    }));
    s.navigation_starting(1);
    s.content_loading();
    s.on_guard_event("ofA", "1", "t");
    s.unlocked();
    msg(&mut s, lock_msg("att-002"));
    s.lock_result(true);
    let c = msg(&mut s, json!({"action":"flushEvents"}));
    assert!(has(
        &c,
        |c| matches!(c, Command::PostEvent { exam, .. } if exam.attempt_id == "att-001")
    ));
    assert!(sent(&c).is_empty());
}

#[test]
fn unlocked_event_without_attempt_is_not_sent() {
    let mut s = new();
    let c = s.on_guard_event("e", "d", "t");
    assert!(sent(&c).is_empty() && !has(&c, |c| matches!(c, Command::PostEvent { .. })));
    assert_eq!(s.queued_events(), 0);
}

#[test]
fn pre_lock_events_go_nowhere_until_promoted() {
    let mut s = new();
    msg(&mut s, json!({"action":"prelock"}));
    s.pre_lock_result(true);
    let c = s.on_guard_event("focus_lost", "d", "t");
    assert!(sent(&c).is_empty() && !has(&c, |c| matches!(c, Command::PostEvent { .. })));
    assert_eq!(s.queued_events(), 0);
}

// ---- device test and university gating ----

#[test]
fn device_test_runs_and_ends_by_itself() {
    let mut s = new();
    let c = msg(&mut s, json!({"action":"deviceTestStart","seconds":30}));
    assert!(has(&c, |c| matches!(
        c,
        Command::StartPreview { seconds: 30 }
    )));
    let c = s.preview_result(true, T);
    assert_eq!(sent(&c)[0]["state"], "started");
    assert_eq!(sent(&c)[0]["remaining"], 30);
    assert!(s.tick(T + 29_000).is_empty());
    let c = s.tick(T + 30_000);
    assert!(has(&c, |c| matches!(c, Command::EndPreview)));
    assert_eq!(sent(&c)[0]["reason"], "timeout");
    assert!(s.tick(T + 31_000).is_empty());
}

#[test]
fn device_test_seconds_are_clamped() {
    let mut s = new();
    let c = msg(&mut s, json!({"action":"deviceTestStart","seconds":5000}));
    assert!(has(&c, |c| matches!(
        c,
        Command::StartPreview { seconds: 90 }
    )));
}

#[test]
fn device_test_is_refused_during_an_exam() {
    let mut s = exam_session("att-001");
    let c = msg(&mut s, json!({"action":"deviceTestStart"}));
    assert!(!has(&c, |c| matches!(c, Command::StartPreview { .. })));
    assert_eq!(sent(&c)[0]["reason"], "refused");
    // also when only an attempt is bound, a pre-lock, or a website exam
    for setup in 0..3 {
        let mut s = new();
        match setup {
            0 => {
                s.binding
                    .set_exam(Some("att-001"), Some("t"), Some("session-0001"));
            }
            1 => {
                msg(&mut s, json!({"action":"prelock"}));
            }
            _ => s.set_canvas_active(true),
        }
        let c = msg(&mut s, json!({"action":"deviceTestStart"}));
        assert!(
            !has(&c, |c| matches!(c, Command::StartPreview { .. })),
            "setup {setup}"
        );
    }
}

#[test]
fn device_test_leave_and_other_actions_end_it() {
    for action in [
        json!({"action":"deviceTestLeave"}),
        json!({"action":"openExternal"}),
        json!({"action":"quitApps"}),
        lock_msg("att-001"),
        json!({"action":"prelock"}),
    ] {
        let mut s = new();
        msg(&mut s, json!({"action":"deviceTestStart"}));
        s.preview_result(true, T);
        let c = msg(&mut s, action.clone());
        assert!(has(&c, |c| matches!(c, Command::EndPreview)), "{action}");
        assert!(!s.device_test().is_running());
    }
    // a leave with nothing running changes nothing
    let mut s = new();
    assert!(!has(
        &msg(&mut s, json!({"action":"deviceTestLeave"})),
        |c| matches!(c, Command::EndPreview)
    ));
}

#[test]
fn device_test_start_failure_reports_error_and_restores() {
    let mut s = new();
    msg(&mut s, json!({"action":"deviceTestStart"}));
    let c = s.preview_result(false, T);
    assert_eq!(sent(&c)[0]["reason"], "error");
    assert!(has(&c, |c| matches!(c, Command::RestoreUniversityPractice)));
    assert!(!s.device_test().is_running());
    let c = s.end_device_test_now(EndReason::Leave);
    assert!(c.is_empty());
}

#[test]
fn second_start_while_running_is_refused_without_restoring_the_page() {
    let mut s = new();
    msg(&mut s, json!({"action":"deviceTestStart"}));
    s.preview_result(true, T);
    let c = msg(&mut s, json!({"action":"deviceTestStart"}));
    assert_eq!(sent(&c)[0]["reason"], "refused");
    assert!(!has(&c, |c| matches!(
        c,
        Command::RestoreUniversityPractice
    )));
    // and in the practice round trip the running preview is simply confirmed
    s.set_university_practice(true);
    let c = msg(&mut s, json!({"action":"deviceTestStart"}));
    assert_eq!(sent(&c)[0]["state"], "started");
}

#[test]
fn university_entry_allows_only_student_and_practice_messages() {
    let mut s = new();
    s.set_university_entry(true);
    assert!(msg(&mut s, lock_msg("att-001")).is_empty());
    assert!(msg(&mut s, json!({"action":"hello"})).is_empty());
    assert!(msg(&mut s, json!({"action":"deviceTestStart"})).is_empty());
    let c = msg(&mut s, json!({"action":"student","token":"x"}));
    assert!(!has(&c, |c| matches!(c, Command::ExecuteLock)));
    s.set_university_practice(true);
    assert!(!msg(&mut s, json!({"action":"hello"})).is_empty());
    assert!(has(
        &msg(&mut s, json!({"action":"deviceTestStart"})),
        |c| matches!(c, Command::StartPreview { .. })
    ));
    assert!(msg(&mut s, lock_msg("att-001")).is_empty());
    assert!(msg(&mut s, json!({"action":"unlock"})).is_empty());
}

#[test]
fn box_and_homework_rules() {
    let mut s = new();
    s.box_opened(Some("att-001".into()));
    for a in [
        "prelock",
        "openExternal",
        "deviceTestStart",
        "unlock",
        "seal",
    ] {
        s.box_opened(Some("att-001".into()));
        let c = msg(&mut s, json!({"action":a}));
        assert!(has(&c, |c| matches!(c, Command::CloseBox)), "{a}");
    }
    // lock/session close the box only for another attempt
    s.box_opened(Some("att-001".into()));
    assert!(!has(
        &msg(
            &mut s,
            json!({"action":"session","attempt_id":"att-001","token":"t","session":"session-0001"})
        ),
        |c| matches!(c, Command::CloseBox)
    ));
    assert!(has(
        &msg(
            &mut s,
            json!({"action":"session","attempt_id":"att-002","token":"t","session":"session-0002"})
        ),
        |c| matches!(c, Command::CloseBox)
    ));
    // no box open: nothing to close
    assert!(!has(&msg(&mut s, lock_msg("att-003")), |c| matches!(
        c,
        Command::CloseBox
    )));
    // homework panel closes on the actions that must close it
    let mut s = new();
    for a in [
        "lock",
        "prelock",
        "session",
        "openExternal",
        "deviceTestStart",
    ] {
        assert!(
            has(&msg(&mut s, json!({"action":a})), |c| matches!(
                c,
                Command::AbortHomeworkLogin
            )),
            "{a}"
        );
    }
    assert!(!has(&msg(&mut s, json!({"action":"hello"})), |c| matches!(
        c,
        Command::AbortHomeworkLogin
    )));
}

#[test]
fn box_homework_and_remember_messages_are_forwarded() {
    let mut s = new();
    for a in [
        "open_box",
        "close_box",
        "openHomeworkLogin",
        "clearHomeworkLogin",
        "rememberSave",
        "rememberUnlock",
        "rememberForget",
    ] {
        assert!(
            has(
                &msg(&mut s, json!({"action":a})),
                |c| matches!(c, Command::Forward(m) if m.action == a)
            ),
            "{a}"
        );
    }
}

#[test]
fn student_message_is_kept_in_memory_only_from_the_server_page() {
    let mut s = new();
    msg(&mut s, json!({"action":"student","token":"stu-token-1"}));
    let before = s.student.token();
    // a foreign origin never reaches it
    s.on_page_message(
        &json!({"action":"student","token":"evil"}).to_string(),
        "https://evil.test/",
        T,
    );
    assert_eq!(s.student.token(), before);
}

#[test]
fn file_refused_is_answered_only_while_locked() {
    let mut s = new();
    assert!(sent(&msg(&mut s, json!({"action":"fileRefused"}))).is_empty());
    locked(&mut s, "att-001");
    assert_eq!(
        sent(&msg(&mut s, json!({"action":"fileRefused"})))[0]["reason"],
        "locked"
    );
}

#[test]
fn simple_actions_become_commands() {
    let mut s = new();
    assert!(has(
        &msg(&mut s, json!({"action":"attest","nonce":"n12345678"})),
        |c| matches!(c, Command::Attest { nonce } if nonce == "n12345678")
    ));
    assert!(has(
        &msg(&mut s, json!({"action":"exitPrompt"})),
        |c| matches!(c, Command::PromptEmergencyExit)
    ));
    assert!(has(
        &msg(&mut s, json!({"action":"checkDevice"})),
        |c| matches!(c, Command::RunDeviceCheck)
    ));
    assert!(has(
        &msg(&mut s, json!({"action":"installUpdate"})),
        |c| matches!(c, Command::InstallUpdate)
    ));
    assert!(has(&msg(&mut s, json!({"action":"seal"})), |c| matches!(
        c,
        Command::Seal(_)
    )));
    assert!(has(
        &msg(&mut s, json!({"action":"openExternal"})),
        |c| matches!(c, Command::OpenExternal(_))
    ));
}

#[test]
fn attach_external_requires_a_good_session() {
    let mut s = new();
    let bad = fp_session::bridge::parse(
        &json!({"action":"openExternal","attempt_id":"a","token":"t","session":"x"}).to_string(),
    )
    .unwrap();
    let c = s.attach_external(&bad);
    assert_eq!(sent(&c)[0]["reason"], "bad_session");
    let ok = fp_session::bridge::parse(&json!({"action":"openExternal","attempt_id":"att-001","token":"t","session":"session-0001"}).to_string()).unwrap();
    assert!(s.attach_external(&ok).is_empty());
    assert_eq!(s.binding.current().unwrap().attempt_id, "att-001");
}

#[test]
fn state_reports_update_and_homework_remember() {
    let mut s = new();
    s.set_update_version(Some("2.0.0".into()));
    s.set_homework_remember(Some(json!({"saved":true})));
    let st = s.state_message();
    assert_eq!(st["update"]["version"], "2.0.0");
    assert_eq!(st["homeworkRemember"]["saved"], true);
    assert_eq!(st["trusted"], true);
}

#[test]
fn debug_output_never_contains_the_token() {
    let mut s = new();
    let c = msg(
        &mut s,
        json!({"action":"lock","attempt_id":"att-001","token":"SECRET-TOKEN","session":"session-0001"}),
    );
    let c2 = msg(&mut s, json!({"action":"seal","token":"SECRET-TOKEN"}));
    s.lock_result(true);
    let c3 = s.on_guard_event("e", "d", "t");
    for list in [c, c2, c3] {
        assert!(!format!("{list:?}").contains("SECRET-TOKEN"));
    }
}
