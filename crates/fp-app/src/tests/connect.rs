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
    let view = rig
        .view_of(ViewKind::ConnectExam)
        .expect("the exam view opens");
    rig.ready_views();
    assert_eq!(rig.app.lock_owner(), Some(LockOwner::Connect));
    (rig, view, state)
}

fn exit(rig: &mut Rig) {
    rig.send(Event::Toolbar(ToolbarAction::Button("connect_exit".into())));
}

fn app_in_the_way(rig: &Rig) {
    rig.lock
        .0
        .lock()
        .unwrap()
        .apps
        .push(fp_core::polite::AppInWay {
            id: fp_core::process_consent::ProcessId {
                pid: 100,
                started_ticks: 1,
            },
            name: "Notepad".into(),
        });
}

#[test]
fn with_no_app_in_the_way_the_exam_locks_at_once_with_no_question() {
    let mut rig = Rig::new();
    let state = server(&rig, PAGE);
    begin(&mut rig, PAGE);
    assert!(
        rig.dialogs.is_empty(),
        "nothing in the way: nothing is asked"
    );
    assert!(
        !rig.saw(|c| matches!(c, UiCommand::ShowDialog { .. })),
        "no dialog was ever opened"
    );
    // straight to attempt, lock, ticket
    assert!(!rig.net.seen_to("api/device/attempts").is_empty());
    assert!(rig.lock.is_locked());
    assert!(!rig.net.seen_to("/ticket").is_empty());
    assert_eq!(rig.helper.0.lock().unwrap().started, 1);
    assert!(rig.view_of(ViewKind::ConnectExam).is_some());
    // the lock records that no app was in the way (authority for an app that starts later)
    let calls = rig.lock.calls();
    assert!(
        calls
            .iter()
            .any(|call| call == "polite_prepare NothingInTheWay")
    );
    assert!(!calls.iter().any(|call| call.contains("CloseListed")));
    drop(state);
}

#[test]
fn the_exam_opens_on_the_site_browser_profile_and_the_lock_never_wipes_it() {
    let mut rig = Rig::new();
    let _state = server(&rig, PAGE);
    rig.app.start();
    rig.pump();
    rig.send(Event::Toolbar(ToolbarAction::Address(
        "school.test/quizzes/42".into(),
    )));
    rig.ready_views();
    let site = rig.view_of(ViewKind::Site).expect("the site browser");
    assert!(rig.saw(|c| matches!(c, UiCommand::OpenView {view, profile:ProfileKind::Connect, ..} if *view == site)));
    rig.take();
    // The site answers with the exam header: the exam locks at once (nothing in the way).
    rig.send(Event::MainFrameResponse {
        view: site,
        challenge_header: Some(challenge(PAGE)),
        url: PAGE.into(),
        http: true,
    });
    let exam = rig.view_of(ViewKind::ConnectExam).expect("the exam view");
    assert!(rig.saw(|c| matches!(c, UiCommand::OpenView {view, profile:ProfileKind::Connect, ..} if *view == exam)));
    assert!(rig.lock.is_locked());
    // The browser the student came from is parked (nothing runs under the lock) but never closed
    // or wiped: its profile carries the sign-in into the exam.
    assert!(rig.saw(|c| matches!(c, UiCommand::ParkView { view, .. } if *view == site)));
    assert!(
        !rig.saw(|c| matches!(c, UiCommand::CloseView { view, .. } if *view == site)),
        "the site browser is not closed when the exam locks"
    );
    assert!(!rig.saw(|c| matches!(c, UiCommand::ClearSiteData { .. })));
}

#[test]
fn with_apps_in_the_way_only_close_them_and_cancel_are_offered() {
    let mut rig = Rig::new();
    server(&rig, PAGE);
    app_in_the_way(&rig);
    begin(&mut rig, PAGE);
    let spec = &rig.dialogs.front().unwrap().1;
    assert_eq!(spec.kind, DialogKind::PreLock);
    assert_eq!(spec.default_button.as_deref(), Some("cancel"));
    let buttons: Vec<(&str, &str)> = spec
        .buttons
        .iter()
        .map(|b| (b.id.as_str(), b.label.as_str()))
        .collect();
    assert_eq!(
        buttons,
        vec![("cancel", "Cancel"), ("close", "Close them and lock")],
        "there is no lock without closing"
    );
    assert!(spec.body.contains("Notepad"));
    assert!(rig.net.seen().is_empty());
    assert!(!rig.lock.is_locked());
}

#[test]
fn an_old_keep_open_answer_is_not_an_answer_and_locks_nothing() {
    let mut rig = Rig::new();
    server(&rig, PAGE);
    app_in_the_way(&rig);
    begin(&mut rig, PAGE);
    rig.answer("keep");
    assert!(!rig.lock.is_locked());
    assert!(!rig.app.connect_busy());
    assert!(rig.net.seen().is_empty());
    assert!(
        !rig.lock
            .calls()
            .iter()
            .any(|call| call.contains("polite_prepare"))
    );
}

#[test]
fn close_them_and_lock_proceeds_with_the_listed_apps_agreed() {
    let mut rig = Rig::new();
    server(&rig, PAGE);
    app_in_the_way(&rig);
    begin(&mut rig, PAGE);
    rig.answer("close");
    assert!(rig.lock.is_locked());
    assert!(
        rig.lock
            .calls()
            .iter()
            .any(|call| call == "polite_prepare CloseListed")
    );
}

#[test]
fn consent_precedes_the_attempt_and_cancel_has_no_lock_or_network_effects() {
    let mut rig = Rig::new();
    server(&rig, PAGE);
    app_in_the_way(&rig);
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
    assert!(
        !rig.lock
            .calls()
            .iter()
            .any(|call| call.contains("polite_prepare"))
    );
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
fn exit_countdown_is_visible_without_authorizing_leave_before_its_deadline() {
    let (mut rig, _, _) = running(PAGE);
    exit(&mut rig);
    let spec = &rig.dialogs.front().unwrap().1;
    assert_eq!(spec.countdown_seconds, Some(10));
    assert_eq!(spec.default_button.as_deref(), Some("stay"));
    let leave = spec
        .buttons
        .iter()
        .find(|button| button.id == "leave")
        .unwrap();
    assert_eq!(leave.label, "Leave");
    assert!(!leave.enabled);
    rig.advance(Duration::from_secs(9), 1);
    assert!(rig.net.seen_to("/leave").is_empty());
    assert!(rig.lock.is_locked());
    rig.advance(Duration::from_secs(1), 1);
    let spec = &rig.dialogs.front().unwrap().1;
    assert_eq!(spec.countdown_seconds, None);
    assert!(
        spec.buttons
            .iter()
            .any(|button| button.id == "leave" && button.enabled)
    );
    rig.answer("leave");
    assert_eq!(rig.net.seen_to("/leave").len(), 1);
    assert!(!rig.lock.is_locked());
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
    // An undeclared redirect target never joins the scope (owner decision 2026-12-11).
    assert!(matches!(
        rig.app
            .query(view, &nav("https://saml.school.test/login", 7, true, false)),
        Answer::Nav(NavDecision::Block { .. })
    ));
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
    // A redirect-only sign-in tenant is a real hop of the chain.
    assert_eq!(
        rig.app
            .query(view, &nav("https://school.okta.com/login", 7, true, false)),
        Answer::Nav(NavDecision::Allow)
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
    // No app is in the way: the start goes straight to the attempt request (no question).
    rig.app
        .connect_begin(challenge(PAGE), Url::parse(PAGE).unwrap());
    assert!(rig.dialogs.is_empty());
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

fn reference_view(rig: &Rig, main: ViewId) -> ViewId {
    *rig.app
        .views
        .iter()
        .find(|(id, info)| **id != main && info.kind == ViewKind::ConnectExam)
        .unwrap()
        .0
}

#[test]
fn signed_allowed_tab_shares_exam_profile_routes_clicks_and_closes_with_release() {
    let (mut rig, main, state) = running(PAGE);
    let reference = reference_view(&rig, main);
    assert!(rig.saw(|c| matches!(c, UiCommand::OpenView {view, profile:ProfileKind::Connect,..} if *view == reference)));
    assert!(rig.saw(|c| matches!(c, UiCommand::OpenView {view, profile:ProfileKind::Connect,..} if *view == main)));
    rig.send(Event::ViewReady { view: reference });
    rig.take();
    let target = "https://assets.school.test/reference";
    let query = Query::Navigation(NavInfo {
        kind: fp_core::connect::scope::NavigationKind::Link,
        view: main,
        nav_id: 10,
        url: target.into(),
        source: PAGE.into(),
        user_initiated: true,
        redirected: false,
        method: "GET".into(),
        open_tabs: 2,
    });
    assert!(matches!(
        rig.app.query(main, &query),
        Answer::Nav(NavDecision::Block { .. })
    ));
    rig.pump();
    assert!(rig.saw(|c| matches!(c,UiCommand::ShowView {view} if *view == reference)));
    assert!(rig.saw(
        |c| matches!(c,UiCommand::Navigate {view,url} if *view == reference && url == target)
    ));
    rig.take();
    rig.send(Event::Toolbar(ToolbarAction::Button(
        "connect_retry".into(),
    )));
    assert!(rig.saw(|c| matches!(c,UiCommand::Reload {view} if *view == reference)));
    for q in [
        Query::Permission {
            origin: target.into(),
            kind: "camera".into(),
        },
        Query::ExternalScheme {
            url: "mailto:x@y.test".into(),
        },
    ] {
        assert_eq!(rig.app.query(reference, &q), Answer::Allow(false));
    }
    *state.lock().unwrap() = ExamState::Submitted;
    rig.advance(Duration::from_secs(6), 1);
    assert!(!rig.app.views.contains_key(&reference));
    assert!(rig.app.views.contains_key(&main));
    assert!(rig.saw(|c| matches!(c,UiCommand::CloseView {view,wipe:false} if *view == reference)));
}

#[test]
fn closed_reference_stays_closed_same_list_failed_initialization_is_retried() {
    let (mut rig, main, _) = running(PAGE);
    let reference = reference_view(&rig, main);
    rig.send(Event::ViewFailed {
        view: reference,
        reason: "failed init".into(),
    });
    assert!(!rig.app.views.contains_key(&reference));
    rig.advance(Duration::from_secs(6), 1);
    let replacement = reference_view(&rig, main);
    assert_ne!(replacement, reference);
    rig.send(Event::ViewReady { view: replacement });
    rig.send(Event::ViewCloseRequested { view: replacement });
    rig.advance(Duration::from_secs(6), 1);
    assert_eq!(
        rig.app
            .views
            .values()
            .filter(|v| v.kind == ViewKind::ConnectExam)
            .count(),
        1
    );
    let popup = Query::NewWindow {
        url: "https://assets.school.test/".into(),
        user_initiated: true,
        source: PAGE.into(),
    };
    assert_eq!(
        rig.app.query(main, &popup),
        Answer::NewWindow(NewWindowDecision::Refuse)
    );
    assert_ne!(reference_view(&rig, main), replacement);
}

#[test]
fn unsigned_allowed_changes_do_not_open_tabs_but_signed_removal_closes_them() {
    let (mut rig, main, _) = running(PAGE);
    let reference = reference_view(&rig, main);
    rig.send(Event::ViewReady { view: reference });
    let clock = rig.clock.clone();
    rig.net.when("/state", move |request| {
        let mut answer = state(
            ExamState::Started,
            &request_nonce(request),
            clock.server_ms() / 1000,
            NOW + 3600,
        );
        answer["allowed"] = json!(["foreign.test"]);
        reply(200, answer)
    });
    rig.advance(Duration::from_secs(6), 1);
    assert!(rig.app.views.contains_key(&reference));
    assert_eq!(
        rig.app
            .views
            .values()
            .filter(|v| v.kind == ViewKind::ConnectExam)
            .count(),
        2
    );
    let clock = rig.clock.clone();
    rig.net.when("/state",move |request| {
        let now=clock.server_ms()/1000;
        let nonce=request_nonce(request);
        let allowed=vec!["foreign.test".into()];
        let proof=sign(TEST_KEY.as_bytes(),&StateMessage {attempt_id:ATTEMPT,state:ExamState::Started,reason:None,deadline:NOW+3600,server_time:now,nonce:&nonce,allowed:&allowed}.message());
        reply(200,json!({"attempt_id":ATTEMPT,"nonce":nonce,"state":"started","deadline":NOW+3600,"server_time":now,"allowed":allowed,"proofs":[proof]}))
    });
    rig.advance(Duration::from_secs(6), 1);
    assert!(!rig.app.views.contains_key(&reference));
    let new = reference_view(&rig, main);
    rig.send(Event::ViewReady { view: new });
    assert!(rig.saw(
        |c| matches!(c,UiCommand::Navigate {view,url} if *view==new && url=="https://foreign.test/")
    ));
}

#[test]
fn connect_clock_displays_elapsed_lock_time_without_changing_deadline_rules() {
    let (mut rig, _, _) = running(PAGE);
    rig.take();
    rig.advance(Duration::from_secs(61), 1);
    assert!(rig.saw(|c|matches!(c,UiCommand::SetToolbar(t) if t.mode==ToolbarMode::ConnectExam && t.time_text.as_deref()==Some("1:01"))));
    assert!(rig.lock.is_locked());
}

#[test]
fn allowed_tab_routing_never_replays_mutating_methods_as_get() {
    let (mut rig, main, _) = running(PAGE);
    rig.ready_views();
    rig.take();
    for method in ["POST", "PUT", "DELETE", "PATCH", ""] {
        let _ = rig.app.query(
            main,
            &Query::Navigation(NavInfo {
                kind: fp_core::connect::scope::NavigationKind::Link,
                view: main,
                nav_id: 30,
                url: "https://assets.school.test/update".into(),
                source: PAGE.into(),
                user_initiated: true,
                redirected: false,
                method: method.into(),
                open_tabs: 2,
            }),
        );
        rig.pump();
        assert!(
            !rig.take()
                .iter()
                .any(|c| matches!(c, UiCommand::Navigate { .. } | UiCommand::ShowView { .. })),
            "{method}"
        );
    }
}

#[test]
fn closing_active_reference_during_exit_keeps_pages_hidden_until_keep_working() {
    let (mut rig, main, _) = running(PAGE);
    let reference = reference_view(&rig, main);
    rig.send(Event::ViewReady { view: reference });
    rig.send(Event::Toolbar(ToolbarAction::Button(format!(
        "connect_tab_{reference}"
    ))));
    exit(&mut rig);
    rig.take();
    rig.send(Event::ViewCloseRequested { view: reference });
    assert!(
        !rig.take()
            .iter()
            .any(|c| matches!(c, UiCommand::ShowView { .. }))
    );
    assert!(!rig.app.views.contains_key(&reference));
    rig.answer("stay");
    assert!(rig.saw(|c| matches!(c, UiCommand::ShowView { view } if *view == main)));
    assert!(rig.lock.is_locked());
}

#[test]
fn signed_reference_revocation_during_exit_does_not_expose_the_exam() {
    let (mut rig, main, _) = running(PAGE);
    let reference = reference_view(&rig, main);
    rig.send(Event::ViewReady { view: reference });
    rig.send(Event::Toolbar(ToolbarAction::Button(format!(
        "connect_tab_{reference}"
    ))));
    exit(&mut rig);
    rig.take();
    let clock = rig.clock.clone();
    rig.net.when("/state", move |request| {
        let now = clock.server_ms() / 1000;
        let nonce = request_nonce(request);
        let allowed = Vec::new();
        let proof = sign(TEST_KEY.as_bytes(), &StateMessage {
            attempt_id: ATTEMPT, state: ExamState::Started, reason: None,
            deadline: NOW + 3600, server_time: now, nonce: &nonce, allowed: &allowed,
        }.message());
        reply(200, json!({"attempt_id":ATTEMPT,"nonce":nonce,"state":"started","deadline":NOW+3600,"server_time":now,"allowed":allowed,"proofs":[proof]}))
    });
    rig.advance(Duration::from_secs(6), 1);
    assert!(!rig.app.views.contains_key(&reference));
    assert!(
        !rig.take()
            .iter()
            .any(|c| matches!(c, UiCommand::ShowView { .. }))
    );
    rig.answer("stay");
    assert!(rig.saw(|c| matches!(c, UiCommand::ShowView { view } if *view == main)));
}

#[test]
fn active_reference_chrome_and_switch_clipboard_follow_the_visible_tab() {
    let (mut rig, main, _) = running(PAGE);
    let reference = reference_view(&rig, main);
    rig.send(Event::ViewReady { view: reference });
    let clears = rig
        .lock
        .calls()
        .iter()
        .filter(|call| call.as_str() == "clear_clipboard")
        .count();
    rig.take();
    rig.send(Event::Toolbar(ToolbarAction::Button(format!(
        "connect_tab_{reference}"
    ))));
    assert_eq!(
        rig.lock
            .calls()
            .iter()
            .filter(|call| call.as_str() == "clear_clipboard")
            .count(),
        clears + 1
    );
    assert!(rig.saw(|c| matches!(c, UiCommand::SetToolbar(t) if t.address.as_deref() == Some("assets.school.test") && t.loading.is_some())));
    rig.take();
    rig.send(Event::SourceChanged {
        view: reference,
        url: "https://accounts.google.com/login".into(),
    });
    assert!(rig.saw(|c| matches!(c, UiCommand::SetToolbar(t) if t.address.as_deref() == Some("accounts.google.com"))));
    rig.send(Event::NavigationCompleted {
        view: reference,
        nav_id: 9,
        ok: true,
        url: "https://accounts.google.com/login".into(),
        http_status: Some(200),
    });
    rig.take();
    rig.send(Event::Toolbar(ToolbarAction::Stop));
    assert!(rig.saw(|c| matches!(c, UiCommand::StopLoading { view } if *view == reference)));
    assert!(rig.saw(|c| matches!(c, UiCommand::SetToolbar(t) if t.loading.is_none())));
    rig.send(Event::Toolbar(ToolbarAction::Button(format!(
        "connect_tab_{reference}"
    ))));
    assert_eq!(
        rig.lock
            .calls()
            .iter()
            .filter(|call| call.as_str() == "clear_clipboard")
            .count(),
        clears + 1
    );
    rig.take();
    rig.send(Event::Toolbar(ToolbarAction::Button(format!(
        "connect_tab_{main}"
    ))));
    assert!(rig.saw(
        |c| matches!(c, UiCommand::SetToolbar(t) if t.address.as_deref() == Some("school.test"))
    ));
}

#[test]
fn signed_reference_order_changes_reorder_buttons_without_reopening_views() {
    let (mut rig, main, _) = running(PAGE);
    let allowed = Arc::new(Mutex::new(vec![
        "first.example.org".to_owned(),
        "second.example.org".to_owned(),
    ]));
    let list = allowed.clone();
    let clock = rig.clock.clone();
    rig.net.when("/state", move |request| {
        let now = clock.server_ms() / 1000;
        let nonce = request_nonce(request);
        let allowed = list.lock().unwrap().clone();
        let proof = sign(TEST_KEY.as_bytes(), &StateMessage {
            attempt_id: ATTEMPT, state: ExamState::Started, reason: None,
            deadline: NOW + 3600, server_time: now, nonce: &nonce, allowed: &allowed,
        }.message());
        reply(200, json!({"attempt_id":ATTEMPT,"nonce":nonce,"state":"started","deadline":NOW+3600,"server_time":now,"allowed":allowed,"proofs":[proof]}))
    });
    rig.advance(Duration::from_secs(6), 1);
    rig.ready_views();
    let refs: Vec<_> = rig
        .app
        .views
        .keys()
        .filter(|v| **v != main)
        .copied()
        .collect();
    allowed.lock().unwrap().reverse();
    rig.take();
    rig.advance(Duration::from_secs(6), 1);
    assert!(refs.iter().all(|view| rig.app.views.contains_key(view)));
    let output = rig.take();
    assert!(
        !output
            .iter()
            .any(|c| matches!(c, UiCommand::OpenView { .. } | UiCommand::CloseView { .. }))
    );
    let labels = output
        .iter()
        .rev()
        .find_map(|c| match c {
            UiCommand::SetToolbar(toolbar) => Some(
                toolbar
                    .buttons
                    .iter()
                    .filter(|b| b.id.starts_with("connect_tab_"))
                    .map(|b| b.label.as_str())
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        })
        .unwrap();
    assert_eq!(labels, ["Exam", "second.example.org", "first.example.org"]);
}

#[test]
fn reference_signin_never_treats_non_web_or_invalid_source_as_blank() {
    let (mut rig, main, _) = running(PAGE);
    let reference = reference_view(&rig, main);
    rig.send(Event::ViewReady { view: reference });
    let target = "https://accounts.google.com/login";
    for source in [
        "data:text/html,hello",
        "about:srcdoc",
        "file:///local.html",
        "not a url",
        "https://user@assets.school.test/",
        "https://outside.test/",
    ] {
        rig.take();
        let navigation = Query::Navigation(NavInfo {
            view: reference,
            nav_id: 200,
            url: target.into(),
            source: source.into(),
            user_initiated: true,
            redirected: false,
            method: "GET".into(),
            kind: fp_core::connect::scope::NavigationKind::Link,
            open_tabs: 2,
        });
        assert!(
            matches!(
                rig.app.query(reference, &navigation),
                Answer::Nav(NavDecision::Block { .. })
            ),
            "{source}"
        );
        if let Query::Navigation(mut info) = navigation {
            info.kind = fp_core::connect::scope::NavigationKind::Other;
            info.user_initiated = false;
            assert!(
                matches!(
                    rig.app.query(reference, &Query::Navigation(info)),
                    Answer::Nav(NavDecision::Block { .. })
                ),
                "{source}"
            );
        }
        assert_eq!(
            rig.app.query(
                reference,
                &Query::NewWindow {
                    url: target.into(),
                    source: source.into(),
                    user_initiated: true,
                }
            ),
            Answer::NewWindow(NewWindowDecision::Refuse)
        );
        for query in [
            Query::FrameNavigation {
                url: target.into(),
                source: source.into(),
            },
            Query::Resource {
                method: Some("GET".into()),
                url: target.into(),
                source: source.into(),
                kind: ResourceKind::Frame,
            },
        ] {
            assert_eq!(
                rig.app.query(reference, &query),
                Answer::Allow(false),
                "{source}"
            );
        }
        assert!(
            !rig.take()
                .iter()
                .any(|command| matches!(command, UiCommand::Navigate { .. }))
        );
    }
    for source in ["", "about:blank", "https://assets.school.test/"] {
        assert_eq!(
            rig.app.query(
                reference,
                &Query::FrameNavigation {
                    url: target.into(),
                    source: source.into(),
                }
            ),
            Answer::Allow(true)
        );
    }
}

#[test]
fn reference_navigation_and_reload_start_loading_before_content_arrives() {
    let (mut rig, main, _) = running(PAGE);
    let reference = reference_view(&rig, main);
    rig.send(Event::ViewReady { view: reference });
    rig.send(Event::Toolbar(ToolbarAction::Button(format!(
        "connect_tab_{reference}"
    ))));
    let complete = Event::NavigationCompleted {
        view: reference,
        nav_id: 300,
        ok: true,
        url: "https://assets.school.test/".into(),
        http_status: Some(200),
    };
    rig.send(complete.clone());
    rig.take();
    assert_eq!(
        rig.app.query(
            reference,
            &Query::Navigation(NavInfo {
                view: reference,
                nav_id: 301,
                url: "https://assets.school.test/next".into(),
                source: "https://assets.school.test/".into(),
                user_initiated: true,
                redirected: false,
                method: "GET".into(),
                kind: fp_core::connect::scope::NavigationKind::Link,
                open_tabs: 2,
            })
        ),
        Answer::Nav(NavDecision::Allow)
    );
    assert!(rig.app.take_output().commands.iter().any(
        |command| matches!(command, UiCommand::SetToolbar(toolbar) if toolbar.loading.is_some())
    ));
    rig.send(complete);
    rig.take();
    rig.send(Event::Toolbar(ToolbarAction::Reload));
    let output = rig.take();
    let loading = output.iter().position(|command| matches!(command, UiCommand::SetToolbar(toolbar) if toolbar.loading.is_some())).unwrap();
    let reload = output
        .iter()
        .position(|command| matches!(command, UiCommand::Reload { view } if *view == reference))
        .unwrap();
    assert!(loading < reload);
}

#[test]
fn retained_exam_events_cannot_restore_connect_controls_after_signed_release() {
    let (mut rig, main, state) = running(PAGE);
    *state.lock().unwrap() = ExamState::Submitted;
    rig.advance(Duration::from_secs(6), 1);
    assert!(!rig.lock.is_locked());
    assert!(rig.app.views.contains_key(&main));
    rig.take();
    for event in [
        Event::ContentLoading { view: main },
        Event::SourceChanged {
            view: main,
            url: PAGE.into(),
        },
        Event::NavigationCompleted {
            view: main,
            nav_id: 400,
            ok: false,
            url: PAGE.into(),
            http_status: None,
        },
        Event::ProcessFailed {
            view: main,
            kind: ProcessFailure::Crashed,
        },
        Event::Toolbar(ToolbarAction::Reload),
    ] {
        rig.send(event);
    }
    assert!(!rig.take().iter().any(|command| matches!(command,
        UiCommand::SetToolbar(toolbar) if toolbar.mode == ToolbarMode::ConnectExam
    )));
    rig.advance(Duration::from_secs(61), 1);
    assert!(!rig.app.views.contains_key(&main));
    assert!(rig.saw(
        |command| matches!(command, UiCommand::CloseView { view, wipe: true } if *view == main)
    ));
}

fn running_companion(entry: &str) -> (Rig, ViewId, ViewId) {
    let (mut rig, main, _) = running(PAGE);
    let allowed = vec![entry.to_owned()];
    let clock = rig.clock.clone();
    rig.net.when("/state", move |request| {
        let now = clock.server_ms() / 1000;
        let nonce = request_nonce(request);
        let proof = sign(TEST_KEY.as_bytes(), &StateMessage {
            attempt_id: ATTEMPT, state: ExamState::Started, reason: None,
            deadline: NOW + 3600, server_time: now, nonce: &nonce, allowed: &allowed,
        }.message());
        reply(200, json!({"attempt_id":ATTEMPT,"nonce":nonce,"state":"started","deadline":NOW+3600,"server_time":now,"allowed":allowed,"proofs":[proof]}))
    });
    rig.advance(Duration::from_secs(6), 1);
    let tab = reference_view(&rig, main);
    rig.send(Event::ViewReady { view: tab });
    (rig, main, tab)
}

fn companion_nav(
    rig: &mut Rig,
    view: ViewId,
    id: u64,
    target: &str,
    source: &str,
    kind: fp_core::connect::scope::NavigationKind,
    request: (&str, bool),
) -> bool {
    let (method, redirected) = request;
    matches!(
        rig.app.query(
            view,
            &Query::Navigation(NavInfo {
                kind,
                view,
                nav_id: id,
                url: target.into(),
                source: source.into(),
                user_initiated: kind == fp_core::connect::scope::NavigationKind::Link,
                redirected,
                method: method.into(),
                open_tabs: 2,
            })
        ),
        Answer::Nav(NavDecision::Allow)
    )
}

#[test]
fn box_companion_follows_the_fixed_sign_in_chain_by_link_script_form_or_redirect() {
    use fp_core::connect::scope::NavigationKind::*;
    let (mut rig, _, tab) = running_companion("duke.box.com");
    let bx = "https://duke.app.box.com/";
    let login = "https://duke.account.box.com/login";
    let sso = "https://sso.services.box.net/sp/startSSO.ping?PartnerIdpId=x";
    let idp = "https://shib.oit.duke.edu/idp/profile/SAML2/Redirect/SSO";
    let duo = "https://api-1a2b3c4d.duosecurity.com/oidc/v1/authorize?client_id=x";
    let back = "https://duke.account.box.com/sso/ping_federate?from=box&redirect_url=%2F";
    let id = std::cell::Cell::new(500_u64);
    let hop = |rig: &mut Rig, target: &str, source: &str, kind, request| {
        id.set(id.get() + 1);
        companion_nav(rig, tab, id.get(), target, source, kind, request)
    };
    // The page of Box (and a tab that has shown nothing yet) may go to Box's login by script.
    assert!(hop(&mut rig, login, "", Other, ("GET", false)));
    assert!(hop(&mut rig, login, bx, Other, ("GET", false)));
    // Box's own login page moves to sso.services.box.net by script, link or form POST, not only
    // by a server redirect (the owner's "sso.services.box.net is not allowed").
    for (kind, method) in [(Other, "GET"), (Link, "GET"), (Form, "POST")] {
        assert!(hop(&mut rig, sso, login, kind, (method, false)), "{kind:?}");
    }
    // ... on to Duke's single sign-on, and back to Box, whatever moves the tab. The steps join the
    // chain like confirmed redirects.
    for (kind, method) in [(Other, "GET"), (Link, "GET"), (Form, "POST")] {
        assert!(
            hop(&mut rig, idp, sso, kind, (method, false)),
            "idp {kind:?}"
        );
        assert!(
            hop(&mut rig, back, idp, kind, (method, false)),
            "back {kind:?}"
        );
    }
    // Duo is not a Box sign-in step: from Duke's page it is reached by a server redirect or a form
    // POST (script or link also work from a chain page, never a form GET), and Duo hands back to
    // Duke by script, link or form POST.
    assert!(hop(&mut rig, idp, sso, Other, ("GET", false)));
    assert!(companion_nav(
        &mut rig,
        tab,
        id.get(),
        duo,
        idp,
        Other,
        ("GET", true)
    ));
    for (kind, method) in [(Other, "GET"), (Link, "GET"), (Form, "POST")] {
        assert!(hop(&mut rig, idp, sso, Other, ("GET", false)));
        assert!(
            hop(&mut rig, duo, idp, kind, (method, false)),
            "duo {kind:?}"
        );
        assert!(
            hop(&mut rig, idp, duo, kind, (method, false)),
            "idp from duo {kind:?}"
        );
    }
    assert!(
        !hop(&mut rig, duo, idp, Form, ("GET", false)),
        "form GET to Duo"
    );
    // Duo straight from Box's own pages is refused, by script, link or form.
    for source in [bx, login, sso] {
        for (kind, method) in [(Other, "GET"), (Link, "GET"), (Form, "POST")] {
            let fresh = running_companion("duke.box.com");
            let (mut rig, tab) = (fresh.0, fresh.2);
            assert!(
                !companion_nav(&mut rig, tab, 1, duo, source, kind, (method, false)),
                "duo from {source} {kind:?}"
            );
        }
    }
    // A server redirect hop of a started navigation along the chain.
    assert!(hop(&mut rig, sso, login, Other, ("GET", false)));
    for (target, source) in [(idp, sso), (back, idp)] {
        assert!(companion_nav(
            &mut rig,
            tab,
            id.get(),
            target,
            source,
            Other,
            ("GET", true)
        ));
    }
    // A window.open from a Box page to the chain never opens a window; it loads in this tab.
    for target in [idp, sso] {
        rig.take();
        assert_eq!(
            rig.app.query(
                tab,
                &Query::NewWindow {
                    url: target.into(),
                    source: bx.into(),
                    user_initiated: true
                }
            ),
            Answer::NewWindow(NewWindowDecision::Refuse)
        );
        rig.pump();
        let commands = rig.take();
        assert!(
            commands.iter().any(|c| matches!(c, UiCommand::Navigate { view, url } if *view == tab && url.as_str() == target)),
            "{target}: {commands:?}"
        );
    }
    // ... but never to Duo from there.
    rig.take();
    assert_eq!(
        rig.app.query(
            tab,
            &Query::NewWindow {
                url: duo.into(),
                source: bx.into(),
                user_initiated: true
            }
        ),
        Answer::NewWindow(NewWindowDecision::Refuse)
    );
    rig.pump();
    assert!(
        !rig.take()
            .iter()
            .any(|c| matches!(c, UiCommand::Navigate { .. }))
    );
    // Back on Box's own site the chain is still open (the page is on Box).
    let returned = "https://duke.box.com/s/123";
    assert!(hop(&mut rig, returned, back, Other, ("GET", false)));
    assert!(hop(&mut rig, sso, returned, Link, ("GET", false)));
}

#[test]
fn box_companion_sign_in_steps_have_limits() {
    use fp_core::connect::scope::NavigationKind::*;
    let (mut rig, main, tab) = running_companion("duke.box.com");
    let bx = "https://duke.app.box.com/";
    let login = "https://duke.account.box.com/login";
    let sso = "https://sso.services.box.net/sp/startSSO.ping?PartnerIdpId=x";
    let mut id = 700;
    let mut hop = |rig: &mut Rig, target: &str, source: &str, kind, request| {
        id += 1;
        companion_nav(rig, tab, id, target, source, kind, request)
    };
    for (kind, method) in [(Other, "GET"), (Link, "GET"), (Form, "POST")] {
        for target in [
            // Box's account settings: only /login and /sso/ping_federate of the account hosts
            "https://duke.account.box.com/settings",
            "https://duke.account.box.com/login/../settings",
            "https://account.box.com/account",
            // plain http, another port, a user name, a look-alike host, a punycode label
            "http://sso.services.box.net/sp/startSSO.ping",
            "https://sso.services.box.net:8443/sp/startSSO.ping",
            "https://user@sso.services.box.net/sp/startSSO.ping",
            "https://sso.services.box.net.evil.example/",
            "https://api-1.duosecurity.com.evil.example/x",
            "https://xn--sso-services.box.net/",
            // other sites, Box's marketing site and the other sign-in hosts of other tabs
            "https://www.box.com/",
            "https://evil.example/",
            "https://acme.okta.com/x",
        ] {
            for source in [bx, login, sso] {
                assert!(
                    !hop(&mut rig, target, source, kind, (method, false)),
                    "{target} from {source} {kind:?}"
                );
            }
        }
    }
    // Once the tab is on another site the chain is over, whatever moved it there.
    for source in ["https://example.org/", "https://www.box.com/"] {
        for (kind, method) in [(Other, "GET"), (Link, "GET"), (Form, "POST")] {
            assert!(
                !hop(&mut rig, sso, source, kind, (method, false)),
                "{source} {kind:?}"
            );
            assert!(
                !hop(&mut rig, login, source, kind, (method, false)),
                "{source} {kind:?}"
            );
        }
    }
    // The exam page itself never gets the chain.
    for (kind, method) in [(Other, "GET"), (Link, "GET"), (Form, "POST")] {
        if kind == Form {
            continue; // the exam page's own form-post sign-in hop is the generic scope's, unchanged
        }
        let answer = rig.app.query(
            main,
            &Query::Navigation(NavInfo {
                kind,
                view: main,
                nav_id: 800,
                url: sso.into(),
                source: PAGE.into(),
                user_initiated: kind == Link,
                redirected: false,
                method: method.into(),
                open_tabs: 2,
            }),
        );
        assert_ne!(answer, Answer::Nav(NavDecision::Allow), "{kind:?}");
    }
    // A window.open from a page that left the chain opens nothing and loads nothing.
    rig.take();
    assert_eq!(
        rig.app.query(
            tab,
            &Query::NewWindow {
                url: sso.into(),
                source: "https://example.org/".into(),
                user_initiated: true
            }
        ),
        Answer::NewWindow(NewWindowDecision::Refuse)
    );
    rig.pump();
    assert!(
        !rig.take()
            .iter()
            .any(|c| matches!(c, UiCommand::Navigate { .. }))
    );
}

#[test]
fn only_a_box_tab_follows_boxs_sign_in_pages() {
    use fp_core::connect::scope::NavigationKind::*;
    for entry in ["docs.python.org", "oj.dukekunshan.edu.cn"] {
        let (mut rig, _, tab) = running_companion(entry);
        let site = format!("https://{entry}/");
        let mut id = 900;
        for target in [
            "https://duke.account.box.com/login",
            "https://sso.services.box.net/sp/startSSO.ping",
            "https://api-1a2b3c4d.duosecurity.com/oidc/v1/authorize",
        ] {
            // (a form POST from a site page to another host is the generic sign-in scope's own
            // decision, unchanged by Box's rule)
            for (kind, method) in [(Other, "GET"), (Link, "GET")] {
                id += 1;
                assert!(
                    !companion_nav(&mut rig, tab, id, target, &site, kind, (method, false)),
                    "{entry} -> {target} {kind:?}"
                );
            }
        }
    }
}

#[test]
fn generic_companion_tracks_confirmed_redirects_and_never_borrows_other_tab_authority() {
    use fp_core::connect::scope::NavigationKind::*;
    let (mut rig, main, tab) = running_companion("docs.python.org");
    let site = "https://docs.python.org/";
    let idp = "https://unlisted-idp.example/saml";
    assert!(!companion_nav(
        &mut rig,
        tab,
        600,
        "https://login.live.com/",
        "https://accounts.google.com/",
        Link,
        ("GET", false)
    ));
    assert!(!companion_nav(
        &mut rig,
        tab,
        601,
        idp,
        site,
        Other,
        ("GET", true)
    ));
    assert!(companion_nav(
        &mut rig,
        tab,
        602,
        site,
        "",
        Other,
        ("GET", false)
    ));
    assert!(!companion_nav(
        &mut rig,
        tab,
        602,
        idp,
        site,
        Other,
        ("GET", false)
    ));
    // An undeclared redirect target is refused, so it never joins the scope (2026-12-11).
    assert!(!companion_nav(
        &mut rig,
        tab,
        602,
        idp,
        site,
        Other,
        ("GET", true)
    ));
    let okta = "https://school.okta.com/saml";
    assert!(companion_nav(
        &mut rig,
        tab,
        602,
        okta,
        site,
        Other,
        ("GET", true)
    ));
    assert_eq!(
        rig.app.query(
            tab,
            &Query::Resource {
                method: Some("GET".into()),
                url: idp.into(),
                source: site.into(),
                kind: ResourceKind::Document
            }
        ),
        Answer::Allow(false)
    );
    assert_eq!(
        rig.app.query(
            tab,
            &Query::FrameNavigation {
                url: idp.into(),
                source: site.into()
            }
        ),
        Answer::Allow(false)
    );
    assert!(!companion_nav(
        &mut rig,
        main,
        603,
        idp,
        PAGE,
        Other,
        ("GET", false)
    ));
    assert!(companion_nav(
        &mut rig,
        tab,
        604,
        "https://accounts.google.com/",
        okta,
        Link,
        ("GET", false)
    ));
    rig.send(Event::NavigationCompleted {
        view: tab,
        nav_id: 602,
        ok: false,
        url: idp.into(),
        http_status: None,
    });
    assert!(!companion_nav(
        &mut rig,
        tab,
        602,
        "https://other-idp.example/",
        site,
        Other,
        ("GET", true)
    ));
    assert!(companion_nav(
        &mut rig,
        tab,
        605,
        site,
        idp,
        Other,
        ("GET", false)
    ));
    rig.send(Event::SourceChanged {
        view: tab,
        url: site.into(),
    });
    assert_eq!(
        rig.app.query(
            tab,
            &Query::Resource {
                method: Some("GET".into()),
                url: idp.into(),
                source: site.into(),
                kind: ResourceKind::Document
            }
        ),
        Answer::Allow(false)
    );
    rig.send(Event::NavigationCompleted {
        view: tab,
        nav_id: 605,
        ok: true,
        url: site.into(),
        http_status: Some(200),
    });
    assert_eq!(
        rig.app.query(
            tab,
            &Query::Resource {
                method: Some("GET".into()),
                url: idp.into(),
                source: site.into(),
                kind: ResourceKind::Document
            }
        ),
        Answer::Allow(false)
    );
    rig.send(Event::ViewCloseRequested { view: tab });
    assert!(!companion_nav(
        &mut rig,
        tab,
        606,
        site,
        site,
        Other,
        ("GET", false)
    ));
}

#[test]
fn companion_block_notice_names_only_the_host_for_navigation_and_popup() {
    let (mut rig, _, tab) = running_companion("docs.python.org");
    let target = "https://blocked.example/private-answer?token=secret#student";
    let source = "https://docs.python.org/";
    let expected = "This website is not allowed during this exam: blocked.example";
    let query = Query::Navigation(NavInfo {
        kind: fp_core::connect::scope::NavigationKind::Other,
        view: tab,
        nav_id: 700,
        url: target.into(),
        source: source.into(),
        user_initiated: false,
        redirected: false,
        method: "GET".into(),
        open_tabs: 2,
    });
    assert_eq!(
        rig.app.query(tab, &query),
        Answer::Nav(NavDecision::Block {
            notice: expected.into()
        })
    );
    rig.take();
    assert_eq!(
        rig.app.query(
            tab,
            &Query::NewWindow {
                url: target.into(),
                source: source.into(),
                user_initiated: true
            }
        ),
        Answer::NewWindow(NewWindowDecision::Refuse)
    );
    rig.pump();
    assert!(rig.saw(|c| matches!(c, UiCommand::Notice { text, error: true } if text == expected)));
    assert!(!rig.saw(|c| matches!(c, UiCommand::Navigate { .. })));
}

#[test]
fn a_generic_tab_page_follows_the_strict_form_post_rules() {
    use fp_core::connect::scope::NavigationKind::*;
    let (mut rig, _, tab) = running_companion("docs.python.org");
    let site = "https://docs.python.org/";
    let idp = "https://idp.uni.example/saml";
    let id = std::cell::Cell::new(1000_u64);
    let post = |rig: &mut Rig, target: &str, source: &str, method: &str| {
        id.set(id.get() + 1);
        companion_nav(rig, tab, id.get(), target, source, Form, (method, false))
    };
    // never a GET, never from a page that is not the tab's site or a chain host, never to a tenant
    assert!(!post(&mut rig, idp, site, "GET"));
    for source in ["https://random.example/", "https://other.example/login"] {
        assert!(!post(&mut rig, idp, source, "POST"), "{source}");
    }
    for tenant in [
        "https://api-1a2b3c4d.duosecurity.com/auth",
        "https://evil.okta.com/",
        "https://evil.instructure.com/",
    ] {
        assert!(!post(&mut rig, tenant, site, "POST"), "{tenant}");
    }
    // a SAML POST binding from the tab's own page is followed, and the hosts it enters are capped
    for host in ["a", "b", "c"] {
        assert!(post(
            &mut rig,
            &format!("https://{host}.idp.example/s"),
            site,
            "POST"
        ));
    }
    assert!(!post(&mut rig, "https://d.idp.example/s", site, "POST"));
}

// ---- Mac parity (owner decision 2026-12-12: "the same as what Mac is doing right now") ----

#[test]
fn a_refused_keyboard_hook_never_locks_and_the_student_gets_the_mac_words() {
    // Mac: ExamLock.startStrict -> "FairPlay could not start its keyboard lock, so it did not lock." The attempt that
    // was made is left like any leave before answering, nothing is locked, no ticket is asked.
    let mut rig = Rig::new();
    server(&rig, PAGE);
    rig.lock.0.lock().unwrap().fail_lock = true;
    rig.net
        .when("/leave", |_| Err(crate::ports::NetFailure::Unreachable));
    begin(&mut rig, PAGE);
    assert!(!rig.lock.is_locked());
    assert_eq!(rig.app.lock_owner(), None);
    assert!(rig.net.seen_to("/ticket").is_empty());
    assert!(rig.view_of(ViewKind::ConnectExam).is_none());
    let pending = rig.stores.0.lock().unwrap().pending.clone();
    assert_eq!(pending.len(), 1, "the attempt is left, not forgotten");
    assert_eq!(pending[0].reason, LeaveReason::BeforeAnswering);
    assert_eq!(
        rig.helper.0.lock().unwrap().released,
        1,
        "the helper this start made is released"
    );
    assert!(rig.saw(|command| matches!(command,
        UiCommand::ShowStart { notice: Some(notice), .. }
            if notice == "FairPlay could not start its keyboard lock, so it did not lock. Your PC is not locked.")));
}

#[test]
fn begin_lock_names_a_refused_keyboard_hook_for_every_kind_of_exam() {
    use crate::lockctl::LockRefusal;
    for owner in [
        LockOwner::Connect,
        LockOwner::Native,
        LockOwner::Managed,
        LockOwner::PreLock,
        LockOwner::Generic,
        LockOwner::Canvas,
    ] {
        let mut rig = Rig::new();
        rig.lock.0.lock().unwrap().fail_lock = true;
        assert_eq!(
            rig.app.begin_lock(owner, Default::default()),
            Err(LockRefusal::KeyboardHook),
            "{owner:?}"
        );
        assert!(!rig.lock.is_locked());
        assert_eq!(rig.app.lock_owner(), None);
    }
}

#[test]
fn without_the_separate_exam_screen_the_exam_is_refused_at_once_before_anything_is_asked_or_closed()
{
    // Mac: a lock that cannot be confirmed is not kept and the student is told; here nothing is even started:
    // no question, no app closed, no attempt, no helper, no lock.
    let mut rig = Rig::new();
    server(&rig, PAGE);
    app_in_the_way(&rig);
    rig.lock.0.lock().unwrap().no_exam_screen = true;
    begin(&mut rig, PAGE);
    assert!(rig.dialogs.is_empty(), "no 'Close other apps?' question");
    assert!(!rig.saw(|c| matches!(c, UiCommand::ShowDialog { .. })));
    assert!(
        rig.net.seen().is_empty(),
        "no attempt and no request of any kind"
    );
    assert_eq!(rig.helper.0.lock().unwrap().started, 0);
    assert!(!rig.lock.is_locked());
    let calls = rig.lock.calls();
    assert!(
        !calls.iter().any(|c| c.starts_with("lock")
            || c.starts_with("polite_prepare")
            || c.starts_with("quit")),
        "{calls:?}"
    );
    assert!(!rig.app.connect_busy());
    assert!(rig.saw(|c| matches!(c, UiCommand::Notice { text, error: true }
        if text == "FairPlay could not open its secure exam screen, so it did not lock. Your PC is not locked.")));
}

#[test]
fn the_lock_itself_also_refuses_every_exam_without_the_exam_screen_and_changes_nothing() {
    use crate::lockctl::LockRefusal;
    for owner in [
        LockOwner::Connect,
        LockOwner::Native,
        LockOwner::Managed,
        LockOwner::PreLock,
        LockOwner::Generic,
        LockOwner::Canvas,
    ] {
        let mut rig = Rig::new();
        rig.lock.0.lock().unwrap().no_exam_screen = true;
        assert_eq!(
            rig.app.begin_lock(owner, Default::default()),
            Err(LockRefusal::NoExamScreen),
            "{owner:?}"
        );
        assert_eq!(
            rig.helper.0.lock().unwrap().started,
            0,
            "{owner:?}: no helper was started"
        );
        assert!(!rig.lock.calls().iter().any(|c| c.starts_with("lock")));
    }
}

#[test]
fn unlocked_browsing_does_not_need_the_exam_screen() {
    let mut rig = Rig::new();
    rig.lock.0.lock().unwrap().no_exam_screen = true;
    rig.app.start();
    rig.pump();
    rig.send(Event::Toolbar(ToolbarAction::Address(
        "school.test/quizzes/42".into(),
    )));
    rig.ready_views();
    assert!(
        rig.view_of(ViewKind::Site).is_some(),
        "the site browser opens on the normal desktop"
    );
}

#[test]
fn a_connect_exam_arms_the_unlocked_relaunch_and_the_native_exam_arms_lock_first() {
    use fp_core::watchdog::RestartMode;
    // Mac Watchdog.run: a Connect exam (no attempt token in its marker) comes back through `open`, unlocked and
    // unreported; only the native lock is reopened with --relock. Windows: Site mode for Connect, Native for the OJ.
    let (rig, _view, _state) = running(PAGE);
    assert_eq!(
        rig.helper.0.lock().unwrap().restart_mode,
        Some(RestartMode::Site)
    );
    let mut native = Rig::new();
    native
        .app
        .begin_lock(LockOwner::Native, Default::default())
        .unwrap();
    assert_eq!(
        native.helper.0.lock().unwrap().restart_mode,
        Some(RestartMode::Native)
    );
}
