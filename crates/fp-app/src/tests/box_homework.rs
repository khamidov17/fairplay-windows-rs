//! The Box overlay and the homework sign-in panel.

use crate::api::*;
use crate::homework::RememberDevice;
use crate::lockctl::LockOwner;
use crate::testkit::Rig;
use fp_lockdown::lockdown::LockOptions;
use fp_session::bridge::parse;
use fp_session::homework::RememberGateResult;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn rig_with_page() -> Rig {
    let mut rig = Rig::new();
    rig.app.open_view(ViewKind::ServerPage, ProfileKind::Shared);
    rig.pump();
    rig.ready_views();
    rig.take();
    rig
}

fn lock(rig: &mut Rig, owner: LockOwner) {
    rig.app
        .begin_lock(owner, LockOptions::default())
        .expect("the lock starts");
}

/// What the exam page was told, as the messages' JSON text.
fn told(rig: &Rig) -> Vec<String> {
    rig.commands
        .iter()
        .filter_map(|c| match c {
            UiCommand::RunScript { script, .. } => Some(script.clone()),
            _ => None,
        })
        .collect()
}

fn told_contains(rig: &Rig, needle: &str) -> bool {
    told(rig).iter().any(|s| s.contains(needle))
}

fn nav(url: &str) -> Query {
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

fn navigations(rig: &Rig) -> Vec<String> {
    rig.commands
        .iter()
        .filter_map(|c| match c {
            UiCommand::Navigate { url, .. } => Some(url.clone()),
            _ => None,
        })
        .collect()
}

// ---------------------------------------------------------------- the Box

const BOX_START: &str = "https://duke.app.box.com/s/AbCdEf0123456789";

fn open_box_json(app_host: &str) -> String {
    json!({
        "action": "open_box",
        "box": {
            "start_url": BOX_START,
            "app_hosts": [app_host],
            "path_prefix": "/s/AbCdEf0123456789",
            "sign_in_hosts": [{ "host": "sso.services.box.net" }],
            "asset_hosts": ["cdn01.boxcdn.net"],
            "blocked_requests": [
                { "host": "*", "path": "/upload*" },
                { "host": "*", "path": "/api/2.0/folders", "methods": ["POST"] }
            ]
        }
    })
    .to_string()
}

fn forward_box(rig: &mut Rig, json: &str) {
    let message = parse(json).expect("a bridge message");
    rig.app.box_forward(&message);
    rig.pump();
}

fn open_box(rig: &mut Rig) -> ViewId {
    forward_box(rig, &open_box_json("duke.app.box.com"));
    rig.ready_views();
    rig.view_of(ViewKind::Box).expect("the box view")
}

fn locked_rig_with_box() -> (Rig, ViewId) {
    let mut rig = rig_with_page();
    lock(&mut rig, LockOwner::Managed);
    let view = open_box(&mut rig);
    (rig, view)
}

#[test]
fn the_box_does_not_open_without_a_running_exam_lock() {
    let mut rig = rig_with_page();
    forward_box(&mut rig, &open_box_json("duke.app.box.com"));
    assert!(rig.view_of(ViewKind::Box).is_none());
    assert!(told_contains(&rig, "Not available"));
    assert!(told_contains(&rig, "boxResult"));
}

#[test]
fn the_box_does_not_open_in_the_pre_exam_lock() {
    let mut rig = rig_with_page();
    lock(&mut rig, LockOwner::PreLock);
    forward_box(&mut rig, &open_box_json("duke.app.box.com"));
    assert!(rig.view_of(ViewKind::Box).is_none());
    assert!(told_contains(&rig, "Not available"));
}

#[test]
fn the_box_does_not_open_during_a_website_exam() {
    let mut rig = rig_with_page();
    lock(&mut rig, LockOwner::Generic);
    forward_box(&mut rig, &open_box_json("duke.app.box.com"));
    assert!(rig.view_of(ViewKind::Box).is_none());
}

#[test]
fn a_box_outside_the_ceiling_is_refused() {
    let mut rig = rig_with_page();
    lock(&mut rig, LockOwner::Managed);
    forward_box(&mut rig, &open_box_json("evil.example.com"));
    assert!(rig.view_of(ViewKind::Box).is_none());
    assert!(told_contains(&rig, "Not available"));
    // No `box` object at all.
    rig.take();
    forward_box(&mut rig, r#"{"action":"open_box"}"#);
    assert!(rig.view_of(ViewKind::Box).is_none());
    assert!(told_contains(&rig, "Not available"));
}

#[test]
fn the_box_opens_in_a_private_view_and_reports_when_it_loaded() {
    let mut rig = rig_with_page();
    lock(&mut rig, LockOwner::Managed);
    forward_box(&mut rig, &open_box_json("duke.app.box.com"));
    assert!(rig.saw(|c| matches!(
        c,
        UiCommand::OpenView {
            kind: ViewKind::Box,
            profile: ProfileKind::Private,
            ..
        }
    )));
    rig.ready_views();
    let view = rig.view_of(ViewKind::Box).unwrap();
    assert_eq!(navigations(&rig), vec![BOX_START.to_owned()]);
    assert!(!told_contains(&rig, "opened"));
    rig.send(Event::NavigationCompleted {
        view,
        nav_id: 1,
        ok: true,
        url: BOX_START.into(),
        http_status: Some(200),
    });
    assert!(told_contains(&rig, "\"state\":\"opened\""));
    // A second open while one is showing is refused.
    rig.take();
    forward_box(&mut rig, &open_box_json("duke.app.box.com"));
    assert!(told_contains(&rig, "Already open"));
    assert_eq!(
        rig.commands
            .iter()
            .filter(|c| matches!(
                c,
                UiCommand::OpenView {
                    kind: ViewKind::Box,
                    ..
                }
            ))
            .count(),
        0
    );
}

#[test]
fn the_box_page_policy_is_enforced() {
    let (mut rig, view) = locked_rig_with_box();
    rig.send(Event::NavigationCompleted {
        view,
        nav_id: 1,
        ok: true,
        url: BOX_START.into(),
        http_status: Some(200),
    });
    let app = &mut rig.app;
    let allow = Answer::Nav(NavDecision::Allow);
    assert_eq!(app.query(view, &nav(&format!("{BOX_START}/folder"))), allow);
    assert_eq!(
        app.query(view, &nav("https://sso.services.box.net/login")),
        allow
    );
    for blocked in [
        "https://duke.app.box.com/other/path",
        "https://example.com/",
        "http://duke.app.box.com/s/AbCdEf0123456789",
        "ftp://duke.app.box.com/s/AbCdEf0123456789",
    ] {
        assert!(
            matches!(
                app.query(view, &nav(blocked)),
                Answer::Nav(NavDecision::Block { .. })
            ),
            "{blocked}"
        );
    }
    let res = |url: &str, kind| Query::Resource {
        method: Some("GET".into()),
        url: url.into(),
        kind,
        source: String::new(),
    };
    assert_eq!(
        app.query(
            view,
            &res("https://cdn01.boxcdn.net/a.js", ResourceKind::Subresource)
        ),
        Answer::Allow(true)
    );
    assert_eq!(
        app.query(
            view,
            &res(
                "https://tracker.example.com/a.js",
                ResourceKind::Subresource
            )
        ),
        Answer::Allow(false)
    );
    assert_eq!(
        app.query(
            view,
            &res(
                "https://duke.app.box.com/upload/x",
                ResourceKind::Subresource
            )
        ),
        Answer::Allow(false)
    );
    assert_eq!(
        app.query(
            view,
            &res("http://cdn01.boxcdn.net/a.js", ResourceKind::Subresource)
        ),
        Answer::Allow(false)
    );
    assert_eq!(
        app.query(
            view,
            &Query::FrameNavigation {
                url: "https://example.com/".into(),
                source: String::new()
            }
        ),
        Answer::Allow(false)
    );
    assert_eq!(
        app.query(
            view,
            &Query::FrameNavigation {
                url: "about:blank".into(),
                source: String::new()
            }
        ),
        Answer::Allow(true)
    );
    assert_eq!(
        app.query(
            view,
            &Query::Download {
                url: BOX_START.into(),
                suggested_name: "a.pdf".into(),
                total_bytes: 1
            }
        ),
        Answer::Download(DownloadDecision::Refuse)
    );
    assert_eq!(
        app.query(
            view,
            &Query::Permission {
                origin: "https://duke.app.box.com".into(),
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
}

#[test]
fn a_box_popup_loads_in_the_same_view_for_a_sign_in_page_only() {
    let (mut rig, view) = locked_rig_with_box();
    rig.take();
    let popup = |url: &str| Query::NewWindow {
        url: url.into(),
        user_initiated: true,
        source: BOX_START.into(),
    };
    assert_eq!(
        rig.app
            .query(view, &popup("https://sso.services.box.net/auth")),
        Answer::NewWindow(NewWindowDecision::Refuse)
    );
    rig.pump();
    assert_eq!(
        navigations(&rig),
        vec!["https://sso.services.box.net/auth".to_owned()]
    );
    rig.take();
    for refused in [
        "https://example.com/",
        "https://duke.app.box.com/s/AbCdEf0123456789/x",
    ] {
        assert_eq!(
            rig.app.query(view, &popup(refused)),
            Answer::NewWindow(NewWindowDecision::Refuse)
        );
        rig.pump();
    }
    assert!(navigations(&rig).is_empty());
}

#[test]
fn a_box_that_leaves_its_folder_is_sent_back_then_closed() {
    let (mut rig, view) = locked_rig_with_box();
    rig.send(Event::NavigationCompleted {
        view,
        nav_id: 1,
        ok: true,
        url: BOX_START.into(),
        http_status: Some(200),
    });
    rig.take();
    rig.send(Event::SourceChanged {
        view,
        url: "https://duke.app.box.com/s/OtherShare0000000".into(),
    });
    assert_eq!(navigations(&rig), vec![BOX_START.to_owned()]);
    assert!(rig.saw(
        |c| matches!(c, UiCommand::Notice { text, .. } if text == "Not part of this exam page")
    ));
    rig.take();
    rig.advance(Duration::from_secs(1), 1);
    rig.send(Event::SourceChanged {
        view,
        url: "https://duke.app.box.com/s/Another00000000000".into(),
    });
    assert!(rig.saw(|c| matches!(c, UiCommand::CloseView { view: v, wipe: true } if *v == view)));
    assert!(told_contains(&rig, "\"state\":\"closed\""));
}

#[test]
fn a_box_that_never_loads_closes_with_an_error() {
    let (mut rig, view) = locked_rig_with_box();
    rig.take();
    rig.advance(Duration::from_secs(31), 1);
    assert!(rig.saw(|c| matches!(c, UiCommand::CloseView { view: v, wipe: true } if *v == view)));
    assert!(told_contains(&rig, "Box could not be loaded"));
}

#[test]
fn a_box_whose_first_page_is_refused_fails_to_load() {
    let (mut rig, view) = locked_rig_with_box();
    rig.take();
    assert!(matches!(
        rig.app.query(view, &nav("https://example.com/")),
        Answer::Nav(NavDecision::Block { .. })
    ));
    rig.pump();
    assert!(rig.saw(|c| matches!(c, UiCommand::CloseView { wipe: true, .. })));
    assert!(told_contains(&rig, "Box could not be loaded"));
}

#[test]
fn closing_the_box_and_the_lock_ending_close_it() {
    let (mut rig, view) = locked_rig_with_box();
    rig.take();
    forward_box(&mut rig, r#"{"action":"close_box"}"#);
    assert!(rig.saw(|c| matches!(c, UiCommand::CloseView { view: v, wipe: true } if *v == view)));
    assert!(told_contains(&rig, "\"state\":\"closed\""));
    // Closing when nothing is open still answers.
    rig.take();
    forward_box(&mut rig, r#"{"action":"close_box"}"#);
    assert!(told_contains(&rig, "\"state\":\"closed\""));

    // The lock ended behind the box's back: the next tick closes it.
    let (mut rig, view) = locked_rig_with_box();
    rig.take();
    rig.app.release_lock("test");
    rig.advance(Duration::from_millis(250), 1);
    assert!(rig.saw(|c| matches!(c, UiCommand::CloseView { view: v, wipe: true } if *v == view)));
}

#[test]
fn the_box_command_close_and_the_strip_button_close_it() {
    let (mut rig, view) = locked_rig_with_box();
    rig.take();
    rig.app.box_close();
    rig.pump();
    assert!(rig.saw(|c| matches!(c, UiCommand::CloseView { view: v, .. } if *v == view)));

    let (mut rig, view) = locked_rig_with_box();
    rig.take();
    rig.send(Event::Toolbar(ToolbarAction::Button("close_box".into())));
    assert!(rig.saw(|c| matches!(c, UiCommand::CloseView { view: v, .. } if *v == view)));
}

#[test]
fn a_view_that_is_not_the_box_gets_no_box_answers() {
    let (mut rig, _) = locked_rig_with_box();
    assert_eq!(
        rig.app.query(4242, &nav(BOX_START)),
        Answer::Nav(NavDecision::Block {
            notice: String::new()
        })
    );
}

// ---------------------------------------------------------------- homework

const HW_STATE: &str = "state-token-1234567890";
const HW_TICKET: &str = "ticket-0123456789abcdef";

fn open_hw_json() -> String {
    json!({
        "action": "openHomeworkLogin",
        "state": HW_STATE,
        "start_url": "https://login.example.edu/start",
        "allowed_hosts": ["login.example.edu", "*.sso.example.edu"],
        "finish_url": "https://hw.example.edu/done",
        "resume_paths": ["/start"]
    })
    .to_string()
}

fn forward_hw(rig: &mut Rig, json: &str) {
    let message = parse(json).expect("a bridge message");
    rig.app.homework_forward(&message);
    rig.pump();
}

fn open_hw(rig: &mut Rig) -> ViewId {
    forward_hw(rig, &open_hw_json());
    rig.ready_views();
    rig.view_of(ViewKind::Homework).expect("the homework view")
}

#[test]
fn the_homework_panel_opens_in_a_private_view() {
    let mut rig = rig_with_page();
    forward_hw(&mut rig, &open_hw_json());
    assert!(rig.saw(|c| matches!(
        c,
        UiCommand::OpenView {
            kind: ViewKind::Homework,
            profile: ProfileKind::Private,
            ..
        }
    )));
    rig.ready_views();
    assert_eq!(
        navigations(&rig),
        vec!["https://login.example.edu/start".to_owned()]
    );
    assert!(told(&rig).is_empty());
}

#[test]
fn the_homework_panel_refuses_during_a_lock() {
    for owner in [LockOwner::PreLock, LockOwner::Managed, LockOwner::Connect] {
        let mut rig = rig_with_page();
        lock(&mut rig, owner);
        forward_hw(&mut rig, &open_hw_json());
        assert!(rig.view_of(ViewKind::Homework).is_none(), "{owner:?}");
        assert!(
            told_contains(&rig, "Not available during an exam"),
            "{owner:?}"
        );
        assert!(told_contains(&rig, HW_STATE), "{owner:?}");
    }
}

#[test]
fn bad_homework_parameters_and_a_second_panel_are_refused() {
    let mut rig = rig_with_page();
    for bad in [
        json!({ "action": "openHomeworkLogin", "state": "short", "start_url": "https://login.example.edu/start",
                "allowed_hosts": ["login.example.edu"], "finish_url": "https://hw.example.edu/done" }),
        json!({ "action": "openHomeworkLogin", "state": HW_STATE, "start_url": "https://elsewhere.example.com/",
                "allowed_hosts": ["login.example.edu"], "finish_url": "https://hw.example.edu/done" }),
        json!({ "action": "openHomeworkLogin", "state": HW_STATE, "start_url": "http://login.example.edu/start",
                "allowed_hosts": ["login.example.edu"], "finish_url": "https://hw.example.edu/done" }),
        json!({ "action": "openHomeworkLogin", "state": HW_STATE, "start_url": "https://login.example.edu/start",
                "allowed_hosts": ["login.example.edu"], "finish_url": "http://hw.example.edu/done" }),
        json!({ "action": "openHomeworkLogin", "state": HW_STATE }),
    ] {
        rig.take();
        forward_hw(&mut rig, &bad.to_string());
        assert!(rig.view_of(ViewKind::Homework).is_none(), "{bad}");
        assert!(told_contains(&rig, "could not be opened"), "{bad}");
    }
    open_hw(&mut rig);
    rig.take();
    forward_hw(&mut rig, &open_hw_json());
    assert!(told_contains(&rig, "could not be opened"));
    assert!(rig.view_of(ViewKind::Homework).is_none(), "no second view");
}

#[test]
fn the_homework_panel_shows_only_sign_in_pages() {
    let mut rig = rig_with_page();
    let view = open_hw(&mut rig);
    let app = &mut rig.app;
    let allow = Answer::Nav(NavDecision::Allow);
    assert_eq!(
        app.query(view, &nav("https://login.example.edu/start")),
        allow
    );
    assert_eq!(
        app.query(view, &nav("https://idp.sso.example.edu/saml")),
        allow
    );
    for blocked in [
        "https://example.com/",
        "http://login.example.edu/start",
        "https://login.example.edu:8443/",
        "file:///C:/x",
    ] {
        assert!(
            matches!(
                app.query(view, &nav(blocked)),
                Answer::Nav(NavDecision::Block { .. })
            ),
            "{blocked}"
        );
    }
    assert_eq!(
        app.query(
            view,
            &Query::FrameNavigation {
                url: "https://example.com/".into(),
                source: String::new()
            }
        ),
        Answer::Allow(false)
    );
    assert_eq!(
        app.query(
            view,
            &Query::FrameNavigation {
                url: "about:blank".into(),
                source: String::new()
            }
        ),
        Answer::Allow(true)
    );
    assert_eq!(
        app.query(
            view,
            &Query::Download {
                url: "https://login.example.edu/a".into(),
                suggested_name: "a".into(),
                total_bytes: 1
            }
        ),
        Answer::Download(DownloadDecision::Refuse)
    );
    assert_eq!(
        app.query(
            view,
            &Query::Permission {
                origin: "https://login.example.edu".into(),
                kind: "camera".into()
            }
        ),
        Answer::Allow(false)
    );
    rig.pump();
    assert!(rig.saw(
        |c| matches!(c, UiCommand::Notice { text, .. } if text == "This page isn't part of sign-in")
    ));
}

#[test]
fn the_finish_address_with_the_right_state_hands_the_ticket_to_the_page() {
    let mut rig = rig_with_page();
    let view = open_hw(&mut rig);
    rig.take();
    let done = format!("https://hw.example.edu/done#ticket={HW_TICKET}&state={HW_STATE}");
    assert!(matches!(
        rig.app.query(view, &nav(&done)),
        Answer::Nav(NavDecision::Block { .. })
    ));
    rig.pump();
    assert!(rig.saw(|c| matches!(c, UiCommand::CloseView { view: v, wipe: true } if *v == view)));
    assert!(told_contains(&rig, "homeworkLoginResult"));
    assert!(told_contains(&rig, HW_TICKET));
    assert!(told_contains(&rig, HW_STATE));
    // The panel is gone: nothing more is answered for it.
    assert!(matches!(
        rig.app.query(view, &nav(&done)),
        Answer::Nav(NavDecision::Block { .. })
    ));
}

#[test]
fn a_finish_address_with_the_wrong_state_is_ignored() {
    let mut rig = rig_with_page();
    let view = open_hw(&mut rig);
    rig.take();
    let done =
        format!("https://hw.example.edu/done#ticket={HW_TICKET}&state=other-state-0123456789");
    assert!(matches!(
        rig.app.query(view, &nav(&done)),
        Answer::Nav(NavDecision::Block { .. })
    ));
    rig.pump();
    assert!(!rig.saw(|c| matches!(c, UiCommand::CloseView { .. })));
    assert!(told(&rig).is_empty());
}

#[test]
fn closing_the_homework_panel_answers_cancelled() {
    let mut rig = rig_with_page();
    let view = open_hw(&mut rig);
    rig.take();
    rig.send(Event::Toolbar(ToolbarAction::Button(
        "close_homework".into(),
    )));
    assert!(rig.saw(|c| matches!(c, UiCommand::CloseView { view: v, wipe: true } if *v == view)));
    assert!(told_contains(&rig, "\"cancelled\":true"));
    assert!(told_contains(&rig, HW_STATE));
}

#[test]
fn a_failed_homework_page_answers_an_error() {
    let mut rig = rig_with_page();
    let view = open_hw(&mut rig);
    rig.take();
    rig.send(Event::ProcessFailed {
        view,
        kind: ProcessFailure::Crashed,
    });
    assert!(told_contains(&rig, "The sign-in page stopped working"));
    assert!(rig.saw(|c| matches!(c, UiCommand::CloseView { wipe: true, .. })));

    let mut rig = rig_with_page();
    let view = open_hw(&mut rig);
    rig.take();
    rig.send(Event::ViewFailed {
        view,
        reason: "no webview".into(),
    });
    assert!(told_contains(&rig, "could not be opened"));
}

#[test]
fn the_homework_start_page_is_loaded_again_at_most_three_times() {
    let mut rig = rig_with_page();
    let view = open_hw(&mut rig);
    let done = |rig: &mut Rig| {
        rig.take();
        rig.send(Event::NavigationCompleted {
            view,
            nav_id: 2,
            ok: true,
            url: "https://login.example.edu/start".into(),
            http_status: Some(200),
        });
        navigations(rig)
    };
    for _ in 0..3 {
        assert_eq!(
            done(&mut rig),
            vec!["https://login.example.edu/start".to_owned()]
        );
    }
    assert!(done(&mut rig).is_empty());
    // A failed load or another page never resumes.
    rig.take();
    rig.send(Event::NavigationCompleted {
        view,
        nav_id: 3,
        ok: false,
        url: "https://login.example.edu/start".into(),
        http_status: None,
    });
    assert!(navigations(&rig).is_empty());
}

#[test]
fn clearing_aborting_and_a_lock_close_the_panel_without_a_result() {
    let mut rig = rig_with_page();
    let view = open_hw(&mut rig);
    rig.take();
    forward_hw(&mut rig, r#"{"action":"clearHomeworkLogin"}"#);
    assert!(rig.saw(|c| matches!(c, UiCommand::CloseView { view: v, wipe: true } if *v == view)));
    assert!(told(&rig).is_empty());

    let mut rig = rig_with_page();
    let view = open_hw(&mut rig);
    rig.take();
    rig.app.homework_abort();
    rig.pump();
    assert!(rig.saw(|c| matches!(c, UiCommand::CloseView { view: v, wipe: true } if *v == view)));
    assert!(told(&rig).is_empty());

    let mut rig = rig_with_page();
    let view = open_hw(&mut rig);
    rig.take();
    lock(&mut rig, LockOwner::Managed);
    rig.advance(Duration::from_millis(250), 1);
    assert!(rig.saw(|c| matches!(c, UiCommand::CloseView { view: v, wipe: true } if *v == view)));
    assert!(told(&rig).is_empty());
}

// ---- remember me

#[derive(Default)]
struct DeviceLog {
    token: Option<String>,
    name: Option<String>,
    prompts: Vec<String>,
}

struct FakeDevice {
    log: Mutex<DeviceLog>,
    outcome: Mutex<RememberGateResult>,
    can_gate: bool,
}

impl FakeDevice {
    fn new(can_gate: bool) -> Arc<Self> {
        Arc::new(Self {
            log: Mutex::new(DeviceLog::default()),
            outcome: Mutex::new(RememberGateResult::Passed),
            can_gate,
        })
    }
}

impl RememberDevice for FakeDevice {
    fn cancel(&self) {}
    fn can_gate(&self) -> bool {
        self.can_gate
    }
    fn is_working(&self) -> bool {
        true
    }
    fn save(&self, token: &str, name: &str) -> Result<(), fp_session::homework::StoreError> {
        let mut log = self.log.lock().unwrap();
        log.token = Some(token.into());
        log.name = Some(name.into());
        Ok(())
    }
    fn load(&self) -> Result<Option<String>, fp_session::homework::StoreError> {
        Ok(self.log.lock().unwrap().token.clone())
    }
    fn forget(&self) {
        let mut log = self.log.lock().unwrap();
        log.token = None;
        log.name = None;
    }
    fn name(&self) -> Option<String> {
        let log = self.log.lock().unwrap();
        log.token.as_ref().and(log.name.clone())
    }
    fn prompt(&self, reason: &str) -> RememberGateResult {
        self.log.lock().unwrap().prompts.push(reason.into());
        *self.outcome.lock().unwrap()
    }
}

fn save_json(token: &str) -> String {
    json!({ "action": "rememberSave", "token": token, "name": "Student One" }).to_string()
}

const UNLOCK: &str = r#"{"action":"rememberUnlock"}"#;
const REMEMBERED: &str = "remembered-token-0123456789";

#[test]
fn remember_me_is_unavailable_until_the_host_provides_a_protected_store() {
    let mut rig = rig_with_page();
    forward_hw(&mut rig, &save_json(REMEMBERED));
    assert!(told_contains(&rig, "\"saved\":false"));
    rig.take();
    forward_hw(&mut rig, UNLOCK);
    assert!(told_contains(&rig, "not available on this device"));
    assert_eq!(
        rig.app.homework_remember_state(),
        json!({ "available": false, "name": Value::Null })
    );
}

#[test]
fn remember_me_without_windows_hello_is_unavailable() {
    let mut rig = rig_with_page();
    rig.app.set_remember_device(FakeDevice::new(false));
    forward_hw(&mut rig, &save_json(REMEMBERED));
    assert!(told_contains(&rig, "\"saved\":false"));
    assert_eq!(rig.app.homework_remember_state()["available"], json!(false));
}

#[test]
fn remember_me_saves_and_gives_the_token_back_only_after_the_prompt() {
    let mut rig = rig_with_page();
    let device = FakeDevice::new(true);
    rig.app.set_remember_device(device.clone());
    forward_hw(&mut rig, &save_json(REMEMBERED));
    assert!(told_contains(&rig, "\"saved\":true"));
    assert!(
        !told_contains(&rig, REMEMBERED),
        "the token is never sent back on save"
    );
    let state = rig.app.homework_remember_state();
    assert_eq!(state, json!({ "available": true, "name": "Student One" }));
    assert!(!state.to_string().contains(REMEMBERED));

    rig.take();
    forward_hw(&mut rig, UNLOCK);
    assert_eq!(
        device.log.lock().unwrap().prompts,
        vec!["Sign in to your homework".to_owned()]
    );
    assert!(told_contains(&rig, REMEMBERED));
    assert!(told_contains(&rig, "rememberResult"));
}

#[test]
fn a_cancelled_prompt_gives_no_token() {
    let mut rig = rig_with_page();
    let device = FakeDevice::new(true);
    rig.app.set_remember_device(device.clone());
    forward_hw(&mut rig, &save_json(REMEMBERED));
    *device.outcome.lock().unwrap() = RememberGateResult::Cancelled;
    rig.take();
    forward_hw(&mut rig, UNLOCK);
    assert!(told_contains(&rig, "\"cancelled\":true"));
    assert!(!told_contains(&rig, REMEMBERED));
}

#[test]
fn remember_me_gives_no_token_during_an_exam() {
    let mut rig = rig_with_page();
    let device = FakeDevice::new(true);
    rig.app.set_remember_device(device.clone());
    forward_hw(&mut rig, &save_json(REMEMBERED));
    rig.take();
    lock(&mut rig, LockOwner::Managed);
    forward_hw(&mut rig, UNLOCK);
    assert!(told_contains(&rig, "Not available during an exam"));
    assert!(!told_contains(&rig, REMEMBERED));
    assert!(
        device.log.lock().unwrap().prompts.is_empty(),
        "no prompt during an exam"
    );
}

#[test]
fn a_lock_that_begins_during_the_prompt_gets_no_token() {
    let mut rig = rig_with_page();
    let device = FakeDevice::new(true);
    rig.app.set_remember_device(device.clone());
    forward_hw(&mut rig, &save_json(REMEMBERED));
    rig.take();
    let message = parse(UNLOCK).unwrap();
    rig.app.homework_forward(&message);
    // The prompt is a background job: the lock begins before its answer comes back.
    lock(&mut rig, LockOwner::Managed);
    rig.pump();
    assert!(told_contains(&rig, "Not available during an exam"));
    assert!(!told_contains(&rig, REMEMBERED));
}

#[test]
fn forgetting_and_a_save_without_a_token_drop_the_old_one() {
    let mut rig = rig_with_page();
    let device = FakeDevice::new(true);
    rig.app.set_remember_device(device.clone());
    forward_hw(&mut rig, &save_json(REMEMBERED));
    forward_hw(&mut rig, r#"{"action":"rememberForget"}"#);
    assert_eq!(device.log.lock().unwrap().token, None);

    forward_hw(&mut rig, &save_json(REMEMBERED));
    assert!(device.log.lock().unwrap().token.is_some());
    // A refresh that lost its token must not leave the stale one behind.
    forward_hw(
        &mut rig,
        r#"{"action":"rememberSave","name":"Student One"}"#,
    );
    assert_eq!(device.log.lock().unwrap().token, None);
}

#[test]
fn unlocking_with_nothing_remembered_says_so() {
    let mut rig = rig_with_page();
    rig.app.set_remember_device(FakeDevice::new(true));
    forward_hw(&mut rig, UNLOCK);
    assert!(told_contains(&rig, "Nothing is remembered"));
}

#[test]
fn box_resource_rules_receive_the_actual_http_method() {
    let (mut rig, view) = locked_rig_with_box();
    for (method, allowed) in [("GET", true), ("POST", false), ("post", false)] {
        assert_eq!(
            rig.app.query(
                view,
                &Query::Resource {
                    method: Some(method.into()),
                    url: "https://duke.app.box.com/api/2.0/folders".into(),
                    kind: ResourceKind::Subresource,
                    source: BOX_START.into(),
                }
            ),
            Answer::Allow(allowed)
        );
    }
}

#[test]
fn remembered_availability_and_name_reach_the_authenticated_page_state_without_a_token() {
    let mut rig = Rig::new();
    let device = FakeDevice::new(true);
    rig.app.set_remember_device(device.clone());
    let view = rig.app.server_view();
    rig.pump();
    rig.send(Event::ViewReady { view });
    rig.send(Event::SourceChanged {
        view,
        url: format!("{}/student", crate::testkit::SERVER),
    });
    rig.send(Event::PageMessage {
        view,
        source: format!("{}/student", crate::testkit::SERVER),
        json: r#"{"action":"hello"}"#.into(),
    });
    assert!(told_contains(&rig, "homeworkRemember"));
    assert!(told_contains(&rig, "\"available\":true"));
    rig.take();
    forward_hw(&mut rig, &save_json(REMEMBERED));
    assert!(told_contains(&rig, "Student One"));
    assert!(!told_contains(&rig, REMEMBERED));
    rig.take();
    rig.send(Event::RememberAvailabilityChanged);
    assert!(told_contains(&rig, "homeworkRemember"));
    assert!(!told_contains(&rig, REMEMBERED));
    forward_hw(&mut rig, r#"{"action":"rememberForget"}"#);
    assert!(told_contains(&rig, "\"name\":null"));
}
