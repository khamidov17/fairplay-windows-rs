use crate::api::*;
use crate::ports::LockHost;
use crate::testkit::{Rig, SERVER};
use serde_json::{Value, json};
use std::time::Duration;

const START: &str = "https://canvas.test/courses/1/quizzes/2";
const TAKE: &str = "https://canvas.test/courses/1/quizzes/2/take";
const DONE: &str = "https://canvas.test/courses/1/quizzes/2/submitted";

fn begin(pattern: &str) -> (Rig, ViewId) {
    let mut rig = Rig::new();
    let server = rig.app.server_view();
    rig.pump();
    rig.send(Event::ViewReady { view: server });
    rig.send(Event::SourceChanged {
        view: server,
        url: format!("{SERVER}/student"),
    });
    for body in [json!({"action":"hello"}), message(pattern)] {
        rig.send(Event::PageMessage {
            view: server,
            source: format!("{SERVER}/student"),
            json: body.to_string(),
        });
    }
    rig.ready_views();
    let view = rig.view_of(ViewKind::Canvas).expect("canvas opened");
    assert!(rig.lock.is_locked());
    (rig, view)
}

fn message(pattern: &str) -> Value {
    json!({"action":"openExternal", "attempt_id":"canvas-attempt-01", "session":"canvas-session-01", "token":"canvas-token-01", "kind":"canvas", "url":START, "finish_url_regex":pattern, "allowed_domains":["canvas.test", "login.test"], "canvas_scope":{"course_id":"1", "item_kind":"quizzes", "item_id":"2", "open_book":false, "sign_in_hosts":["login.test"]}})
}

fn query(rig: &mut Rig, view: ViewId, url: &str) -> Answer {
    rig.app.query(
        view,
        &Query::Navigation(NavInfo {
            kind: fp_core::connect::scope::NavigationKind::Link,
            view,
            nav_id: 1,
            url: url.into(),
            source: START.into(),
            method: "GET".into(),
            user_initiated: true,
            redirected: false,
            open_tabs: 1,
        }),
    )
}

fn commit(rig: &mut Rig, view: ViewId, url: &str) {
    rig.send(Event::SourceChanged {
        view,
        url: url.into(),
    });
    rig.send(Event::NavigationCompleted {
        view,
        nav_id: 1,
        url: url.into(),
        ok: true,
        http_status: Some(200),
    });
}

#[test]
fn canvas_enters_quiz_once_and_restricts_course_item_and_downloads() {
    let (mut rig, view) = begin("/submitted$");
    assert_eq!(
        query(&mut rig, view, START),
        Answer::Nav(NavDecision::Allow)
    );
    commit(&mut rig, view, TAKE);
    assert!(rig.app.canvas.exam.as_ref().unwrap().locked_in());
    for url in [
        "https://canvas.test/courses/9/quizzes/2/take",
        "https://canvas.test/courses/1/pages/notes",
        "https://canvas.test/inbox",
        "https://canvas.test/courses/1/quizzes/2?download=1",
        "https://canvas.test/courses/1/%2e%2e/quizzes/2",
        "https://evil.test/",
        "https://exam.test/student",
    ] {
        assert!(
            matches!(
                query(&mut rig, view, url),
                Answer::Nav(NavDecision::Block { .. })
            ),
            "{url}"
        );
    }
    rig.send(Event::CloseRequested);
    assert!(rig.dialogs.is_empty());
    assert!(rig.lock.is_locked());
    assert!(
        rig.state
            .0
            .lock()
            .unwrap()
            .iter()
            .any(|(key, bytes)| key.starts_with("canvas-quiz-") && bytes == b"armed")
    );
}

#[test]
fn canvas_finish_requires_armed_state_and_two_seconds_on_a_matching_page() {
    let (mut rig, view) = begin("/submitted$");
    commit(&mut rig, view, DONE);
    rig.advance(Duration::from_secs(3), 1);
    assert!(rig.app.external_active());
    commit(&mut rig, view, TAKE);
    commit(&mut rig, view, DONE);
    rig.advance(Duration::from_secs(1), 1);
    assert!(rig.app.external_active());
    commit(&mut rig, view, TAKE);
    rig.advance(Duration::from_secs(1), 1);
    assert!(rig.app.external_active());
    commit(&mut rig, view, DONE);
    rig.advance(Duration::from_secs(2), 1);
    assert!(!rig.app.external_active());
    assert!(rig.saw(
        |command| matches!(command, UiCommand::CloseView { view:v, wipe:true } if *v == view)
    ));
    assert!(rig.lock.is_locked());
    assert!(
        rig.state
            .0
            .lock()
            .unwrap()
            .keys()
            .any(|key| key.starts_with("canvas-quiz-"))
    );
}

#[test]
fn unsafe_finish_pattern_keeps_manual_finish_available() {
    let (mut rig, view) = begin("(a+)+$");
    commit(&mut rig, view, TAKE);
    assert!(!rig.app.canvas.exam.as_ref().unwrap().locked_in());
    rig.send(Event::CloseRequested);
    assert!(
        rig.dialogs
            .front()
            .is_some_and(|(_, spec)| spec.buttons.iter().any(|button| button.id == "finish"))
    );
    rig.answer("cancel");
    assert!(rig.app.external_active());
}

#[test]
fn canvas_frames_and_popups_cannot_reach_server_or_foreign_hosts() {
    let (mut rig, view) = begin("/submitted$");
    for url in [
        "https://evil.test/",
        "https://exam.test/student",
        "http://canvas.test/courses/1/quizzes/2",
    ] {
        assert_eq!(
            rig.app.query(
                view,
                &Query::FrameNavigation {
                    url: url.into(),
                    source: START.into()
                }
            ),
            Answer::Allow(false)
        );
        let before = rig.commands.len();
        assert_eq!(
            rig.app.query(
                view,
                &Query::NewWindow {
                    url: url.into(),
                    source: START.into(),
                    user_initiated: true
                }
            ),
            Answer::NewWindow(NewWindowDecision::Refuse)
        );
        rig.pump();
        assert_eq!(rig.commands.len(), before);
    }
    assert_eq!(
        rig.app.query(
            view,
            &Query::FrameNavigation {
                url: "about:srcdoc".into(),
                source: START.into()
            }
        ),
        Answer::Allow(true)
    );
}

#[test]
fn signed_managed_release_closes_canvas_and_cancels_its_finish_timer() {
    let (mut rig, view) = begin("/submitted$");
    commit(&mut rig, view, TAKE);
    commit(&mut rig, view, DONE);
    rig.app.server_unlock_exam("test signed release", false);
    rig.pump();
    assert!(!rig.app.external_active());
    assert!(!rig.lock.is_locked());
    let after = rig.commands.len();
    rig.advance(Duration::from_secs(3), 1);
    assert!(!rig.commands[after..].iter().any(|command| matches!(command, UiCommand::Navigate { url, .. } if url.contains("external-done"))));
}

#[test]
fn finish_detection_started_while_armed_survives_canvas_landing_disarming_on_commit() {
    let (mut rig, view) = begin("^/courses/1/quizzes/2$");
    commit(&mut rig, view, TAKE);
    assert_eq!(
        query(&mut rig, view, START),
        Answer::Nav(NavDecision::Allow)
    );
    commit(&mut rig, view, START);
    assert!(!rig.app.canvas.exam.as_ref().unwrap().armed());
    rig.advance(Duration::from_secs(2), 1);
    assert!(!rig.app.external_active());
    assert!(rig.lock.is_locked());
}

fn popup(rig: &mut Rig, parent: ViewId, url: &str) -> ViewId {
    match rig.app.query(
        parent,
        &Query::NewWindow {
            url: url.into(),
            source: START.into(),
            user_initiated: true,
        },
    ) {
        Answer::NewWindow(NewWindowDecision::OpenChild { view }) => {
            rig.pump();
            view
        }
        other => panic!("expected child, got {other:?}"),
    }
}

#[test]
fn signin_popup_is_owned_by_the_exam_and_never_loads_a_script_selected_start_url() {
    let (mut rig, parent) = begin("/submitted$");
    rig.take();
    let child = popup(&mut rig, parent, "https://login.test/start");
    assert_ne!(child, parent);
    assert!(rig.saw(|command| matches!(command, UiCommand::OpenView { view, kind:ViewKind::Canvas, profile:ProfileKind::Private } if *view == child)));
    assert!(
        !rig.saw(|command| matches!(command, UiCommand::Navigate { view, .. } if *view == child))
    );
    rig.send(Event::ViewReady { view: child });
    assert!(rig.saw(|command| matches!(command, UiCommand::ShowView { view } if *view == child)));
    assert_eq!(
        query(&mut rig, child, "about:blank"),
        Answer::Nav(NavDecision::Allow)
    );
    assert_eq!(
        query(&mut rig, child, "https://login.test/start"),
        Answer::Nav(NavDecision::Allow)
    );
    assert!(matches!(
        query(&mut rig, child, "https://evil.test/"),
        Answer::Nav(NavDecision::Block { .. })
    ));
    assert!(matches!(
        query(&mut rig, child, "https://exam.test/student"),
        Answer::Nav(NavDecision::Block { .. })
    ));
    rig.send(Event::PageMessage {
        view: child,
        source: SERVER.into(),
        json: json!({"action":"unlock"}).to_string(),
    });
    assert!(rig.lock.is_locked());
}

#[test]
fn replacing_or_closing_a_popup_revokes_its_callbacks_without_wiping_the_parent_profile() {
    let (mut rig, parent) = begin("/submitted$");
    let first = popup(&mut rig, parent, "about:blank");
    let second = popup(&mut rig, parent, "https://login.test/start");
    assert!(rig.saw(
        |command| matches!(command, UiCommand::CloseView { view, wipe:false } if *view == first)
    ));
    rig.take();
    rig.send(Event::ViewReady { view: first });
    rig.send(Event::SourceChanged {
        view: first,
        url: TAKE.into(),
    });
    assert!(!rig.saw(|command| matches!(command, UiCommand::ShowView { view } if *view == first)));
    assert!(!rig.app.canvas.exam.as_ref().unwrap().armed());
    rig.send(Event::ViewCloseRequested { view: second });
    assert_eq!(rig.app.canvas.popup, None);
    assert!(rig.saw(
        |command| matches!(command, UiCommand::CloseView { view, wipe:false } if *view == second)
    ));
    assert!(rig.saw(|command| matches!(command, UiCommand::ShowView { view } if *view == parent)));
    assert!(rig.lock.is_locked());
    assert_eq!(rig.lock.count("unlock"), 0);
}

#[test]
fn an_exam_release_closes_its_pending_popup_and_ignores_late_readiness() {
    let (mut rig, parent) = begin("/submitted$");
    let child = popup(&mut rig, parent, "about:blank");
    rig.app.server_unlock_exam("test signed release", false);
    rig.pump();
    assert!(rig.saw(
        |command| matches!(command, UiCommand::CloseView { view, wipe:false } if *view == child)
    ));
    assert!(rig.saw(
        |command| matches!(command, UiCommand::CloseView { view, wipe:true } if *view == parent)
    ));
    rig.take();
    rig.send(Event::ViewReady { view: child });
    rig.send(Event::SourceChanged {
        view: child,
        url: TAKE.into(),
    });
    rig.advance(Duration::from_secs(3), 1);
    assert!(rig.app.canvas.exam.is_none());
    assert!(!rig.saw(|command| matches!(command, UiCommand::ShowView { view } if *view == child)));
    assert!(!rig.lock.is_locked());
}

#[test]
fn closing_a_popup_cancels_finish_detection_from_that_popup() {
    let (mut rig, parent) = begin("/submitted$");
    commit(&mut rig, parent, TAKE);
    let child = popup(&mut rig, parent, "about:blank");
    rig.send(Event::ViewReady { view: child });
    commit(&mut rig, child, DONE);
    rig.send(Event::Toolbar(ToolbarAction::Button("close_popup".into())));
    rig.advance(Duration::from_secs(3), 1);
    assert!(rig.app.external_active());
    assert!(rig.lock.is_locked());
}

#[test]
fn a_popup_cannot_create_a_chain_of_unowned_windows() {
    let (mut rig, parent) = begin("/submitted$");
    let child = popup(&mut rig, parent, "https://login.test/start");
    rig.send(Event::ViewReady { view: child });
    rig.take();
    assert_eq!(
        rig.app.query(
            child,
            &Query::NewWindow {
                url: "https://login.test/next".into(),
                source: "https://login.test/start".into(),
                user_initiated: true
            }
        ),
        Answer::NewWindow(NewWindowDecision::Refuse)
    );
    rig.pump();
    assert!(!rig.saw(|command| matches!(command, UiCommand::OpenView { .. })));
    assert!(rig.saw(|command| matches!(command, UiCommand::Navigate { view, url } if *view == child && url == "https://login.test/next")));
}

#[test]
fn popup_admission_requires_an_observed_allowed_opener_frame() {
    let (mut rig, parent) = begin("/submitted$");
    rig.take();
    for source in [
        "",
        "about:blank",
        "https://evil.test/iframe",
        "https://exam.test/student",
        "http://canvas.test/courses/1/quizzes/2",
    ] {
        assert_eq!(
            rig.app.query(
                parent,
                &Query::NewWindow {
                    url: "https://login.test/start".into(),
                    source: source.into(),
                    user_initiated: true
                }
            ),
            Answer::NewWindow(NewWindowDecision::Refuse)
        );
    }
    rig.pump();
    assert!(!rig.saw(|command| matches!(command, UiCommand::OpenView { .. })));
    assert!(rig.lock.is_locked());
}

#[test]
fn crashed_canvas_reopens_quiz_start_but_transient_process_failures_do_not() {
    let (mut rig, view) = begin("/submitted$");
    commit(&mut rig, view, TAKE);
    rig.take();
    for kind in [ProcessFailure::Hung, ProcessFailure::GpuLost] {
        rig.send(Event::ProcessFailed { view, kind });
    }
    assert!(!rig.saw(|command| matches!(
        command,
        UiCommand::Navigate { .. } | UiCommand::Reload { .. }
    )));
    rig.send(Event::ProcessFailed {
        view,
        kind: ProcessFailure::Crashed,
    });
    assert!(rig.saw(|command| matches!(command, UiCommand::Navigate { view: target, url } if *target == view && url == START)));
    assert!(rig.app.canvas.exam.as_ref().unwrap().locked_in());
    assert!(rig.lock.is_locked());
}
