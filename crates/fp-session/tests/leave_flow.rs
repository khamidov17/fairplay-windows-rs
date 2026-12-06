//! Ports of GentleLeaveConnectTests and GenericExamFlowConnectTests (the parts that are Core logic).

use fp_core::connect::generic::{Action, ExamType, Setup, SiteState, Trigger};
use fp_session::bridge::{StudentSession, apply_student};
use fp_session::generic_flow::*;
use fp_session::leave::*;
use serde_json::json;
use url::Url;

// ---------------- GentleLeave ----------------

fn hosts(h: &[&str]) -> Vec<String> {
    h.iter().map(|s| s.to_string()).collect()
}

/// Drives a GentleLeave like the shell would: one timer, a wipe that answers at once.
struct Rig {
    leave: GentleLeave<MemoryLeaveMarker>,
    log: Vec<&'static str>,
    wiped: Vec<Vec<String>>,
    timer: Option<(f64, f64)>, // (due, now) bookkeeping: due time
    now: f64,
    wipe_answers: bool,
}

impl Rig {
    fn new() -> Self {
        Self {
            leave: GentleLeave::new(MemoryLeaveMarker::default()),
            log: vec![],
            wiped: vec![],
            timer: None,
            now: 0.0,
            wipe_answers: true,
        }
    }
    fn with_store(m: Marker) -> Self {
        let mut r = Self::new();
        r.leave.store(); // touch
        r.leave = GentleLeave::new(MemoryLeaveMarker { value: Some(m) });
        r
    }
    fn apply(&mut self, fx: Vec<LeaveEffect>) {
        for e in fx {
            match e {
                LeaveEffect::ShowCover => self.log.push("cover"),
                LeaveEffect::CloseView => self.log.push("close"),
                LeaveEffect::Wipe(h) => {
                    self.log.push("wipe");
                    self.wiped.push(h);
                    if self.wipe_answers {
                        let more = self.leave.wipe_done();
                        self.apply(more);
                    }
                }
                LeaveEffect::StartTimer(s) => self.timer = Some((self.now + s, self.now)),
                LeaveEffect::CancelTimer => self.timer = None,
                LeaveEffect::Finished => self.log.push("finished"),
            }
        }
    }
    fn begin(&mut self, aid: &str, h: &[&str]) -> bool {
        match self.leave.begin(aid, &hosts(h), 1000.0) {
            Some(fx) => {
                self.apply(fx);
                true
            }
            None => false,
        }
    }
    fn advance(&mut self, by: f64) {
        let target = self.now + by;
        while let Some((due, _)) = self.timer {
            if due > target {
                break;
            }
            self.now = self.now.max(due);
            self.timer = None;
            let fx = self.leave.timer_elapsed();
            self.apply(fx);
        }
        self.now = target;
    }
    fn crash_recover(&mut self) -> bool {
        match self.leave.finish_after_crash() {
            Some(fx) => {
                self.apply(fx);
                true
            }
            None => false,
        }
    }
}

#[test]
fn a_leave_covers_then_closes_wipes_and_finishes_at_sixty_seconds() {
    let mut r = Rig::new();
    assert!(r.begin("a1", &["exam.example.edu"]));
    assert_eq!(r.log, ["cover"], "covers at once");
    r.advance(59.0);
    assert!(r.log == ["cover"] && r.leave.phase() == LeavePhase::Covering);
    r.advance(1.0);
    assert_eq!(r.log, ["cover", "close", "wipe", "finished"]);
    assert_eq!(r.wiped, [hosts(&["exam.example.edu"])]);
    assert!(r.leave.phase() == LeavePhase::Finished && r.leave.store().load().is_none());
    const { assert!(COVER_SECONDS == 60.0 && WIPE_LIMIT_SECONDS == 10.0) };
}

#[test]
fn the_marker_is_written_first_and_cleared_at_the_end() {
    let mut r = Rig::new();
    r.wipe_answers = false;
    r.begin("a1", &["h"]);
    assert_eq!(
        r.leave.store().load(),
        Some(Marker {
            attempt_id: "a1".into(),
            hosts: hosts(&["h"]),
            started_at: 1000.0
        })
    );
    r.advance(60.0);
    assert!(
        r.leave.store().load().is_some(),
        "marker present during the wipe"
    );
    let fx = r.leave.wipe_done();
    r.apply(fx);
    assert!(r.leave.store().load().is_none(), "cleared after");
}

#[test]
fn a_second_begin_does_nothing() {
    let mut r = Rig::new();
    assert!(r.begin("a1", &[]) && !r.begin("a1", &[]));
    r.advance(60.0);
    assert_eq!(r.log.iter().filter(|x| **x == "cover").count(), 1);
    assert_eq!(r.log.iter().filter(|x| **x == "finished").count(), 1);
}

#[test]
fn a_crash_during_the_cover_is_finished_at_the_next_start() {
    let mut r = Rig::new();
    r.begin("a1", &["exam.example.edu", "login.example.edu"]);
    let saved = r.leave.store().load().unwrap();
    let mut s = Rig::with_store(saved);
    assert!(s.crash_recover());
    assert_eq!(
        s.log,
        ["close", "wipe", "finished"],
        "no second cover, no 60 s wait, no relock"
    );
    assert_eq!(
        s.wiped[0],
        hosts(&["exam.example.edu", "login.example.edu"])
    );
    assert!(s.leave.store().load().is_none() && s.timer.is_none());
    assert_eq!(s.leave.recovered_attempt(), Some("a1"));
    assert!(!s.crash_recover(), "a second recovery finds nothing");
}

#[test]
fn a_silent_wipe_is_ended_by_the_ten_second_limit() {
    let mut r = Rig::new();
    r.wipe_answers = false;
    r.begin("a1", &["h"]);
    r.advance(60.0);
    assert_eq!(
        r.leave.phase(),
        LeavePhase::Covering,
        "a wipe that never answers holds at first"
    );
    r.advance(WIPE_LIMIT_SECONDS);
    assert!(r.leave.phase() == LeavePhase::Finished && *r.log.last().unwrap() == "finished");
    let mut a = Rig::with_store(Marker {
        attempt_id: "a".into(),
        hosts: hosts(&["h"]),
        started_at: 1.0,
    });
    a.wipe_answers = false;
    assert!(a.crash_recover());
    a.advance(WIPE_LIMIT_SECONDS);
    assert_eq!(a.leave.phase(), LeavePhase::Finished);
}

#[test]
fn cancel_timer_only_leaves_the_marker_and_finishes_nothing() {
    let mut r = Rig::new();
    assert!(
        !r.crash_recover() && r.log.is_empty(),
        "no marker means nothing to recover"
    );
    r.begin("a", &["h"]);
    let fx = r.leave.cancel_timer_only();
    r.apply(fx);
    r.advance(120.0);
    assert!(r.leave.store().load().is_some() && r.leave.phase() == LeavePhase::Covering);
    let mut again = Rig::with_store(Marker {
        attempt_id: "a".into(),
        hosts: vec![],
        started_at: 1.0,
    });
    again.begin("a", &[]);
    assert!(
        !again.crash_recover(),
        "recovery is refused once a leave has begun"
    );
}

#[test]
fn the_file_marker_store_survives_crashes_and_damage() {
    let dir = std::env::temp_dir().join(format!(
        "fp-gentle-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let file = dir.join("sub").join("gentle-leave.json");
    let mut a = FileLeaveMarkerStore::new(&file);
    assert!(a.load().is_none());
    let m = Marker {
        attempt_id: "x".into(),
        hosts: hosts(&["h.example"]),
        started_at: 5.0,
    };
    a.save(&m);
    assert_eq!(
        FileLeaveMarkerStore::new(&file).load(),
        Some(m.clone()),
        "survives across instances"
    );
    a.clear();
    assert!(FileLeaveMarkerStore::new(&file).load().is_none() && !file.exists());
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "{not json").unwrap();
    assert!(a.load().is_none(), "a damaged file is no marker");
    a.clear();
    let mut leave = GentleLeave::new(FileLeaveMarkerStore::new(&file));
    leave.begin("z", &hosts(&["q.edu"]), 7.0).unwrap();
    let survivor = GentleLeave::new(FileLeaveMarkerStore::new(&file));
    let (mut survivor, fx) =
        recover_interrupted_leave(survivor.into_store()).expect("interrupted leave");
    assert_eq!(fx[2], LeaveEffect::Wipe(hosts(&["q.edu"])));
    let end = survivor.wipe_done();
    assert!(end.contains(&LeaveEffect::Finished) && !file.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn exam_site_data_removal_rule() {
    let r = |d: &str, h: &[&str], server: &str| should_remove_site_data(d, &hosts(h), server);
    assert!(r(
        "example.edu",
        &["exam.example.edu"],
        "fairplay.other.org"
    ));
    assert!(r(
        "exam.example.edu",
        &["exam.example.edu"],
        "fairplay.other.org"
    ));
    assert!(!r(
        "unrelated.com",
        &["exam.example.edu"],
        "fairplay.other.org"
    ));
    assert!(!r(
        "fairplay.example.edu",
        &["fairplay.example.edu"],
        "fairplay.example.edu"
    ));
    assert!(
        !r("example.edu", &["exam.example.edu"], "fairplay.example.edu"),
        "a parent of the server's host stays"
    );
    assert!(!r("", &["x"], "s"));
    assert!(r(".Example.EDU", &["Exam.Example.edu."], "s.other.org"));
    assert!(!r(
        "a.exam.example.edu",
        &["exam.example.edu"],
        "s.other.org"
    ));
}

// ---------------- GenericExamFlow ----------------

/// The shell's side: collects what the flow asks for and runs a manual scheduler.
struct Shell {
    flow: GenericExamFlow<MemoryLeaveMarker>,
    log: Vec<String>,
    sheet: Option<QuitSheet>,
    notice: Option<String>,
    keep_visible: bool,
    wiped: usize,
    completed: Option<String>,
    aborted: bool,
    self_left: bool,
    hand_in_checks: usize,
    now: f64,
    timers: Vec<(FlowTimer, f64)>,
}

impl Shell {
    fn new(t: ExamType, s: SiteState, aid: &str, self_started: bool) -> Self {
        let setup = if self_started {
            Setup::SELF_STARTED
        } else {
            Setup::for_attempt(t, s)
        };
        let config = GenericExamConfig {
            setup,
            sign_in_hosts: vec![],
        };
        Self {
            flow: GenericExamFlow::new(
                config,
                aid,
                &hosts(&["quiz.example.edu"]),
                MemoryLeaveMarker::default(),
            ),
            log: vec![],
            sheet: None,
            notice: None,
            keep_visible: false,
            wiped: 0,
            completed: None,
            aborted: false,
            self_left: false,
            hand_in_checks: 0,
            now: 0.0,
            timers: vec![],
        }
    }
    fn apply(&mut self, fx: Vec<FlowEffect>) {
        for e in fx {
            match e {
                FlowEffect::PresentSheet(s) => {
                    self.log.push(format!("sheet:{:?}", s.kind));
                    self.sheet = Some(s);
                }
                FlowEffect::ShowNotice { text, .. } => {
                    self.log.push("notice".into());
                    self.notice = Some(text);
                }
                FlowEffect::ClearNotice => self.notice = None,
                FlowEffect::SetKeepWorkingVisible(v) => self.keep_visible = v,
                FlowEffect::ShowCover(t) => self.log.push(format!("cover:{t}")),
                FlowEffect::CloseView => self.log.push("close".into()),
                FlowEffect::Wipe(h) => {
                    self.wiped += 1;
                    self.log.push(format!("wipe:{}", h.join(",")));
                    let more = self.flow.wipe_done();
                    self.apply(more);
                }
                FlowEffect::EnterExitCode => self.log.push("exitcode".into()),
                FlowEffect::LeaveCompleted(r) => {
                    self.log.push(format!("left:{r}"));
                    self.completed = Some(r);
                }
                FlowEffect::SelfStartedLeft => {
                    self.self_left = true;
                    self.log.push("selfleft".into());
                }
                FlowEffect::AbortCompleted => {
                    self.aborted = true;
                    self.log.push("aborted".into());
                }
                FlowEffect::SelfStartedLeaving => self.log.push("selfleaving".into()),
                FlowEffect::StartTimer(t, s) => {
                    self.timers.retain(|(x, _)| *x != t);
                    self.timers.push((t, self.now + s));
                }
                FlowEffect::CancelTimer(t) => self.timers.retain(|(x, _)| *x != t),
                FlowEffect::CheckHandIn => self.hand_in_checks += 1,
            }
        }
    }
    fn advance(&mut self, by: f64) {
        let target = self.now + by;
        loop {
            let next = self
                .timers
                .iter()
                .copied()
                .filter(|(_, at)| *at <= target + 1e-9)
                .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap());
            let Some((t, at)) = next else { break };
            self.now = self.now.max(at);
            self.timers.retain(|(x, _)| *x != t);
            let fx = self.flow.timer_elapsed(t);
            self.apply(fx);
        }
        self.now = target;
    }
    fn quit(&mut self) {
        let fx = self.flow.quit_pressed();
        self.apply(fx);
    }
    fn answer(&mut self, c: QuitChoice) {
        let fx = self.flow.sheet_answered(c);
        self.apply(fx);
    }
    fn has(&self, s: &str) -> bool {
        self.log.iter().any(|x| x == s)
    }
    fn covers(&self) -> usize {
        self.log.iter().filter(|x| x.starts_with("cover")).count()
    }
}

use ExamType::{HomeGraded as Hm, Practice as P, Supervised as Su};
use SiteState::{Connected as Conn, Unregistered as Unreg};

#[test]
fn quit_of_a_connected_exam_asks_the_teacher_and_never_leaves() {
    let mut a = Shell::new(Su, Conn, "att1", false);
    a.quit();
    let sheet = a.sheet.clone().unwrap();
    assert!(
        sheet.kind == SheetKind::AskTeacher && sheet.buttons == ["Keep working", "Enter exit code"]
    );
    a.answer(QuitChoice::KeepWorking);
    assert!(!a.flow.leaving() && a.completed.is_none());
    a.quit();
    a.answer(QuitChoice::EnterExitCode);
    assert!(a.has("exitcode") && !a.flow.leaving());
    a.quit();
    a.answer(QuitChoice::Leave);
    assert!(
        !a.flow.leaving() && a.covers() == 0,
        "a forged Leave choice is re-checked and refused"
    );
}

#[test]
fn quit_of_a_practice_exam_waits_then_leaves_gently() {
    let mut b = Shell::new(P, Unreg, "att1", false);
    b.quit();
    let sheet = b.sheet.clone().unwrap();
    assert!(
        sheet.kind == SheetKind::LeaveWait
            && sheet.wait_seconds == 3
            && sheet.text.contains("this PC unlocks")
    );
    b.answer(QuitChoice::Leave);
    assert!(
        b.flow.leaving()
            && b.has(&format!("cover:{COVER_TEXT}"))
            && b.flow.store().unwrap().load().is_some(),
        "cover first, marker saved"
    );
    assert!(b.completed.is_none());
    b.advance(59.0);
    assert!(b.completed.is_none() && !b.has("close"));
    b.advance(1.0);
    assert!(
        b.has("close")
            && b.wiped == 1
            && b.completed.as_deref() == Some("student_quit")
            && !b.flow.leaving()
    );
    assert!(b.has("wipe:quiz.example.edu"));
    assert!(b.flow.store().unwrap().load().is_none(), "marker cleared");
}

#[test]
fn quit_of_a_home_graded_exam_warns() {
    let mut c = Shell::new(Hm, Unreg, "att1", false);
    c.quit();
    let sheet = c.sheet.clone().unwrap();
    assert!(sheet.kind == SheetKind::LeaveWarning && sheet.wait_seconds == 0);
    c.answer(QuitChoice::KeepWorking);
    assert!(!c.flow.leaving());
}

#[test]
fn a_self_started_session_leaves_without_an_exam_finish() {
    let mut d = Shell::new(P, Unreg, "", true);
    d.quit();
    d.answer(QuitChoice::Leave);
    assert!(d.has("selfleaving"));
    d.advance(60.0);
    assert!(d.self_left && d.completed.is_none());
}

#[test]
fn a_signed_hand_in_is_proof_and_leaves_now() {
    let mut e = Shell::new(Su, Conn, "att1", false);
    let fx = e.flow.signed_hand_in_confirmed();
    e.apply(fx);
    assert!(e.flow.leaving() && e.sheet.is_none());
    e.advance(60.0);
    assert_eq!(e.completed.as_deref(), Some("signed_handin"));
    let mut e2 = Shell::new(Su, Conn, "att1", false);
    let fx = e2.flow.signed_hand_in_confirmed();
    e2.apply(fx);
    let fx = e2.flow.signed_hand_in_confirmed();
    e2.apply(fx);
    assert_eq!(
        e2.covers(),
        1,
        "a second leave request while leaving does nothing new"
    );
}

#[test]
fn the_submitted_page_counts_down_to_a_leave() {
    let mut f = Shell::new(P, Unreg, "att1", false);
    let url = Url::parse("https://quiz.example.edu/done").unwrap();
    let fx = f.flow.finish_page_seen(&url);
    f.apply(fx);
    assert!(
        f.keep_visible
            && f.notice.as_deref() == Some("This looks like the submitted page. Leaving in 10 s.")
    );
    f.advance(3.0);
    assert_eq!(
        f.notice.as_deref(),
        Some("This looks like the submitted page. Leaving in 7 s.")
    );
    let fx = f.flow.keep_working_pressed();
    f.apply(fx);
    assert!(!f.keep_visible && f.notice.is_none());
    f.advance(30.0);
    assert!(!f.flow.leaving(), "nothing happens after Keep working");
    let fx = f.flow.finish_page_seen(&url);
    f.apply(fx);
    assert!(
        !f.keep_visible,
        "the same page does not start it again after Keep working"
    );
    let fx = f
        .flow
        .finish_page_seen(&Url::parse("https://quiz.example.edu/done2").unwrap());
    f.apply(fx);
    f.advance(10.0);
    assert!(f.flow.leaving(), "another page counts down to a leave");
    f.advance(60.0);
    assert_eq!(f.completed.as_deref(), Some("finish_url"));
}

#[test]
fn the_submitted_page_of_a_refusing_exam_asks_the_teacher() {
    let mut g = Shell::new(Su, Conn, "att1", false);
    let fx = g
        .flow
        .finish_page_seen(&Url::parse("https://quiz.example.edu/done").unwrap());
    g.apply(fx);
    assert_eq!(
        g.notice.as_deref(),
        Some("This looks like the submitted page. Asking your teacher in 10 s.")
    );
    g.advance(10.0);
    assert!(
        g.sheet
            .as_ref()
            .is_some_and(|s| s.kind == SheetKind::AskTeacher)
            && !g.flow.leaving()
    );
}

#[test]
fn time_up_of_a_connected_exam_waits_for_the_signed_hand_in() {
    let mut h = Shell::new(Su, Conn, "att1", false);
    let fx = h.flow.deadline_reached();
    h.apply(fx);
    assert!(
        h.notice.as_deref() == Some(TIME_UP_TEXT) && !h.flow.leaving() && h.hand_in_checks == 1
    );
    let fx = h.flow.hand_in_checked(false);
    h.apply(fx);
    h.advance(3.0);
    assert!(
        h.hand_in_checks == 2 && !h.flow.leaving(),
        "the signed hand-in is checked again every 3 s"
    );
    let fx = h.flow.hand_in_checked(true);
    h.apply(fx);
    assert!(h.flow.leaving() && h.notice.is_none());
    h.advance(60.0);
    assert_eq!(h.completed.as_deref(), Some("signed_handin"));
    let mut i = Shell::new(Su, Conn, "att1", false);
    let fx = i.flow.deadline_reached();
    i.apply(fx);
    let fx = i.flow.deadline_moved_later();
    i.apply(fx);
    i.advance(30.0);
    assert!(
        i.hand_in_checks == 1 && i.notice.is_none(),
        "time added again stops waiting"
    );
    assert!(
        i.flow.hand_in_checked(true).is_empty(),
        "a late answer after stopping does nothing"
    );
    let mut j = Shell::new(P, Unreg, "att1", false);
    let fx = j.flow.deadline_reached();
    j.apply(fx);
    assert!(
        j.flow.leaving(),
        "a closed exam is a proof: it leaves gently without a sheet"
    );
    j.advance(60.0);
    assert_eq!(j.completed.as_deref(), Some("deadline"));
}

#[test]
fn abort_is_gentle_and_ends_with_the_abort_notice() {
    let mut k = Shell::new(Su, Conn, "att1", false);
    let fx = k.flow.abort();
    k.apply(fx);
    assert!(k.has(&format!("cover:{COVER_TEXT}")) && !k.aborted);
    k.advance(60.0);
    assert!(k.aborted && k.completed.is_none() && k.wiped == 1);
}

#[test]
fn recovery_after_a_crash_never_relocks() {
    let m = Marker {
        attempt_id: "att9".into(),
        hosts: hosts(&["quiz.example.edu"]),
        started_at: 1.0,
    };
    let (mut g, fx) =
        recover_interrupted_leave(MemoryLeaveMarker { value: Some(m) }).expect("recovered");
    assert_eq!(fx[2], LeaveEffect::Wipe(hosts(&["quiz.example.edu"])));
    let end = g.wipe_done();
    assert!(
        end.contains(&LeaveEffect::Finished)
            && g.recovered_attempt() == Some("att9")
            && g.store().load().is_none()
    );
    assert!(
        recover_interrupted_leave(MemoryLeaveMarker::default()).is_none(),
        "no marker: nothing to recover"
    );
}

#[test]
fn leave_reasons_as_the_mac() {
    assert_eq!(reason(Trigger::QuitButton), "student_quit");
    assert_eq!(reason(Trigger::TeacherRelease), "teacher_release");
    assert_eq!(reason(Trigger::ExitCode), "exit_code");
    assert_eq!(reason(Trigger::LockLost), "other");
    assert_eq!(reason(Trigger::FinishPageSeen), "finish_url");
    assert_eq!(reason(Trigger::ExamClosed), "deadline");
}

#[test]
fn quit_copy() {
    assert!(quit_button_label(Setup::for_attempt(Su, Conn)).starts_with("Ask teacher"));
    assert_eq!(
        quit_button_label(Setup::for_attempt(P, Unreg)),
        "Quit the exam"
    );
    assert_eq!(
        quit_button_help(Setup::for_attempt(Su, Conn)),
        "Ask your teacher to release this PC, or enter the exit code."
    );
    assert_eq!(
        quit_button_help(Setup::for_attempt(P, Unreg)),
        "Leave the exam and unlock this PC."
    );
    assert!(
        QuitSheet::make(Action::Stay).is_none() && QuitSheet::make(Action::LeaveProven).is_none()
    );
}

#[test]
fn the_student_token_is_kept_in_memory_only_from_the_server_main_frame() {
    let ss = StudentSession::default();
    assert!(apply_student(
        &json!({"action":"student","token":"abc.def-123"}),
        true,
        &ss
    ));
    assert_eq!(ss.token(), Some("abc.def-123".to_owned()));
    assert!(
        !apply_student(&json!({"token":"zzz"}), false, &ss)
            && ss.token() == Some("abc.def-123".to_owned())
    );
    apply_student(&json!({"action":"student","token":null}), true, &ss);
    assert!(ss.token().is_none());
    for bad in [
        json!({"token":""}),
        json!({}),
        json!({"token":"has space"}),
        json!({"token":5}),
        json!({"token":"a".repeat(4000)}),
    ] {
        apply_student(&json!({"token":"x"}), true, &ss);
        apply_student(&bad, true, &ss);
        assert!(ss.token().is_none(), "bad input clears: {bad}");
    }
}

#[test]
fn time_label() {
    assert_eq!(elapsed_label(0.0), "00:00");
    assert_eq!(elapsed_label(75.9), "01:15");
    assert_eq!(elapsed_label(3599.0), "59:59");
    assert_eq!(elapsed_label(3600.0), "60:00");
    assert_eq!(elapsed_label(-5.0), "00:00");
    assert_eq!(TIME_LABEL_ACCESSIBLE, "Time since the lock started");
}

#[test]
fn generic_sign_in_scheme_rule() {
    let u = |s: &str| Url::parse(s).unwrap();
    assert!(sign_in_scheme_ok(
        &u("https://a.b/"),
        &u("https://a.b/"),
        false
    ));
    assert!(!sign_in_scheme_ok(
        &u("http://a.b/"),
        &u("https://a.b/"),
        false
    ));
    assert!(sign_in_scheme_ok(
        &u("http://a.b:8080/x"),
        &u("http://a.b:8080/"),
        false
    ));
    assert!(!sign_in_scheme_ok(
        &u("http://a.b:9/x"),
        &u("http://a.b:8080/"),
        false
    ));
    assert!(sign_in_scheme_ok(
        &u("http://z.z/"),
        &u("https://a.b/"),
        true
    ));
    assert!(!sign_in_scheme_ok(
        &u("ftp://a.b/"),
        &u("https://a.b/"),
        true
    ));
}

#[test]
fn server_reach_and_may_lock() {
    let su = Setup::for_attempt(Su, Conn);
    let mut r = ServerReach::new();
    assert!(
        !r.recently(1_000_000, REACH_SECONDS),
        "never answered is not reachable"
    );
    r.note(1_000_000);
    assert!(
        r.recently(1_029_000, REACH_SECONDS),
        "an answer 29 s ago counts"
    );
    assert!(!r.recently(1_031_000, REACH_SECONDS), "31 s ago does not");
    assert!(
        !su.may_lock(r.recently(1_031_000, REACH_SECONDS), false)
            && su.may_lock(r.recently(1_031_000, REACH_SECONDS), true)
    );
    r.reset();
    assert!(!r.recently(1_000_000, REACH_SECONDS));
}

#[test]
fn generic_config_from_the_open_external_message() {
    let body = json!({"kind":"generic","exam_type":"supervised","site_state":"connected","sign_in_hosts":["login.example.edu"]});
    let cfg = GenericExamConfig::from_json(&body, false).unwrap();
    assert!(
        cfg.setup.exam_type() == Su
            && cfg.setup.site() == Conn
            && cfg.sign_in_hosts == ["login.example.edu"]
    );
    assert!(
        GenericExamConfig::from_json(&json!({"kind":"canvas"}), false).is_none(),
        "canvas is never generic"
    );
    let sparse = GenericExamConfig::from_json(&json!({"kind":"generic"}), false).unwrap();
    assert!(
        sparse.setup.exam_type() == Su && sparse.setup.site() == Conn,
        "the strictest defaults"
    );
    let selfs = json!({"kind":"generic","exam_type":"practice","site_state":"unregistered","self_started":true});
    assert!(
        GenericExamConfig::from_json(&selfs, true)
            .unwrap()
            .setup
            .self_started()
    );
    assert!(
        !GenericExamConfig::from_json(&selfs, false)
            .unwrap()
            .setup
            .self_started(),
        "a page cannot claim a self-started session"
    );
    assert!(GenericExamConfig::from_json(&json!([1]), false).is_none());
}

#[test]
fn finish_matching_and_log_host() {
    let u = |s: &str| Url::parse(s).unwrap();
    assert!(finish_matches(
        &u("https://Quiz.Example.edu/done/ok"),
        "quiz.example.edu/done"
    ));
    assert!(finish_matches(
        &u("https://quiz.example.edu/a%20b"),
        "quiz.example.edu/a b"
    ));
    assert!(finish_matches(
        &u("https://quiz.example.edu/done?x=1"),
        "quiz.example.edu/done?ignored#frag"
    ));
    assert!(!finish_matches(
        &u("https://quiz.example.edu/other"),
        "quiz.example.edu/done"
    ));
    assert!(!finish_matches(&u("https://quiz.example.edu/done"), ""));
    assert!(!finish_matches(
        &u("https://quiz.example.edu/done"),
        "?only-query"
    ));
    assert_eq!(
        blocked_host(Some(&u("https://Evil.Example/x"))),
        "evil.example"
    );
    assert_eq!(blocked_host(None), "?");
    assert_eq!(blocked_host(Some(&u("about:blank"))), "?");
}

#[test]
fn abort_during_an_existing_leave_preserves_the_cover_timer_and_returns_abort_completion() {
    let mut k = Shell::new(Su, Conn, "att1", false);
    let fx = k.flow.signed_hand_in_confirmed();
    k.apply(fx);
    k.advance(40.0);
    assert!(k.flow.leaving());
    assert!(k.flow.abort().is_empty());
    k.advance(19.0);
    assert!(!k.aborted);
    k.advance(1.0);
    assert!(k.aborted && k.completed.is_none() && k.wiped == 1);
}

#[test]
fn wipe_ack_before_wipe_request_cannot_shortcut_the_cover_or_clear_recovery_marker() {
    let mut leave = GentleLeave::new(MemoryLeaveMarker::default());
    leave
        .begin("attempt", &hosts(&["school.test"]), 0.0)
        .unwrap();
    assert!(leave.wipe_done().is_empty());
    assert_eq!(leave.phase(), LeavePhase::Covering);
    assert!(leave.store().load().is_some());
    assert!(
        leave
            .timer_elapsed()
            .iter()
            .any(|fx| matches!(fx, LeaveEffect::Wipe(_)))
    );
    assert!(leave.wipe_done().contains(&LeaveEffect::Finished));
    assert!(leave.store().load().is_none());
}

#[test]
fn server_reach_rejects_clock_reversal_overflow_and_invalid_windows() {
    let mut reach = ServerReach::new();
    reach.note(1_000);
    assert!(!reach.recently(999, REACH_SECONDS));
    assert!(!reach.recently(i64::MIN, REACH_SECONDS));
    assert!(reach.recently(31_000, REACH_SECONDS));
    assert!(!reach.recently(31_001, REACH_SECONDS));
    for seconds in [-1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(!reach.recently(1_000, seconds));
    }
    reach.note(i64::MIN);
    assert!(!reach.recently(i64::MAX, REACH_SECONDS));
}
