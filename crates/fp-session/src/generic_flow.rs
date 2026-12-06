//! A website ("generic") exam end to end (GenericExam.cs, GenericExamFlow.cs, ExamTimeLabel,
//! ServerReach): Quit and its sheets, the auto-quit countdown on the site's submitted page, time up,
//! gentle leave, abort. Sans-IO: inputs are method calls, outputs are [`FlowEffect`]s. Timers are
//! named; the shell keeps at most one of each and calls [`GenericExamFlow::timer_elapsed`].

use crate::leave::{COVER_TEXT, GentleLeave, LeaveEffect, LeaveMarkerStore, QuitChoice, QuitSheet};
use fp_core::connect::generic::{AUTO_QUIT_WAIT, Action, ExamType, Setup, SiteState, Trigger};
use serde_json::Value;
use url::Url;

pub const TIME_UP_TEXT: &str = "Time is up, finishing";
pub const TIME_UP_INTERVAL_SECONDS: f64 = 3.0;
const ONE_SECOND: f64 = 1.0;

// ---------------------------------------------------------------- config from the page message

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenericExamConfig {
    pub setup: Setup,
    pub sign_in_hosts: Vec<String>,
}

impl GenericExamConfig {
    /// Read from an `openExternal` body. Anything that is not `kind: "generic"` is not generic. A
    /// missing exam type is supervised and a missing site state is connected (the strictest).
    /// `self_started` counts only when the message came from the native first screen.
    pub fn from_json(body: &Value, from_native_first_screen: bool) -> Option<Self> {
        let obj = body.as_object()?;
        if obj.get("kind").and_then(Value::as_str) != Some("generic") {
            return None;
        }
        let exam_type = obj
            .get("exam_type")
            .and_then(Value::as_str)
            .and_then(|s| serde_json::from_value::<ExamType>(Value::String(s.to_owned())).ok())
            .unwrap_or(ExamType::Supervised);
        let site = obj
            .get("site_state")
            .and_then(Value::as_str)
            .and_then(|s| serde_json::from_value::<SiteState>(Value::String(s.to_owned())).ok())
            .unwrap_or(SiteState::Connected);
        let self_started =
            from_native_first_screen && obj.get("self_started") == Some(&Value::Bool(true));
        let sign_in_hosts = obj
            .get("sign_in_hosts")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|e| e.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let setup = if self_started {
            Setup::SELF_STARTED
        } else {
            Setup::for_attempt(exam_type, site)
        };
        Some(Self {
            setup,
            sign_in_hosts,
        })
    }
}

/// Does the address contain the finish needle (host and path, case-sensitive, query and fragment of
/// the needle ignored; the path is tried as written and percent-decoded)?
pub fn finish_matches(url: &Url, needle: &str) -> bool {
    let n = needle.split(['?', '#']).next().unwrap_or("");
    if n.is_empty() || url.host_str().is_none() {
        return false;
    }
    let host = url.host_str().unwrap_or("").to_lowercase();
    let enc = url.path();
    let dec = percent_decode(enc);
    format!("{host}{enc}").contains(n) || format!("{host}{dec}").contains(n)
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2]))
        {
            out.push(h * 16 + l);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(c: u8) -> Option<u8> {
    (c as char).to_digit(16).map(|d| d as u8)
}

/// The host to show in a log line for a blocked address: lower case, or `?`.
pub fn blocked_host(url: Option<&Url>) -> String {
    url.and_then(Url::host_str)
        .filter(|h| !h.is_empty())
        .map_or_else(|| "?".to_owned(), str::to_lowercase)
}

/// https always; http only on the start page's own origin (or in a dev build).
pub fn sign_in_scheme_ok(u: &Url, start: &Url, allow_http: bool) -> bool {
    match u.scheme() {
        "https" => true,
        "http" => {
            allow_http
                || (start.scheme() == "http"
                    && u.host_str().map(str::to_lowercase)
                        == start.host_str().map(str::to_lowercase)
                    && u.port_or_known_default() == start.port_or_known_default())
        }
        _ => false,
    }
}

// ---------------------------------------------------------------- server reach

/// When the FairPlay server last answered; a teacher-supervised exam may start the lock only when
/// it was heard from in the last 30 seconds (or an offline code is stored).
#[derive(Debug, Default)]
pub struct ServerReach {
    last_ms: Option<i64>,
}

impl ServerReach {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn note(&mut self, now_ms: i64) {
        self.last_ms = Some(now_ms);
    }
    pub fn recently(&self, now_ms: i64, seconds: f64) -> bool {
        seconds.is_finite()
            && seconds >= 0.0
            && self
                .last_ms
                .and_then(|t| now_ms.checked_sub(t))
                .is_some_and(|elapsed| elapsed >= 0 && elapsed as f64 <= seconds * 1000.0)
    }
    pub fn reset(&mut self) {
        self.last_ms = None;
    }
}

pub const REACH_SECONDS: f64 = 30.0;

// ---------------------------------------------------------------- time label

pub const TIME_LABEL_ACCESSIBLE: &str = "Time since the lock started";

/// `mm:ss` since the lock started; minutes are not capped and never negative.
pub fn elapsed_label(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    format!("{:02}:{:02}", s / 60, s % 60)
}

// ---------------------------------------------------------------- the flow

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlowTimer {
    AutoQuit,
    TimeUp,
    Gentle,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FlowEffect {
    PresentSheet(QuitSheet),
    ShowNotice {
        text: String,
        persistent: bool,
    },
    ClearNotice,
    SetKeepWorkingVisible(bool),
    ShowCover(String),
    CloseView,
    Wipe(Vec<String>),
    EnterExitCode,
    /// The exam is over: finish the attempt with this reason.
    LeaveCompleted(String),
    /// A self-started session ended: back to the start page, no exam finish.
    SelfStartedLeft,
    AbortCompleted,
    SelfStartedLeaving,
    StartTimer(FlowTimer, f64),
    CancelTimer(FlowTimer),
    /// Ask the server whether the signed hand-in is confirmed; answer with [`GenericExamFlow::hand_in_checked`].
    CheckHandIn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LeaveKind {
    Normal,
    Abort,
}

pub struct GenericExamFlow<S: LeaveMarkerStore> {
    config: GenericExamConfig,
    attempt_id: String,
    wipe_hosts: Vec<String>,
    gentle: Option<GentleLeave<S>>,
    store: Option<S>,
    leave_kind: LeaveKind,
    leaving: bool,
    auto_quit: Option<AutoQuit>,
    auto_quit_dismissed: Option<String>,
    time_up: bool,
    leave_reason: String,
    persistent_notice: Option<String>,
    sheet: Option<QuitSheet>,
    auto_quit_seconds: u64,
}

struct AutoQuit {
    key: String,
    left: u64,
    action: Action,
}

pub fn reason(t: Trigger) -> &'static str {
    match t {
        Trigger::QuitButton => "student_quit",
        Trigger::FinishPageSeen => "finish_url",
        Trigger::SignedHandIn => "signed_handin",
        Trigger::ExamClosed => "deadline",
        Trigger::TeacherRelease => "teacher_release",
        Trigger::ExitCode => "exit_code",
        _ => "other",
    }
}

impl<S: LeaveMarkerStore> GenericExamFlow<S> {
    /// `attempt_id` is empty for a self-started session.
    pub fn new(
        config: GenericExamConfig,
        attempt_id: &str,
        wipe_hosts: &[String],
        store: S,
    ) -> Self {
        Self {
            config,
            attempt_id: attempt_id.to_owned(),
            wipe_hosts: wipe_hosts.to_vec(),
            gentle: None,
            store: Some(store),
            leave_kind: LeaveKind::Normal,
            leaving: false,
            auto_quit: None,
            auto_quit_dismissed: None,
            time_up: false,
            leave_reason: "student_quit".to_owned(),
            persistent_notice: None,
            sheet: None,
            auto_quit_seconds: AUTO_QUIT_WAIT.as_secs(),
        }
    }

    pub fn setup(&self) -> Setup {
        self.config.setup
    }
    pub fn leaving(&self) -> bool {
        self.leaving
    }
    pub fn self_started(&self) -> bool {
        self.attempt_id.is_empty()
    }
    pub fn set_auto_quit_seconds(&mut self, seconds: u64) {
        self.auto_quit_seconds = seconds;
    }
    /// The marker store (when no leave has taken it).
    pub fn store(&self) -> Option<&S> {
        self.store
            .as_ref()
            .or_else(|| self.gentle.as_ref().map(GentleLeave::store))
    }
    pub fn presented_sheet(&self) -> Option<&QuitSheet> {
        self.sheet.as_ref()
    }

    pub fn quit_pressed(&mut self) -> Vec<FlowEffect> {
        self.request_leave(Trigger::QuitButton)
    }

    pub fn keep_working_pressed(&mut self) -> Vec<FlowEffect> {
        let mut fx = Vec::new();
        if let Some(a) = &self.auto_quit {
            self.auto_quit_dismissed = Some(a.key.clone());
        }
        self.cancel_auto_quit(&mut fx);
        fx
    }

    pub fn signed_hand_in_confirmed(&mut self) -> Vec<FlowEffect> {
        self.request_leave(Trigger::SignedHandIn)
    }

    pub fn request_leave(&mut self, trigger: Trigger) -> Vec<FlowEffect> {
        let mut fx = Vec::new();
        if self.leaving {
            return fx;
        }
        let action = self.config.setup.action(trigger);
        match action {
            Action::Stay => {}
            Action::AskTeacher => self.show(action, &mut fx),
            Action::LeaveProven => self.begin_leave(reason(trigger), &mut fx),
            _ => {
                if trigger == Trigger::QuitButton {
                    self.show(action, &mut fx);
                } else {
                    self.begin_leave(reason(trigger), &mut fx);
                }
            }
        }
        fx
    }

    fn show(&mut self, action: Action, fx: &mut Vec<FlowEffect>) {
        if let Some(sheet) = QuitSheet::make(action) {
            self.sheet = Some(sheet.clone());
            fx.push(FlowEffect::PresentSheet(sheet));
        }
    }

    /// The student chose a button of the presented sheet. A choice the sheet never offered is ignored.
    pub fn sheet_answered(&mut self, choice: QuitChoice) -> Vec<FlowEffect> {
        let mut fx = Vec::new();
        let Some(sheet) = self.sheet.take() else {
            return fx;
        };
        if self.leaving || !sheet.choices.contains(&choice) {
            return fx;
        }
        match choice {
            QuitChoice::KeepWorking => {}
            QuitChoice::EnterExitCode => fx.push(FlowEffect::EnterExitCode),
            QuitChoice::Leave => {
                // Re-checked at the press: the policy may only have said "leave" for Quit itself.
                if self
                    .config
                    .setup
                    .action(Trigger::QuitButton)
                    .allows_leaving()
                {
                    self.begin_leave("student_quit", &mut fx);
                }
            }
        }
        fx
    }

    /// The site's own "submitted" page loaded: count down to leaving (or to asking the teacher).
    pub fn finish_page_seen(&mut self, url: &Url) -> Vec<FlowEffect> {
        let mut fx = Vec::new();
        if self.leaving {
            return fx;
        }
        let key = format!("{}{}", blocked_host(Some(url)), url.path());
        if self.auto_quit_dismissed.as_deref() == Some(key.as_str())
            || self.auto_quit.is_some()
            || !self.config.setup.auto_quit(Trigger::FinishPageSeen)
        {
            return fx;
        }
        let action = self.config.setup.action(Trigger::FinishPageSeen);
        let aq = AutoQuit {
            key,
            left: self.auto_quit_seconds,
            action,
        };
        self.notice(&auto_quit_text(&aq), true, &mut fx);
        self.auto_quit = Some(aq);
        fx.push(FlowEffect::SetKeepWorkingVisible(true));
        fx.push(FlowEffect::StartTimer(FlowTimer::AutoQuit, ONE_SECOND));
        fx
    }

    fn notice(&mut self, text: &str, persistent: bool, fx: &mut Vec<FlowEffect>) {
        if persistent {
            self.persistent_notice = Some(text.to_owned());
        }
        fx.push(FlowEffect::ShowNotice {
            text: text.to_owned(),
            persistent,
        });
    }

    fn cancel_auto_quit(&mut self, fx: &mut Vec<FlowEffect>) {
        if self.auto_quit.take().is_some() {
            fx.push(FlowEffect::CancelTimer(FlowTimer::AutoQuit));
        }
        fx.push(FlowEffect::SetKeepWorkingVisible(false));
        if self.persistent_notice.take().is_some() {
            fx.push(FlowEffect::ClearNotice);
        }
    }

    pub fn deadline_reached(&mut self) -> Vec<FlowEffect> {
        if self.leaving {
            return Vec::new();
        }
        if self.config.setup.site() == SiteState::Connected {
            self.begin_time_up()
        } else {
            self.request_leave(Trigger::ExamClosed)
        }
    }

    pub fn deadline_moved_later(&mut self) -> Vec<FlowEffect> {
        let mut fx = Vec::new();
        self.stop_time_up(&mut fx);
        fx
    }

    fn begin_time_up(&mut self) -> Vec<FlowEffect> {
        let mut fx = Vec::new();
        if self.time_up || self.leaving {
            return fx;
        }
        self.time_up = true;
        self.notice(TIME_UP_TEXT, true, &mut fx);
        fx.push(FlowEffect::StartTimer(
            FlowTimer::TimeUp,
            TIME_UP_INTERVAL_SECONDS,
        ));
        fx.push(FlowEffect::CheckHandIn);
        fx
    }

    fn stop_time_up(&mut self, fx: &mut Vec<FlowEffect>) {
        let was = self.time_up;
        self.time_up = false;
        if was {
            fx.push(FlowEffect::CancelTimer(FlowTimer::TimeUp));
        }
        if was && self.persistent_notice.as_deref() == Some(TIME_UP_TEXT) {
            self.persistent_notice = None;
            fx.push(FlowEffect::ClearNotice);
        }
    }

    /// The answer to a [`FlowEffect::CheckHandIn`]. A confirmed signed hand-in leaves.
    pub fn hand_in_checked(&mut self, confirmed: bool) -> Vec<FlowEffect> {
        if !self.time_up || !confirmed {
            return Vec::new();
        }
        let mut fx = Vec::new();
        self.stop_time_up(&mut fx);
        fx.extend(self.request_leave(Trigger::SignedHandIn));
        fx
    }

    /// A named timer fired.
    pub fn timer_elapsed(&mut self, timer: FlowTimer) -> Vec<FlowEffect> {
        let mut fx = Vec::new();
        match timer {
            FlowTimer::AutoQuit => {
                let Some(aq) = &mut self.auto_quit else {
                    return fx;
                };
                aq.left = aq.left.saturating_sub(1);
                if aq.left > 0 {
                    let text = auto_quit_text(aq);
                    self.notice(&text, true, &mut fx);
                    fx.push(FlowEffect::StartTimer(FlowTimer::AutoQuit, ONE_SECOND));
                    return fx;
                }
                let action = aq.action;
                self.cancel_auto_quit(&mut fx);
                if action == Action::AskTeacher {
                    self.show(Action::AskTeacher, &mut fx);
                } else {
                    self.begin_leave(reason(Trigger::FinishPageSeen), &mut fx);
                }
            }
            FlowTimer::TimeUp => {
                if !self.time_up {
                    return fx;
                }
                fx.push(FlowEffect::CheckHandIn);
                fx.push(FlowEffect::StartTimer(
                    FlowTimer::TimeUp,
                    TIME_UP_INTERVAL_SECONDS,
                ));
            }
            FlowTimer::Gentle => {
                if let Some(g) = &mut self.gentle {
                    let effects = g.timer_elapsed();
                    self.map_leave(effects, &mut fx);
                }
            }
        }
        fx
    }

    /// The site-data wipe of a leave finished.
    pub fn wipe_done(&mut self) -> Vec<FlowEffect> {
        let mut fx = Vec::new();
        if let Some(g) = &mut self.gentle {
            let effects = g.wipe_done();
            self.map_leave(effects, &mut fx);
        }
        fx
    }

    fn map_leave(&mut self, effects: Vec<LeaveEffect>, fx: &mut Vec<FlowEffect>) {
        for e in effects {
            match e {
                LeaveEffect::ShowCover => fx.push(FlowEffect::ShowCover(COVER_TEXT.to_owned())),
                LeaveEffect::CloseView => fx.push(FlowEffect::CloseView),
                LeaveEffect::Wipe(h) => fx.push(FlowEffect::Wipe(h)),
                LeaveEffect::StartTimer(s) => fx.push(FlowEffect::StartTimer(FlowTimer::Gentle, s)),
                LeaveEffect::CancelTimer => fx.push(FlowEffect::CancelTimer(FlowTimer::Gentle)),
                LeaveEffect::Finished => self.complete_leave(fx),
            }
        }
    }

    fn start_gentle(&mut self, fx: &mut Vec<FlowEffect>) {
        let store = self
            .store
            .take()
            .expect("the marker store is free until the first leave");
        let mut g = GentleLeave::new(store);
        let effects = g
            .begin(&self.attempt_id, &self.wipe_hosts, now_seconds())
            .expect("a new leave begins");
        self.gentle = Some(g);
        self.map_leave(effects, fx);
    }

    fn begin_leave(&mut self, reason: &str, fx: &mut Vec<FlowEffect>) {
        if self.leaving {
            return;
        }
        self.leaving = true;
        self.leave_reason = reason.to_owned();
        self.leave_kind = LeaveKind::Normal;
        self.sheet = None;
        self.cancel_auto_quit(fx);
        self.stop_time_up(fx);
        self.start_gentle(fx);
        if self.self_started() {
            fx.push(FlowEffect::SelfStartedLeaving);
        }
    }

    fn complete_leave(&mut self, fx: &mut Vec<FlowEffect>) {
        self.leaving = false;
        if let Some(g) = self.gentle.take() {
            self.store = Some(g.into_store());
        }
        if self.self_started() {
            fx.push(FlowEffect::SelfStartedLeft);
        } else if self.leave_kind == LeaveKind::Abort {
            fx.push(FlowEffect::AbortCompleted);
        } else {
            fx.push(FlowEffect::LeaveCompleted(self.leave_reason.clone()));
        }
    }

    /// Exit code or teacher release: gentle, then back to the student page (not an exam finish).
    pub fn abort(&mut self) -> Vec<FlowEffect> {
        let mut fx = Vec::new();
        if self.leaving {
            self.leave_kind = LeaveKind::Abort;
            return fx;
        }
        self.leaving = true;
        self.leave_kind = LeaveKind::Abort;
        self.sheet = None;
        self.cancel_auto_quit(&mut fx);
        self.stop_time_up(&mut fx);
        self.start_gentle(&mut fx);
        fx
    }

    /// The view is going away: stop every timer. The marker stays on disk.
    pub fn dispose(&mut self) -> Vec<FlowEffect> {
        let mut fx = Vec::new();
        self.cancel_auto_quit(&mut fx);
        self.stop_time_up(&mut fx);
        if let Some(g) = &mut self.gentle {
            fx.push(FlowEffect::CancelTimer(FlowTimer::Gentle));
            g.cancel_timer_only();
        }
        fx
    }
}

fn auto_quit_text(aq: &AutoQuit) -> String {
    if aq.action == Action::AskTeacher {
        format!(
            "This looks like the submitted page. Asking your teacher in {} s.",
            aq.left
        )
    } else {
        format!(
            "This looks like the submitted page. Leaving in {} s.",
            aq.left
        )
    }
}

fn now_seconds() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_millis() as f64 / 1000.0)
}

/// At the next start: finish a leave that a crash interrupted. Returns the running leave (drive it
/// with `timer_elapsed` / `wipe_done`; when it reports `Finished`, report the attempt in
/// `recovered_attempt` as left if it is not empty) and its first effects.
pub fn recover_interrupted_leave<S: LeaveMarkerStore>(
    store: S,
) -> Option<(GentleLeave<S>, Vec<LeaveEffect>)> {
    let mut g = GentleLeave::new(store);
    let fx = g.finish_after_crash()?;
    Some((g, fx))
}
