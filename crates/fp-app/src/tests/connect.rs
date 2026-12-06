use crate::api::*;
use crate::lockctl::LockOwner;
use crate::ports::{Clock, LockHost};
use crate::testkit::{Rig, TEST_KEY, reply};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use fp_core::connect::wire::{ExamState, LeaveReason, PendingLeave, StateMessage};
use fp_core::crypto::sign;
use fp_core::http::ApiRequest;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use url::Url;

const ATTEMPT: &str = "attempt_12345678";
const TOKEN: &str = "attempt_token_1234567890";
const NOW: i64 = 1_800_000_000;
const PAGE: &str = "https://school.test/quizzes/42";

fn challenge(page: &str) -> String {
    let url = Url::parse(page).unwrap();
    format!(
        "fpx1.{}.{}",
        URL_SAFE_NO_PAD.encode(json!({"o": url.origin().ascii_serialization()}).to_string()),
        "0".repeat(64)
    )
}

fn state(state: ExamState, nonce: &str, now: i64, deadline: i64) -> Value {
    let allowed = vec!["assets.school.test".to_owned()];
    let proof = sign(
        TEST_KEY.as_bytes(),
        &StateMessage {
            attempt_id: ATTEMPT,
            state,
            reason: None,
            deadline,
            server_time: now,
            nonce,
            allowed: &allowed,
        }
        .message(),
    );
    json!({"attempt_id": ATTEMPT, "nonce": nonce, "state": state.as_str(), "deadline": deadline,
        "server_time": now, "allowed": allowed, "proofs": [proof]})
}

fn request_nonce(request: &ApiRequest) -> String {
    if let Ok(body) = serde_json::from_slice::<Value>(&request.body) {
        body.get("nonce")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_default()
    } else {
        Url::parse(&format!("https://api.test/{}", request.endpoint))
            .unwrap()
            .query_pairs()
            .find(|(key, _)| key == "nonce")
            .map(|(_, value)| value.into_owned())
            .unwrap_or_default()
    }
}

fn server(rig: &Rig, page: &str) -> Arc<Mutex<ExamState>> {
    let current = Arc::new(Mutex::new(ExamState::Started));
    let poll_state = current.clone();
    let clock = rig.clock.clone();
    rig.net.when("/state", move |request| {
        reply(
            200,
            state(
                *poll_state.lock().unwrap(),
                &request_nonce(request),
                clock.server_ms() / 1000,
                NOW + 3600,
            ),
        )
    });
    rig.net.on(|request| {
        (request.endpoint == "api/device/attempts").then(|| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            let mut answer = state(ExamState::Started, &body["ts"].to_string(), NOW, NOW + 3600);
            answer["attempt_token"] = json!(TOKEN);
            reply(201, answer)
        })
    });
    let page = page.to_owned();
    let lock = rig.lock.clone();
    rig.net.when("/ticket", move |_| {
        assert!(
            lock.is_locked(),
            "a ticket must never be requested before lock effects"
        );
        reply(
            200,
            json!({"ticket_url": format!("{page}?fp_ticket=ticket_12345678")}),
        )
    });
    rig.net.when("/leave", |request| {
        reply(
            200,
            state(ExamState::Ended, &request_nonce(request), NOW, NOW + 3600),
        )
    });
    current
}

fn begin(rig: &mut Rig, page: &str) {
    rig.app
        .connect_begin(challenge(page), Url::parse(page).unwrap());
    rig.pump();
}

fn running(page: &str) -> (Rig, ViewId, Arc<Mutex<ExamState>>) {
    let mut rig = Rig::new();
    let state = server(&rig, page);
    begin(&mut rig, page);
    rig.answer("keep");
    rig.ready_views();
    let view = rig
        .view_of(ViewKind::ConnectExam)
        .expect("the exam view opens");
    assert_eq!(rig.app.lock_owner(), Some(LockOwner::Connect));
    (rig, view, state)
}

fn exit(rig: &mut Rig) {
    rig.send(Event::Toolbar(ToolbarAction::Button("connect_exit".into())));
}

#[test]
fn consent_precedes_the_attempt_and_cancel_has_no_lock_or_network_effects() {
    let mut rig = Rig::new();
    server(&rig, PAGE);
    begin(&mut rig, PAGE);
    let spec = &rig.dialogs.front().unwrap().1;
    assert_eq!(spec.default_button.as_deref(), Some("cancel"));
    assert_eq!(spec.kind, DialogKind::PreLock);
    assert!(rig.net.seen().is_empty());
    rig.answer("cancel");
    assert!(!rig.app.connect_busy());
    assert!(!rig.lock.is_locked());
    assert_eq!(rig.helper.0.lock().unwrap().started, 0);
    assert!(rig.net.seen().is_empty());
}

#[test]
fn disabled_or_ended_exams_and_failed_creations_never_lock_either_transport() {
    for page in [PAGE, "http://10.200.31.64/quizzes/42"] {
        for (status, body, text) in [
            (
                403,
                json!({"code":"exam_off", "detail":"other"}),
                "FairPlay is off for this exam",
            ),
            (
                403,
                json!({"detail":"FairPlay is off for this exam"}),
                "FairPlay is off for this exam",
            ),
            (
                403,
                json!({"code":"exam_ended", "detail":"other"}),
                "This exam has ended",
            ),
            (
                403,
                json!({"detail":"This exam has ended"}),
                "This exam has ended",
            ),
            (
                429,
                json!({"code":"exam_off"}),
                "FairPlay is busy right now",
            ),
            (410, json!({}), "This exam page expired"),
            (409, json!({}), "This exam page was already used"),
            (422, json!({}), "FairPlay could not check this exam page"),
            (
                500,
                json!({"message":"untrusted text"}),
                "FairPlay could not start this exam",
            ),
        ] {
            let mut rig = Rig::new();
            rig.net.on(move |request| {
                (request.endpoint == "api/device/attempts").then(|| reply(status, body.clone()))
            });
            begin(&mut rig, page);
            rig.answer("keep");
            assert!(!rig.lock.is_locked());
            assert!(!rig.app.connect_busy());
            assert_eq!(rig.helper.0.lock().unwrap().started, 0);
            assert!(rig.net.seen_to("/ticket").is_empty());
            assert!(rig.saw(|command| matches!(command, UiCommand::ShowStart { notice: Some(notice), .. } if notice.starts_with(text) && notice.ends_with("Your PC is not locked."))));
        }
    }
}

#[test]
fn signed_create_then_helper_lock_ticket_and_matching_http_transport() {
    for page in [PAGE, "http://10.200.31.64/quizzes/42"] {
        let (rig, view, _) = running(page);
        let create = rig.net.seen_to("api/device/attempts")[0].clone();
        assert_eq!(create.method, fp_core::http::Method::Post);
        let body = create.json();
        assert_eq!(
            body["signature"],
            sign(
                TEST_KEY.as_bytes(),
                &fp_core::connect::wire::attempt_message(
                    body["challenge"].as_str().unwrap(),
                    body["device_id"].as_str().unwrap(),
                    body["ts"].as_i64().unwrap()
                )
            )
        );
        let ticket = rig.net.seen_to("/ticket").pop().unwrap();
        assert_eq!(ticket.bearer, TOKEN);
        assert_eq!(
            ticket.header("X-FairPlay-Device"),
            Some("0123456789abcdef0123456789abcdef01234567")
        );
        assert!(rig.saw(|command| matches!(command, UiCommand::Navigate { view: target, url } if *target == view && url.starts_with(page) && url.contains("fp_ticket="))));
        assert_eq!(rig.helper.0.lock().unwrap().started, 1);
        assert!(
            rig.lock
                .calls()
                .iter()
                .any(|call| call.contains("polite_prepare"))
        );
    }
}

#[test]
fn a_forged_create_or_wrong_nonce_never_starts_the_lock() {
    for changed in ["proofs", "nonce", "attempt_id"] {
        let mut rig = Rig::new();
        server(&rig, PAGE);
        rig.net.on(move |request| {
            (request.endpoint == "api/device/attempts").then(|| {
                let body: Value = serde_json::from_slice(&request.body).unwrap();
                let mut answer =
                    state(ExamState::Started, &body["ts"].to_string(), NOW, NOW + 3600);
                answer["attempt_token"] = json!(TOKEN);
                answer[changed] = if changed == "proofs" {
                    json!(["0".repeat(64)])
                } else {
                    json!("another_12345678")
                };
                reply(201, answer)
            })
        });
        begin(&mut rig, PAGE);
        rig.answer("keep");
        assert!(!rig.lock.is_locked());
        assert!(rig.net.seen_to("/ticket").is_empty());
        assert!(!rig.app.connect_busy());
    }
}

#[test]
fn helper_refusal_records_the_abandoned_attempt_and_never_requests_a_ticket() {
    let mut rig = Rig::new();
    server(&rig, PAGE);
    rig.helper.0.lock().unwrap().fail_start = true;
    rig.net
        .when("/leave", |_| Err(crate::ports::NetFailure::Unreachable));
    begin(&mut rig, PAGE);
    rig.answer("keep");
    assert!(!rig.lock.is_locked());
    assert!(rig.net.seen_to("/ticket").is_empty());
    let pending = rig.stores.0.lock().unwrap().pending.clone();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].attempt_id, ATTEMPT);
    assert_eq!(pending[0].reason, LeaveReason::BeforeAnswering);
}

#[test]
fn progress_refuses_exit_but_a_nonce_bound_hand_in_releases_and_covers_then_wipes() {
    let (mut rig, view, current) = running(PAGE);
    *current.lock().unwrap() = ExamState::Progress;
    rig.advance(Duration::from_secs(5), 1);
    exit(&mut rig);
    assert!(rig.dialogs.front().unwrap().1.body.contains("Hand in"));
    rig.answer("ok");
    assert!(rig.net.seen_to("/leave").is_empty());
    assert!(rig.lock.is_locked());
    *current.lock().unwrap() = ExamState::Submitted;
    rig.advance(Duration::from_secs(5), 1);
    assert!(!rig.lock.is_locked());
    assert_eq!(rig.helper.0.lock().unwrap().released, 1);
    assert!(rig.saw(
        |command| matches!(command, UiCommand::CoverView { view: covered, .. } if *covered == view)
    ));
    assert!(!rig.saw(
        |command| matches!(command, UiCommand::CloseView { view: closed, .. } if *closed == view)
    ));
    rig.advance(Duration::from_secs(59), 1);
    assert!(rig.app.connect_busy());
    rig.advance(Duration::from_secs(1), 1);
    assert!(!rig.app.connect_busy());
    assert!(rig.saw(|command| matches!(command, UiCommand::CloseView { view: closed, wipe: true } if *closed == view)));
}

#[test]
fn exit_confirmation_waits_and_rechecks_progress_when_the_button_is_pressed() {
    let (mut rig, _, current) = running(PAGE);
    exit(&mut rig);
    assert!(
        !rig.dialogs
            .front()
            .unwrap()
            .1
            .buttons
            .iter()
            .find(|button| button.id == "leave")
            .unwrap()
            .enabled
    );
    rig.advance(Duration::from_secs(5), 2);
    assert!(
        rig.dialogs
            .front()
            .unwrap()
            .1
            .buttons
            .iter()
            .find(|button| button.id == "leave")
            .unwrap()
            .enabled
    );
    *current.lock().unwrap() = ExamState::Progress;
    rig.advance(Duration::from_secs(5), 1);
    rig.answer("leave");
    assert!(rig.net.seen_to("/leave").is_empty());
    assert!(rig.lock.is_locked());
}

#[test]
fn an_early_leave_button_cannot_skip_the_ten_second_wait() {
    let (mut rig, _, _) = running(PAGE);
    exit(&mut rig);
    rig.answer("leave");
    assert!(rig.net.seen_to("/leave").is_empty());
    assert!(rig.lock.is_locked());
}

#[test]
fn before_answering_leave_requires_a_signed_terminal_receipt() {
    let (mut rig, _, _) = running(PAGE);
    rig.net.when("/leave", |request| {
        reply(
            200,
            state(ExamState::Started, &request_nonce(request), NOW, NOW + 3600),
        )
    });
    exit(&mut rig);
    rig.advance(Duration::from_secs(10), 1);
    rig.answer("leave");
    assert!(rig.lock.is_locked());
    assert!(rig.stores.0.lock().unwrap().pending.is_empty());
}

#[test]
fn offline_exit_requires_durable_save_and_replays_on_reconnection() {
    let (mut rig, _, _) = running(PAGE);
    rig.net.set_offline(true);
    rig.advance(Duration::from_secs(60), 1);
    rig.stores.0.lock().unwrap().fail_pending_write = true;
    exit(&mut rig);
    rig.answer("leave");
    assert!(rig.lock.is_locked());
    assert!(rig.stores.0.lock().unwrap().pending.is_empty());
    rig.stores.0.lock().unwrap().fail_pending_write = false;
    exit(&mut rig);
    rig.answer("leave");
    assert!(!rig.lock.is_locked());
    assert_eq!(rig.stores.0.lock().unwrap().pending.len(), 1);
    rig.net.set_offline(false);
    rig.send(Event::NetworkChanged { available: true });
    assert!(rig.stores.0.lock().unwrap().pending.is_empty());
}

#[test]
fn a_previous_unacknowledged_exit_blocks_new_attempt_creation() {
    let mut rig = Rig::new();
    rig.stores.0.lock().unwrap().pending.push(PendingLeave {
        attempt_id: ATTEMPT.into(),
        attempt_token: TOKEN.into(),
        reason: LeaveReason::Offline,
        at: NOW,
    });
    rig.net.when("/leave", |_| reply(503, json!({})));
    begin(&mut rig, PAGE);
    rig.answer("keep");
    assert!(
        !rig.net
            .seen()
            .iter()
            .any(|seen| seen.endpoint == "api/device/attempts")
    );
    assert!(!rig.lock.is_locked());
    assert_eq!(rig.stores.0.lock().unwrap().pending.len(), 1);
}

#[test]
fn wrong_nonce_and_busy_polls_do_not_unlock_and_busy_delays_offline_exit() {
    let (mut rig, _, _) = running(PAGE);
    rig.net.when("/state", |_| {
        reply(
            200,
            state(ExamState::Submitted, "wrong_nonce_123456", NOW, NOW + 3600),
        )
    });
    rig.advance(Duration::from_secs(5), 1);
    assert!(rig.lock.is_locked());
    rig.net.when("/state", |_| reply(429, json!({})));
    rig.advance(Duration::from_secs(55), 1);
    exit(&mut rig);
    assert!(
        !rig.dialogs
            .front()
            .unwrap()
            .1
            .buttons
            .iter()
            .any(|button| button.id == "leave" && button.enabled)
    );
    assert!(rig.lock.is_locked());
}

#[test]
fn navigation_scope_refuses_foreign_links_but_confirms_real_redirect_hops() {
    let (mut rig, view, _) = running(PAGE);
    let nav = |url: &str, id, redirected, user| {
        Query::Navigation(NavInfo {
            kind: fp_core::connect::scope::NavigationKind::Link,
            view,
            nav_id: id,
            url: url.into(),
            source: PAGE.into(),
            user_initiated: user,
            redirected,
            method: "GET".into(),
            open_tabs: 1,
        })
    };
    assert_eq!(
        rig.app.query(view, &nav(PAGE, 7, false, true)),
        Answer::Nav(NavDecision::Allow)
    );
    assert_eq!(
        rig.app
            .query(view, &nav("https://saml.school.test/login", 7, true, false)),
        Answer::Nav(NavDecision::Allow)
    );
    assert_eq!(
        rig.app.query(
            view,
            &Query::FrameNavigation {
                url: "https://saml.school.test/frame".into(),
                source: PAGE.into()
            }
        ),
        Answer::Allow(true)
    );
    assert!(matches!(
        rig.app
            .query(view, &nav("https://evil.test/", 8, false, true)),
        Answer::Nav(NavDecision::Block { .. })
    ));
    assert_eq!(
        rig.app.query(
            view,
            &Query::FrameNavigation {
                url: "https://evil.test/".into(),
                source: PAGE.into()
            }
        ),
        Answer::Allow(false)
    );
    rig.send(Event::NavigationCompleted {
        view,
        nav_id: 7,
        ok: true,
        url: PAGE.into(),
        http_status: Some(200),
    });
    assert_eq!(
        rig.app.query(
            view,
            &Query::FrameNavigation {
                url: "https://saml.school.test/frame".into(),
                source: PAGE.into()
            }
        ),
        Answer::Allow(false)
    );
}

#[test]
fn late_create_completion_after_timeout_is_ignored() {
    let mut rig = Rig::new();
    server(&rig, PAGE);
    begin(&mut rig, PAGE);
    let (id, _) = rig.dialogs.pop_front().unwrap();
    rig.app.handle(Event::DialogResult {
        id,
        result: DialogResult {
            button: Some("keep".into()),
            text: None,
            checked: vec![],
        },
    });
    let jobs = rig.app.take_jobs();
    assert_eq!(jobs.len(), 1);
    rig.advance(Duration::from_secs(10), 1);
    for job in jobs {
        rig.app.job_done(job.run());
    }
    rig.pump();
    assert!(!rig.lock.is_locked());
    assert!(rig.net.seen_to("/ticket").is_empty());
}

#[test]
fn reload_and_history_keep_their_navigation_kind_even_when_the_method_is_post() {
    let (mut rig, view, _) = running(PAGE);
    for kind in [
        fp_core::connect::scope::NavigationKind::Reload,
        fp_core::connect::scope::NavigationKind::BackForward,
    ] {
        let result = rig.app.query(
            view,
            &Query::Navigation(NavInfo {
                kind,
                view,
                nav_id: 100,
                url: "https://unrelated-signin.test/login".into(),
                source: PAGE.into(),
                user_initiated: true,
                redirected: false,
                method: "POST".into(),
                open_tabs: 1,
            }),
        );
        assert!(matches!(result, Answer::Nav(NavDecision::Block { .. })));
    }
    assert!(rig.lock.is_locked());
}
