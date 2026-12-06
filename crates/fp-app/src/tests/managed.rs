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
