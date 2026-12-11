use crate::api::*;
use crate::app::{App, TimerId, button, notice_dialog};
use crate::config::{APP_VERSION, AppConfig};
use crate::lockctl::LockOwner;
use crate::ports::{BoxedPending, Ports};
use fp_core::connect::exit::{EndReason, ExitDecision};
use fp_core::connect::scope::{ExamSiteScope, NavigationAction, SignInScope, Verdict};
use fp_core::connect::session::{
    Confirmation, ConnectSession, LeaveOutcome, Phase, Release, Request, RequestKind, SessionError,
    TicketOutcome,
};
use fp_core::connect::urls::{challenge_origin_matches, web_url};
use fp_core::http::{ApiRequest, Method};
use fp_core::process_consent::PreLockChoice;
use fp_lockdown::lockdown::LockOptions;
use fp_session::leave::{COVER_SECONDS, COVER_TEXT, LeaveMarkerStore, Marker};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use url::Url;
use zeroize::Zeroizing;

#[path = "connect_tabs.rs"]
mod tabs;

type Session = ConnectSession<BoxedPending>;

pub(crate) struct ConnectState {
    session: Option<Session>,
    tabs: tabs::Tabs,
    lock_started: Option<Duration>,
    picking: bool,
    pending_start: Option<(String, Url)>,
    page: Option<Url>,
    view: Option<ViewId>,
    scope: Option<SignInScope>,
    lock_generation: Option<u64>,
    release: Option<Release>,
    confirmation: Option<Confirmation>,
    exit_dialog: Option<DialogId>,
    confirmation_timer: Option<TimerId>,
    ticket_due: Option<Duration>,
    requests: BTreeMap<u64, (Arc<Request>, TimerId)>,
    next_request: u64,
    replaying: bool,
    replay_left: usize,
    covering: bool,
    keeper_due: Duration,
    status_text: Option<String>,
    last_seconds: Option<u64>,
}

impl ConnectState {
    pub(crate) fn new(_cfg: &AppConfig, _ports: &Ports) -> Self {
        Self {
            session: None,
            tabs: tabs::Tabs::default(),
            lock_started: None,
            picking: false,
            pending_start: None,
            page: None,
            view: None,
            scope: None,
            lock_generation: None,
            release: None,
            confirmation: None,
            exit_dialog: None,
            confirmation_timer: None,
            ticket_due: None,
            requests: BTreeMap::new(),
            next_request: 0,
            replaying: false,
            replay_left: 0,
            covering: false,
            keeper_due: Duration::ZERO,
            status_text: None,
            last_seconds: None,
        }
    }
}

fn create_failure_text(status: Option<u16>, body: &[u8]) -> &'static str {
    if status == Some(429) {
        return "FairPlay is busy right now. Try again in a moment. Your PC is not locked.";
    }
    if status.is_none() {
        return "FairPlay could not be reached, so the exam did not start. Your PC is not locked.";
    }
    let body = serde_json::from_slice::<serde_json::Value>(body).ok();
    let field = |name| {
        body.as_ref()
            .and_then(|body| body.get(name))
            .and_then(|value| value.as_str())
    };
    if field("code") == Some("exam_off")
        || field("detail") == Some("FairPlay is off for this exam")
        || field("error") == Some("exam_off")
    {
        return "FairPlay is off for this exam. Your PC is not locked.";
    }
    if field("code") == Some("exam_ended")
        || field("detail") == Some("This exam has ended")
        || field("error") == Some("exam_ended")
    {
        return "This exam has ended. Your PC is not locked.";
    }
    match status {
        Some(410) => {
            "This exam page expired. Reload the page and try again. Your PC is not locked."
        }
        Some(409) => {
            "This exam page was already used, or the page is not an exam. Reload the page and try again. Your PC is not locked."
        }
        Some(401 | 403 | 422) => {
            "FairPlay could not check this exam page. Reload it and try again. Your PC is not locked."
        }
        _ => "FairPlay could not start this exam. Try again. Your PC is not locked.",
    }
}

impl App {
    fn connect_session(&mut self) -> Result<&mut Session, SessionError> {
        if self.connect.session.is_none() {
            let store = self.p.stores.pending_leaves().map_err(|_| {
                SessionError::Store(fp_core::connect::session::StoreError::Unavailable)
            })?;
            self.connect.session = Some(Session::new(
                BoxedPending(store),
                self.p.identity.device_id(),
                self.cfg.app_key().to_vec(),
            )?);
        }
        self.connect.session.as_mut().ok_or(SessionError::NotReady)
    }

    pub(crate) fn connect_busy(&self) -> bool {
        self.connect.picking
            || self.connect.pending_start.is_some()
            || self.connect.covering
            || self
                .connect
                .session
                .as_ref()
                .is_some_and(|session| session.phase() != Phase::Idle)
    }

    fn connect_owns_lock(&self) -> bool {
        self.lock_owner() == Some(LockOwner::Connect)
            && self.connect.lock_generation == Some(self.lock_generation())
            && self.p.lock.is_locked()
    }

    pub(crate) fn connect_begin(&mut self, challenge: String, page: Url) {
        if self.connect_busy()
            || self.lock_held()
            || self.external_active()
            || self.oj_active()
            || self.p.lock.is_previewing()
            || !challenge_origin_matches(&challenge, &page)
        {
            return;
        }
        if !self.update_exam_allowed() {
            return;
        }
        // Mac: nothing is asked, closed or locked when the lock cannot be taken in full. Without the separate exam
        // screen there is no exam on this PC: refused at once, before any app is asked about or an attempt is made.
        if !self.p.lock.exam_screen_ready() {
            self.log(
                "lock",
                "the separate exam screen is not available: the exam is refused before anything is closed or locked",
            );
            self.notice(crate::lockctl::EXAM_SCREEN_TEXT, true);
            return;
        }
        if self.connect_session().is_err() {
            self.notice(
                "FairPlay could not read your previous exit. The exam has not started.",
                true,
            );
            return;
        }
        let apps = self.p.lock.apps_in_the_way();
        if apps.is_empty() {
            // Owner decision 2026-12-07: nothing in the way, nothing to ask. Opening the exam
            // locks at once (attempt, lock, ticket). The lock records that no app was in the
            // way; an app that starts later is still asked to quit.
            self.p
                .lock
                .polite_prepare(PreLockChoice::NothingInTheWay, &[]);
            self.connect.pending_start = Some((challenge, page));
            self.connect_replay_pending();
            return;
        }
        // Apps in the way: closed, never kept. Only "Close them and lock" or Cancel.
        self.connect.picking = true;
        let names: Vec<&str> = apps.iter().map(|app| app.name.as_str()).collect();
        let mut spec = notice_dialog(
            fp_core::polite::ASK_TITLE,
            &format!(
                "This exam on {} locks this PC until you hand it in.\n\n{}",
                page.host_str().unwrap_or("this site"),
                fp_core::polite::ask_text(&names),
            ),
        );
        spec.kind = DialogKind::PreLock;
        spec.buttons = vec![
            button("cancel", fp_core::polite::ASK_CANCEL),
            button("close", fp_core::polite::ASK_CLOSE),
        ];
        spec.default_button = Some("cancel".into());
        self.ask(spec, move |app, answer| {
            app.connect.picking = false;
            if answer.button.as_deref() != Some("close") {
                // Cancel stays on the site page the student came from (C# `HideMessage`), never the start page.
                app.p.lock.polite_reset();
                app.notice("", false);
                return;
            }
            if app.lock_held()
                || app.oj_active()
                || app.external_active()
                || app.p.lock.is_previewing()
            {
                return;
            }
            app.p.lock.polite_prepare(PreLockChoice::CloseListed, &apps);
            app.connect.pending_start = Some((challenge, page));
            app.connect_replay_pending();
        });
    }

    pub(crate) fn connect_replay_pending(&mut self) {
        if self.connect.replaying
            || self
                .connect
                .session
                .as_ref()
                .is_some_and(|s| s.phase() != Phase::Idle)
        {
            return;
        }
        if self.connect_session().is_err() {
            if self.connect.pending_start.is_some() {
                self.connect_start_failed("FairPlay could not read your previous exit. Try again.");
            }
            return;
        }
        self.connect.replaying = true;
        self.connect.replay_left = fp_core::connect::session::MAX_PENDING_LEAVES;
        self.connect_deliver_next();
    }

    fn connect_deliver_next(&mut self) {
        let now = self.now();
        let wall = self.p.clock.server_ms();
        if self.connect.replay_left == 0 {
            self.connect.replaying = false;
            self.connect_create();
            return;
        }
        let result = self
            .connect_session()
            .and_then(|session| session.begin_pending_delivery(wall, now));
        match result {
            Ok(Some(request)) => {
                self.connect.replay_left -= 1;
                self.connect_send(request);
            }
            Ok(None) => {
                self.connect.replaying = false;
                self.connect_create();
            }
            Err(_) => {
                self.connect.replaying = false;
                if self.connect.pending_start.is_some() {
                    self.connect_start_failed("FairPlay could not record your previous exit yet. Check the internet connection and try again.");
                }
            }
        }
    }

    fn connect_create(&mut self) {
        let Some((challenge, page)) = self.connect.pending_start.take() else {
            return;
        };
        if self.lock_held()
            || self.oj_active()
            || self.external_active()
            || self.p.lock.is_previewing()
        {
            self.p.lock.polite_reset();
            return;
        }
        let now = self.now();
        let wall = self.p.clock.server_ms();
        match self.connect_session().and_then(|session| session.begin_create(page.as_str(), &challenge, wall, now)) {
            Ok(request) => {
                self.connect.page = Some(page);
                self.notice("Starting the exam…", false);
                self.connect_send(request);
            }
            Err(_) => self.connect_start_failed("FairPlay could not record your previous exit yet. Check the internet connection and try again."),
        }
    }

    fn connect_send(&mut self, request: Request) {
        let request = Arc::new(request);
        self.connect.next_request += 1;
        let serial = self.connect.next_request;
        let mut wire = ApiRequest::new(
            if request.method() == "GET" {
                Method::Get
            } else {
                Method::Post
            },
            request.path(),
            APP_VERSION,
        );
        wire.bearer = Zeroizing::new(request.bearer().to_owned());
        wire.extra_headers.push((
            "X-FairPlay-Device".into(),
            Zeroizing::new(request.device_id().into()),
        ));
        if let Some(beat) = request.beat() {
            wire.extra_headers
                .push(("X-FairPlay-Beat".into(), Zeroizing::new(beat.into())));
        }
        if let Some(body) = request.body() {
            wire.body = Zeroizing::new(body.to_string().into_bytes());
        }
        let timer = self.after(request.timeout(), move |app| {
            app.connect_answer(serial, None, &[])
        });
        self.connect.requests.insert(serial, (request, timer));
        self.http(wire, move |app, result| match result {
            Ok(response) => app.connect_answer(serial, Some(response.status), &response.body),
            Err(_) => app.connect_answer(serial, None, &[]),
        });
    }

    fn connect_answer(&mut self, serial: u64, status: Option<u16>, body: &[u8]) {
        let Some((request, timer)) = self.connect.requests.remove(&serial) else {
            return;
        };
        self.cancel(timer);
        let now = self.now();
        let wall = self.p.clock.server_ms() / 1000;
        let Some(session) = self.connect.session.as_mut() else {
            return;
        };
        match request.kind() {
            RequestKind::PendingLeave => {
                let result = session.complete_pending_delivery(&request, status, now);
                if result.is_ok() && fp_core::connect::wire::PendingLeave::acknowledged(status) {
                    self.connect_deliver_next();
                } else {
                    self.connect.replaying = false;
                    if self.connect.pending_start.is_some() {
                        self.connect_start_failed("FairPlay could not record your previous exit yet. Check the internet connection and try again.");
                    }
                }
            }
            RequestKind::Create => {
                if session.complete_create(&request, status, body, now).is_err() {
                    self.connect_start_failed(create_failure_text(status, body));
                    return;
                }
                self.connect_lock();
            }
            RequestKind::State => {
                let released = session.complete_poll(&request, status, body, now);
                if let Some(scope) = self.connect.scope.as_mut() {
                    scope.update_allowed(session.allowed());
                }
                self.connect_sync_tabs();
                if let Ok(Some(release)) = released {
                    self.connect_finish(release);
                }
            }
            RequestKind::Ticket => match session.complete_ticket(&request, status, body, now) {
                Ok(TicketOutcome::Load(url)) => {
                    if self.connect_owns_lock()
                        && let Some(view) = self.connect.view
                    {
                        self.view_command(view, UiCommand::Navigate { view, url: url.into() });
                    }
                }
                Ok(TicketOutcome::RetryAt(at)) => self.connect.ticket_due = Some(at),
                Ok(TicketOutcome::Failed) => self.connect_open_failed(),
                Err(_) => {}
            },
            RequestKind::Leave(_) => match session.complete_leave(&request, status, body, wall, now) {
                Ok(LeaveOutcome::Released(release)) => self.connect_finish(release),
                Ok(LeaveOutcome::Refused) => self.notice(fp_core::connect::exit::REFUSAL, true),
                Ok(LeaveOutcome::Busy) => self.notice("FairPlay is busy right now. Try again in a moment.", true),
                Ok(LeaveOutcome::Unreachable) => self.notice("FairPlay could not record that you left. Try again, or wait a minute and Exit works.", true),
                Err(_) => self.notice("FairPlay could not save your exit. Try again.", true),
            },
        }
    }

    fn connect_lock(&mut self) {
        let refusal = self
            .begin_lock(LockOwner::Connect, LockOptions::default())
            .err();
        if let Some(refusal) = refusal {
            let now = self.now();
            let wall = self.p.clock.server_ms() / 1000;
            let saved = self
                .connect
                .session
                .as_mut()
                .is_some_and(|s| s.abandon_before_lock(wall, now).is_ok());
            self.connect_start_failed(if saved {
                refusal
                    .student_text()
                    .unwrap_or("FairPlay could not lock this PC. Your PC is not locked.")
            } else {
                "FairPlay could not lock this PC or save the cancelled start. Retry Exit before starting another exam."
            });
            self.connect_replay_pending();
            return;
        }
        self.connect.lock_generation = Some(self.lock_generation());
        self.connect.lock_started = Some(self.now());
        let Some(page) = self.connect.page.clone() else {
            return;
        };
        let now = self.now();
        let session = self.connect.session.as_mut().expect("created session");
        self.connect.scope = ExamSiteScope::new(page, session.allowed()).map(SignInScope::new);
        let released = session.lock_established(session.generation(), now);
        if let Ok(Some(release)) = released {
            self.connect_finish(release);
            return;
        }
        let reentry = session.reentry();
        self.site_park_for_lock();
        let view = self.open_view(ViewKind::ConnectExam, ProfileKind::Connect);
        self.connect.view = Some(view);
        self.connect_mark_loading(view);
        self.view_command(view, UiCommand::ShowView { view });
        self.emit(UiCommand::WindowMode {
            locked: true,
            preview: false,
        });
        self.connect_toolbar(Some("Opening the exam…".into()));
        if reentry {
            self.notice("This is a new attempt", false);
        }
        self.connect_ticket();
        self.connect_tick();
    }

    fn connect_start_failed(&mut self, text: &str) {
        self.connect.pending_start = None;
        self.connect.page = None;
        self.p.lock.polite_reset();
        self.site_show_start(Some(text.into()));
    }

    fn connect_ticket(&mut self) {
        if !self.connect_owns_lock() {
            return;
        }
        let now = self.now();
        let wall = self.p.clock.server_ms();
        self.connect.ticket_due = None;
        if let Some(session) = self.connect.session.as_mut()
            && let Ok(request) = session.begin_ticket(wall, now)
        {
            self.connect_send(request);
        }
    }

    fn connect_open_failed(&mut self) {
        self.connect_toolbar(Some("The exam could not open. Try again.".into()));
    }

    fn connect_toolbar(&mut self, status: Option<String>) {
        self.connect.status_text = status.clone();
        let time_text = self
            .connect_remaining()
            .map(|seconds| format!("{}:{:02}", seconds / 60, seconds % 60));
        let mut tab_buttons = self.connect_tab_buttons();
        let mut buttons = vec![
            ToolbarButton {
                id: "connect_retry".into(),
                label: "Reload".into(),
                enabled: true,
            },
            ToolbarButton {
                id: "connect_exit".into(),
                label: "Exit".into(),
                enabled: true,
            },
        ];
        buttons.append(&mut tab_buttons);
        self.emit(UiCommand::SetToolbar(ToolbarState {
            mode: ToolbarMode::ConnectExam,
            can_back: true,
            can_forward: true,
            address: self.connect_active_host(),
            loading: self.connect_loading(),
            status,
            time_text,
            buttons,
            ..Default::default()
        }));
    }

    #[cfg(feature = "headless-e2e")]
    pub(crate) fn connect_deadline(&self) -> Option<i64> {
        Some(self.connect.session.as_ref()?.status()?.deadline())
    }

    fn connect_remaining(&self) -> Option<u64> {
        Some(
            self.now()
                .saturating_sub(self.connect.lock_started?)
                .as_secs(),
        )
    }

    pub(crate) fn connect_tick(&mut self) {
        if let Some(release) = self.connect.release.take() {
            self.connect_finish(release);
            return;
        }
        if !self.connect_owns_lock() {
            return;
        }
        let now = self.now();
        let wall = self.p.clock.server_ms();
        let seconds = self.connect_remaining();
        if seconds != self.connect.last_seconds {
            self.connect.last_seconds = seconds;
            self.connect_toolbar(self.connect.status_text.clone());
        }
        if now >= self.connect.keeper_due {
            self.connect.keeper_due = now + Duration::from_secs(3);
            if !self.p.helper.is_running() && self.p.helper.start(self.lock_generation()).is_err() {
                self.notice(
                    "The safety helper could not restart. Your exam remains locked.",
                    true,
                );
            }
            self.arm_exam_restart();
        }
        if self.connect.ticket_due.is_some_and(|at| at <= now) {
            self.connect_ticket();
        }
        let Some(session) = self.connect.session.as_mut() else {
            return;
        };
        if let Ok(Some(release)) = session.evaluate(now) {
            self.connect_finish(release);
            return;
        }
        if let Ok(request) = session.begin_poll(wall, now) {
            self.connect_send(request);
        }
    }

    fn connect_exit(&mut self) {
        if !self.connect_owns_lock() || self.connect.exit_dialog.is_some() {
            return;
        }
        let now = self.now();
        let Some(session) = self.connect.session.as_mut() else {
            return;
        };
        match session.decision(now) {
            Ok(ExitDecision::Refuse(text)) => {
                let mut spec = notice_dialog("Exit", text);
                spec.kind = DialogKind::ExamExit;
                let id = self.ask(spec, |app, _| {
                    app.connect.exit_dialog = None;
                    app.connect_resume_tab();
                });
                self.connect.exit_dialog = Some(id);
            }
            Ok(ExitDecision::Unlock(_)) => {
                if let Ok(Some(release)) = session.evaluate(now) {
                    self.connect_finish(release);
                }
            }
            Ok(ExitDecision::ConfirmThenLeave { .. } | ExitDecision::LeaveOffline) => {
                if let Ok(confirmation) = session.begin_confirmation(now) {
                    let wait = confirmation.earliest().saturating_sub(now);
                    self.connect.confirmation = Some(confirmation);
                    self.connect_show_confirmation(wait);
                }
            }
            Err(_) => {}
        }
    }

    fn connect_show_confirmation(&mut self, wait: Duration) {
        let mut spec = notice_dialog(
            "Leave this exam?",
            "Leaving is recorded. Keep working, or leave and unlock this PC.",
        );
        spec.kind = DialogKind::ExamExit;
        spec.buttons = vec![
            button("stay", "Keep working"),
            DialogButton {
                id: "leave".into(),
                label: "Leave".into(),
                enabled: wait.is_zero(),
            },
        ];
        spec.default_button = Some("stay".into());
        spec.countdown_seconds = (!wait.is_zero()).then(|| {
            wait.as_secs()
                .saturating_add(u64::from(wait.subsec_nanos() != 0))
                .min(u64::from(u32::MAX)) as u32
        });
        let id = self.ask(spec, |app, result| {
            app.connect.exit_dialog = None;
            if let Some(timer) = app.connect.confirmation_timer.take() {
                app.cancel(timer);
            }
            let Some(confirmation) = app.connect.confirmation.take() else {
                return;
            };
            let now = app.now();
            let wall = app.p.clock.server_ms();
            let Some(session) = app.connect.session.as_mut() else {
                return;
            };
            if result.button.as_deref() != Some("leave") {
                session.cancel_confirmation();
                app.connect_resume_tab();
                return;
            }
            match session.begin_leave(&confirmation, wall, now) {
                Ok(request) => app.connect_send(request),
                Err(_) => app.notice("The exam state changed. Check Exit again.", true),
            }
        });
        self.connect.exit_dialog = Some(id);
        if !wait.is_zero() {
            let timer = self.after(wait, move |app| {
                app.connect.confirmation_timer = None;
                if app.connect.exit_dialog == Some(id) {
                    app.dismiss(id);
                    app.connect.exit_dialog = None;
                    app.connect_show_confirmation(Duration::ZERO);
                }
            });
            self.connect.confirmation_timer = Some(timer);
        }
    }

    fn connect_finish(&mut self, release: Release) {
        let current = self
            .connect
            .session
            .as_ref()
            .is_some_and(|session| session.is_current_release(&release));
        let owner_ok = self.lock_owner() == Some(LockOwner::Connect);
        let generation_ok = self.connect.lock_generation == Some(self.lock_generation());
        if !current || !owner_ok || !generation_ok {
            self.log(
                "connect",
                format!(
                    "release not applied: current={current} owner_is_connect={owner_ok} generation_matches={generation_ok}"
                ),
            );
            return;
        }
        self.release_lock("verified Connect release");
        if self.lock_held() {
            self.log("connect", "release kept: the lock is still held");
            self.connect.release = Some(release);
            return;
        }
        let reason = release.reason();
        let attempt = release.attempt_id().to_owned();
        if let Some(session) = self.connect.session.as_mut() {
            let _ = session.confirm_released(&release);
        }
        if let Some(id) = self.connect.exit_dialog.take() {
            self.dismiss(id);
        }
        if let Some(timer) = self.connect.confirmation_timer.take() {
            self.cancel(timer);
        }
        self.connect.confirmation = None;
        self.connect.ticket_due = None;
        self.connect.lock_generation = None;
        self.connect.lock_started = None;
        self.connect_clear_tabs();
        self.p.lock.polite_reset();
        self.emit(UiCommand::WindowMode {
            locked: false,
            preview: false,
        });
        let text = match reason {
            EndReason::Submitted => "Your exam was handed in.",
            EndReason::TimeLimit => "The exam time has ended.",
            EndReason::LeftOffline => {
                "Your exit was saved and will be sent when the connection returns."
            }
            EndReason::LeftBeforeAnswering => "You left the exam before answering.",
            EndReason::Ended => "The exam has ended.",
        };
        if let Some(view) = self.connect.view {
            self.connect.covering = true;
            let hosts = self
                .connect
                .scope
                .as_ref()
                .map(SignInScope::hosts_for_wipe)
                .unwrap_or_default();
            crate::site::StateLeaveMarker(self.p.state.clone()).save(&Marker {
                attempt_id: attempt,
                hosts,
                started_at: self.p.clock.wall_ms() as f64 / 1000.0,
            });
            self.emit(UiCommand::CoverView {
                view,
                text: Some(COVER_TEXT.into()),
            });
            self.emit(UiCommand::SetToolbar(ToolbarState::default()));
            self.after(Duration::from_secs_f64(COVER_SECONDS), move |app| {
                if app.connect.view == Some(view) && app.connect.covering {
                    app.close_view(view, true);
                    app.connect.view = None;
                    app.connect.scope = None;
                    app.connect.covering = false;
                    crate::site::StateLeaveMarker(app.p.state.clone()).clear();
                    app.site_show_after_lock(Some(text.into()));
                }
            });
        } else {
            self.site_show_after_lock(Some(text.into()));
        }
        self.connect_replay_pending();
    }

    pub(crate) fn connect_event(&mut self, event: &Event) {
        if self.connect.covering && !matches!(event, Event::NetworkChanged { .. }) {
            return;
        }
        if self.connect_tabs_event(event) {
            return;
        }
        match event {
            Event::NetworkChanged { available: true } => self.connect_replay_pending(),
            Event::CloseRequested if self.connect_busy() => self.connect_exit(),
            Event::Toolbar(ToolbarAction::Button(id)) if id == "connect_exit" => {
                self.connect_exit()
            }
            Event::Toolbar(ToolbarAction::Reload) | Event::Toolbar(ToolbarAction::Button(_))
                if self.connect_owns_lock() =>
            {
                if matches!(event, Event::Toolbar(ToolbarAction::Reload))
                    || matches!(event, Event::Toolbar(ToolbarAction::Button(id)) if id == "connect_retry")
                {
                    if let Some(session) = self.connect.session.as_mut() {
                        let _ = session.reopen_ticket();
                    }
                    self.connect_ticket();
                }
            }
            Event::ViewFailed { view, .. } | Event::ProcessFailed { view, .. }
                if self.connect.view == Some(*view) =>
            {
                self.connect_open_failed()
            }
            Event::NavigationCompleted {
                view,
                nav_id,
                url,
                ok,
                ..
            } if self.connect.view == Some(*view) => {
                if let Some(scope) = self.connect.scope.as_mut() {
                    if *ok && let Some(url) = web_url(url) {
                        scope.did_commit(&url, Some(*nav_id));
                    }
                    scope.did_end(*nav_id);
                }
                if !ok {
                    self.connect_open_failed();
                }
            }
            _ => {}
        }
    }

    pub(crate) fn connect_query(&mut self, view: ViewId, query: &Query) -> Answer {
        if let Some(answer) = self.connect_tabs_query(view, query) {
            return answer;
        }
        if self.connect.view != Some(view) || !self.connect_owns_lock() {
            return Answer::deny(query);
        }
        let Some(scope) = self.connect.scope.as_mut() else {
            return Answer::deny(query);
        };
        match query {
            Query::Navigation(info) => {
                let Some(url) = web_url(&info.url) else {
                    return Answer::deny(query);
                };
                let source = web_url(&info.source);
                let verdict = scope.decide(&NavigationAction {
                    url: &url,
                    main_frame: true,
                    kind: info.kind,
                    navigation_id: Some(info.nav_id),
                    source: source.as_ref(),
                    source_origin: source.as_ref().map(Url::origin),
                    method: &info.method,
                });
                if matches!(verdict, Verdict::Allow | Verdict::AllowPending) {
                    if !info.redirected {
                        if verdict == Verdict::Allow {
                            scope.note_first_request(info.nav_id, &url);
                        }
                        scope.did_start(info.nav_id);
                    } else if verdict == Verdict::AllowPending {
                        scope.did_redirect(info.nav_id);
                    }
                    self.connect_mark_loading(view);
                    self.connect_toolbar(self.connect.status_text.clone());
                    Answer::Nav(NavDecision::Allow)
                } else {
                    Answer::deny(query)
                }
            }
            Query::FrameNavigation { url, .. } => {
                let allow = Url::parse(url)
                    .is_ok_and(|url| matches!(url.scheme(), "about" | "blob" | "data"))
                    || web_url(url).is_some_and(|url| scope.response_allowed(&url, None));
                Answer::Allow(allow)
            }
            Query::Resource { url, kind, .. } => {
                let allow = (*kind == ResourceKind::Subresource
                    && Url::parse(url).is_ok_and(|url| matches!(url.scheme(), "data" | "blob")))
                    || web_url(url).is_some_and(|url| {
                        if *kind == ResourceKind::Subresource {
                            scope.site().scheme_ok(&url)
                        } else {
                            scope.response_allowed(&url, None)
                        }
                    });
                Answer::Allow(allow)
            }
            Query::NewWindow { url, .. } => {
                if web_url(url).is_some_and(|url| scope.site().is_exam(&url)) {
                    self.view_command(
                        view,
                        UiCommand::Navigate {
                            view,
                            url: url.clone(),
                        },
                    );
                }
                Answer::NewWindow(NewWindowDecision::Refuse)
            }
            _ => Answer::deny(query),
        }
    }
}
