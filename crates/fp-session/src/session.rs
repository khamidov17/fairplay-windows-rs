//! The exam session the shell drives. Sans-IO: every input returns a list of [`Command`]s the
//! shell performs (navigate, lock, unlock, show a dialog, post an event, run JS in the page).
//! The shell feeds back what happened (lock result, preview result, page load, timers).
//!
//! Ports the pure routing of MainWindow.OnWebMessage, HandleLock, HandlePreLock/PreUnlock,
//! PromotePreLock, the held-event queue (OnGuardEvent, RouteEvent, FlushEventQueue,
//! SettleEventQueue) and the buffered Send/FlushPendingSends. Heavy work (the lock hook,
//! website-exam start, seal, update, network) is a command, so nothing here touches the OS.

use fp_core::connect::allowed::normalized_entry;
use fp_core::events::{PageReadiness, Route, keep, page_forwards_without_asking, route};
use serde_json::{Value, json};
use url::Url;

use crate::bridge::{self, InMessage, StudentSession, actions, apply_student, types};
use crate::device_test::{DevicePractice, DeviceTest, EndReason};
use crate::exam_binding::{Exam, ExamBinding};
use crate::homework::HomeworkPanel;
use crate::prelock::{self, PreUnlockReply, Request};

/// Most held guard events; the oldest are dropped first.
pub const EVENT_QUEUE_MAX: usize = 300;
/// Most messages buffered until the page says "hello".
pub const PENDING_SENDS_MAX: usize = 64;

/// What the shell must do. Order matters: perform them in the order returned.
#[derive(Debug, Clone)]
pub enum Command {
    /// Run `bridge::dispatch_script(detail, nonce)` in the exam page.
    SendToPage(Value),
    /// Enqueue a guard event for the server under its own attempt (never another page).
    PostEvent {
        exam: Exam,
        kind: String,
        detail: String,
        time: String,
    },
    CloseBox,
    AbortHomeworkLogin,
    /// A message the Box / homework / remember handlers own (open_box, close_box,
    /// openHomeworkLogin, clearHomeworkLogin, rememberSave/Unlock/Forget).
    Forward(Box<InMessage>),
    /// Answer with the device attestation for this nonce (`AppSession.Attestation`; needs the keys).
    Attest {
        nonce: String,
    },
    /// Start the full-screen preview for `seconds`; answer with [`Session::preview_result`].
    StartPreview {
        seconds: i32,
    },
    EndPreview,
    /// The university practice round trip must return to the home screen.
    RestoreUniversityPractice,
    /// Show the lockdown (hook, desktop); answer with [`Session::lock_result`].
    ExecuteLock,
    /// Show the pre-exam lockdown; `origin_path` is where the lock goes back to
    /// (the shell applies NavigationPolicy). Answer with [`Session::pre_lock_result`].
    ExecutePreLock {
        origin: String,
    },
    /// Run the unlock for a pre-exam lock (DoUnlock(preLock: true)).
    ExecutePreUnlock,
    /// The student/page asked to unlock; `start_retry` keeps retrying until the server agrees.
    RequestUnlock {
        start_retry: bool,
    },
    OpenExternal(Box<InMessage>),
    PromptEmergencyExit,
    RunDeviceCheck,
    Seal(Box<InMessage>),
    Preflight,
    QuitApps,
    InstallUpdate,
    /// `apps` is the raw `allowed_apps` value; `exam_locked` is true when a list may no longer replace
    /// an existing one (locked and not the pre-exam lock).
    UpdateTeacherAllowed {
        apps: Value,
        exam_locked: bool,
    },
    AllowedSitesChanged(Vec<String>),
    /// A parked unlocked browser never stays through a lock.
    WipeSite,
    WriteMarker,
    WritePreLockMarker,
    RemovePreLockMarker,
    ClearPreLockState,
    RestartReporting,
    RestartWatchdogForExam,
    StartWatchdog {
        pre_lock: bool,
    },
    ResetOfflineExit,
    SetRestoreRunOnce,
    BeatNow,
    Log {
        channel: &'static str,
        text: String,
    },
}

#[derive(Clone, Debug)]
struct HeldEvent {
    exam: Option<Exam>,
    lock_session: u64,
    kind: String,
    detail: String,
    time: String,
}

fn bridge_event(h: &HeldEvent) -> Value {
    json!({ "type": types::EVENT, "event": { "type": h.kind, "detail": h.detail, "client_time": h.time } })
}

/// What the shell knows about the page in the web view.
#[derive(Clone, Debug)]
pub struct PageSource {
    pub is_server: bool,
    pub path: String,
}

pub struct Session {
    server: Url,
    version: String,
    pub binding: ExamBinding,
    pub student: StudentSession,
    device_test: DeviceTest,
    practice: DevicePractice,
    readiness: PageReadiness,
    locked: bool,
    pre_locked: bool,
    external_active: bool,
    canvas_active: bool,
    exit_flow_active: bool,
    university_entry: bool,
    university_practice: bool,
    lock_session: u64,
    web_ready: bool,
    page: Option<PageSource>,
    queue: Vec<HeldEvent>,
    pending: Vec<Value>,
    update_version: Option<String>,
    homework_remember: Option<Value>,
    allowed_sites: Vec<String>,
    box_attempt: Option<Option<String>>,
}

fn log(channel: &'static str, text: impl Into<String>) -> Command {
    Command::Log {
        channel,
        text: text.into(),
    }
}

impl Session {
    pub fn new(server: Url, version: impl Into<String>) -> Self {
        Self {
            server,
            version: version.into(),
            binding: ExamBinding::new(),
            student: StudentSession::new(),
            device_test: DeviceTest::new(),
            practice: DevicePractice::new(),
            readiness: PageReadiness::default(),
            locked: false,
            pre_locked: false,
            external_active: false,
            canvas_active: false,
            exit_flow_active: false,
            university_entry: false,
            university_practice: false,
            lock_session: 0,
            web_ready: false,
            page: None,
            queue: Vec::new(),
            pending: Vec::new(),
            update_version: None,
            homework_remember: None,
            allowed_sites: Vec::new(),
            box_attempt: None,
        }
    }

    // ---- state the shell reads ----

    pub fn is_locked(&self) -> bool {
        self.locked
    }
    pub fn is_pre_locked(&self) -> bool {
        self.pre_locked
    }
    pub fn lock_session(&self) -> u64 {
        self.lock_session
    }
    pub fn allowed_sites(&self) -> &[String] {
        &self.allowed_sites
    }
    pub fn queued_events(&self) -> usize {
        self.queue.len()
    }
    pub fn pending_sends(&self) -> usize {
        self.pending.len()
    }
    pub fn device_test(&self) -> &DeviceTest {
        &self.device_test
    }
    pub fn practice(&mut self) -> &mut DevicePractice {
        &mut self.practice
    }
    /// Locked, in a website exam, or in the exit flow (MainWindow.ExamLocked).
    pub fn exam_locked(&self) -> bool {
        self.locked || self.external_active || self.exit_flow_active
    }
    pub fn exam_bound(&self) -> bool {
        self.binding.is_bound()
    }

    // ---- state the shell reports ----

    pub fn set_web_ready(&mut self, ready: bool) {
        self.web_ready = ready;
    }
    pub fn set_page_source(&mut self, page: Option<PageSource>) {
        self.page = page;
    }
    pub fn set_external_active(&mut self, on: bool) {
        self.external_active = on;
    }
    pub fn set_canvas_active(&mut self, on: bool) {
        self.canvas_active = on;
    }
    pub fn set_exit_flow_active(&mut self, on: bool) {
        self.exit_flow_active = on;
    }
    pub fn set_university_entry(&mut self, on: bool) {
        self.university_entry = on;
    }
    pub fn set_university_practice(&mut self, on: bool) {
        self.university_practice = on;
    }
    /// The newer release the exam page may offer, if any (the shell compares versions).
    pub fn set_update_version(&mut self, v: Option<String>) {
        self.update_version = v;
    }
    pub fn set_homework_remember(&mut self, v: Option<Value>) {
        self.homework_remember = v;
    }
    pub fn box_opened(&mut self, attempt: Option<String>) {
        self.box_attempt = Some(attempt);
    }
    pub fn box_closed(&mut self) {
        self.box_attempt = None;
    }
    pub fn navigation_starting(&mut self, id: u64) {
        self.readiness.navigation_starting(id);
    }
    pub fn content_loading(&mut self) {
        self.readiness.content_loading();
    }
    pub fn navigation_completed(&mut self, id: u64) {
        self.readiness.navigation_completed(id);
    }

    fn is_server_url(&self, u: &Url) -> bool {
        u.host_str()
            .is_some_and(|h| Some(h) == self.server.host_str())
            && u.port_or_known_default() == self.server.port_or_known_default()
            && u.scheme() == self.server.scheme()
    }

    // ---- sending ----

    pub fn state_message(&self) -> Value {
        bridge::state(
            self.locked,
            &self.version,
            false,
            self.update_version.as_deref(),
            self.pre_locked,
            self.homework_remember.clone(),
        )
    }

    fn send(&mut self, detail: Value, out: &mut Vec<Command>) {
        if !self.web_ready {
            if self.pending.len() < PENDING_SENDS_MAX {
                self.pending.push(detail);
            }
            return;
        }
        // Never dispatch our internal messages to a third-party site (website exam).
        if self.page.as_ref().is_some_and(|p| !p.is_server) {
            return;
        }
        out.push(Command::SendToPage(detail));
    }

    fn flush_pending(&mut self, out: &mut Vec<Command>) {
        for d in std::mem::take(&mut self.pending) {
            self.send(d, out);
        }
    }

    fn send_state(&mut self, out: &mut Vec<Command>) {
        let s = self.state_message();
        self.send(s, out);
    }

    // ---- page messages ----

    /// One message the page posted. `source` is the address of the frame that posted it.
    pub fn on_page_message(&mut self, json: &str, source: &str, now_ms: i64) -> Vec<Command> {
        let mut out = Vec::new();
        let Some(m) = bridge::parse(json) else {
            return out;
        };
        let action = m.action.as_str();
        if self.university_entry
            && action != actions::STUDENT
            && (!self.university_practice
                || !matches!(
                    action,
                    actions::HELLO
                        | actions::LOG
                        | actions::DEVICE_TEST_START
                        | actions::DEVICE_TEST_LEAVE
                ))
        {
            return out;
        }
        if action != actions::LOG {
            out.push(log(
                "bridge",
                format!("page->app {action} offline={} from={source}", m.offline),
            ));
        }
        // Only the exam server's own page may drive the lock.
        let origin = match Url::parse(source) {
            Ok(u) if self.is_server_url(&u) => u,
            _ => {
                out.push(log(
                    "bridge",
                    format!("REJECTED {action} from foreign origin {source}"),
                ));
                return out;
            }
        };
        if HomeworkPanel::closes_on(Some(action)) {
            out.push(Command::AbortHomeworkLogin);
        }
        let closes_always = matches!(
            action,
            actions::PRE_LOCK
                | actions::OPEN_EXTERNAL
                | actions::DEVICE_TEST_START
                | actions::UNLOCK
                | actions::SEAL
        );
        let other_attempt = matches!(action, actions::LOCK | actions::SESSION)
            && self
                .box_attempt
                .as_ref()
                .is_some_and(|a| a.as_deref() != m.attempt_id.as_deref());
        if closes_always || other_attempt {
            self.close_box(&mut out);
        }

        match action {
            actions::OPEN_BOX
            | actions::CLOSE_BOX
            | actions::OPEN_HOMEWORK_LOGIN
            | actions::CLEAR_HOMEWORK_LOGIN
            | actions::REMEMBER_SAVE
            | actions::REMEMBER_UNLOCK
            | actions::REMEMBER_FORGET => out.push(Command::Forward(Box::new(m))),
            actions::STUDENT => {
                // Memory only; the server page's own origin passed the check above.
                match serde_json::from_str::<Value>(&m.raw_json) {
                    Ok(body) => {
                        apply_student(&body, true, &self.student);
                    }
                    Err(_) => self.student.clear(),
                }
            }
            actions::HELLO => {
                self.send_state(&mut out);
                self.flush_pending(&mut out);
            }
            actions::FLUSH_EVENTS => self.flush_event_queue(true, &mut out),
            actions::FILE_REFUSED => {
                if self.locked {
                    self.send(
                        json!({ "type": actions::FILE_REFUSED, "reason": "locked" }),
                        &mut out,
                    );
                }
            }
            actions::ATTEST => out.push(Command::Attest {
                nonce: m.nonce.clone().unwrap_or_default(),
            }),
            actions::DEVICE_TEST_START => self.device_test_start(&m, now_ms, &mut out),
            actions::DEVICE_TEST_LEAVE => self.end_device_test(EndReason::Leave, &mut out),
            actions::SESSION => {
                self.end_device_test(EndReason::Leave, &mut out);
                if self
                    .binding
                    .set_exam(
                        m.attempt_id.as_deref(),
                        m.token.as_deref(),
                        m.session.as_deref(),
                    )
                    .accepted()
                {
                    self.update_teacher_allowed(&m, false, &mut out);
                    self.update_allowed_sites(&m, &mut out);
                    if self.locked && self.pre_locked {
                        self.promote_pre_lock(&mut out);
                    } else if self.locked {
                        out.push(Command::WriteMarker);
                    }
                }
            }
            actions::LOCK => {
                self.end_device_test(EndReason::Leave, &mut out);
                self.handle_lock(&m, &mut out);
            }
            actions::PRE_LOCK => {
                self.end_device_test(EndReason::Leave, &mut out);
                self.handle_pre_lock(&m, &origin, &mut out);
            }
            actions::PRE_UNLOCK => self.handle_pre_unlock(&mut out),
            actions::OPEN_EXTERNAL => {
                self.end_device_test(EndReason::Leave, &mut out);
                out.push(Command::OpenExternal(Box::new(m)));
            }
            actions::UNLOCK => out.push(Command::RequestUnlock { start_retry: true }),
            actions::EXIT_PROMPT => out.push(Command::PromptEmergencyExit),
            actions::CHECK_DEVICE => out.push(Command::RunDeviceCheck),
            actions::SEAL => out.push(Command::Seal(Box::new(m))),
            actions::PREFLIGHT => {
                self.update_teacher_allowed(&m, false, &mut out);
                out.push(Command::Preflight);
            }
            actions::QUIT_APPS => {
                self.end_device_test(EndReason::Leave, &mut out);
                self.update_teacher_allowed(&m, false, &mut out);
                out.push(Command::QuitApps);
            }
            actions::INSTALL_UPDATE => out.push(Command::InstallUpdate),
            _ => {}
        }
        out
    }

    fn close_box(&mut self, out: &mut Vec<Command>) {
        out.push(Command::CloseBox);
        self.box_attempt = None;
    }

    fn update_teacher_allowed(&self, m: &InMessage, require_entries: bool, out: &mut Vec<Command>) {
        let Some(apps) = &m.allowed_apps else { return };
        if require_entries && !apps.as_array().is_some_and(|a| !a.is_empty()) {
            return;
        }
        out.push(Command::UpdateTeacherAllowed {
            apps: apps.clone(),
            // The pre-exam lock counts as "before the lock": the exam lock message still sets the list.
            exam_locked: self.locked && !self.pre_locked,
        });
    }

    /// A message without the key leaves the list as it is; an explicit `[]` means none.
    fn update_allowed_sites(&mut self, m: &InMessage, out: &mut Vec<Command>) {
        let Some(raw) = &m.allowed_sites else { return };
        let mut sites: Vec<String> = Vec::new();
        for s in raw.iter().filter_map(|s| normalized_entry(s)) {
            if !sites.contains(&s) {
                sites.push(s);
            }
        }
        if sites == self.allowed_sites {
            return;
        }
        out.push(log(
            "lock",
            format!(
                "allowed websites: {}",
                if sites.is_empty() {
                    "(none)".into()
                } else {
                    sites.join(", ")
                }
            ),
        ));
        self.allowed_sites = sites.clone();
        out.push(Command::AllowedSitesChanged(sites));
    }

    // ---- device test ----

    fn device_test_start(&mut self, m: &InMessage, now_ms: i64, out: &mut Vec<Command>) {
        if self.university_practice && self.device_test.is_running() {
            out.push(log(
                "devicetest",
                "page start message: preview already running, confirmed",
            ));
            let msg = bridge::device_test_message(true, None, self.device_test.remaining(now_ms));
            self.send(msg, out);
            return;
        }
        self.start_device_preview(m.seconds, now_ms, out);
    }

    /// Also used by the shell when the practice round trip starts the preview itself.
    pub fn start_device_preview(
        &mut self,
        seconds: Option<i32>,
        now_ms: i64,
        out: &mut Vec<Command>,
    ) {
        let exam_active = self.exam_locked() || self.binding.is_bound() || self.pre_locked;
        let website = self.external_active || self.canvas_active;
        if !self
            .device_test
            .try_start(now_ms, seconds, true, exam_active, website)
        {
            out.push(log(
                "devicetest",
                format!(
                    "refused: running={} examActive={exam_active} website={website}",
                    self.device_test.is_running()
                ),
            ));
            let msg = bridge::device_test_message(false, Some(EndReason::Refused), 0);
            self.send(msg, out);
            if !self.device_test.is_running() {
                out.push(Command::RestoreUniversityPractice);
            }
            return;
        }
        out.push(Command::StartPreview {
            seconds: self.device_test.seconds(),
        });
    }

    /// The shell tried to show the preview. `ok == false` ends the test as an error.
    pub fn preview_result(&mut self, ok: bool, now_ms: i64) -> Vec<Command> {
        let mut out = Vec::new();
        if ok {
            let msg = bridge::device_test_message(true, None, self.device_test.remaining(now_ms));
            self.send(msg, &mut out);
        } else if self.device_test.end() {
            out.push(Command::EndPreview);
            let msg = bridge::device_test_message(false, Some(EndReason::Error), 0);
            self.send(msg, &mut out);
            out.push(Command::RestoreUniversityPractice);
        }
        out
    }

    pub fn end_device_test_now(&mut self, reason: EndReason) -> Vec<Command> {
        let mut out = Vec::new();
        self.end_device_test(reason, &mut out);
        out
    }

    fn end_device_test(&mut self, reason: EndReason, out: &mut Vec<Command>) {
        if self.device_test.end() {
            out.push(Command::EndPreview);
            let msg = bridge::device_test_message(false, Some(reason), 0);
            self.send(msg, out);
        }
    }

    /// A once-a-second (or finer) timer tick: the preview ends by itself when its time is up.
    pub fn tick(&mut self, now_ms: i64) -> Vec<Command> {
        let mut out = Vec::new();
        if self.device_test.expire(now_ms) {
            out.push(Command::EndPreview);
            let msg = bridge::device_test_message(false, Some(EndReason::Timeout), 0);
            self.send(msg, &mut out);
        }
        out
    }

    // ---- lock ----

    fn is_offline_start(m: &InMessage) -> bool {
        m.offline && m.attempt_id.is_none() && m.session.is_none()
    }

    fn lock_failed(&mut self, reason: &str, out: &mut Vec<Command>) {
        self.send(json!({ "type": types::LOCK_FAILED, "reason": reason }), out);
    }

    fn handle_lock(&mut self, m: &InMessage, out: &mut Vec<Command>) {
        if self.locked && self.pre_locked {
            // The start code was right: keep the lock in force and attach the session.
            let offline = Self::is_offline_start(m);
            if offline {
                self.binding.clear_exam();
                // clear_exam drops the lock binding; the lock itself is still in force
            } else if !self
                .binding
                .set_exam(
                    m.attempt_id.as_deref(),
                    m.token.as_deref(),
                    m.session.as_deref(),
                )
                .accepted()
            {
                self.lock_failed("bad_session", out);
                return;
            }
            out.push(log(
                "lock",
                format!("lock requested in the pre-exam lock (offlineStart={offline})"),
            ));
            self.update_teacher_allowed(m, false, out);
            self.update_allowed_sites(m, out);
            self.promote_pre_lock(out);
            self.send(json!({ "type": types::LOCKED }), out);
            return;
        }
        if !self.locked && self.pre_locked {
            self.clear_pre_lock(out);
        }
        if self.locked {
            if !self.binding.accepts_relock(m.attempt_id.as_deref()) {
                out.push(log(
                    "lock",
                    "lock requested for another attempt while locked: refused",
                ));
                self.lock_failed("bad_session", out);
                return;
            }
            // Already locked: acknowledge, never clear the session. A lock that names the locked
            // attempt with a NEW session updates our copy (the sample exam rotates it).
            let relock_offline = Self::is_offline_start(m);
            if !relock_offline
                && m.session.is_some()
                && self
                    .binding
                    .set_exam(
                        m.attempt_id.as_deref(),
                        m.token.as_deref(),
                        m.session.as_deref(),
                    )
                    .accepted()
            {
                out.push(Command::WriteMarker);
            }
            out.push(log(
                "lock",
                "lock requested while already locked: acknowledged",
            ));
            self.update_teacher_allowed(m, false, out);
            self.update_allowed_sites(m, out);
            self.send(json!({ "type": types::LOCKED }), out);
            return;
        }
        let offline_start = Self::is_offline_start(m);
        // An offline-start lock begins with NO attempt bound: no stale session.
        if offline_start {
            self.binding.clear_exam();
        } else if !self
            .binding
            .set_exam(
                m.attempt_id.as_deref(),
                m.token.as_deref(),
                m.session.as_deref(),
            )
            .accepted()
        {
            self.lock_failed("bad_session", out);
            return;
        }
        out.push(log(
            "lock",
            format!("lock requested (offlineStart={offline_start})"),
        ));
        self.update_teacher_allowed(m, false, out);
        self.update_allowed_sites(m, out);
        self.lock_session += 1; // events of this lock never reach an earlier or later one
        out.push(Command::WipeSite);
        out.push(Command::ExecuteLock);
    }

    /// The shell ran [`Command::ExecuteLock`].
    pub fn lock_result(&mut self, ok: bool) -> Vec<Command> {
        let mut out = Vec::new();
        if ok {
            self.locked = true;
            self.binding.begin_lock();
            out.extend([
                log("lock", "LOCKED ok"),
                Command::ResetOfflineExit,
                Command::SetRestoreRunOnce,
                Command::WriteMarker,
                Command::StartWatchdog { pre_lock: false },
                Command::BeatNow,
            ]);
            self.send(json!({ "type": types::LOCKED }), &mut out);
        } else {
            out.push(log("lock", "LOCK FAILED (hook)"));
            self.lock_failed("hook", &mut out);
        }
        out
    }

    fn handle_pre_lock(&mut self, m: &InMessage, origin: &Url, out: &mut Vec<Command>) {
        match prelock::on_pre_lock(self.locked, self.pre_locked) {
            Request::AlreadyPreLocked => {
                out.push(log(
                    "lock",
                    "prelock requested while pre-locked: acknowledged",
                ));
                self.send(json!({ "type": types::LOCKED, "prelock": true }), out);
                return;
            }
            Request::AlreadyExamLocked => {
                out.push(log(
                    "lock",
                    "prelock requested while locked for an exam: lock unchanged",
                ));
                self.send(json!({ "type": types::LOCKED, "prelock": false }), out);
                return;
            }
            Request::LockNow => {}
        }
        // As an offline-start lock: no attempt bound, no stale session, no beat.
        self.binding.clear_exam();
        // A list sent with it applies as with the lock message; otherwise the "preflight" one stays.
        self.update_teacher_allowed(m, true, out);
        self.update_allowed_sites(m, out);
        out.push(log("lock", "pre-exam lock requested"));
        // Marker first: a crash right after the lock engages is recognised as a pre-exam lock.
        out.push(Command::WritePreLockMarker);
        // Set before locking: the events it raises belong to no attempt and are not sent anywhere.
        self.pre_locked = true;
        self.lock_session += 1;
        out.push(Command::WipeSite);
        out.push(Command::ExecutePreLock {
            origin: origin.to_string(),
        });
    }

    /// The shell ran [`Command::ExecutePreLock`].
    pub fn pre_lock_result(&mut self, ok: bool) -> Vec<Command> {
        let mut out = Vec::new();
        if ok {
            self.locked = true;
            out.extend([
                log("lock", "PRE-LOCKED ok"),
                Command::ResetOfflineExit,
                Command::SetRestoreRunOnce,
                Command::StartWatchdog { pre_lock: true },
            ]);
            self.send(json!({ "type": types::LOCKED, "prelock": true }), &mut out);
        } else {
            out.push(log("lock", "PRE-LOCK FAILED (hook)"));
            self.clear_pre_lock(&mut out);
            self.lock_failed("hook", &mut out);
        }
        out
    }

    fn clear_pre_lock(&mut self, out: &mut Vec<Command>) {
        self.pre_locked = false;
        out.push(Command::ClearPreLockState);
        out.push(Command::RemovePreLockMarker);
    }

    fn handle_pre_unlock(&mut self, out: &mut Vec<Command>) {
        match prelock::on_pre_unlock(
            self.locked,
            self.pre_locked,
            self.binding.is_bound(),
            self.external_active,
        ) {
            PreUnlockReply::NotLocked => {
                if self.pre_locked {
                    self.clear_pre_lock(out);
                }
                out.push(log("lock", "preunlock while not locked: unlocked"));
                self.send(json!({ "type": types::UNLOCKED }), out);
                self.send_state(out);
            }
            PreUnlockReply::Refuse => {
                out.push(log(
                    "lock",
                    format!(
                        "preunlock refused (locked={} prelock={} bound={})",
                        self.locked,
                        self.pre_locked,
                        self.binding.is_bound()
                    ),
                ));
                self.send(json!({ "type": types::PRE_UNLOCK_REFUSED }), out);
            }
            PreUnlockReply::Unlock => {
                out.push(log("lock", "preunlock: leaving the pre-exam lock"));
                out.push(Command::ExecutePreUnlock);
            }
        }
    }

    /// The shell finished [`Command::ExecutePreUnlock`]: the lock is gone.
    pub fn pre_unlock_done(&mut self) -> Vec<Command> {
        let mut out = Vec::new();
        self.locked = false;
        self.clear_pre_lock(&mut out);
        self.send(json!({ "type": types::UNLOCKED }), &mut out);
        self.send_state(&mut out);
        out
    }

    /// The pre-exam lock becomes the exam lock (kept as is).
    fn promote_pre_lock(&mut self, out: &mut Vec<Command>) {
        self.pre_locked = false; // first: from here on every event is the exam's
        out.push(Command::ClearPreLockState);
        out.push(log("lock", "pre-exam lock -> exam lock (lock kept)"));
        out.push(Command::RestartReporting);
        self.binding.begin_lock(); // freeze the attempt this lock is bound to
        out.push(Command::ResetOfflineExit);
        out.push(Command::SetRestoreRunOnce);
        out.push(Command::WriteMarker); // before removing prelock.marker: a crash in between is an exam lock
        out.push(Command::RemovePreLockMarker);
        out.push(Command::RestartWatchdogForExam);
        out.push(Command::BeatNow);
    }

    /// The exam lock ended (DoUnlock finished): everything bound to the exam is released.
    pub fn unlocked(&mut self) -> Vec<Command> {
        let mut out = Vec::new();
        self.binding.clear_exam();
        self.locked = false;
        self.pre_locked = false;
        self.external_active = false;
        self.canvas_active = false;
        self.exit_flow_active = false;
        if !self.allowed_sites.is_empty() {
            self.allowed_sites.clear();
            out.push(Command::AllowedSitesChanged(Vec::new()));
        }
        self.send(json!({ "type": types::UNLOCKED }), &mut out);
        out
    }

    /// A website exam: attach the attempt from the open-external message (after the generic
    /// website-exam gate). Answers `externalFailed` when the session data is malformed.
    pub fn attach_external(&mut self, m: &InMessage) -> Vec<Command> {
        let mut out = Vec::new();
        if !self
            .binding
            .set_exam(
                m.attempt_id.as_deref(),
                m.token.as_deref(),
                m.session.as_deref(),
            )
            .accepted()
        {
            self.send(
                json!({ "type": types::EXTERNAL_FAILED, "reason": "bad_session" }),
                &mut out,
            );
        }
        out
    }

    /// Any message of the shell's own (not from the page), buffered like the rest until "hello".
    pub fn send_to_page(&mut self, detail: Value) -> Vec<Command> {
        let mut out = Vec::new();
        self.send(detail, &mut out);
        out
    }

    // ---- guard events ----

    /// A guard event (focus lost, forbidden app, ...). `time` is the server-clock ISO time at raising.
    pub fn on_guard_event(&mut self, kind: &str, detail: &str, time: &str) -> Vec<Command> {
        let mut out = vec![log("guard", format!("{kind}: {detail}"))];
        // The pre-exam lock has no attempt: its events go nowhere. Read at the call, so an event
        // raised before the exam lock took over is never sent after it.
        if self.pre_locked && !self.external_active {
            return out;
        }
        // Tagged now: by the time it is routed the exam may be cleared or another one bound.
        let held = HeldEvent {
            exam: self.binding.current().cloned(),
            lock_session: self.lock_session,
            kind: kind.to_owned(),
            detail: detail.to_owned(),
            time: time.to_owned(),
        };
        if !keep(
            held.exam.as_ref().map(|e| e.attempt_id.as_str()),
            self.locked || self.external_active,
        ) {
            out.push(log(
                "guard",
                format!("{kind}: not sent (no attempt, not locked)"),
            ));
            return out;
        }
        self.route_event(held, &mut out);
        out
    }

    fn route_of(&self, h: &HeldEvent) -> Route {
        route(
            h.exam.as_ref().map(|e| e.attempt_id.as_str()),
            h.lock_session,
            self.binding.current().map(|e| e.attempt_id.as_str()),
            self.lock_session,
        )
    }

    fn post(held: &HeldEvent, exam: Exam, out: &mut Vec<Command>) {
        out.push(Command::PostEvent {
            exam,
            kind: held.kind.clone(),
            detail: held.detail.clone(),
            time: held.time.clone(),
        });
    }

    fn route_event(&mut self, held: HeldEvent, out: &mut Vec<Command>) {
        match self.route_of(&held) {
            Route::Drop => {
                out.push(log(
                    "guard",
                    format!("{}: dropped (its lock has ended)", held.kind),
                ));
                return;
            }
            Route::Server => {
                // its own attempt, never another page
                if let Some(exam) = held.exam.clone() {
                    Self::post(&held, exam, out);
                }
                return;
            }
            Route::Page => {}
        }
        if self.external_active {
            // The website exam's page never forwards events: anything still held goes up now too.
            self.settle_event_queue(true, out);
            if let Some(cur) = self.binding.current().cloned() {
                Self::post(&held, cur, out);
            }
            return;
        }
        let ready = self.readiness.ready();
        let forwards = self
            .page
            .as_ref()
            .is_some_and(|p| p.is_server && (ready || page_forwards_without_asking(&p.path)));
        if forwards {
            if !self.queue.is_empty() {
                self.flush_event_queue(ready, out);
            }
            self.send(bridge_event(&held), out);
        } else {
            self.queue.push(held);
            if self.queue.len() > EVENT_QUEUE_MAX {
                let extra = self.queue.len() - EVENT_QUEUE_MAX;
                self.queue.drain(..extra);
            }
        }
    }

    fn flush_event_queue(&mut self, mark_ready: bool, out: &mut Vec<Command>) {
        self.readiness.set_ready(mark_ready);
        for h in std::mem::take(&mut self.queue) {
            match self.route_of(&h) {
                Route::Page => self.send(bridge_event(&h), out),
                Route::Server => {
                    if let Some(exam) = h.exam.clone() {
                        Self::post(&h, exam, out);
                    }
                }
                Route::Drop => out.push(log(
                    "guard",
                    format!("{}: dropped (its lock has ended)", h.kind),
                )),
            }
        }
    }

    /// Settle held events without a page: server-bound ones go up, page-bound ones are posted
    /// under the current exam (`post_page_events`) or kept.
    pub fn settle_event_queue(&mut self, post_page_events: bool, out: &mut Vec<Command>) {
        for h in std::mem::take(&mut self.queue) {
            match self.route_of(&h) {
                Route::Page => match (post_page_events, self.binding.current().cloned()) {
                    (true, Some(cur)) => Self::post(&h, cur, out),
                    _ => self.queue.push(h),
                },
                Route::Server => {
                    if let Some(exam) = h.exam.clone() {
                        Self::post(&h, exam, out);
                    }
                }
                Route::Drop => out.push(log(
                    "guard",
                    format!("{}: dropped (its lock has ended)", h.kind),
                )),
            }
        }
    }
}
