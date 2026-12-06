//! Flow module `server`: the managed (v1) exam-server page flow. The exam server's own pages run in a
//! `ServerPage` view; the page talks to the app over the bridge, `fp_session::Session` decides what each
//! message means and this module performs every command it returns.
//!
//! # Managed flow notes
//!
//! * **Who owns what.** `ServerState` holds the `Session` (`pub(crate) session`, also used by the website,
//!   Canvas and Box flows), the `ManagedSession` of `fp-core` (signed beats, offline key, hand-in check,
//!   exit code), the event outbox, the sealed answers on disk and the offline-exit challenge. The lock itself
//!   belongs to `lockctl`: this flow calls `begin_lock` (the helper answers ready first), `promote_lock`
//!   (pre-exam lock becomes the exam lock without unlocking) and `release_lock` with a named reason.
//! * **The only ways out of the lock** are `release_lock` after (a) a hand-in answer whose `ReleasePermit`
//!   `ManagedSession::accepts_release` confirmed (signed when the build requires signed verdicts), (b) an
//!   invigilator exit code the server accepted (same permit rule), (c) the offline code the app verified
//!   against the exam key, (d) the student leaving a pre-exam lock (no exam existed). Nothing else unlocks;
//!   `App::shutdown` never does.
//! * **Beats** go out every 5 s while the exam lock is held (signed, with the lock's `check_summary`), the
//!   offline key is fetched while locked, a beat that says `submitted` (or the session is gone, at most every
//!   10 s) starts the signed hand-in check; an unconfirmed check is retried every 3 s until it confirms.
//! * **Events** go through `Session::on_guard_event` (held, routed or dropped by lock generation) into the
//!   outbox (`api/student/attempts/{id}/events`, one durable store, token refreshed after a 401 from the
//!   bound attempt's current token).
//! * **Markers** (`locked.marker`, `prelock.marker`, `unlock.clean`) are written through `ports.state` in the
//!   C# `LockMarker` format. The marker is written before the lock engages (pre-exam) or right after it
//!   (exam), the signed clean-unlock sentinel is written before the marker is removed on an authorised unlock.
//! * **Startup** (`server_resume_marker`): a `locked.marker` left by a dead run is reported once
//!   (`previous_run_killed`, through the outbox) and removed; a `prelock.marker` is removed silently. A managed
//!   exam is never locked again by the app after a crash (only the native OJ exam is); the watchdog restores
//!   the machine and the student starts again from the exam page.
//! * **Gaps** (no port for them): the VM check of the preflight, the "owner of the marker still runs" check of
//!   a second instance, the Windows RunOnce restore entry (`SetRestoreRunOnce`, the helper restores) and the
//!   network probe of "Check this PC". `StartWatchdog` and `RestartWatchdogForExam` only clear a stale
//!   clean-unlock sentinel: `lockctl::begin_lock` already started the helper before any effect.

use crate::api::*;
use crate::app::App;
use crate::config::{APP_VERSION, AppConfig};
use crate::lockctl::LockOwner;
use crate::ports::{BoxedOutbox, Ports};
use fp_core::managed_session::ManagedSession;
use fp_core::outbox::Outbox;
use fp_core::process_policy::{AllowedApps, TeacherAllowedApps};
use fp_modes::mode::{LockPhase, ModePolicy, NOTICE_NOT_ALLOWED};
use fp_modes::navigation;
use fp_session::bridge::{self, actions, types};
use fp_session::device_test::{self, EndReason, PracticeVerdict};
use fp_session::exit::OfflineExit;
use fp_session::session::{Command, PageSource, Session};
use rand_core::{OsRng, RngCore};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use url::Url;

pub(crate) use crate::server_net::SealedRecord;

type KeyFn = Box<dyn Fn() -> Option<Vec<u8>> + Send>;
type NowFn = Box<dyn Fn() -> Instant + Send>;

/// Event kinds this flow raises itself (the shared ones come from the lockdown crate).
pub(crate) mod kinds {
    pub const BLOCKED_NAVIGATION: &str = "blocked_navigation";
    pub const PREVIOUS_RUN_KILLED: &str = "previous_run_killed";
    pub const OFFLINE_EXIT: &str = "offline_exit";
    pub const OFFLINE_EXIT_REJECTED: &str = "offline_exit_rejected";
    pub const ANSWERS_SEALED: &str = "client_answers_sealed";
    pub const SEALED_UPLOADED: &str = "client_sealed_uploaded";
    pub const CLOCK_SKEW: &str = "client_clock_skew";
    pub const WEBVIEW_PROCESS_FAILED: &str = "win_webview_process_failed";
}

/// How long the test page may take to start the preview before the round trip is given up.
const PRACTICE_PATIENCE: Duration = Duration::from_secs(20);

/// The state of this flow, owned by `App`.
pub(crate) struct ServerState {
    /// The exam session the page drives. Shared with the website, Canvas and Box flows.
    pub(crate) session: Session,
    pub(crate) managed: Option<ManagedSession>,
    /// `managed` has the exam `session.binding` holds.
    pub(crate) managed_bound: bool,
    pub(crate) beat_pending: Option<fp_core::managed_session::RequestId>,
    /// The per-launch bridge nonce stamped on every app-to-page message.
    pub(crate) nonce: String,
    /// The page view this flow currently shows.
    pub(crate) view: Option<ViewId>,
    /// The page view is on the screen (opened from the start page, with a way back).
    pub(crate) foreground: bool,
    pub(crate) pre_lock_exam: Option<String>,
    pub(crate) teacher: TeacherAllowedApps,
    pub(crate) outbox: Option<Outbox<BoxedOutbox>>,
    pub(crate) outbox_busy: bool,
    pub(crate) marker_recovery_pending: bool,
    pub(crate) marker_recovery_timer: Option<crate::app::TimerId>,
    pub(crate) offline: OfflineExit<KeyFn, NowFn>,
    /// The exam key the offline exit verifies against (a copy of `ManagedSession::offline_key`).
    pub(crate) offline_key: Arc<Mutex<Option<Vec<u8>>>>,
    pub(crate) unlock_busy: bool,
    /// The next silent hand-in retry while the student waits for the server to agree.
    pub(crate) retry_next: Option<Duration>,
    pub(crate) exit_dialog: Option<crate::api::DialogId>,
    pub(crate) exit_busy: bool,
    pub(crate) last_gone_check: Option<Duration>,
    pub(crate) last_approval: Option<String>,
    pub(crate) sealed: Vec<SealedRecord>,
    pub(crate) sealed_available: bool,
    pub(crate) upload_busy: bool,
    pub(crate) upload_next: Duration,
    /// A response carried the server's `Date` (the seal says whether its time is the server's).
    pub(crate) clock_seen: bool,
    pub(crate) preflight_busy: bool,
    pub(crate) quit_busy: bool,
    pub(crate) check_busy: bool,
    /// The token of the running "Test my device" round trip.
    pub(crate) practice_token: i32,
}

impl ServerState {
    pub(crate) fn new(cfg: &AppConfig, ports: &Ports) -> Self {
        let device = ports.identity.device_id();
        let offline_key: Arc<Mutex<Option<Vec<u8>>>> = Arc::new(Mutex::new(None));
        let cell = offline_key.clone();
        let key_fn: KeyFn = Box::new(move || cell.lock().ok().and_then(|key| key.clone()));
        let clock = ports.clock.clone();
        let base = Instant::now();
        let now_fn: NowFn = Box::new(move || base + clock.mono());
        let mut nonce = [0u8; 16];
        OsRng.fill_bytes(&mut nonce);
        let sealed = crate::server_net::load_sealed(ports);
        let sealed_available = sealed.is_ok();
        Self {
            session: Session::new(cfg.server_url().clone(), APP_VERSION),
            managed: cfg.managed_session(&device).ok(),
            managed_bound: false,
            beat_pending: None,
            nonce: hex::encode(nonce),
            view: None,
            foreground: false,
            pre_lock_exam: None,
            teacher: TeacherAllowedApps::default(),
            outbox: ports
                .stores
                .outbox()
                .ok()
                .and_then(|store| Outbox::open(BoxedOutbox(store)).ok()),
            outbox_busy: false,
            marker_recovery_pending: false,
            marker_recovery_timer: None,
            offline: OfflineExit::with_clock(key_fn, None, now_fn),
            offline_key,
            unlock_busy: false,
            retry_next: None,
            exit_dialog: None,
            exit_busy: false,
            last_gone_check: None,
            last_approval: None,
            sealed: sealed.unwrap_or_default(),
            sealed_available,
            upload_busy: false,
            upload_next: Duration::ZERO,
            clock_seen: false,
            preflight_busy: false,
            quit_busy: false,
            check_busy: false,
            practice_token: 0,
        }
    }
}

pub(crate) fn is_server(cfg: &AppConfig, url: &Url) -> bool {
    let server = cfg.server_url();
    url.host_str()
        .is_some_and(|host| Some(host) == server.host_str())
        && url.port_or_known_default() == server.port_or_known_default()
        && url.scheme() == server.scheme()
}

/// `2026-12-01T10:00:00.123Z`: the server-clock time stamped on an event.
pub(crate) fn iso(ms: i64) -> String {
    let at = time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
        .unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        at.year(),
        u8::from(at.month()),
        at.day(),
        at.hour(),
        at.minute(),
        at.second(),
        at.millisecond()
    )
}

/// At most `max` bytes, cut on a character boundary.
pub(crate) fn clip(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

fn block(notice: &str) -> NavDecision {
    NavDecision::Block {
        notice: notice.to_owned(),
    }
}

impl App {
    pub(crate) fn srv_ms(&self) -> u64 {
        u64::try_from(self.now().as_millis()).unwrap_or(u64::MAX)
    }

    fn srv_ms_i64(&self) -> i64 {
        i64::try_from(self.now().as_millis()).unwrap_or(i64::MAX)
    }

    /// The exam page's view: the one this flow shows, opened on demand.
    pub(crate) fn server_view(&mut self) -> ViewId {
        if let Some(view) = self.srv.view
            && self.views.contains_key(&view)
        {
            return view;
        }
        let view = self.open_view(ViewKind::ServerPage, ProfileKind::Shared);
        self.srv.view = Some(view);
        self.srv.session.set_web_ready(false);
        self.srv.session.set_page_source(None);
        view
    }

    /// Whether the exam server's page may show `path` now (the pre-exam and exam lock keep the student on
    /// the attempt's own pages).
    fn server_phase(&self) -> LockPhase {
        let session = &self.srv.session;
        if session.is_pre_locked() {
            LockPhase::PreLocked {
                exam_id: self.srv.pre_lock_exam.clone(),
            }
        } else if session.is_locked() {
            LockPhase::Locked {
                attempt_id: session.binding.locked_attempt().map(str::to_owned),
            }
        } else {
            LockPhase::Unlocked
        }
    }

    // ---- events ----

    pub(crate) fn server_event(&mut self, event: &Event) {
        match event {
            Event::ViewReady { view } => {
                self.srv.view = Some(*view);
                self.srv.session.set_web_ready(true);
            }
            Event::ViewFailed { view, reason } => {
                if self.srv.view == Some(*view) {
                    self.srv.view = None;
                    self.srv.foreground = false;
                    self.srv.session.set_web_ready(false);
                }
                self.log("server", format!("the page view failed: {reason}"));
                self.notice("FairPlay could not open the exam page. Try again.", true);
                self.server_end_practice("the page view failed");
            }
            Event::PageMessage { view, json, source } => {
                self.server_page_message(*view, json, source)
            }
            Event::SourceChanged { url, .. } => {
                let page = Url::parse(url).ok().map(|u| PageSource {
                    is_server: is_server(&self.cfg, &u),
                    path: u.path().to_owned(),
                });
                self.srv.session.set_page_source(page);
            }
            Event::ContentLoading { view } => {
                self.srv.session.content_loading();
                self.server_nonce(*view);
            }
            Event::NavigationCompleted {
                view,
                nav_id,
                ok,
                url,
                ..
            } => self.server_loaded(*view, *nav_id, *ok, url),
            Event::TitleChanged { .. } => {}
            Event::ProcessFailed { view, kind } => {
                self.server_end_practice("the page process ended");
                if self.srv.session.exam_locked() {
                    self.server_guard(kinds::WEBVIEW_PROCESS_FAILED, &format!("{kind:?}"));
                    self.view_command(*view, UiCommand::Reload { view: *view });
                }
            }
            Event::Toolbar(action) => self.server_toolbar(action),
            Event::GuardEvent { kind, detail } => {
                if self.srv.session.exam_locked() {
                    self.server_guard(kind, detail);
                }
            }
            Event::EmergencyExit => self.server_prompt_exit(),
            Event::BrowserWindow {
                class,
                owned_by_browser,
                children,
                handle,
            } if self.lock_held() => {
                let children: Vec<&str> = children.iter().map(String::as_str).collect();
                if fp_modes::dialog::should_close(class, *owned_by_browser, &children) {
                    self.emit(UiCommand::CloseWindow { handle: *handle });
                }
            }
            Event::NetworkChanged { available: true } => {
                self.srv.upload_next = Duration::ZERO;
                self.server_flush_outbox();
            }
            _ => {}
        }
    }

    pub(crate) fn server_tick(&mut self) {
        let now = self.srv_ms_i64();
        let commands = self.srv.session.tick(now);
        self.server_run(commands);
        self.server_net_tick();
    }

    /// The bridge nonce of the page (set again on every load: only the server's own top page takes it).
    fn server_nonce(&mut self, view: ViewId) {
        let script = bridge::nonce_script(&self.srv.nonce, self.cfg.server_url());
        self.view_command(view, UiCommand::RunScript { view, script });
    }

    fn server_loaded(&mut self, view: ViewId, nav_id: u64, ok: bool, url: &str) {
        self.srv.session.navigation_completed(nav_id);
        if ok {
            self.server_nonce(view);
        }
        let parsed = Url::parse(url).ok();
        let on_server = parsed.as_ref().is_some_and(|u| is_server(&self.cfg, u));
        let path = parsed.as_ref().map(|u| u.path().to_owned());
        if !self.srv.session.practice().active() {
            return;
        }
        if !ok && !self.srv.session.device_test().is_running() {
            self.server_end_practice("the test page did not load");
            return;
        }
        let running = self.srv.session.device_test().is_running();
        if device_test::practice_starts_preview(true, running, ok, on_server, path.as_deref()) {
            let now = self.srv_ms_i64();
            let mut commands = Vec::new();
            self.srv
                .session
                .start_device_preview(None, now, &mut commands);
            self.server_run(commands);
        } else if !running
            && ok
            && device_test::practice_for_address(true, on_server, path.as_deref())
                == PracticeVerdict::EndToHome
        {
            self.server_end_practice("the wrong page loaded");
        }
    }

    fn server_toolbar(&mut self, action: &ToolbarAction) {
        if !self.srv.foreground || self.srv.session.is_locked() || self.srv.session.exam_bound() {
            return;
        }
        if matches!(action, ToolbarAction::Home | ToolbarAction::Back) {
            self.server_go_home();
        }
    }

    /// Leave the exam server's pages for the start page (never while locked or bound to an exam).
    pub(crate) fn server_go_home(&mut self) {
        if self.srv.session.is_locked() || self.srv.session.exam_bound() {
            return;
        }
        self.server_end_practice("back to the start page");
        self.srv.foreground = false;
        if let Some(view) = self.srv.view.take() {
            self.close_view(view, false);
        }
        self.srv.session.set_web_ready(false);
        self.srv.session.set_page_source(None);
        self.site_show_start(None);
    }

    fn server_page_message(&mut self, view: ViewId, json: &str, source: &str) {
        let parsed = bridge::parse(json);
        if !self.srv.session.exam_locked()
            && parsed.as_ref().is_some_and(|message| {
                matches!(message.action.as_str(), actions::LOCK | actions::PRE_LOCK)
            })
            && fp_core::uri::parse_url(source).is_some_and(|url| is_server(&self.cfg, &url))
            && !self.update_exam_allowed()
        {
            self.server_send(json!({"type":types::LOCK_FAILED,"reason":"update_required"}));
            return;
        }
        self.srv.view = Some(view);
        if bridge::parse(json).is_some_and(|message| message.action == actions::HELLO) {
            self.server_nonce(view);
        }
        let now = self.srv_ms_i64();
        let commands = self.srv.session.on_page_message(json, source, now);
        self.server_sync();
        self.server_run(commands);
    }

    /// The `ManagedSession` follows the exam the `Session` has bound.
    pub(crate) fn server_sync(&mut self) {
        let now = self.srv_ms();
        let current = self.srv.session.binding.current().cloned();
        let srv = &mut self.srv;
        let Some(managed) = srv.managed.as_mut() else {
            return;
        };
        match current {
            Some(exam) => {
                if managed
                    .set_exam(&exam.attempt_id, &exam.token, &exam.session, now)
                    .is_ok()
                {
                    srv.managed_bound = true;
                }
            }
            None => {
                if srv.managed_bound {
                    managed.clear_exam();
                    srv.managed_bound = false;
                }
            }
        }
    }

    // ---- queries ----

    pub(crate) fn server_query(&mut self, _view: ViewId, query: &Query) -> Answer {
        match query {
            Query::Navigation(info) => Answer::Nav(self.server_navigation(info)),
            Query::FrameNavigation { url, .. } => Answer::Allow(self.server_frame_ok(url)),
            Query::Resource { url, kind, .. } => Answer::Allow(match kind {
                ResourceKind::Document => self.server_document_ok(url),
                ResourceKind::Subresource => true,
                ResourceKind::Frame => self.server_frame_ok(url),
            }),
            Query::Permission { origin, kind } if kind == "file-picker" => {
                let from_server =
                    fp_core::uri::parse_url(origin).is_some_and(|url| is_server(&self.cfg, &url));
                Answer::Allow(fp_modes::file_access::picker_allowed(
                    self.lock_held(),
                    from_server,
                ))
            }
            _ => Answer::deny(query),
        }
    }

    fn server_document_ok(&self, url: &str) -> bool {
        if url == "about:blank" {
            return true;
        }
        fp_core::uri::parse_url(url).is_some_and(|url| {
            is_server(&self.cfg, &url)
                && !navigation::is_teacher_path(url.path())
                && (!navigation::is_login_path(url.path()) || self.srv.session.is_locked())
                && ModePolicy::server_page_allowed(&self.server_phase(), url.path())
        })
    }

    /// A frame of the exam page: the server's own, an empty one, or (while locked) a teacher-allowed site.
    fn server_frame_ok(&self, url: &str) -> bool {
        if ModePolicy::server_frame_allowed(url, self.srv.session.allowed_sites()) {
            return true;
        }
        !self.srv.session.is_locked()
            && Url::parse(url)
                .ok()
                .is_some_and(|u| is_server(&self.cfg, &u))
    }

    fn server_navigation(&mut self, info: &NavInfo) -> NavDecision {
        let Ok(url) = Url::parse(&info.url) else {
            return block("");
        };
        if info.url == "about:blank" {
            return NavDecision::Allow;
        }
        if matches!(url.scheme(), "about" | "data") {
            self.server_guard(
                kinds::BLOCKED_NAVIGATION,
                &format!("{}: page", url.scheme()),
            );
            return block("");
        }
        let on_server = is_server(&self.cfg, &url);
        if self.srv.session.practice().active()
            && device_test::practice_for_address(true, on_server, Some(url.path()))
                == PracticeVerdict::EndToHome
        {
            self.server_end_practice(&format!("navigation to {} refused", url.path()));
            return block("");
        }
        if !on_server {
            if self.srv.session.exam_locked() {
                let host = url.host_str().unwrap_or("").to_owned();
                self.server_guard(kinds::BLOCKED_NAVIGATION, &host);
            }
            return block(NOTICE_NOT_ALLOWED);
        }
        let path = url.path().to_owned();
        if navigation::is_login_path(&path) && !self.srv.session.is_locked() {
            // The old start-code screen never shows: the native start page instead.
            self.server_go_home();
            return block("");
        }
        if navigation::is_teacher_path(&path) {
            self.server_guard(kinds::BLOCKED_NAVIGATION, &format!("teacher page {path}"));
            return block("");
        }
        if !ModePolicy::server_page_allowed(&self.server_phase(), &path) {
            self.server_guard(kinds::BLOCKED_NAVIGATION, &format!("left the exam: {path}"));
            return block("");
        }
        self.srv.session.navigation_starting(info.nav_id);
        NavDecision::Allow
    }

    // ---- guard events ----

    /// A guard event of the exam (focus lost, blocked key, forbidden app, ...). Held, routed to the page,
    /// posted to the server or dropped by `Session` according to the lock it belongs to.
    pub(crate) fn server_guard(&mut self, kind: &str, detail: &str) {
        let time = iso(self.p.clock.server_ms());
        let commands = self
            .srv
            .session
            .on_guard_event(kind, &clip(detail, 2000), &time);
        self.server_run(commands);
    }

    /// Send a message to the exam page (buffered until the page said "hello").
    pub(crate) fn server_send(&mut self, detail: Value) {
        let commands = self.srv.session.send_to_page(detail);
        self.server_run(commands);
    }

    // ---- the commands of the session ----

    /// Perform every command `Session` returned, in order.
    pub(crate) fn server_run(&mut self, commands: Vec<Command>) {
        // The pre-exam lock becomes the exam lock: the owner changes before anything else of the batch.
        if commands
            .iter()
            .any(|c| matches!(c, Command::RestartWatchdogForExam))
        {
            self.promote_lock(LockOwner::Managed);
            if let Some(managed) = self.srv.managed.as_mut() {
                let _ = managed.begin_lock();
            }
        }
        for command in commands {
            self.server_command(command);
        }
    }

    fn server_command(&mut self, command: Command) {
        match command {
            Command::SendToPage(detail) => {
                if let Some(view) = self.srv.view.filter(|v| self.views.contains_key(v)) {
                    let script = bridge::dispatch_script(&detail, Some(&self.srv.nonce));
                    self.view_command(view, UiCommand::RunScript { view, script });
                }
            }
            Command::PostEvent {
                exam,
                kind,
                detail,
                time,
            } => self.server_post_event(&exam, &kind, &detail, &time),
            Command::CloseBox => self.box_close(),
            Command::AbortHomeworkLogin => self.homework_abort(),
            Command::Forward(message) => {
                if matches!(
                    message.action.as_str(),
                    actions::OPEN_BOX | actions::CLOSE_BOX
                ) {
                    self.box_forward(&message);
                } else {
                    self.homework_forward(&message);
                }
            }
            Command::Attest { nonce } => self.server_attest(&nonce),
            Command::StartPreview { seconds } => {
                self.log("devicetest", format!("preview for {seconds} s"));
                let ok = self.p.lock.start_preview();
                let now = self.srv_ms_i64();
                let commands = self.srv.session.preview_result(ok, now);
                self.server_run(commands);
            }
            Command::EndPreview => {
                self.p.lock.stop_preview();
                if self.srv.session.practice().active() {
                    self.server_end_practice("the test ended");
                }
            }
            Command::RestoreUniversityPractice => self.server_end_practice("restore"),
            Command::ExecuteLock => self.server_execute_lock(),
            Command::ExecutePreLock { origin } => self.server_execute_pre_lock(&origin),
            Command::ExecutePreUnlock => self.server_pre_unlock(),
            Command::RequestUnlock { start_retry } => self.server_request_unlock(start_retry),
            Command::OpenExternal(message) => self.open_external(*message),
            Command::PromptEmergencyExit => self.server_prompt_exit(),
            Command::RunDeviceCheck => self.server_device_check(),
            Command::Seal(message) => self.server_seal(&message),
            Command::Preflight => self.server_preflight(),
            Command::QuitApps => self.server_quit_apps(),
            Command::InstallUpdate => self.update_install_now(),
            Command::UpdateTeacherAllowed { apps, exam_locked } => {
                let names = AllowedApps::from_value(&apps);
                let list: Vec<String> = names.names().map(str::to_owned).collect();
                if self.srv.teacher.update(names, exam_locked) {
                    self.log("lock", format!("teacher-allowed apps: {}", list.join(", ")));
                    let applied = self.p.lock.teacher_allowed(list, exam_locked);
                    if !applied {
                        self.log("lock", "the lockdown did not take the teacher-allowed list");
                    }
                }
            }
            Command::AllowedSitesChanged(sites) => {
                self.log("lock", format!("allowed websites: {}", sites.len()));
            }
            Command::WipeSite => self.site_wipe(),
            Command::WriteMarker => self.server_write_marker(),
            Command::WritePreLockMarker => self.server_write_pre_marker(),
            Command::RemovePreLockMarker => self.server_remove_marker("prelock.marker"),
            Command::ClearPreLockState => self.srv.pre_lock_exam = None,
            Command::RestartReporting => self.p.lock.restart_reporting(),
            Command::RestartWatchdogForExam => {
                self.log("lock", "the exam lock continues under the same helper");
            }
            Command::StartWatchdog { pre_lock } => {
                // The helper started before the lock took effect (`lockctl::begin_lock`); a clean-unlock
                // sentinel of an earlier lock must not make this one look already released.
                let _ = self.p.state.remove("unlock.clean");
                self.log("lock", format!("helper watches (pre_lock={pre_lock})"));
            }
            Command::ResetOfflineExit => {
                self.srv.offline.reset();
                self.server_refresh_key();
            }
            Command::SetRestoreRunOnce => {
                self.log("lock", "the helper restores the settings after a kill");
            }
            Command::BeatNow => self.server_beat(),
            Command::Log { channel, text } => self.log(channel, text),
        }
    }

    // ---- "Open my FairPlay exams", "Test my device", the checks ----

    /// "Open my FairPlay exams" on the start page: the student page in the page view, with a way back.
    pub(crate) fn server_open_my_exams(&mut self) {
        if self.lock_held() || self.srv.session.exam_bound() || self.srv.session.practice().active()
        {
            return;
        }
        self.log("home", "open my FairPlay exams");
        self.site_wipe();
        let view = self.server_view();
        self.srv.foreground = true;
        let url = self.cfg.student_url().to_string();
        self.emit(UiCommand::SetToolbar(ToolbarState {
            mode: ToolbarMode::ServerStrip,
            address: Some("FairPlay".into()),
            buttons: vec![ToolbarButton {
                id: "home".into(),
                label: "Back".into(),
                enabled: true,
            }],
            ..ToolbarState::default()
        }));
        self.view_command(view, UiCommand::ShowView { view });
        self.view_command(view, UiCommand::Navigate { view, url });
    }

    /// "Test my device" on the start page: the server's test page for a moment, then the start page again.
    pub(crate) fn server_device_test_from_start(&mut self) {
        if self.lock_held() || self.srv.session.exam_bound() || self.srv.session.practice().active()
        {
            return;
        }
        self.log("devicetest", "test my device (round trip)");
        self.site_wipe();
        let token = self.srv.session.practice().begin();
        self.srv.practice_token = token;
        self.srv.session.set_university_entry(true);
        self.srv.session.set_university_practice(true);
        let view = self.server_view();
        self.srv.foreground = true;
        let url = self
            .cfg
            .server_url()
            .join(device_test::TEST_PATH.trim_start_matches('/'))
            .map(|u| u.to_string())
            .unwrap_or_else(|_| self.cfg.student_url().to_string());
        self.view_command(view, UiCommand::ShowView { view });
        self.view_command(view, UiCommand::Navigate { view, url });
        self.after(PRACTICE_PATIENCE, move |app| {
            let running = app.srv.session.device_test().is_running();
            if app.srv.session.practice().gave_up(token, running) {
                app.server_end_practice("the page never started the test");
            }
        });
    }

    /// The end of a "Test my device" round trip, whatever ended it. Safe to call any number of times.
    pub(crate) fn server_end_practice(&mut self, why: &str) {
        if !self.srv.session.practice().active() {
            return;
        }
        self.log("devicetest", format!("end of the round trip ({why})"));
        if self.srv.session.device_test().is_running() {
            let commands = self.srv.session.end_device_test_now(EndReason::Leave);
            for command in commands {
                if matches!(command, Command::EndPreview) {
                    self.p.lock.stop_preview();
                }
            }
        }
        self.srv.session.practice().end();
        self.srv.session.set_university_practice(false);
        self.srv.session.set_university_entry(false);
        self.srv.foreground = false;
        if let Some(view) = self.srv.view.take() {
            self.close_view(view, false);
        }
        self.srv.session.set_web_ready(false);
        self.srv.session.set_page_source(None);
        self.site_show_start(None);
    }

    /// "Check this PC" for the page: what this PC can say without probing the network.
    fn server_device_check(&mut self) {
        if self.srv.check_busy {
            return;
        }
        self.srv.check_busy = true;
        let system = self.p.system.clone();
        self.spawn(
            move || {
                (
                    system.webview2_present(),
                    system.displays(),
                    system.battery_percent(),
                )
            },
            |app, (webview, displays, battery)| {
                app.srv.check_busy = false;
                let item = |id: &str, ok: bool, title: &str, detail: &str| {
                    json!({"id": id, "state": if ok { "ok" } else { "fail" }, "title": title, "detail": detail})
                };
                let mut items = vec![
                    item("webview2", webview, "Web view", if webview { "" } else { "WebView2 is missing" }),
                    item(
                        "display",
                        displays.count <= 1 && !displays.mirrored,
                        "One screen",
                        &format!("{} screen(s)", displays.count),
                    ),
                    item(
                        "remote",
                        displays.console && !displays.remote,
                        "At the computer itself",
                        if displays.remote { "remote session" } else { "" },
                    ),
                ];
                if let Some(percent) = battery {
                    items.push(json!({"id": "battery", "state": if percent >= 20 { "ok" } else { "warn" },
                        "title": "Battery", "detail": format!("{percent}%")}));
                }
                let ok = items.iter().all(|i| i["state"] != "fail");
                app.server_send(json!({"type": "deviceCheck", "platform": "windows",
                    "version": APP_VERSION, "ok": ok, "items": items}));
            },
        );
    }

    /// "preflight": what must be fixed before the lock and the apps the lock would close.
    fn server_preflight(&mut self) {
        if self.srv.preflight_busy {
            return;
        }
        self.srv.preflight_busy = true;
        let lock = self.p.lock.clone();
        let system = self.p.system.clone();
        self.spawn(
            move || (system.displays(), lock.apps_in_the_way()),
            |app, (displays, apps)| {
                app.srv.preflight_busy = false;
                let mut problems: Vec<String> = Vec::new();
                if displays.count > 1 || displays.mirrored {
                    problems.push("Only one screen is allowed. Unplug other displays and turn off duplicate/second-screen mode.".into());
                }
                if !displays.console || displays.remote {
                    problems.push("This computer is being used remotely. The exam only works at the computer itself.".into());
                }
                let mut close: Vec<String> = apps.into_iter().map(|a| a.name).collect();
                close.sort_by_key(|name| name.to_lowercase());
                close.dedup_by_key(|name| name.to_lowercase());
                app.log("check", format!("preflight: problems={} apps_to_close={}", problems.len(), close.join(", ")));
                app.server_send(json!({"type": types::PREFLIGHT, "problems": problems,
                    "apps_to_close": close, "platform": "windows", "app_version": APP_VERSION}));
            },
        );
    }

    /// "quitApps": close the apps the lock would close, politely, then answer within about 6 s.
    fn server_quit_apps(&mut self) {
        if self.srv.quit_busy {
            return;
        }
        self.srv.quit_busy = true;
        let lock = self.p.lock.clone();
        self.spawn(
            move || lock.quit_apps(Duration::from_millis(5500)),
            |app, still| {
                app.srv.quit_busy = false;
                app.log(
                    "check",
                    format!("quitApps: still running {}", still.join(", ")),
                );
                app.server_send(json!({"type": types::APPS_QUIT, "still_running": still}));
            },
        );
    }

    /// The exam page's "attest": the device proof for this nonce.
    fn server_attest(&mut self, nonce: &str) {
        let answer = self.srv.managed.as_ref().and_then(|managed| {
            managed
                .attestation(nonce, self.cfg.build_tag(), self.p.identity.key())
                .ok()
        });
        match answer {
            Some(message) => self.server_send(message),
            None => self.server_send(json!({"type": types::ATTESTATION_FAILED})),
        }
    }

    /// Any other flow may ask whether this one holds the page.
    pub(crate) fn server_holds_lock(&self) -> bool {
        matches!(
            self.lock_owner(),
            Some(LockOwner::Managed | LockOwner::PreLock)
        )
    }
}
