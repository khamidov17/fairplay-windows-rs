use crate::api::*;
use crate::generic_net::{iso_to_ms, ms_to_iso};
use crate::ports::{Clock, LockHost};
use crate::testkit::{Rig, SERVER, reply};
use serde_json::{Value, json};
use std::time::Duration;

const ATTEMPT: &str = "generic-attempt-01";
const PAGE: &str = "https://school.test/exam/start";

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

fn body(url: &str, site: &str, exam_type: &str) -> Value {
    json!({"action":"openExternal", "attempt_id":ATTEMPT, "session":"generic-session-01", "token":"generic-token-01", "kind":"generic", "url":url, "site_state":site, "exam_type":exam_type, "title":"Test exam", "finish_url_contains":"school.test/exam/submitted"})
}

fn begin(url: &str, site: &str, exam_type: &str) -> (Rig, ViewId) {
    let mut rig = Rig::new();
    let server = page(&mut rig);
    rig.net.when("api/app/update", |_| reply(200, json!({})));
    message(&mut rig, server, body(url, site, exam_type));
    rig.ready_views();
    let view = rig
        .view_of(ViewKind::External)
        .expect("external browser opened");
    assert!(rig.lock.is_locked());
    (rig, view)
}

fn navigate(rig: &mut Rig, view: ViewId, url: &str, id: u64) -> Answer {
    rig.app.query(
        view,
        &Query::Navigation(NavInfo {
            kind: fp_core::connect::scope::NavigationKind::Link,
            view,
            nav_id: id,
            url: url.into(),
            source: PAGE.into(),
            user_initiated: true,
            redirected: false,
            method: "GET".into(),
            open_tabs: 1,
        }),
    )
}

#[test]
fn teacher_exam_requires_a_reachable_way_out_before_lock() {
    let mut rig = Rig::new();
    let server = page(&mut rig);
    message(&mut rig, server, body(PAGE, "registered", "supervised"));
    assert!(!rig.lock.is_locked());
    assert!(rig.view_of(ViewKind::External).is_none());
    assert_eq!(rig.lock.count("lock"), 0);
}

#[test]
fn connected_generic_ticket_is_requested_only_after_helper_and_lock_and_bound_to_start() {
    let mut rig = Rig::new();
    let server = page(&mut rig);
    rig.net.when("api/app/update", |_| reply(200, json!({})));
    let lock = rig.lock.clone();
    let helper = rig.helper.clone();
    rig.net.when("/connect-ticket", move |_| {
        assert!(lock.is_locked());
        assert!(helper.0.lock().unwrap().running);
        reply(200, json!({"url":format!("{PAGE}?fp_ticket=one-time")}))
    });
    message(&mut rig, server, body(PAGE, "connected", "supervised"));
    rig.ready_views();
    assert_eq!(rig.net.seen_to("/connect-ticket").len(), 1);
    assert!(rig.saw(|command| matches!(command, UiCommand::Navigate { url, .. } if url.contains("fp_ticket=one-time"))));
    assert!(
        rig.state
            .0
            .lock()
            .unwrap()
            .values()
            .all(|bytes| !String::from_utf8_lossy(bytes).contains("fp_ticket"))
    );
}

#[test]
fn mismatched_ticket_cannot_navigate_the_locked_browser() {
    let mut rig = Rig::new();
    let server = page(&mut rig);
    rig.net.when("api/app/update", |_| reply(200, json!({})));
    rig.net.when("/connect-ticket", |_| {
        reply(
            200,
            json!({"url":"https://evil.test/exam/start?fp_ticket=x"}),
        )
    });
    message(&mut rig, server, body(PAGE, "connected", "supervised"));
    rig.ready_views();
    assert_eq!(rig.net.seen_to("/connect-ticket").len(), 2);
    assert!(rig.lock.is_locked());
    assert!(!rig.saw(
        |command| matches!(command, UiCommand::Navigate { url, .. } if url.contains("evil.test"))
    ));
}

#[test]
fn registered_generic_quit_sheet_does_not_offer_unauthorized_leave() {
    let (mut rig, _) = begin(PAGE, "registered", "practice");
    rig.send(Event::CloseRequested);
    let (_, sheet) = rig.dialogs.front().expect("quit sheet");
    assert_eq!(sheet.kind, DialogKind::QuitSheet);
    assert!(!sheet.buttons.iter().any(|button| button.label == "Leave"));
    rig.answer("99");
    assert!(rig.lock.is_locked());
    assert!(rig.app.external_active());
}

#[test]
fn unregistered_practice_enforces_wait_then_covers_and_returns_to_server_without_unlocking() {
    let (mut rig, view) = begin(PAGE, "unregistered", "practice");
    rig.send(Event::CloseRequested);
    let (_, sheet) = rig.dialogs.front().expect("quit sheet");
    let leave = sheet
        .buttons
        .iter()
        .find(|button| !button.enabled)
        .expect("leave waits")
        .id
        .clone();
    rig.answer(&leave);
    assert!(!rig.saw(|command| matches!(command, UiCommand::CoverView { .. })));
    rig.send(Event::CloseRequested);
    rig.advance(Duration::from_secs(3), 1);
    let (_, sheet) = rig.dialogs.front().expect("enabled quit sheet");
    let leave = sheet.buttons.last().unwrap().id.clone();
    assert!(sheet.buttons.last().unwrap().enabled);
    rig.answer(&leave);
    assert!(rig.saw(
        |command| matches!(command, UiCommand::CoverView { view:v, text:Some(_) } if *v == view)
    ));
    rig.advance(Duration::from_secs(10), 7);
    assert!(rig.saw(
        |command| matches!(command, UiCommand::CloseView { view:v, wipe:true } if *v == view)
    ));
    assert!(!rig.app.external_active());
    assert!(rig.lock.is_locked());
    assert!(rig.saw(|command| matches!(command, UiCommand::Navigate { url, .. } if url.contains("external-done"))));
}

#[test]
fn http_exam_navigation_and_frames_keep_the_same_origin_scope_as_https() {
    for start in [PAGE, "http://school.test/exam/start"] {
        let (mut rig, view) = begin(start, "unregistered", "practice");
        assert_eq!(
            navigate(&mut rig, view, start, 1),
            Answer::Nav(NavDecision::Allow)
        );
        assert!(matches!(
            navigate(&mut rig, view, "https://evil.test/", 2),
            Answer::Nav(NavDecision::Block { .. })
        ));
        assert_eq!(
            rig.app.query(
                view,
                &Query::FrameNavigation {
                    url: start.into(),
                    source: start.into()
                }
            ),
            Answer::Allow(true)
        );
        assert_eq!(
            rig.app.query(
                view,
                &Query::FrameNavigation {
                    url: "https://evil.test/".into(),
                    source: start.into()
                }
            ),
            Answer::Allow(false)
        );
    }
}

#[test]
fn deadline_parser_rejects_out_of_range_values_and_round_trips_server_time() {
    for value in [
        "9223372036854775807-01-01T00:00:00Z",
        "2026-02-31T00:00:00Z",
        "2026-01-01T-1:00:00Z",
        "2026-01-01T00:00:00+99:00",
        "2026-01-01T00:00:00+14:01",
    ] {
        assert_eq!(iso_to_ms(value), None, "{value}");
    }
    let rig = Rig::new();
    let now = rig.clock.server_ms();
    assert_eq!(iso_to_ms(&ms_to_iso(now)), Some(now));
    assert_eq!(iso_to_ms("1970-01-01T08:00:00+08:00"), Some(0));
    assert_eq!(iso_to_ms("2000-02-29T00:00:00Z"), Some(951782400000));
}

#[test]
fn a_delayed_heartbeat_cannot_change_a_reopened_exam_with_the_same_attempt() {
    let (mut rig, _) = begin(PAGE, "unregistered", "practice");
    rig.net.when("/heartbeat", |_| {
        reply(
            200,
            json!({"status":"submitted", "deadline_at":"2030-01-01T00:00:00Z"}),
        )
    });
    rig.app.external_heartbeat();
    let jobs = rig.app.take_jobs();
    assert_eq!(jobs.len(), 1);
    rig.app.generic_external_released();
    let server = rig.app.server_view();
    message(&mut rig, server, body(PAGE, "unregistered", "practice"));
    assert!(rig.app.external_active());
    for job in jobs {
        rig.app.job_done(job.run());
    }
    rig.pump();
    assert_eq!(rig.app.generic.exam.as_ref().unwrap().deadline_ms, None);
    assert!(rig.app.external_active());
    assert!(rig.lock.is_locked());
}

#[test]
fn rejected_ticket_responses_do_not_reuse_the_request_timestamp() {
    let mut rig = Rig::new();
    let server = page(&mut rig);
    rig.net.when("api/app/update", |_| reply(200, json!({})));
    rig.net.when("/connect-ticket", |_| reply(503, json!({})));
    message(&mut rig, server, body(PAGE, "connected", "supervised"));
    let tickets = rig.net.seen_to("/connect-ticket");
    assert_eq!(tickets.len(), 2);
    assert!(tickets[1].json()["ts"].as_i64().unwrap() > tickets[0].json()["ts"].as_i64().unwrap());
    assert!(rig.lock.is_locked());
}

#[test]
fn failed_lock_does_not_request_a_connect_ticket_or_open_the_exam() {
    let mut rig = Rig::new();
    let server = page(&mut rig);
    rig.net.when("api/app/update", |_| reply(200, json!({})));
    rig.lock.0.lock().unwrap().fail_lock = true;
    message(&mut rig, server, body(PAGE, "connected", "supervised"));
    assert!(rig.net.seen_to("/connect-ticket").is_empty());
    assert!(!rig.app.external_active());
    assert!(rig.view_of(ViewKind::External).is_none());
    assert!(!rig.lock.is_locked());
}

#[test]
fn a_single_page_finish_detects_immediately_and_keep_working_cancels_auto_quit() {
    let (mut rig, view) = begin(PAGE, "unregistered", "practice");
    rig.send(Event::SourceChanged {
        view,
        url: "https://school.test/exam/submitted".into(),
    });
    assert!(rig.saw(|command| matches!(command, UiCommand::SetToolbar(toolbar) if toolbar.buttons.iter().any(|button| button.id == "external_keep"))));
    rig.send(Event::Toolbar(ToolbarAction::Button(
        "external_keep".into(),
    )));
    rig.take();
    rig.advance(Duration::from_secs(1), 12);
    assert!(!rig.saw(|command| matches!(command, UiCommand::CoverView { .. })));
    assert!(rig.app.external_active());
    assert!(rig.lock.is_locked());
}

#[test]
fn failed_navigation_clears_the_signin_chain_and_reload_does_not_grant_form_scope() {
    let (mut rig, view) = begin(PAGE, "unregistered", "practice");
    assert_eq!(
        navigate(&mut rig, view, PAGE, 9),
        Answer::Nav(NavDecision::Allow)
    );
    rig.send(Event::NavigationCompleted {
        view,
        nav_id: 9,
        url: PAGE.into(),
        ok: false,
        http_status: None,
    });
    for (kind, method, nav_id) in [
        (fp_core::connect::scope::NavigationKind::Other, "GET", 9),
        (fp_core::connect::scope::NavigationKind::Reload, "POST", 10),
        (
            fp_core::connect::scope::NavigationKind::BackForward,
            "POST",
            11,
        ),
    ] {
        let result = rig.app.query(
            view,
            &Query::Navigation(NavInfo {
                kind,
                view,
                nav_id,
                url: "https://new-signin.test/login".into(),
                source: PAGE.into(),
                user_initiated: true,
                redirected: true,
                method: method.into(),
                open_tabs: 1,
            }),
        );
        assert!(matches!(result, Answer::Nav(NavDecision::Block { .. })));
    }
}

#[test]
fn embedded_image_resources_remain_available_without_becoming_document_navigation_targets() {
    let (mut rig, view) = begin(PAGE, "unregistered", "practice");
    for url in [
        "data:image/png;base64,aGVsbG8=",
        "blob:https://school.test/example",
    ] {
        assert_eq!(
            rig.app.query(
                view,
                &Query::Resource {
                    method: Some("GET".into()),
                    url: url.into(),
                    kind: ResourceKind::Subresource,
                    source: PAGE.into()
                }
            ),
            Answer::Allow(true)
        );
        assert_eq!(
            rig.app.query(
                view,
                &Query::Resource {
                    method: Some("GET".into()),
                    url: url.into(),
                    kind: ResourceKind::Document,
                    source: PAGE.into()
                }
            ),
            Answer::Allow(false)
        );
    }
}

#[test]
fn external_and_server_tick_share_one_signed_beat_schedule() {
    let (mut rig, _) = begin(PAGE, "unregistered", "practice");
    rig.net.clear_log();
    rig.advance(Duration::from_secs(5), 1);
    let first = rig.net.seen_to("/app-beat");
    assert_eq!(first.len(), 1);
    rig.advance(Duration::from_secs(5), 1);
    let all = rig.net.seen_to("/app-beat");
    assert_eq!(all.len(), 2);
    assert!(all[1].json()["ts"].as_i64().unwrap() > all[0].json()["ts"].as_i64().unwrap());
}

#[test]
fn a_connected_ticket_waits_for_the_initial_inflight_beat_completion() {
    let mut rig = Rig::new();
    let server = page(&mut rig);
    rig.app.note_server_reached();
    rig.app.handle(Event::PageMessage {
        view: server,
        source: format!("{SERVER}/student"),
        json: body(PAGE, "connected", "supervised").to_string(),
    });
    let jobs = rig.app.take_jobs();
    assert!(rig.app.generic.ticket_wait.is_some());
    assert!(rig.net.seen_to("/connect-ticket").is_empty());
    assert!(rig.app.take_jobs().is_empty());
    for job in jobs {
        rig.app.job_done(job.run());
    }
    rig.pump();
    assert_eq!(rig.net.seen_to("/connect-ticket").len(), 2);
    assert!(rig.app.generic.ticket_wait.is_none());
    assert!(rig.lock.is_locked());
}

#[test]
fn returning_to_the_done_page_preserves_polite_consent_until_authorized_unlock() {
    let (mut rig, _) = begin(PAGE, "unregistered", "practice");
    let resets = rig.lock.count("polite_reset");
    rig.app.external_finish("student_quit");
    rig.pump();
    assert!(rig.lock.is_locked());
    assert_eq!(rig.lock.count("polite_reset"), resets);
    rig.app.server_unlock_exam("test signed release", false);
    rig.pump();
    assert!(!rig.lock.is_locked());
}

#[test]
fn generic_leave_waits_for_profile_clear_ack_then_removes_the_private_view() {
    for success in [true, false] {
        let (mut rig, view) = begin(PAGE, "unregistered", "home");
        rig.send(Event::CloseRequested);
        rig.answer("1");
        rig.advance(Duration::from_secs(60), 1);
        assert!(
            rig.saw(|command| matches!(command, UiCommand::StopLoading { view:v } if *v == view))
        );
        assert!(rig.saw(|command| matches!(command, UiCommand::ClearSiteData { view:v, keep_hosts } if *v == view && keep_hosts.is_empty())));
        assert!(rig.app.external_active());
        assert!(
            !rig.saw(
                |command| matches!(command, UiCommand::CloseView { view:v, .. } if *v == view)
            )
        );
        rig.send(Event::SiteDataCleared { view, ok: success });
        assert!(!rig.app.external_active());
        assert!(rig.saw(
            |command| matches!(command, UiCommand::CloseView { view:v, wipe:true } if *v == view)
        ));
        assert!(rig.lock.is_locked());
    }
}

#[test]
fn connected_renderer_crash_reopens_with_a_fresh_ticket_after_a_locked_beat() {
    let (mut rig, view) = begin(PAGE, "connected", "supervised");
    let prior_ts = rig.net.seen_to("/connect-ticket").last().unwrap().json()["ts"]
        .as_i64()
        .unwrap();
    let lock = rig.lock.clone();
    rig.net.when("/connect-ticket", move |_| {
        assert!(lock.is_locked());
        reply(200, json!({"url": format!("{PAGE}?fp_ticket=fresh")}))
    });
    rig.net.clear_log();
    rig.take();
    for kind in [ProcessFailure::Hung, ProcessFailure::GpuLost] {
        rig.send(Event::ProcessFailed { view, kind });
    }
    assert!(rig.net.seen_to("/connect-ticket").is_empty());
    assert!(!rig.saw(|command| matches!(
        command,
        UiCommand::Navigate { .. } | UiCommand::Reload { .. }
    )));
    rig.send(Event::ProcessFailed {
        view,
        kind: ProcessFailure::Crashed,
    });
    let tickets = rig.net.seen_to("/connect-ticket");
    assert_eq!(tickets.len(), 1);
    assert!(tickets[0].json()["ts"].as_i64().unwrap() > prior_ts);
    assert!(!rig.net.seen_to("/app-beat").is_empty());
    assert!(rig.saw(|command| matches!(command, UiCommand::Navigate { view: target, url } if *target == view && url.ends_with("fp_ticket=fresh"))));
    assert!(!rig.saw(|command| matches!(command, UiCommand::Reload { .. })));
    assert!(rig.lock.is_locked());
}

#[test]
fn a_superseded_ticket_cannot_navigate_after_a_new_renderer_recovery() {
    let (mut rig, view) = begin(PAGE, "connected", "supervised");
    rig.net.when("/connect-ticket", |request| {
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        reply(
            200,
            json!({"url": format!("{PAGE}?fp_ticket={}", body["ts"])}),
        )
    });
    rig.app
        .external_open_with_ticket(url::Url::parse(PAGE).unwrap());
    for job in rig.app.take_jobs() {
        rig.app.job_done(job.run());
    }
    let old_jobs = rig.app.take_jobs();
    assert!(!old_jobs.is_empty());
    rig.send(Event::ProcessFailed {
        view,
        kind: ProcessFailure::Crashed,
    });
    let fresh_ts = rig.net.seen_to("/connect-ticket").last().unwrap().json()["ts"]
        .as_i64()
        .unwrap();
    assert!(rig.saw(|command| matches!(command, UiCommand::Navigate { url, .. } if url.ends_with(&format!("fp_ticket={fresh_ts}")))));
    rig.take();
    for job in old_jobs {
        rig.app.job_done(job.run());
    }
    rig.pump();
    assert!(!rig.saw(|command| matches!(command, UiCommand::Navigate { .. })));
    assert!(rig.lock.is_locked());
}

#[test]
fn plain_renderer_crash_reopens_start_but_a_leaving_exam_never_reopens() {
    let (mut rig, view) = begin(PAGE, "unregistered", "home");
    rig.take();
    rig.send(Event::ProcessFailed {
        view,
        kind: ProcessFailure::Crashed,
    });
    assert!(rig.saw(|command| matches!(command, UiCommand::Navigate { view: target, url } if *target == view && url == PAGE)));
    assert!(rig.net.seen_to("/connect-ticket").is_empty());
    rig.send(Event::CloseRequested);
    rig.answer("1");
    assert!(rig.app.generic.run.as_ref().unwrap().flow.leaving());
    rig.take();
    rig.send(Event::ProcessFailed {
        view,
        kind: ProcessFailure::Crashed,
    });
    assert!(!rig.saw(|command| matches!(
        command,
        UiCommand::Navigate { .. } | UiCommand::Reload { .. }
    )));
    assert!(rig.lock.is_locked());
}

#[test]
fn authorized_generic_release_retains_cover_until_wipe_ack_or_timeout_and_returns_home_once() {
    for acknowledgement in [Some(true), Some(false), None] {
        let (mut rig, view) = begin(PAGE, "registered", "supervised");
        rig.send(Event::CloseRequested);
        assert!(!rig.dialogs.is_empty());
        rig.take();
        rig.app.server_unlock_exam("test signed release", true);
        rig.pump();
        assert!(!rig.lock.is_locked());
        assert!(rig.dialogs.is_empty());
        assert!(rig.app.generic_aborting());
        assert!(
            rig.saw(|c| matches!(c, UiCommand::CoverView { view: v, text: Some(_) } if *v == view))
        );
        assert!(!rig.saw(|c| matches!(c, UiCommand::CloseView { view: v, .. } if *v == view)));
        assert!(!rig.saw(|c| matches!(c, UiCommand::ShowStart { .. })));
        rig.send(Event::SiteDataCleared { view, ok: true });
        assert!(rig.app.generic_aborting());
        rig.net.clear_log();
        rig.advance(Duration::from_secs(59), 1);
        assert!(!rig.saw(|c| matches!(
            c,
            UiCommand::ClearSiteData { .. } | UiCommand::ShowStart { .. }
        )));
        assert!(rig.net.seen_to("/heartbeat").is_empty());
        assert!(rig.net.seen_to("/app-beat").is_empty());
        rig.advance(Duration::from_secs(1), 1);
        assert!(rig.saw(|c| matches!(c, UiCommand::ClearSiteData { view: v, .. } if *v == view)));
        assert!(rig.app.generic_aborting());
        if let Some(ok) = acknowledgement {
            rig.send(Event::SiteDataCleared { view, ok });
        } else {
            rig.advance(Duration::from_secs(10), 1);
        }
        assert!(!rig.app.external_active());
        assert!(!rig.lock.is_locked());
        rig.send(Event::SiteDataCleared { view, ok: true });
        rig.advance(Duration::from_secs(90), 1);
        let commands = rig.take();
        assert_eq!(
            commands
                .iter()
                .filter(|c| matches!(c, UiCommand::ShowStart { .. }))
                .count(),
            1
        );
        assert_eq!(
            commands
                .iter()
                .filter(|c| matches!(c, UiCommand::CloseView { view: v, wipe: true } if *v == view))
                .count(),
            1
        );
        assert!(!commands.iter().any(
            |c| matches!(c, UiCommand::Navigate { url, .. } if url.contains("external-done"))
        ));
    }
}

#[test]
fn authorized_release_during_normal_leave_preserves_its_timer_and_changes_completion_to_home() {
    let (mut rig, view) = begin(PAGE, "unregistered", "home");
    rig.send(Event::CloseRequested);
    rig.answer("1");
    rig.advance(Duration::from_secs(40), 1);
    rig.take();
    rig.app.server_unlock_exam("test signed release", false);
    rig.pump();
    rig.advance(Duration::from_secs(19), 1);
    assert!(!rig.saw(|c| matches!(c, UiCommand::ClearSiteData { .. })));
    rig.advance(Duration::from_secs(1), 1);
    assert!(rig.saw(|c| matches!(c, UiCommand::ClearSiteData { view: v, .. } if *v == view)));
    rig.send(Event::SiteDataCleared { view, ok: true });
    assert!(rig.saw(|c| matches!(c, UiCommand::ShowStart { .. })));
    assert!(
        !rig.saw(|c| matches!(c, UiCommand::Navigate { url, .. } if url.contains("external-done")))
    );
}

#[test]
fn generic_abort_fences_stale_tickets_hidden_server_commands_and_exam_controls() {
    let (mut rig, view) = begin(PAGE, "connected", "supervised");
    rig.net.when("/connect-ticket", |_| {
        reply(200, json!({"url": format!("{PAGE}?fp_ticket=stale")}))
    });
    rig.app
        .external_open_with_ticket(url::Url::parse(PAGE).unwrap());
    for job in rig.app.take_jobs() {
        rig.app.job_done(job.run());
    }
    let tickets = rig.app.take_jobs();
    assert!(!tickets.is_empty());
    rig.app.server_unlock_exam("test signed release", false);
    rig.pump();
    rig.take();
    for job in tickets {
        rig.app.job_done(job.run());
    }
    let server = rig.app.server_view();
    message(
        &mut rig,
        server,
        json!({"action":"lock", "attempt_id":"another-attempt", "session":"another-session", "token":"another-token"}),
    );
    message(&mut rig, server, body(PAGE, "connected", "supervised"));
    for action in [
        ToolbarAction::Home,
        ToolbarAction::Button("external_reload".into()),
        ToolbarAction::Button("external_keep".into()),
    ] {
        rig.send(Event::Toolbar(action));
    }
    rig.send(Event::CloseRequested);
    rig.send(Event::ProcessFailed {
        view,
        kind: ProcessFailure::Crashed,
    });
    rig.send(Event::SourceChanged {
        view,
        url: "https://school.test/exam/submitted".into(),
    });
    assert!(rig.dialogs.is_empty());
    assert!(!rig.lock.is_locked());
    assert!(rig.app.generic_aborting());
    assert!(!rig.saw(|c| matches!(
        c,
        UiCommand::Navigate { .. }
            | UiCommand::Reload { .. }
            | UiCommand::ShowStart { .. }
            | UiCommand::Quit { .. }
    )));
    assert!(matches!(
        navigate(&mut rig, view, PAGE, 1),
        Answer::Nav(NavDecision::Block { .. })
    ));
    assert_eq!(
        rig.app.query(
            view,
            &Query::Resource {
                url: PAGE.into(),
                kind: ResourceKind::Subresource,
                source: PAGE.into(),
                method: Some("POST".into())
            }
        ),
        Answer::Allow(true)
    );
}

#[test]
fn generic_release_before_view_ready_discards_initial_navigation_but_completes_wipe() {
    let mut rig = Rig::new();
    let server = page(&mut rig);
    rig.net.when("api/app/update", |_| reply(200, json!({})));
    message(&mut rig, server, body(PAGE, "unregistered", "home"));
    let view = rig.view_of(ViewKind::External).unwrap();
    assert!(!rig.app.views.get(&view).unwrap().ready);
    rig.app.server_unlock_exam("test signed release", false);
    rig.pump();
    rig.take();
    rig.send(Event::ViewReady { view });
    assert!(!rig.saw(|c| matches!(c, UiCommand::Navigate { .. } | UiCommand::Reload { .. })));
    rig.advance(Duration::from_secs(60), 1);
    assert!(rig.saw(|c| matches!(c, UiCommand::ClearSiteData { view: v, .. } if *v == view)));
    rig.send(Event::SiteDataCleared { view, ok: true });
    assert!(rig.saw(|c| matches!(c, UiCommand::ShowStart { .. })));
    assert!(!rig.app.external_active());
}

#[test]
fn generic_prelock_with_apps_offers_only_close_them_and_cancel() {
    let mut rig = Rig::new();
    let server = page(&mut rig);
    rig.net.when("api/app/update", |_| reply(200, json!({})));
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
    message(&mut rig, server, body(PAGE, "registered", "supervised"));
    let spec = &rig.dialogs.front().unwrap().1;
    assert_eq!(spec.kind, DialogKind::PreLock);
    let buttons: Vec<(&str, &str)> = spec
        .buttons
        .iter()
        .map(|b| (b.id.as_str(), b.label.as_str()))
        .collect();
    assert_eq!(
        buttons,
        vec![("cancel", "Cancel"), ("close", "Close them and lock")]
    );
    // An old "keep" answer cancels: nothing is locked, nothing agreed.
    rig.answer("keep");
    assert!(!rig.lock.is_locked());
    assert!(
        !rig.lock
            .calls()
            .iter()
            .any(|c| c.contains("polite_prepare"))
    );
}

#[test]
fn supervised_generic_rechecks_server_reach_after_prelock_consent() {
    for (seconds, refresh, site, exam_type, allowed) in [
        (29, false, "registered", "supervised", true),
        (30, false, "registered", "supervised", true),
        (31, false, "registered", "supervised", false),
        (31, true, "registered", "supervised", true),
        (31, false, "unregistered", "practice", true),
    ] {
        let mut rig = Rig::new();
        let server = page(&mut rig);
        rig.net.when("api/app/update", |_| reply(200, json!({})));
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
        message(&mut rig, server, body(PAGE, site, exam_type));
        assert!(!rig.lock.is_locked());
        assert_eq!(rig.dialogs.front().unwrap().1.kind, DialogKind::PreLock);
        rig.clock.advance(Duration::from_secs(seconds));
        if refresh {
            rig.app.note_server_reached();
        }
        rig.answer("close");
        assert_eq!(rig.lock.is_locked(), allowed, "delay {seconds}");
        assert_eq!(rig.app.external_active(), allowed, "delay {seconds}");
        if !allowed {
            assert_eq!(rig.lock.count("lock"), 0);
            assert!(rig.view_of(ViewKind::External).is_none());
            assert!(rig.lock.count("polite_reset") > 0);
            assert!(rig.saw(|command| matches!(command,
                UiCommand::Notice { text, .. } if text.contains("no_way_out"))));
        }
    }
}
