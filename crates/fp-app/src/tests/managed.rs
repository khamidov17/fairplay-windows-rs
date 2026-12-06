use crate::api::*;
use crate::lockctl::LockOwner;
use crate::ports::{LockHost, StateStore};
use crate::testkit::{Rig, SERVER, TEST_KEY, reply};
use fp_core::crypto::signing;
use fp_core::http::ApiRequest;
use serde_json::{Value, json};
use std::time::Duration;
use std::{
    io,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const ATTEMPT: &str = "attempt-managed-01";
const SESSION: &str = "session-managed-01";

#[test]
fn only_the_unlocked_server_page_can_enable_the_file_picker_guard() {
    let mut rig = Rig::new();
    let view = page(&mut rig);
    let permission = |origin: &str, kind: &str| Query::Permission {
        origin: origin.into(),
        kind: kind.into(),
    };
    assert_eq!(
        rig.app.query(view, &permission(SERVER, "file-picker")),
        Answer::Allow(true)
    );
    for origin in [
        "http://exam.test",
        "https://exam.test:8443",
        "https://foreign.test",
        "https://exam.test@foreign.test",
        "https://exam.test\\@foreign.test",
    ] {
        assert_eq!(
            rig.app.query(view, &permission(origin, "file-picker")),
            Answer::Allow(false)
        );
    }
    assert_eq!(
        rig.app.query(view, &permission(SERVER, "camera")),
        Answer::Allow(false)
    );
    lock(&mut rig, view);
    assert_eq!(
        rig.app.query(view, &permission(SERVER, "file-picker")),
        Answer::Allow(false)
    );
}

fn page(rig: &mut Rig) -> ViewId {
    let view = rig.app.server_view();
    rig.pump();
    rig.send(Event::ViewReady { view });
    rig.send(Event::SourceChanged {
        view,
        url: format!("{SERVER}/student"),
    });
    message(rig, view, json!({"action":"hello"}));
    view
}

fn message(rig: &mut Rig, view: ViewId, value: Value) {
    rig.send(Event::PageMessage {
        view,
        source: format!("{SERVER}/student"),
        json: value.to_string(),
    });
}

fn lock(rig: &mut Rig, view: ViewId) {
    message(
        rig,
        view,
        json!({"action":"lock", "attempt_id":ATTEMPT, "session":SESSION, "token":"managed-token"}),
    );
}

fn handin(request: &ApiRequest, session: &str, nonce_override: Option<&str>) -> Value {
    let url = url::Url::parse(&format!("{SERVER}/{}", request.endpoint)).unwrap();
    let nonce = url
        .query_pairs()
        .find(|(key, _)| key == "nonce")
        .unwrap()
        .1
        .into_owned();
    json!({"status":"submitted", "proofs":[signing::sign(TEST_KEY.as_bytes(), &signing::hand_in_message(ATTEMPT, session, "submitted", nonce_override.unwrap_or(&nonce)))]})
}

#[derive(Clone)]
struct FallibleState {
    inner: crate::testkit::MemState,
    fail_write: Arc<AtomicBool>,
    fail_remove: Arc<AtomicBool>,
}

impl StateStore for FallibleState {
    fn read(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        self.inner.read(name)
    }
    fn write(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        if name == "sealed.json" && self.fail_write.load(Ordering::SeqCst) {
            return Err(io::Error::other("injected storage failure"));
        }
        self.inner.write(name, bytes)
    }
    fn remove(&self, name: &str) -> io::Result<()> {
        if name == "sealed.json" && self.fail_remove.load(Ordering::SeqCst) {
            return Err(io::Error::other("injected storage failure"));
        }
        self.inner.remove(name)
    }
    fn path(&self, name: &str) -> PathBuf {
        self.inner.path(name)
    }
}

fn key_and_lock(rig: &mut Rig, view: ViewId) {
    rig.net.when("/offline-key", |request| {
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        let key = "ab".repeat(32);
        let proof = signing::sign(
            TEST_KEY.as_bytes(),
            &signing::offline_key_response_message(
                ATTEMPT,
                SESSION,
                &key,
                body["ts"].as_i64().unwrap(),
            ),
        );
        reply(200, json!({"key":key,"proof":proof}))
    });
    lock(rig, view);
    rig.send(Event::Tick);
    assert!(
        rig.app
            .srv
            .managed
            .as_ref()
            .unwrap()
            .offline_key()
            .is_some()
    );
    rig.net.set_offline(true);
}

fn seal(rig: &mut Rig, view: ViewId, seq: i64) {
    message(
        rig,
        view,
        json!({"action":"seal", "attempt_id":ATTEMPT, "client_seq":seq, "answers_json":"{\"q1\":\"B\"}"}),
    );
}

#[test]
fn a_failed_replacement_retains_the_previous_sealed_answer_in_memory_and_on_disk() {
    let mut rig = Rig::new();
    let view = page(&mut rig);
    key_and_lock(&mut rig, view);
    let store = FallibleState {
        inner: rig.state.clone(),
        fail_write: Arc::new(AtomicBool::new(false)),
        fail_remove: Arc::new(AtomicBool::new(false)),
    };
    rig.app.p.state = Arc::new(store.clone());
    seal(&mut rig, view, 1);
    let before = serde_json::to_value(&rig.app.srv.sealed).unwrap();
    let disk = rig.state.read("sealed.json").unwrap().unwrap();
    assert_eq!(before[0]["ClientSeq"], 1);
    store.fail_write.store(true, Ordering::SeqCst);
    seal(&mut rig, view, 2);
    assert_eq!(serde_json::to_value(&rig.app.srv.sealed).unwrap(), before);
    assert_eq!(rig.state.read("sealed.json").unwrap().unwrap(), disk);
    store.fail_write.store(false, Ordering::SeqCst);
    seal(&mut rig, view, 3);
    assert_eq!(
        serde_json::to_value(&rig.app.srv.sealed).unwrap()[0]["ClientSeq"],
        3
    );
}

#[test]
fn an_accepted_upload_with_failed_removal_retains_the_record_for_retry() {
    let mut rig = Rig::new();
    let view = page(&mut rig);
    key_and_lock(&mut rig, view);
    seal(&mut rig, view, 1);
    let disk = rig.state.read("sealed.json").unwrap().unwrap();
    let store = FallibleState {
        inner: rig.state.clone(),
        fail_write: Arc::new(AtomicBool::new(false)),
        fail_remove: Arc::new(AtomicBool::new(true)),
    };
    rig.app.p.state = Arc::new(store.clone());
    rig.net
        .when("/sealed-submit", |_| reply(200, json!({"ok":true})));
    rig.net.set_offline(false);
    rig.app.server_upload_sealed();
    rig.pump();
    assert_eq!(rig.app.srv.sealed.len(), 1);
    assert_eq!(rig.state.read("sealed.json").unwrap().unwrap(), disk);
    assert!(!rig.app.srv.upload_busy);
    store.fail_remove.store(false, Ordering::SeqCst);
    rig.app.server_upload_sealed();
    rig.pump();
    assert!(rig.app.srv.sealed.is_empty());
    assert!(rig.state.read("sealed.json").unwrap().is_none());
}

#[test]
fn corrupted_saved_answers_are_preserved_and_never_overwritten_as_an_empty_queue() {
    let state = crate::testkit::MemState::default();
    state.write("sealed.json", b"{damaged").unwrap();
    let mut rig = Rig::with(state, crate::testkit::MemStores::default());
    assert!(!rig.app.srv.sealed_available);
    let view = page(&mut rig);
    key_and_lock(&mut rig, view);
    seal(&mut rig, view, 1);
    assert_eq!(rig.state.read("sealed.json").unwrap().unwrap(), b"{damaged");
    assert!(rig.app.srv.sealed.is_empty());
    assert!(rig.net.seen_to("/sealed-submit").is_empty());
}

#[test]
fn locked_browser_file_dialogs_close_but_foreign_windows_and_page_alerts_do_not() {
    let mut rig = Rig::new();
    let view = page(&mut rig);
    lock(&mut rig, view);
    rig.take();
    for (owned, children, handle) in [
        (true, vec!["DirectUIHWND".into()], 11),
        (false, vec!["DirectUIHWND".into()], 12),
        (true, vec!["Static".into()], 13),
    ] {
        rig.send(Event::BrowserWindow {
            class: "#32770".into(),
            owned_by_browser: owned,
            children,
            handle,
        });
    }
    let closed: Vec<_> = rig
        .commands
        .iter()
        .filter_map(|command| match command {
            UiCommand::CloseWindow { handle } => Some(*handle),
            _ => None,
        })
        .collect();
    assert_eq!(closed, vec![11]);
}

#[test]
fn a_foreign_frame_cannot_start_the_managed_lock() {
    let mut rig = Rig::new();
    let view = page(&mut rig);
    for source in [
        "https://foreign.test",
        "http://exam.test",
        "https://exam.test:8443",
    ] {
        rig.send(Event::PageMessage { view, source: source.into(), json: json!({"action":"lock", "attempt_id":ATTEMPT, "session":SESSION, "token":"managed-token"}).to_string() });
    }
    assert!(!rig.lock.is_locked());
    assert_eq!(rig.helper.0.lock().unwrap().started, 0);
    assert!(!rig.state.0.lock().unwrap().contains_key("locked.marker"));
}

#[test]
fn failed_helper_prevents_effects_and_failed_effects_release_only_that_helper() {
    let mut rig = Rig::new();
    let view = page(&mut rig);
    rig.helper.0.lock().unwrap().fail_start = true;
    lock(&mut rig, view);
    assert!(!rig.lock.is_locked());
    assert_eq!(rig.lock.count("lock"), 0);
    assert_eq!(rig.app.lock_owner(), None);
    rig.helper.0.lock().unwrap().fail_start = false;
    rig.lock.0.lock().unwrap().fail_lock = true;
    lock(&mut rig, view);
    assert!(!rig.lock.is_locked());
    assert_eq!(rig.helper.0.lock().unwrap().started, 1);
    assert_eq!(rig.helper.0.lock().unwrap().released, 1);
    assert_eq!(rig.app.lock_owner(), None);
}

#[test]
fn only_a_fresh_bound_signed_handin_releases_the_app_lock_and_markers() {
    let mut rig = Rig::new();
    let view = page(&mut rig);
    lock(&mut rig, view);
    assert!(rig.lock.is_locked());
    assert_eq!(rig.app.lock_owner(), Some(LockOwner::Managed));
    assert!(rig.state.0.lock().unwrap().contains_key("locked.marker"));
    rig.net.when("/handin", |request| {
        reply(200, handin(request, SESSION, Some("old-nonce")))
    });
    message(&mut rig, view, json!({"action":"unlock"}));
    assert!(rig.lock.is_locked());
    assert_eq!(rig.helper.0.lock().unwrap().released, 0);
    rig.net.when("/handin", |request| {
        reply(200, handin(request, "foreign-session", None))
    });
    message(&mut rig, view, json!({"action":"unlock"}));
    assert!(rig.lock.is_locked());
    rig.net.when("/handin", |request| {
        reply(200, handin(request, SESSION, None))
    });
    message(&mut rig, view, json!({"action":"unlock"}));
    assert!(!rig.lock.is_locked());
    assert_eq!(rig.lock.count("unlock"), 1);
    assert_eq!(rig.helper.0.lock().unwrap().released, 1);
    assert!(!rig.state.0.lock().unwrap().contains_key("locked.marker"));
    assert!(rig.state.0.lock().unwrap().contains_key("unlock.clean"));
}

#[test]
fn a_second_attempt_cannot_replace_the_current_lock_or_its_heartbeat() {
    let mut rig = Rig::new();
    let view = page(&mut rig);
    lock(&mut rig, view);
    message(
        &mut rig,
        view,
        json!({"action":"lock", "attempt_id":"attempt-other", "session":"session-other", "token":"other-token"}),
    );
    rig.net.clear_log();
    rig.advance(Duration::from_secs(6), 1);
    assert_eq!(rig.lock.count("lock"), 1);
    assert_eq!(rig.app.srv.session.binding.locked_attempt(), Some(ATTEMPT));
    let beats = rig.net.seen_to("/app-beat");
    assert!(!beats.is_empty());
    for beat in beats {
        let body = beat.json();
        assert!(beat.endpoint.contains(ATTEMPT));
        assert_eq!(body["session"], SESSION);
        assert_eq!(body["locked"], true);
        assert_eq!(beat.bearer, "managed-token");
    }
}

#[test]
fn closing_and_component_shutdown_keep_the_lock_helper_and_evidence() {
    let mut rig = Rig::new();
    let view = page(&mut rig);
    lock(&mut rig, view);
    let marker = rig.state.0.lock().unwrap()["locked.marker"].clone();
    rig.take();
    rig.send(Event::CloseRequested);
    assert!(!rig.saw(|command| matches!(command, UiCommand::Quit { .. })));
    rig.app.shutdown();
    rig.pump();
    assert!(rig.lock.is_locked());
    assert_eq!(rig.lock.count("unlock"), 0);
    assert!(rig.helper.0.lock().unwrap().running);
    assert_eq!(rig.state.0.lock().unwrap()["locked.marker"], marker);
}

#[test]
fn prelock_promotes_without_an_unlock_gap_and_no_longer_accepts_preunlock() {
    let mut rig = Rig::new();
    let view = page(&mut rig);
    message(&mut rig, view, json!({"action":"prelock"}));
    assert_eq!(rig.app.lock_owner(), Some(LockOwner::PreLock));
    lock(&mut rig, view);
    assert_eq!(rig.app.lock_owner(), Some(LockOwner::Managed));
    assert_eq!(rig.lock.count("lock"), 1);
    message(&mut rig, view, json!({"action":"preunlock"}));
    assert!(rig.lock.is_locked());
    assert_eq!(rig.lock.count("unlock"), 0);
}

#[test]
fn server_main_document_resources_load_only_in_the_current_allowed_phase() {
    let mut rig = Rig::new();
    let view = page(&mut rig);
    let resource = |url: &str| Query::Resource {
        method: Some("GET".into()),
        url: url.into(),
        kind: ResourceKind::Document,
        source: format!("{SERVER}/student"),
    };
    assert_eq!(
        rig.app.query(view, &resource(&format!("{SERVER}/student"))),
        Answer::Allow(true)
    );
    for url in [
        "https://evil.test/student",
        "http://exam.test/student",
        "https://exam.test:8443/student",
        "https://exam.test/teacher",
        "https://exam.test/student/login",
        "https://user@exam.test/student",
    ] {
        assert_eq!(
            rig.app.query(view, &resource(url)),
            Answer::Allow(false),
            "{url}"
        );
    }
    lock(&mut rig, view);
    assert_eq!(
        rig.app
            .query(view, &resource(&format!("{SERVER}/student/exam/{ATTEMPT}"))),
        Answer::Allow(true)
    );
    assert_eq!(
        rig.app.query(
            view,
            &resource("https://exam.test/student/exam/another-attempt")
        ),
        Answer::Allow(false)
    );
}

#[test]
fn failed_lock_keeps_the_safety_helper_until_pending_restoration_is_complete() {
    let mut rig = Rig::new();
    let view = page(&mut rig);
    {
        let mut state = rig.lock.0.lock().unwrap();
        state.fail_lock = true;
        state.fail_lock_pending = true;
    }
    lock(&mut rig, view);
    assert!(!rig.lock.is_locked());
    assert_eq!(rig.helper.0.lock().unwrap().started, 1);
    assert_eq!(rig.helper.0.lock().unwrap().released, 0);
    assert!(rig.helper.0.lock().unwrap().running);
    assert_eq!(rig.app.lock_owner(), None);
}

#[test]
fn authorized_release_keeps_the_helper_when_native_restoration_is_still_pending() {
    let mut rig = Rig::new();
    let view = page(&mut rig);
    lock(&mut rig, view);
    rig.lock.0.lock().unwrap().restore_pending = true;
    rig.app.server_unlock_exam("test signed release", false);
    rig.pump();
    assert!(!rig.lock.is_locked());
    assert_eq!(rig.app.lock_owner(), None);
    assert!(rig.helper.0.lock().unwrap().running);
    assert_eq!(rig.helper.0.lock().unwrap().released, 0);
    assert_eq!(rig.helper.0.lock().unwrap().disarmed, 1);
    assert_eq!(rig.helper.0.lock().unwrap().restart_native, None);
}

#[test]
fn prelock_is_restore_only_and_promotion_arms_exam_restart() {
    let mut rig = Rig::new();
    let view = page(&mut rig);
    message(&mut rig, view, json!({"action":"prelock"}));
    assert_eq!(rig.helper.0.lock().unwrap().armed, 0);
    assert_eq!(rig.lock.count("restore_run_once"), 1);
    lock(&mut rig, view);
    assert!(rig.lock.count("restore_run_once") >= 2);
    assert_eq!(rig.helper.0.lock().unwrap().armed, 1);
    assert_eq!(rig.helper.0.lock().unwrap().native_armed, 0);
}

#[test]
fn successful_exam_arms_restart_but_refused_lock_does_not() {
    let mut rig = Rig::new();
    let view = page(&mut rig);
    rig.lock.0.lock().unwrap().fail_lock = true;
    lock(&mut rig, view);
    assert_eq!(rig.helper.0.lock().unwrap().armed, 0);
    let mut rig = Rig::new();
    let view = page(&mut rig);
    lock(&mut rig, view);
    assert_eq!(rig.helper.0.lock().unwrap().armed, 1);
    assert_eq!(rig.helper.0.lock().unwrap().native_armed, 0);
}

#[test]
fn restart_arming_failure_never_releases_an_active_exam() {
    let mut rig = Rig::new();
    let view = page(&mut rig);
    rig.helper.0.lock().unwrap().fail_arm = true;
    lock(&mut rig, view);
    assert!(rig.lock.is_locked());
    assert_eq!(rig.app.lock_owner(), Some(LockOwner::Managed));
    assert_eq!(rig.lock.count("unlock"), 0);
    assert_eq!(rig.helper.0.lock().unwrap().released, 0);
}

#[test]
fn managed_release_retains_marker_until_helper_restart_is_disarmed() {
    let mut rig = Rig::new();
    let view = page(&mut rig);
    lock(&mut rig, view);
    rig.helper.0.lock().unwrap().fail_disarm = true;
    rig.app.server_unlock_exam("test signed release", false);
    assert_eq!(rig.app.lock_owner(), Some(LockOwner::Managed));
    assert!(rig.state.0.lock().unwrap().contains_key("locked.marker"));
    rig.helper.0.lock().unwrap().fail_disarm = false;
    rig.advance(Duration::from_secs(1), 1);
    assert_eq!(rig.app.lock_owner(), None);
    assert!(!rig.state.0.lock().unwrap().contains_key("locked.marker"));
    assert_eq!(rig.helper.0.lock().unwrap().restart_native, None);
}

#[test]
fn authorized_cleanup_retries_retained_restoration_and_releases_the_old_helper() {
    let mut rig = Rig::new();
    let view = page(&mut rig);
    lock(&mut rig, view);
    rig.lock.0.lock().unwrap().restore_pending = true;
    rig.app.server_unlock_exam("test signed release", false);
    assert_eq!(rig.app.lock_owner(), None);
    assert_eq!(
        rig.app.begin_lock(LockOwner::Managed, Default::default()),
        Err(crate::lockctl::LockRefusal::Busy)
    );
    rig.advance(Duration::from_secs(1), 1);
    assert_eq!(rig.helper.0.lock().unwrap().released, 0);
    assert!(rig.lock.count("unlock") >= 2);
    rig.lock.0.lock().unwrap().restore_pending = false;
    rig.advance(Duration::from_secs(1), 1);
    assert_eq!(rig.helper.0.lock().unwrap().released, 1);
    assert!(!rig.helper.0.lock().unwrap().running);
    assert_eq!(
        rig.app.begin_lock(LockOwner::Managed, Default::default()),
        Ok(())
    );
    let unlocks = rig.lock.count("unlock");
    rig.advance(Duration::from_secs(2), 1);
    assert_eq!(rig.lock.count("unlock"), unlocks);
    assert!(rig.lock.is_locked());
}

#[test]
fn refused_lock_cleanup_retries_without_arming_exam_restart() {
    let mut rig = Rig::new();
    {
        let mut state = rig.lock.0.lock().unwrap();
        state.fail_lock = true;
        state.fail_lock_pending = true;
    }
    let view = page(&mut rig);
    lock(&mut rig, view);
    assert_eq!(rig.helper.0.lock().unwrap().armed, 0);
    assert!(rig.helper.0.lock().unwrap().running);
    rig.lock.0.lock().unwrap().restore_pending = false;
    rig.advance(Duration::from_secs(1), 1);
    assert_eq!(rig.helper.0.lock().unwrap().released, 1);
    assert!(!rig.helper.0.lock().unwrap().running);
}

#[test]
fn a_permanently_refused_outbox_record_does_not_stall_the_next_ready_attempt() {
    let mut rig = Rig::new();
    rig.net.when("/events", |request| {
        reply(
            if request.endpoint.contains("refused-attempt") {
                400
            } else {
                200
            },
            json!({"ok":true}),
        )
    });
    for attempt in ["refused-attempt", "ready-attempt"] {
        rig.app.server_enqueue(
            attempt.into(),
            "event-token".into(),
            Some("event-session".into()),
            "previous_run_killed",
            "recovered event",
            "2026-12-06T00:00:00Z",
        );
    }
    rig.pump();
    let sent = rig.net.seen_to("/events");
    assert_eq!(sent.len(), 2);
    assert!(sent[0].endpoint.contains("refused-attempt"));
    assert!(sent[1].endpoint.contains("ready-attempt"));
    assert_eq!(rig.app.srv.outbox.as_ref().unwrap().pending(), 0);
}

fn external_event(rig: &Rig, detail: &str) {
    use crate::ports::{BoxedOutbox, Clock, Stores};
    let mut writer =
        fp_core::outbox::Outbox::open(BoxedOutbox(rig.stores.outbox().unwrap())).unwrap();
    writer
        .enqueue(
            fp_core::outbox::Event {
                attempt_id: ATTEMPT.into(),
                token: "event-token".into(),
                session: Some(SESSION.into()),
                kind: "focus_lost".into(),
                detail: detail.into(),
                client_time: "2026-12-06T00:00:00Z".into(),
            },
            rig.clock.wall_ms(),
        )
        .unwrap();
}

#[test]
fn an_idle_outbox_discovers_events_written_by_another_process() {
    let mut rig = Rig::new();
    rig.net.when("/events", |_| reply(200, json!({})));
    assert_eq!(rig.app.srv.outbox.as_ref().unwrap().pending(), 0);
    external_event(&rig, "helper event");
    rig.send(Event::Tick);
    assert_eq!(rig.net.seen_to("/events").len(), 1);
    assert_eq!(rig.stores.0.lock().unwrap().outbox.pending(), 0);
}

#[test]
fn concurrent_event_append_preserves_the_original_inflight_response_and_new_events() {
    let mut rig = Rig::new();
    rig.net.when("/events", |_| reply(200, json!({})));
    rig.app.server_enqueue(
        ATTEMPT.into(),
        "event-token".into(),
        Some(SESSION.into()),
        "focus_lost",
        "original",
        "2026-12-06T00:00:00Z",
    );
    let job = rig.app.take_jobs().pop().unwrap();
    assert!(rig.app.srv.outbox_busy);
    external_event(&rig, "concurrent helper");
    rig.app.server_enqueue(
        ATTEMPT.into(),
        "event-token".into(),
        Some(SESSION.into()),
        "focus_lost",
        "concurrent host",
        "2026-12-06T00:00:00Z",
    );
    rig.app.job_done(job.run());
    rig.pump();
    let sent = rig.net.seen_to("/events");
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].json()["events"][0]["detail"], "original");
    assert_eq!(sent[1].json()["events"][0]["detail"], "concurrent helper");
    assert_eq!(sent[1].json()["events"][1]["detail"], "concurrent host");
    assert_eq!(rig.stores.0.lock().unwrap().outbox.pending(), 0);
}

#[test]
fn completed_external_delivery_cannot_drop_a_new_event_while_the_old_request_finishes() {
    use crate::ports::{BoxedOutbox, Clock, Stores};
    let mut rig = Rig::new();
    rig.net.when("/events", |_| reply(200, json!({})));
    rig.app.server_enqueue(
        ATTEMPT.into(),
        "event-token".into(),
        Some(SESSION.into()),
        "focus_lost",
        "old",
        "2026-12-06T00:00:00Z",
    );
    let old_job = rig.app.take_jobs().pop().unwrap();
    let mut external =
        fp_core::outbox::Outbox::open(BoxedOutbox(rig.stores.outbox().unwrap())).unwrap();
    let now = rig.clock.wall_ms();
    let request = external.next_request(now).unwrap().unwrap();
    external
        .complete(request, Some(200), None, now, |_| None)
        .unwrap();
    rig.app.server_enqueue(
        ATTEMPT.into(),
        "event-token".into(),
        Some(SESSION.into()),
        "focus_lost",
        "new",
        "2026-12-06T00:00:00Z",
    );
    assert_eq!(rig.stores.0.lock().unwrap().outbox.pending(), 1);
    assert!(rig.app.srv.outbox_busy);
    assert!(rig.app.take_jobs().is_empty());
    rig.app.job_done(old_job.run());
    rig.send(Event::Tick);
    let sent = rig.net.seen_to("/events");
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1].json()["events"][0]["detail"], "new");
    assert_eq!(rig.stores.0.lock().unwrap().outbox.pending(), 0);
}

#[test]
fn refreshing_the_outbox_keeps_per_record_retry_after_batch_refusal() {
    let mut rig = Rig::new();
    rig.net.when("/events", |request| {
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        reply(
            if body["events"].as_array().unwrap().len() > 1 {
                400
            } else {
                200
            },
            json!({}),
        )
    });
    rig.app.srv.outbox_busy = true;
    for detail in ["first", "second"] {
        rig.app.server_enqueue(
            ATTEMPT.into(),
            "event-token".into(),
            Some(SESSION.into()),
            "focus_lost",
            detail,
            "2026-12-06T00:00:00Z",
        );
    }
    rig.app.srv.outbox_busy = false;
    rig.app.server_flush_outbox();
    rig.pump();
    let sent = rig.net.seen_to("/events");
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[0].json()["events"].as_array().unwrap().len(), 2);
    assert_eq!(sent[1].json()["events"].as_array().unwrap().len(), 1);
    assert_eq!(sent[2].json()["events"].as_array().unwrap().len(), 1);
    assert_eq!(rig.stores.0.lock().unwrap().outbox.pending(), 0);
}

#[test]
fn unicode_event_detail_stays_inside_the_durable_wire_byte_limit() {
    let mut rig = Rig::new();
    rig.net.when("/events", |_| reply(200, json!({})));
    rig.app.server_enqueue(
        ATTEMPT.into(),
        "event-token".into(),
        Some(SESSION.into()),
        "focus_lost",
        &"测".repeat(2000),
        "2026-12-06T00:00:00Z",
    );
    rig.pump();
    let sent = rig.net.seen_to("/events");
    assert_eq!(sent.len(), 1);
    assert_eq!(
        sent[0].json()["events"][0]["detail"]
            .as_str()
            .unwrap()
            .len(),
        1998
    );
    assert_eq!(rig.stores.0.lock().unwrap().outbox.pending(), 0);
}

#[test]
fn managed_marker_binds_actual_process_creation_identity_and_lock_generation() {
    let mut rig = Rig::new();
    let view = page(&mut rig);
    lock(&mut rig, view);
    let bytes = rig.state.0.lock().unwrap()["locked.marker"].clone();
    let marker: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(marker["OwnerPid"], 4242);
    assert_eq!(marker["OwnerStartTicks"], 639006000000000000i64);
    assert_eq!(marker["LockGeneration"], rig.app.lock_generation());
    assert_eq!(
        rig.helper.0.lock().unwrap().restart_mode,
        Some(fp_core::watchdog::RestartMode::Managed)
    );
}

#[test]
fn missing_process_identity_never_writes_a_fabricated_watchdog_report_authority() {
    let mut rig = Rig::new();
    let view = page(&mut rig);
    let system = crate::testkit::FakeSystem::default();
    *system.process.lock().unwrap() = None;
    rig.app.p.system = Arc::new(system);
    lock(&mut rig, view);
    assert!(rig.lock.is_locked());
    assert!(!rig.state.0.lock().unwrap().contains_key("locked.marker"));
}

#[derive(Clone)]
struct MarkerState {
    inner: crate::testkit::MemState,
    fail_read: Arc<AtomicBool>,
    fail_remove: Arc<AtomicBool>,
}

impl StateStore for MarkerState {
    fn read(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        if name == "locked.marker" && self.fail_read.load(Ordering::SeqCst) {
            return Err(io::Error::other("injected marker read failure"));
        }
        self.inner.read(name)
    }
    fn write(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        self.inner.write(name, bytes)
    }
    fn remove(&self, name: &str) -> io::Result<()> {
        if name == "locked.marker" && self.fail_remove.load(Ordering::SeqCst) {
            return Err(io::Error::other("injected marker removal failure"));
        }
        self.inner.remove(name)
    }
    fn path(&self, name: &str) -> PathBuf {
        self.inner.path(name)
    }
}

fn recovered_marker(rig: &Rig) -> Vec<u8> {
    let bytes = serde_json::to_vec(&json!({"AttemptId":"recovered-attempt", "Token":"recovery-token", "Session":"recovery-session", "OwnerPid":1, "OwnerStartTicks":1})).unwrap();
    rig.state.write("locked.marker", &bytes).unwrap();
    bytes
}

#[test]
fn startup_retains_the_marker_until_outbox_persistence_recovers() {
    for unavailable in [false, true] {
        let mut rig = Rig::new();
        let bytes = recovered_marker(&rig);
        {
            let mut stores = rig.stores.0.lock().unwrap();
            stores.fail_outbox_write = !unavailable;
            stores.fail_outbox_read = unavailable;
        }
        rig.net.when("/events", |_| reply(200, json!({"ok":true})));
        rig.app.start();
        rig.pump();
        assert_eq!(rig.state.read("locked.marker").unwrap(), Some(bytes));
        assert!(rig.saw(|c| matches!(c, UiCommand::ShowStart { .. })));
        assert!(!rig.app.update_exam_allowed());
        assert!(!rig.lock.is_locked());
        assert!(rig.net.seen_to("/events").is_empty());
        {
            let mut stores = rig.stores.0.lock().unwrap();
            stores.fail_outbox_write = false;
            stores.fail_outbox_read = false;
        }
        rig.advance(Duration::from_secs(6), 1);
        assert_eq!(rig.state.read("locked.marker").unwrap(), None);
        assert_eq!(rig.net.seen_to("/events").len(), 1);
        assert!(!rig.app.srv.marker_recovery_pending);
    }
}

#[test]
fn marker_removal_failure_does_not_duplicate_a_delivered_event_across_restart() {
    let mut rig = Rig::new();
    let bytes = recovered_marker(&rig);
    let state = MarkerState {
        inner: rig.state.clone(),
        fail_read: Arc::new(AtomicBool::new(false)),
        fail_remove: Arc::new(AtomicBool::new(true)),
    };
    rig.app.p.state = Arc::new(state.clone());
    rig.net.when("/events", |_| reply(200, json!({"ok":true})));
    rig.app.start();
    rig.pump();
    rig.advance(Duration::from_secs(6), 2);
    assert_eq!(rig.net.seen_to("/events").len(), 1);
    assert_eq!(rig.stores.0.lock().unwrap().outbox.pending(), 0);
    assert_eq!(rig.state.read("locked.marker").unwrap(), Some(bytes));
    let mut restarted = Rig::with(rig.state.clone(), rig.stores.clone());
    restarted.app.p.state = Arc::new(state.clone());
    restarted
        .net
        .when("/events", |_| reply(200, json!({"ok":true})));
    restarted.app.start();
    restarted.pump();
    assert!(restarted.net.seen_to("/events").is_empty());
    state.fail_remove.store(false, Ordering::SeqCst);
    restarted.advance(Duration::from_secs(6), 1);
    assert_eq!(restarted.state.read("locked.marker").unwrap(), None);
    assert!(restarted.net.seen_to("/events").is_empty());
    assert!(!restarted.app.srv.marker_recovery_pending);
}

#[test]
fn full_outbox_preserves_recovery_marker_without_evicting_older_events() {
    let mut rig = Rig::new();
    let bytes = recovered_marker(&rig);
    let legacy = "{\"aid\":\"older-attempt\",\"token\":\"token\",\"type\":\"event\"}\n"
        .repeat(fp_core::outbox::MAX_ENTRIES);
    rig.stores.0.lock().unwrap().outbox = fp_core::outbox::Snapshot::default()
        .import_legacy(
            fp_core::outbox::LegacySource::Events,
            "1:2",
            legacy.as_bytes(),
            0,
        )
        .unwrap();
    rig.net.set_offline(true);
    rig.app.start();
    rig.pump();
    assert_eq!(
        rig.stores.0.lock().unwrap().outbox.pending(),
        fp_core::outbox::MAX_ENTRIES
    );
    assert_eq!(rig.state.read("locked.marker").unwrap(), Some(bytes));
    rig.net.set_offline(false);
    rig.net.when("/events", |_| reply(200, json!({"ok":true})));
    rig.advance(Duration::from_secs(6), 3);
    assert_eq!(rig.stores.0.lock().unwrap().outbox.pending(), 0);
    assert_eq!(rig.state.read("locked.marker").unwrap(), None);
    assert_eq!(rig.net.seen_to("recovered-attempt/events").len(), 1);
}

#[test]
fn unreadable_marker_and_stale_retry_never_remove_a_new_generation_marker() {
    let mut rig = Rig::new();
    let bytes = recovered_marker(&rig);
    let state = MarkerState {
        inner: rig.state.clone(),
        fail_read: Arc::new(AtomicBool::new(true)),
        fail_remove: Arc::new(AtomicBool::new(false)),
    };
    rig.app.p.state = Arc::new(state.clone());
    rig.app.start();
    rig.pump();
    assert_eq!(rig.state.read("locked.marker").unwrap(), Some(bytes));
    assert!(rig.app.srv.marker_recovery_pending);
    state.fail_read.store(false, Ordering::SeqCst);
    assert_eq!(
        rig.app.begin_lock(LockOwner::Managed, Default::default()),
        Ok(())
    );
    let fresh = br#"{"AttemptId":"fresh","Token":"fresh-token"}"#.to_vec();
    rig.state.write("locked.marker", &fresh).unwrap();
    rig.advance(Duration::from_secs(6), 1);
    assert_eq!(rig.state.read("locked.marker").unwrap(), Some(fresh));
    assert!(rig.net.seen_to("/events").is_empty());
}

#[test]
fn old_managed_evidence_waits_for_a_resumed_native_exam_then_is_reported_once() {
    let mut rig = Rig::new();
    let bytes = recovered_marker(&rig);
    rig.stores.0.lock().unwrap().native =
        Some(fp_core::native_lock::NativeLockState::new("ABCD2345".into(), 1).unwrap());
    rig.net.set_offline(true);
    rig.app.start();
    rig.pump();
    assert_eq!(rig.app.lock_owner(), Some(LockOwner::Native));
    rig.advance(Duration::from_secs(6), 1);
    assert_eq!(rig.state.read("locked.marker").unwrap(), Some(bytes));
    assert!(rig.net.seen_to("/events").is_empty());
    assert!(rig.app.oj_release("test signed native release"));
    rig.net.set_offline(false);
    rig.net.when("/events", |_| reply(200, json!({"ok":true})));
    rig.advance(Duration::from_secs(6), 1);
    assert_eq!(rig.state.read("locked.marker").unwrap(), None);
    assert_eq!(rig.net.seen_to("/events").len(), 1);
    assert_eq!(rig.lock.count("recover_on_start"), 1);
    assert!(!rig.app.srv.marker_recovery_pending);
}

#[test]
fn acknowledgment_during_enqueue_cas_cannot_drop_the_new_event() {
    use crate::ports::{BoxedOutbox, Clock, Stores};
    let mut rig = Rig::new();
    rig.net.when("/events", |_| reply(200, json!({})));
    rig.app.server_enqueue(
        ATTEMPT.into(),
        "event-token".into(),
        Some(SESSION.into()),
        "focus_lost",
        "old",
        "2026-12-06T00:00:00Z",
    );
    let old_job = rig.app.take_jobs().pop().unwrap();
    let before_ack = rig.stores.0.lock().unwrap().outbox.clone();
    let mut external =
        fp_core::outbox::Outbox::open(BoxedOutbox(rig.stores.outbox().unwrap())).unwrap();
    let now = rig.clock.wall_ms();
    let request = external.next_request(now).unwrap().unwrap();
    external
        .complete(request, Some(200), None, now, |_| None)
        .unwrap();
    {
        let mut data = rig.stores.0.lock().unwrap();
        data.replace_outbox_on_next_store = Some(data.outbox.clone());
        data.outbox = before_ack;
    }
    rig.app.server_enqueue(
        ATTEMPT.into(),
        "event-token".into(),
        Some(SESSION.into()),
        "focus_lost",
        "new",
        "2026-12-06T00:00:00Z",
    );
    assert_eq!(rig.stores.0.lock().unwrap().outbox.pending(), 1);
    assert!(rig.app.srv.outbox_busy);
    assert!(rig.app.take_jobs().is_empty());
    rig.app.job_done(old_job.run());
    rig.send(Event::Tick);
    let sent = rig.net.seen_to("/events");
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1].json()["events"][0]["detail"], "new");
    assert_eq!(rig.stores.0.lock().unwrap().outbox.pending(), 0);
}

#[test]
fn prior_lock_hand_in_completion_preserves_the_new_locks_inflight_check() {
    let mut rig = Rig::new();
    let view = page(&mut rig);
    lock(&mut rig, view);
    rig.app.server_hand_in(true);
    let old = rig.app.take_jobs();
    assert_eq!(old.len(), 1);
    rig.app.server_unlock_exam("test authorized release", false);
    rig.pump();
    lock(&mut rig, view);
    rig.app.server_hand_in(true);
    let current = rig.app.take_jobs();
    assert_eq!(current.len(), 1);
    assert!(rig.app.srv.unlock_busy);
    rig.app.take_output();
    rig.app.job_done(old.into_iter().next().unwrap().run());
    assert!(rig.app.srv.unlock_busy);
    assert!(rig.app.take_output().commands.is_empty());
    assert!(rig.lock.is_locked());
    rig.app.job_done(current.into_iter().next().unwrap().run());
    assert!(!rig.app.srv.unlock_busy);
}

#[test]
fn prior_lock_online_exit_completion_cannot_replace_the_new_exit_dialog() {
    let mut rig = Rig::new();
    let view = page(&mut rig);
    lock(&mut rig, view);
    rig.app.server_prompt_exit();
    let id = rig.app.srv.exit_dialog.unwrap();
    rig.app.handle(Event::DialogResult {
        id,
        result: DialogResult {
            button: Some("submit".into()),
            text: Some("123456".into()),
            checked: Vec::new(),
        },
    });
    let old = rig.app.take_jobs();
    assert_eq!(old.len(), 1);
    rig.app.server_unlock_exam("test authorized release", false);
    rig.pump();
    lock(&mut rig, view);
    rig.app.server_prompt_exit();
    let current = rig.app.srv.exit_dialog.unwrap();
    assert_ne!(id, current);
    rig.app.take_output();
    rig.app.job_done(old.into_iter().next().unwrap().run());
    assert_eq!(rig.app.srv.exit_dialog, Some(current));
    assert!(rig.app.srv.exit_busy);
    assert!(rig.app.take_output().commands.is_empty());
    assert!(rig.lock.is_locked());
}
