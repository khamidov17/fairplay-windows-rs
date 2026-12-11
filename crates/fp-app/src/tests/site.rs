//! The start page and the unlocked site browser.

use crate::api::*;
use crate::testkit::{MemState, MemStores, Rig, reply};
use std::time::Duration;

const CHALLENGE_SCHOOL: &str = "fpx1.eyJvIjoiaHR0cHM6Ly9zY2hvb2wudGVzdC8ifQ.0000000000000000000000000000000000000000000000000000000000000000";

fn started() -> Rig {
    let mut rig = Rig::new();
    rig.app.start();
    rig.pump();
    rig
}

fn typed(rig: &mut Rig, text: &str) {
    rig.send(Event::Toolbar(ToolbarAction::Address(text.into())));
    rig.ready_views();
}

fn site_view(rig: &Rig) -> ViewId {
    rig.view_of(ViewKind::Site).expect("a site view was opened")
}

fn navigated_to(rig: &Rig) -> Vec<String> {
    rig.commands
        .iter()
        .filter_map(|c| match c {
            UiCommand::Navigate { url, .. } => Some(url.clone()),
            _ => None,
        })
        .collect()
}

fn start_notice(rig: &Rig) -> Option<String> {
    rig.commands.iter().rev().find_map(|c| match c {
        UiCommand::ShowStart { notice, .. } => Some(notice.clone()),
        _ => None,
    })?
}

fn top_cards(rig: &Rig) -> Vec<StartCard> {
    rig.commands
        .iter()
        .rev()
        .find_map(|c| match c {
            UiCommand::ShowStart { top_sites, .. } => Some(top_sites.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

fn visit(rig: &mut Rig, view: ViewId, url: &str, title: &str) {
    rig.send(Event::TitleChanged {
        view,
        title: title.into(),
    });
    rig.send(Event::NavigationCompleted {
        view,
        nav_id: 1,
        ok: true,
        url: url.into(),
        http_status: Some(200),
    });
}

fn last_bar(rig: &Rig) -> Option<f32> {
    rig.commands.iter().rev().find_map(|c| match c {
        UiCommand::SetToolbar(state) => Some(state.loading),
        _ => None,
    })?
}

fn nav_query(url: &str) -> Query {
    Query::Navigation(NavInfo {
        kind: fp_core::connect::scope::NavigationKind::Link,
        view: 0,
        nav_id: 1,
        url: url.into(),
        source: String::new(),
        user_initiated: true,
        redirected: false,
        method: "GET".into(),
        open_tabs: 1,
    })
}

#[test]
fn start_shows_the_start_page_without_top_sites() {
    let mut rig = Rig::new();
    rig.app.start();
    rig.pump();
    assert!(rig.saw(
        |c| matches!(c, UiCommand::ShowStart { notice: None, top_sites } if top_sites.is_empty())
    ));
    assert!(rig.view_of(ViewKind::Site).is_none());
}

#[test]
fn a_typed_address_opens_a_site_view_on_the_shared_connect_profile() {
    let mut rig = started();
    rig.take();
    typed(&mut rig, "example.com");
    let view = site_view(&rig);
    assert!(rig.saw(|c| matches!(
        c,
        UiCommand::OpenView {
            kind: ViewKind::Site,
            profile: ProfileKind::Connect,
            ..
        }
    )));
    assert!(navigated_to(&rig).contains(&"https://example.com/".to_owned()));
    assert!(rig.saw(|c| matches!(c, UiCommand::ShowView { view: v } if *v == view)));
    assert!(rig.saw(
        |c| matches!(c, UiCommand::SetToolbar(t) if t.mode == ToolbarMode::Site
        && t.address.as_deref() == Some("example.com") && t.address_editable)
    ));
}

#[test]
fn a_cold_site_displays_loading_chrome_before_the_browser_controller_is_ready() {
    let mut rig = started();
    rig.take();
    rig.send(Event::Toolbar(ToolbarAction::Address("example.com".into())));
    let view = site_view(&rig);
    let shown = rig
        .commands
        .iter()
        .position(
            |command| matches!(command, UiCommand::ShowView { view: current } if *current == view),
        )
        .unwrap();
    let loading = rig.commands.iter().position(|command| matches!(command, UiCommand::SetToolbar(state) if state.mode == ToolbarMode::Site && state.loading.is_some_and(|fraction| fraction > 0.0))).unwrap();
    assert!(shown < loading);
    assert!(navigated_to(&rig).is_empty());
    rig.send(Event::ViewReady { view });
    assert_eq!(navigated_to(&rig), ["https://example.com/"]);
}

#[test]
fn words_become_a_web_search() {
    let mut rig = started();
    rig.take();
    typed(&mut rig, "rust ownership rules");
    let urls = navigated_to(&rig);
    assert_eq!(urls.len(), 1);
    assert!(urls[0].starts_with("https://duckduckgo.com/?q=rust+ownership+rules"));
}

#[test]
fn addresses_the_policy_refuses_never_open() {
    for bad in [
        "ftp://example.com/file",
        "javascript:alert(1)",
        "file:///C:/Windows/win.ini",
        "https://user:secret@example.com/",
    ] {
        let mut rig = started();
        rig.take();
        typed(&mut rig, bad);
        assert!(rig.view_of(ViewKind::Site).is_none(), "{bad} opened a view");
        assert!(navigated_to(&rig).is_empty(), "{bad} navigated");
        assert!(start_notice(&rig).is_some(), "{bad} gave no reason");
    }
}

#[test]
fn a_blank_address_is_not_opened() {
    let mut rig = started();
    rig.take();
    typed(&mut rig, "   ");
    assert!(rig.view_of(ViewKind::Site).is_none());
}

#[test]
fn a_challenge_header_starts_a_connect_exam() {
    let mut rig = started();
    typed(&mut rig, "school.test/quiz");
    let view = site_view(&rig);
    rig.send(Event::MainFrameResponse {
        view,
        challenge_header: Some(CHALLENGE_SCHOOL.into()),
        url: "https://school.test/quiz".into(),
        http: false,
    });
    assert_eq!(
        rig.app.site.begun,
        vec![(
            CHALLENGE_SCHOOL.to_owned(),
            "https://school.test/quiz".to_owned()
        )]
    );
}

#[test]
fn cancel_at_the_close_apps_question_stays_on_the_site_page() {
    let mut rig = started();
    typed(&mut rig, "school.test/quiz");
    let view = site_view(&rig);
    visit(&mut rig, view, "https://school.test/quiz", "Quiz");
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
    rig.take();
    rig.send(Event::MainFrameResponse {
        view,
        challenge_header: Some(CHALLENGE_SCHOOL.into()),
        url: "https://school.test/other".into(),
        http: false,
    });
    assert_eq!(rig.dialogs.len(), 1, "the close-apps question is asked");
    rig.answer("cancel");
    assert!(
        !rig.saw(|c| matches!(c, UiCommand::ShowStart { .. })),
        "the start page must not replace the site page"
    );
    assert!(!rig.saw(|c| matches!(c, UiCommand::CloseView { .. })));
    assert!(!rig.lock.0.lock().unwrap().locked);
}

#[test]
fn a_challenged_response_ends_the_loading_bar() {
    let mut rig = started();
    typed(&mut rig, "school.test/quiz");
    let view = site_view(&rig);
    visit(&mut rig, view, "https://school.test/quiz", "Quiz");
    rig.send(Event::Toolbar(ToolbarAction::Address(
        "school.test/exam".into(),
    )));
    assert!(last_bar(&rig).is_some_and(|f| f < 1.0), "the load started");
    rig.send(Event::MainFrameResponse {
        view,
        challenge_header: Some(CHALLENGE_SCHOOL.into()),
        url: "https://evil.test/exam".into(),
        http: false,
    });
    assert_eq!(
        last_bar(&rig),
        Some(1.0),
        "no completion event follows a cancelled response"
    );
    // An accepted challenge ends the bar as well (an app in the way keeps the lock waiting).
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
    rig.send(Event::Toolbar(ToolbarAction::Address(
        "school.test/exam2".into(),
    )));
    assert!(last_bar(&rig).is_some_and(|f| f < 1.0), "the load started");
    rig.send(Event::MainFrameResponse {
        view,
        challenge_header: Some(CHALLENGE_SCHOOL.into()),
        url: "https://school.test/exam2".into(),
        http: false,
    });
    assert_eq!(last_bar(&rig), Some(1.0));
}

#[test]
fn after_the_lock_the_site_browser_shows_its_page_again_or_the_start_page_when_it_has_none() {
    let mut rig = started();
    typed(&mut rig, "school.test/quiz");
    let view = site_view(&rig);
    rig.send(Event::SourceChanged {
        view,
        url: "https://school.test/quiz".into(),
    });
    rig.take();
    rig.app.site_park_for_lock();
    rig.pump();
    assert!(rig.saw(|c| matches!(c, UiCommand::ParkView { view: v, resume: true } if *v == view)));
    rig.take();
    rig.app
        .site_show_after_lock(Some("The exam has ended.".into()));
    rig.pump();
    assert!(rig.saw(|c| matches!(c, UiCommand::ShowView { view: v } if *v == view)));
    assert!(!rig.saw(|c| matches!(c, UiCommand::ShowStart { .. })));

    // No page was ever committed: the start page.
    let mut rig = started();
    typed(&mut rig, "school.test/quiz");
    let view = site_view(&rig);
    rig.take();
    rig.app.site_park_for_lock();
    rig.pump();
    assert!(rig.saw(|c| matches!(c, UiCommand::ParkView { view: v, resume: false } if *v == view)));
    rig.take();
    rig.app.site_show_after_lock(None);
    rig.pump();
    assert!(rig.saw(|c| matches!(c, UiCommand::ShowStart { .. })));
}

#[test]
fn a_challenge_for_another_origin_is_refused_and_nothing_starts() {
    let mut rig = started();
    typed(&mut rig, "school.test/quiz");
    let view = site_view(&rig);
    rig.take();
    rig.send(Event::MainFrameResponse {
        view,
        challenge_header: Some(CHALLENGE_SCHOOL.into()),
        url: "https://evil.test/quiz".into(),
        http: false,
    });
    assert!(rig.app.site.begun.is_empty());
    assert!(rig.saw(|c| matches!(c, UiCommand::Notice { error: true, .. })));
    // A page without a header is an ordinary page.
    rig.send(Event::MainFrameResponse {
        view,
        challenge_header: None,
        url: "https://school.test/quiz".into(),
        http: false,
    });
    assert!(rig.app.site.begun.is_empty());
}

#[test]
fn a_challenge_while_locked_does_not_start_an_exam() {
    let mut rig = started();
    typed(&mut rig, "school.test/quiz");
    let view = site_view(&rig);
    rig.lock.0.lock().unwrap().locked = true;
    rig.send(Event::MainFrameResponse {
        view,
        challenge_header: Some(CHALLENGE_SCHOOL.into()),
        url: "https://school.test/quiz".into(),
        http: false,
    });
    assert!(rig.app.site.begun.is_empty());
}

#[test]
fn a_parked_browser_is_wiped_after_fifteen_minutes() {
    let mut rig = started();
    typed(&mut rig, "example.com");
    let view = site_view(&rig);
    rig.take();
    rig.send(Event::Toolbar(ToolbarAction::Home));
    assert!(rig.saw(|c| matches!(c, UiCommand::ParkView { view: v, .. } if *v == view)));
    assert!(rig.saw(|c| matches!(c, UiCommand::ShowStart { .. })));
    rig.take();
    rig.advance(Duration::from_secs(60), 14);
    assert!(!rig.saw(|c| matches!(c, UiCommand::CloseView { .. })));
    rig.advance(Duration::from_secs(60), 2);
    assert!(rig.saw(|c| matches!(c, UiCommand::CloseView { view: v, wipe: true } if *v == view)));
}

#[test]
fn a_young_parked_browser_is_reused() {
    let mut rig = started();
    typed(&mut rig, "example.com");
    let view = site_view(&rig);
    rig.send(Event::Toolbar(ToolbarAction::Home));
    rig.advance(Duration::from_secs(60), 10);
    rig.take();
    typed(&mut rig, "example.org");
    assert!(!rig.saw(|c| matches!(c, UiCommand::OpenView { .. })));
    assert!(!rig.saw(|c| matches!(c, UiCommand::CloseView { .. })));
    assert!(rig.saw(|c| matches!(c, UiCommand::ShowView { view: v } if *v == view)));
    // The wipe timer of the first parking is gone: the reused view is not closed behind the student.
    rig.advance(Duration::from_secs(60), 10);
    assert!(!rig.saw(|c| matches!(c, UiCommand::CloseView { .. })));
}

#[test]
fn top_sites_survive_a_restart_on_the_same_disk() {
    let state = MemState::default();
    let stores = MemStores::default();
    let mut rig = Rig::with(state.clone(), stores.clone());
    rig.app.start();
    rig.pump();
    typed(&mut rig, "https://news.example.org/today?id=7#top");
    let view = site_view(&rig);
    visit(
        &mut rig,
        view,
        "https://news.example.org/today?id=7#top",
        "Daily News",
    );
    drop(rig);

    let mut again = Rig::with(state.clone(), stores);
    again.app.start();
    again.pump();
    let cards = top_cards(&again);
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].title, "Daily News");
    // The query and the fragment are never kept.
    assert_eq!(cards[0].address, "https://news.example.org/today");
    let saved = state
        .0
        .lock()
        .unwrap()
        .get("top-sites.json")
        .cloned()
        .unwrap();
    let saved = String::from_utf8(saved).unwrap();
    assert!(!saved.contains("id=7"));
}

#[test]
fn a_top_site_card_opens_its_site() {
    let state = MemState::default();
    let mut rig = Rig::with(state.clone(), MemStores::default());
    rig.app.start();
    rig.pump();
    typed(&mut rig, "https://news.example.org/");
    let view = site_view(&rig);
    visit(&mut rig, view, "https://news.example.org/", "Daily News");
    rig.send(Event::Toolbar(ToolbarAction::Home));
    let card = top_cards(&rig).remove(0);
    rig.take();
    rig.send(Event::Toolbar(ToolbarAction::StartCard(card.id)));
    assert!(navigated_to(&rig).contains(&"https://news.example.org/".to_owned()));
}

#[test]
fn exam_pages_are_never_recorded_as_top_sites() {
    let mut rig = started();
    typed(&mut rig, "school.test/quiz");
    let view = site_view(&rig);
    rig.lock.0.lock().unwrap().locked = true;
    visit(&mut rig, view, "https://school.test/quiz", "Quiz");
    rig.lock.0.lock().unwrap().locked = false;
    rig.send(Event::Toolbar(ToolbarAction::Home));
    assert!(top_cards(&rig).is_empty());
}

#[test]
fn a_locked_pc_refuses_to_open_sites() {
    let mut rig = started();
    rig.lock.0.lock().unwrap().locked = true;
    rig.take();
    typed(&mut rig, "example.com");
    assert!(rig.view_of(ViewKind::Site).is_none());
    assert!(navigated_to(&rig).is_empty());
    assert_eq!(
        start_notice(&rig).as_deref(),
        Some("Finish or leave the current exam first.")
    );
    rig.send(Event::OpenLink {
        url: "fairplay://open?url=https%3A%2F%2Fexample.com%2F".into(),
    });
    assert!(rig.view_of(ViewKind::Site).is_none());
}

#[test]
fn a_fairplay_link_opens_the_site() {
    let mut rig = started();
    rig.take();
    rig.send(Event::OpenLink {
        url: "fairplay://open?url=https%3A%2F%2Fexam.example.edu%2Fquizzes%2F42".into(),
    });
    rig.ready_views();
    assert!(navigated_to(&rig).contains(&"https://exam.example.edu/quizzes/42".to_owned()));
    assert!(rig.saw(|c| matches!(c, UiCommand::BringToFront)));
}

#[test]
fn broken_or_dangerous_fairplay_links_open_nothing() {
    for link in [
        "fairplay://open?url=javascript%3Aalert(1)",
        "fairplay://open?url=https%3A%2F%2Fu%3Ap%40exam.example.edu%2F",
        "fairplay://open",
        "fairplay://other?url=https%3A%2F%2Fexample.com%2F",
    ] {
        let mut rig = started();
        rig.take();
        rig.send(Event::OpenLink { url: link.into() });
        assert!(rig.view_of(ViewKind::Site).is_none(), "{link}");
    }
}

#[test]
fn the_site_browser_answers_the_policy_questions() {
    let mut rig = started();
    typed(&mut rig, "example.com");
    let view = site_view(&rig);
    let app = &mut rig.app;
    assert_eq!(
        app.query(view, &nav_query("https://example.com/a")),
        Answer::Nav(NavDecision::Allow)
    );
    for blocked in [
        "ftp://example.com/",
        "file:///C:/x",
        "ms-settings:",
        "intent://x",
    ] {
        assert!(
            matches!(
                app.query(view, &nav_query(blocked)),
                Answer::Nav(NavDecision::Block { .. })
            ),
            "{blocked}"
        );
    }
    assert_eq!(
        app.query(
            view,
            &Query::Download {
                url: "https://example.com/a.zip".into(),
                suggested_name: "a.zip".into(),
                total_bytes: 10
            }
        ),
        Answer::Download(DownloadDecision::Refuse)
    );
    assert_eq!(
        app.query(
            view,
            &Query::Permission {
                origin: "https://example.com".into(),
                kind: "camera".into()
            }
        ),
        Answer::Allow(false)
    );
    assert_eq!(
        app.query(
            view,
            &Query::ExternalScheme {
                url: "mailto:a@b.c".into()
            }
        ),
        Answer::Allow(false)
    );
    assert_eq!(
        app.query(
            view,
            &Query::Certificate {
                host: "example.com".into(),
                chain: vec![[0; 32]]
            }
        ),
        Answer::Allow(false)
    );
}

#[test]
fn a_new_window_loads_in_the_same_view_for_allowed_schemes_only() {
    let mut rig = started();
    typed(&mut rig, "example.com");
    let view = site_view(&rig);
    rig.take();
    let popup = |url: &str| Query::NewWindow {
        url: url.into(),
        user_initiated: true,
        source: "https://example.com/".into(),
    };
    assert_eq!(
        rig.app.query(view, &popup("https://example.com/popup")),
        Answer::NewWindow(NewWindowDecision::Refuse)
    );
    rig.pump();
    assert_eq!(
        navigated_to(&rig),
        vec!["https://example.com/popup".to_owned()]
    );
    rig.take();
    assert_eq!(
        rig.app.query(view, &popup("ms-settings:network")),
        Answer::NewWindow(NewWindowDecision::Refuse)
    );
    rig.pump();
    assert!(navigated_to(&rig).is_empty());
}

#[test]
fn a_site_view_that_outlives_a_lock_answers_no_to_everything() {
    let mut rig = started();
    typed(&mut rig, "example.com");
    let view = site_view(&rig);
    rig.lock.0.lock().unwrap().locked = true;
    assert!(matches!(
        rig.app.query(view, &nav_query("https://example.com/")),
        Answer::Nav(NavDecision::Block { .. })
    ));
    assert_eq!(
        rig.app.query(
            view,
            &Query::Resource {
                method: Some("GET".into()),
                url: "https://example.com/x.js".into(),
                kind: ResourceKind::Subresource,
                source: String::new()
            }
        ),
        Answer::Allow(false)
    );
}

#[test]
fn the_site_status_question_carries_only_the_origin() {
    let mut rig = started();
    rig.net.when("site-status", |_| {
        reply(200, serde_json::json!({ "state": "connected" }))
    });
    rig.take();
    typed(&mut rig, "https://school.test/secret/path?token=abc");
    let seen = rig.net.seen_to("site-status");
    assert_eq!(seen.len(), 1);
    assert_eq!(
        seen[0].json(),
        serde_json::json!({ "origin": "https://school.test" })
    );
    assert!(rig.saw(|c| matches!(c, UiCommand::SetToolbar(t)
        if t.status.as_deref() == Some("Connected to FairPlay"))));
}

#[test]
fn the_loading_bar_runs_and_fades() {
    let mut rig = started();
    typed(&mut rig, "example.com");
    let view = site_view(&rig);
    rig.send(Event::ContentLoading { view });
    visit(&mut rig, view, "https://example.com/", "Example");
    assert!(rig.saw(|c| matches!(c, UiCommand::SetToolbar(t) if t.loading == Some(1.0))));
    rig.take();
    rig.advance(Duration::from_millis(500), 1);
    assert!(rig.saw(|c| matches!(c, UiCommand::SetToolbar(t) if t.loading.is_none())));
}

#[test]
fn the_start_cards_reach_their_flows() {
    let mut rig = started();
    rig.take();
    rig.send(Event::Toolbar(ToolbarAction::StartCard("check".into())));
    let (_, spec) = rig.dialogs.pop_front().expect("the check dialog");
    assert_eq!(spec.kind, DialogKind::DeviceCheck);
    assert!(spec.body.contains("[ok] Windows 11"));
    assert!(spec.body.contains("[ok] 1 screen(s)"));
    assert!(spec.buttons.iter().any(|button| button.id == "again"));
    assert!(spec.buttons.iter().any(|button| button.id == "copy"));
    assert_eq!(rig.net.seen_to("api/health").len(), 1);
    rig.send(Event::Toolbar(ToolbarAction::StartCard("about".into())));
    let (_, spec) = rig.dialogs.pop_front().expect("the about dialog");
    assert!(spec.body.contains("What runs on this PC"));
    // An unknown card does nothing.
    rig.take();
    rig.send(Event::Toolbar(ToolbarAction::StartCard("nonsense".into())));
    assert!(rig.commands.is_empty());
}

#[test]
fn the_toolbar_of_another_flow_is_not_ours() {
    let mut rig = started();
    rig.app.site_wipe();
    rig.take();
    rig.send(Event::Toolbar(ToolbarAction::Address("example.com".into())));
    rig.send(Event::Toolbar(ToolbarAction::Home));
    assert!(rig.commands.is_empty());
}

#[test]
fn a_finished_leave_marker_is_cleared_at_start() {
    let state = MemState::default();
    state.0.lock().unwrap().insert(
        "exam-leave-marker.json".into(),
        br#"{"attemptId":"a1","hosts":["school.test"],"startedAt":1.0}"#.to_vec(),
    );
    let mut rig = Rig::with(state.clone(), MemStores::default());
    rig.app.start();
    rig.pump();
    assert!(
        !state
            .0
            .lock()
            .unwrap()
            .contains_key("exam-leave-marker.json")
    );
    assert!(rig.view_of(ViewKind::Site).is_none());
    assert!(rig.saw(|c| matches!(c, UiCommand::ShowStart { .. })));
}

#[test]
fn a_failed_site_view_returns_to_the_start_page_with_a_notice() {
    let mut rig = started();
    typed(&mut rig, "example.com");
    let view = site_view(&rig);
    rig.take();
    rig.send(Event::ViewFailed {
        view,
        reason: "profile locked".into(),
    });
    assert!(rig.saw(|c| matches!(c, UiCommand::CloseView { wipe: true, .. })));
    assert!(start_notice(&rig).is_some());
}

#[test]
fn back_forward_reload_and_stop_reach_the_view() {
    let mut rig = started();
    typed(&mut rig, "example.com");
    let view = site_view(&rig);
    rig.take();
    for action in [
        ToolbarAction::Back,
        ToolbarAction::Forward,
        ToolbarAction::Reload,
        ToolbarAction::Stop,
    ] {
        rig.send(Event::Toolbar(action));
    }
    assert!(rig.saw(|c| matches!(c, UiCommand::GoBack { view: v } if *v == view)));
    assert!(rig.saw(|c| matches!(c, UiCommand::GoForward { view: v } if *v == view)));
    assert!(rig.saw(|c| matches!(c, UiCommand::Reload { view: v } if *v == view)));
    assert!(rig.saw(|c| matches!(c, UiCommand::StopLoading { view: v } if *v == view)));
}

#[test]
fn plain_http_private_exam_sites_keep_their_transport_for_addresses_and_links() {
    for input in ["http://192.168.1.10/", "http://10.200.31.64/"] {
        let mut rig = started();
        rig.take();
        typed(&mut rig, input);
        assert!(rig.view_of(ViewKind::Site).is_some());
        assert!(navigated_to(&rig).contains(&input.to_owned()));
    }
    let mut rig = started();
    rig.take();
    rig.send(Event::OpenLink {
        url: "fairplay://open?url=http%3A%2F%2F10.200.31.64%2F".into(),
    });
    rig.ready_views();
    assert!(navigated_to(&rig).contains(&"http://10.200.31.64/".to_owned()));
}

#[test]
fn parked_site_refuses_queued_page_effects_until_reopened() {
    let mut rig = started();
    typed(&mut rig, "school.test/quiz");
    let view = site_view(&rig);
    rig.send(Event::Toolbar(ToolbarAction::Home));
    rig.take();
    visit(&mut rig, view, "https://school.test/quiz", "Late quiz");
    rig.send(Event::MainFrameResponse {
        view,
        challenge_header: Some(CHALLENGE_SCHOOL.into()),
        url: "https://school.test/quiz".into(),
        http: false,
    });
    assert!(rig.app.site.begun.is_empty());
    assert!(!rig.saw(|c| matches!(
        c,
        UiCommand::ShowStart { .. } | UiCommand::ShowDialog { .. }
    )));
    assert!(matches!(
        rig.app.query(view, &nav_query("https://school.test/quiz")),
        Answer::Nav(NavDecision::Block { .. })
    ));
    assert_eq!(
        rig.app.query(
            view,
            &Query::NewWindow {
                url: "https://school.test/quiz".into(),
                user_initiated: true,
                source: "https://school.test/".into(),
            }
        ),
        Answer::NewWindow(NewWindowDecision::Refuse)
    );
    assert!(rig.app.take_output().commands.is_empty());
    assert!(rig.app.site.begun.is_empty());
    typed(&mut rig, "school.test/quiz");
    assert!(!rig.saw(|c| matches!(c, UiCommand::OpenView { .. })));
    assert_eq!(
        rig.app.query(view, &nav_query("https://school.test/quiz")),
        Answer::Nav(NavDecision::Allow)
    );
    rig.send(Event::Toolbar(ToolbarAction::Home));
    assert!(top_cards(&rig).is_empty());
}

#[test]
fn queued_browser_failure_discards_a_parked_site_without_leaving_home() {
    for initialization in [false, true] {
        let mut rig = started();
        typed(&mut rig, "school.test/quiz");
        let view = site_view(&rig);
        rig.send(Event::Toolbar(ToolbarAction::Home));
        rig.take();
        rig.send(if initialization {
            Event::ViewFailed {
                view,
                reason: "late initialization failure".into(),
            }
        } else {
            Event::ProcessFailed {
                view,
                kind: ProcessFailure::Crashed,
            }
        });
        assert!(
            rig.saw(
                |c| matches!(c, UiCommand::CloseView { view: old, wipe: true } if *old == view)
            )
        );
        assert!(!rig.saw(|c| matches!(
            c,
            UiCommand::Notice { .. } | UiCommand::ShowView { .. } | UiCommand::ShowStart { .. }
        )));
        rig.take();
        typed(&mut rig, "school.test/quiz");
        assert!(rig.saw(|c| matches!(
            c,
            UiCommand::OpenView {
                kind: ViewKind::Site,
                ..
            }
        )));
        assert_ne!(site_view(&rig), view);
    }
}

#[test]
fn a_challenged_page_is_never_recorded_as_a_visit_whatever_the_verdict() {
    for (page, exam_starts) in [
        ("https://school.test/quiz", true),
        // refused origin: no exam starts, but the page still carried the exam header
        ("https://evil.test/quiz", false),
    ] {
        let mut rig = started();
        typed(&mut rig, "school.test/quiz");
        let view = site_view(&rig);
        rig.send(Event::MainFrameResponse {
            view,
            challenge_header: Some(CHALLENGE_SCHOOL.into()),
            url: page.into(),
            http: true,
        });
        assert_eq!(!rig.app.site.begun.is_empty(), exam_starts);
        visit(&mut rig, view, page, "Quiz");
        rig.send(Event::Toolbar(ToolbarAction::Home));
        assert!(
            top_cards(&rig).is_empty(),
            "{page}: the challenged page is not a visit"
        );
    }
}

#[test]
fn a_page_after_a_challenged_one_is_recorded_again() {
    let mut rig = started();
    typed(&mut rig, "school.test/quiz");
    let view = site_view(&rig);
    rig.send(Event::MainFrameResponse {
        view,
        challenge_header: Some(CHALLENGE_SCHOOL.into()),
        url: "https://evil.test/quiz".into(),
        http: true,
    });
    // the next navigation start (a redirect hop starts one too) clears the flag
    let mut next = nav_query("https://news.example.org/today");
    if let Query::Navigation(info) = &mut next {
        info.view = view;
    }
    rig.app.query(view, &next);
    visit(&mut rig, view, "https://news.example.org/today", "News");
    rig.send(Event::Toolbar(ToolbarAction::Home));
    assert_eq!(top_cards(&rig).len(), 1, "an ordinary page is a visit");
}
