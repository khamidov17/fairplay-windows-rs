use crate::api::*;
use crate::app::{App, TimerId, button, notice_dialog};
use crate::config::{APP_VERSION, AppConfig};
use crate::generic_marker::StateMarker;
use crate::generic_net::iso_to_ms;
use crate::lockctl::LockOwner;
use crate::ports::Ports;
use fp_core::connect::generic::SiteState;
use fp_core::connect::scope::{ExamSiteScope, NavigationAction, SignInScope, Verdict};
use fp_core::connect::urls::web_url;
use fp_core::http::{ApiRequest, Method};
use fp_core::managed_session::ManagedSession;
use fp_core::process_consent::PreLockChoice;
use fp_core::site_rule::SiteRule;
use fp_session::bridge::{InMessage, actions};
use fp_session::generic_flow::{
    FlowEffect, FlowTimer, GenericExamConfig, GenericExamFlow, REACH_SECONDS, ServerReach,
    finish_matches,
};
use fp_session::leave::{LeaveMarkerStore, QuitChoice, QuitSheet};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::Duration;
use url::Url;
use zeroize::Zeroizing;

pub(crate) struct ExternalExam {
    pub attempt: String,
    pub token: Zeroizing<String>,
    pub session: Zeroizing<String>,
    pub view: ViewId,
    pub finishing: bool,
    pub released: bool,
    pub heartbeat_busy: bool,
    pub deadline_ms: Option<i64>,
    start: Url,
    title: String,
    finish: Option<String>,
    rules: Vec<SiteRule>,
    scope: Option<SignInScope>,
    next_tick: Duration,
    deadline_handled: bool,
    pub generation: u64,
}

pub(crate) struct GenericRun {
    pub flow: GenericExamFlow<StateMarker>,
    timers: BTreeMap<u8, TimerId>,
    sheet: Option<DialogId>,
    keep_working: bool,
}

pub(crate) struct GenericState {
    pub exam: Option<ExternalExam>,
    pub run: Option<GenericRun>,
    pub managed: Option<ManagedSession>,
    pub reach: ServerReach,
    pub events: BTreeMap<String, Duration>,
    pub last_ticket_ts: i64,
    pub ticket_generation: u64,
    pub ticket_wait: Option<(Url, Duration)>,
    starting: bool,
    sequence: u64,
}

impl GenericState {
    pub(crate) fn new(_cfg: &AppConfig, _ports: &Ports) -> Self {
        Self {
            exam: None,
            run: None,
            managed: None,
            reach: ServerReach::new(),
            events: BTreeMap::new(),
            last_ticket_ts: 0,
            ticket_generation: 0,
            ticket_wait: None,
            starting: false,
            sequence: 0,
        }
    }
}

impl App {
    pub(crate) fn external_active(&self) -> bool {
        self.generic.starting || self.generic.exam.is_some()
    }

    pub(crate) fn open_external(&mut self, message: InMessage) {
        if self.external_active()
            || self.connect_busy()
            || self.oj_active()
            || self.p.lock.is_previewing()
            || (self.lock_held()
                && !matches!(
                    self.lock_owner(),
                    Some(LockOwner::Managed | LockOwner::PreLock)
                ))
            || !self.update_exam_allowed()
        {
            return;
        }
        let Some(start) = message.url.as_deref().and_then(web_url) else {
            self.external_failed("bad_request");
            return;
        };
        let body = serde_json::from_str::<Value>(&message.raw_json).unwrap_or(Value::Null);
        let config = GenericExamConfig::from_json(&body, false);
        if message.kind.as_deref() == Some("canvas") && self.canvas_prepare(&message).is_none() {
            self.external_failed("bad_request");
            return;
        }
        let Some((attempt, token, session)) = message
            .attempt_id
            .as_ref()
            .zip(message.token.as_ref())
            .zip(message.session.as_ref())
            .map(|((a, t), s)| (a, t, s))
        else {
            self.external_failed("bad_session");
            return;
        };
        let mut managed = match self.cfg.managed_session(&self.p.identity.device_id()) {
            Ok(managed) => managed,
            Err(_) => {
                self.external_failed("bad_session");
                return;
            }
        };
        if managed
            .set_exam(attempt, token, session, self.ext_now_ms())
            .is_err()
            || !self.srv.session.binding.accepts_relock(Some(attempt))
        {
            self.external_failed("bad_session");
            return;
        }
        self.generic.starting = true;
        self.generic.sequence = self.generic.sequence.wrapping_add(1);
        let generation = self.generic.sequence;
        if !self.generic_may_lock(config.as_ref()) {
            let request = ApiRequest::new(
                Method::Get,
                fp_core::update::request_path(APP_VERSION),
                APP_VERSION,
            );
            self.http(request, move |app, result| {
                if !app.generic.starting || app.generic.sequence != generation {
                    return;
                }
                if result.is_err() {
                    app.generic.starting = false;
                    app.external_failed("no_way_out");
                    return;
                }
                app.note_server_reached();
                app.generic_ask(message, start, config, managed);
            });
        } else {
            self.generic_ask(message, start, config, managed);
        }
    }

    fn external_failed(&mut self, reason: &str) {
        self.server_send(json!({"type":"externalFailed","reason":reason}));
        self.notice(
            format!("The website exam could not start ({reason})."),
            true,
        );
    }

    fn generic_ask(
        &mut self,
        message: InMessage,
        start: Url,
        config: Option<GenericExamConfig>,
        managed: ManagedSession,
    ) {
        if !self.generic.starting || self.oj_active() || self.connect_busy() {
            return;
        }
        if config.is_none() || self.lock_held() {
            self.generic_begin(message, start, config, managed);
            return;
        }
        if let Some(allowed) = message.allowed_apps.as_ref() {
            let apps = fp_core::process_policy::AllowedApps::from_value(allowed);
            self.p
                .lock
                .teacher_allowed(apps.names().map(str::to_owned).collect(), false);
        }
        let apps = self.p.lock.apps_in_the_way();
        if apps.is_empty() {
            self.p.lock.polite_prepare(PreLockChoice::KeepOpen, &[]);
            self.generic_begin(message, start, config, managed);
            return;
        }
        let mut spec = notice_dialog(
            "Close other apps?",
            &format!(
                "This exam locks your PC. Apps in the way: {}",
                apps.iter()
                    .map(|app| app.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        );
        spec.kind = DialogKind::PreLock;
        spec.buttons = vec![
            button("cancel", "Cancel"),
            button("keep", "Keep apps open"),
            button("close", "Close listed apps"),
        ];
        spec.default_button = Some("cancel".into());
        let generation = self.generic.sequence;
        self.ask(spec, move |app, answer| {
            if !app.generic.starting || app.generic.sequence != generation {
                return;
            }
            let choice = match answer.button.as_deref() {
                Some("keep") => PreLockChoice::KeepOpen,
                Some("close") => PreLockChoice::CloseListed,
                _ => {
                    app.generic.starting = false;
                    app.p.lock.polite_reset();
                    app.external_failed("cancelled");
                    return;
                }
            };
            app.p.lock.polite_prepare(choice, &apps);
            app.generic_begin(message, start, config, managed);
        });
    }

    fn generic_may_lock(&self, config: Option<&GenericExamConfig>) -> bool {
        config.is_none_or(|config| {
            config.setup.may_lock(
                self.generic
                    .reach
                    .recently(self.ext_now_ms().min(i64::MAX as u64) as i64, REACH_SECONDS),
                self.srv
                    .managed
                    .as_ref()
                    .is_some_and(|managed| managed.offline_key().is_some()),
            )
        })
    }

    fn generic_begin(
        &mut self,
        message: InMessage,
        start: Url,
        config: Option<GenericExamConfig>,
        mut managed: ManagedSession,
    ) {
        self.generic.starting = false;
        if self.generic.exam.is_some()
            || self.connect_busy()
            || self.oj_active()
            || self.p.lock.is_previewing()
        {
            self.external_failed("busy");
            return;
        }
        if !self.generic_may_lock(config.as_ref()) {
            self.p.lock.polite_reset();
            self.external_failed("no_way_out");
            return;
        }
        let Some(attempt) = message.attempt_id.clone() else {
            return;
        };
        if !self.srv.session.binding.accepts_relock(Some(&attempt)) {
            self.external_failed("bad_session");
            return;
        }
        let mut lock_message =
            serde_json::from_str::<Value>(&message.raw_json).unwrap_or(Value::Null);
        lock_message["action"] = json!(actions::LOCK);
        let commands = self.srv.session.on_page_message(
            &lock_message.to_string(),
            self.cfg.student_url().as_str(),
            self.ext_now_ms() as i64,
        );
        self.server_sync();
        self.server_run(commands);
        if self.lock_owner() != Some(LockOwner::Managed) || !self.p.lock.is_locked() {
            self.p.lock.polite_reset();
            self.external_failed("lock_failed");
            return;
        }
        if managed.begin_lock().is_err() {
            self.external_failed("bad_session");
            return;
        }
        self.site_wipe();
        let is_canvas = message.kind.as_deref() == Some("canvas");
        let mut rules: Vec<SiteRule> = message
            .allowed_domains
            .iter()
            .filter_map(|rule| SiteRule::parse(rule))
            .collect();
        if !SiteRule::allows(&rules, &start, true) {
            let folder = start
                .path()
                .rsplit_once('/')
                .map(|(folder, _)| format!("{folder}/"))
                .unwrap_or_default();
            if let Some(rule) =
                SiteRule::parse(&format!("{}{folder}", start.host_str().unwrap_or("")))
            {
                rules.push(rule);
            }
        }
        let scope = config.as_ref().and_then(|config| {
            let allowed: Vec<String> = rules
                .iter()
                .map(|rule| rule.to_string())
                .chain(config.sign_in_hosts.iter().cloned())
                .collect();
            ExamSiteScope::new(start.clone(), &allowed).map(SignInScope::new)
        });
        self.canvas.exam = if is_canvas {
            self.canvas_prepare(&message)
        } else {
            None
        };
        self.canvas.finish_pattern = message.finish_url_regex.clone();
        self.canvas.marker_attempt = is_canvas.then(|| attempt.clone());
        let view = self.open_view(
            if is_canvas {
                ViewKind::Canvas
            } else {
                ViewKind::External
            },
            ProfileKind::Private,
        );
        let hosts: Vec<String> = rules.iter().map(|rule| rule.host().to_owned()).collect();
        let needs_ticket = config
            .as_ref()
            .is_some_and(|config| config.setup.site() == SiteState::Connected);
        self.generic.run = config.map(|config| GenericRun {
            flow: GenericExamFlow::new(config, &attempt, &hosts, StateMarker(self.p.state.clone())),
            timers: BTreeMap::new(),
            sheet: None,
            keep_working: false,
        });
        self.generic.managed = Some(managed);
        self.generic.events.clear();
        self.generic.exam = Some(ExternalExam {
            attempt,
            token: Zeroizing::new(message.token.unwrap_or_default()),
            session: Zeroizing::new(message.session.unwrap_or_default()),
            view,
            finishing: false,
            released: false,
            heartbeat_busy: false,
            deadline_ms: message.deadline_at.as_deref().and_then(iso_to_ms),
            start: start.clone(),
            title: message.title.unwrap_or_else(|| "Exam".into()),
            finish: message.finish_url_contains,
            rules,
            scope,
            next_tick: self.now(),
            deadline_handled: false,
            generation: self.generic.sequence,
        });
        self.srv.session.set_external_active(true);
        self.srv.session.set_canvas_active(is_canvas);
        self.view_command(view, UiCommand::ShowView { view });
        self.generic_toolbar();
        if self
            .canvas
            .exam
            .as_ref()
            .is_some_and(|state| !state.finish_usable())
        {
            self.generic_notice(
                "The finish page could not be set up. Ask your teacher.",
                true,
            );
        }
        if needs_ticket {
            self.external_open_with_ticket(start);
        } else {
            self.view_command(
                view,
                UiCommand::Navigate {
                    view,
                    url: start.into(),
                },
            );
        }
    }

    pub(crate) fn generic_notice(&mut self, text: &str, error: bool) {
        self.notice(text, error);
    }

    pub(crate) fn generic_toolbar(&mut self) {
        let Some(exam) = self.generic.exam.as_ref() else {
            return;
        };
        let remaining = exam
            .deadline_ms
            .map(|deadline| (deadline - self.p.clock.server_ms()).max(0) as u64 / 1000);
        let mut buttons = vec![ToolbarButton {
            id: "external_reload".into(),
            label: "Reload".into(),
            enabled: !exam.finishing,
        }];
        if let Some(canvas) = self.canvas.exam.as_ref() {
            let source = self.views.get(&exam.view).map(|info| info.source.as_str());
            buttons.push(ToolbarButton {
                id: "canvas_back".into(),
                label: "Back".into(),
                enabled: canvas.back_target(source).is_some(),
            });
            buttons.push(ToolbarButton {
                id: "canvas_quiz".into(),
                label: "Go to quiz".into(),
                enabled: !exam.finishing,
            });
        }
        if self.canvas.popup.is_some() {
            buttons.push(ToolbarButton {
                id: "close_popup".into(),
                label: "Close sign-in".into(),
                enabled: true,
            });
        }
        if !self
            .canvas
            .exam
            .as_ref()
            .is_some_and(|canvas| canvas.locked_in())
        {
            buttons.push(ToolbarButton {
                id: "external_finish".into(),
                label: if self.generic.run.is_some() {
                    "Quit"
                } else {
                    "Finish"
                }
                .into(),
                enabled: !exam.finishing,
            });
        }
        if self
            .generic
            .run
            .as_ref()
            .is_some_and(|run| run.keep_working)
        {
            buttons.push(ToolbarButton {
                id: "external_keep".into(),
                label: "Keep working".into(),
                enabled: true,
            });
        }
        self.emit(UiCommand::SetToolbar(ToolbarState {
            mode: if self.canvas.exam.is_some() {
                ToolbarMode::Canvas
            } else {
                ToolbarMode::External
            },
            address: Some(exam.title.clone()),
            time_text: remaining.map(|left| format!("{}:{:02}", left / 60, left % 60)),
            buttons,
            ..Default::default()
        }));
    }

    pub(crate) fn generic_tick(&mut self) {
        let now = self.now();
        self.external_ticket_wait_tick();
        let Some(exam) = self.generic.exam.as_mut() else {
            return;
        };
        if exam.finishing || exam.released {
            return;
        }
        if exam
            .deadline_ms
            .is_some_and(|deadline| deadline <= self.p.clock.server_ms())
            && !exam.deadline_handled
        {
            exam.deadline_handled = true;
            if let Some(run) = self.generic.run.as_mut() {
                let effects = run.flow.deadline_reached();
                self.generic_effects(effects);
            } else {
                self.external_finish("deadline");
            }
        }
        let Some(exam) = self.generic.exam.as_mut() else {
            return;
        };
        if now >= exam.next_tick {
            exam.next_tick = now + Duration::from_secs(5);
            if let Some(managed) = self.generic.managed.as_mut() {
                managed.expire(now.as_millis().min(u128::from(u64::MAX)) as u64);
            }
            self.external_heartbeat();
            self.generic_toolbar();
        }
    }

    pub(crate) fn generic_deadline_moved_later(&mut self) {
        if let Some(exam) = self.generic.exam.as_mut()
            && exam.deadline_handled
            && exam
                .deadline_ms
                .is_some_and(|deadline| deadline > self.p.clock.server_ms())
        {
            exam.deadline_handled = false;
            if let Some(run) = self.generic.run.as_mut() {
                let effects = run.flow.deadline_moved_later();
                self.generic_effects(effects);
            }
        }
    }

    pub(crate) fn external_status_closed(&mut self, _session_gone: bool) {
        if self.generic.run.is_some() {
            self.external_hand_in_check(|app, confirmed| {
                if confirmed && let Some(run) = app.generic.run.as_mut() {
                    let effects = run.flow.signed_hand_in_confirmed();
                    app.generic_effects(effects);
                }
            });
        } else if self.generic.exam.is_some() {
            self.external_finish("closed_by_teacher");
        }
    }

    fn generic_quit(&mut self) {
        if let Some(run) = self.generic.run.as_mut() {
            let effects = run.flow.quit_pressed();
            self.generic_effects(effects);
            return;
        }
        if self
            .canvas
            .exam
            .as_ref()
            .is_some_and(|canvas| canvas.locked_in())
        {
            return;
        }
        let Some(exam) = self.generic.exam.as_ref() else {
            return;
        };
        let generation = exam.generation;
        let mut spec = notice_dialog(
            "Finish the exam?",
            "Make sure you submitted your answers on the website first. Then return to FairPlay to finish the attempt.",
        );
        spec.buttons = vec![button("cancel", "Cancel"), button("finish", "Finish exam")];
        spec.default_button = Some("cancel".into());
        self.ask(spec, move |app, answer| {
            if answer.button.as_deref() == Some("finish")
                && app
                    .generic
                    .exam
                    .as_ref()
                    .is_some_and(|exam| exam.generation == generation)
            {
                app.external_finish("student_finished");
            }
        });
    }

    fn generic_sheet(&mut self, sheet: QuitSheet, earliest: Duration) {
        let Some(run) = self.generic.run.as_ref() else {
            return;
        };
        if run.sheet.is_some() {
            return;
        }
        let choices = sheet.choices.clone();
        let wait = earliest.saturating_sub(self.now());
        let mut spec = notice_dialog(sheet.title, sheet.text);
        spec.kind = DialogKind::QuitSheet;
        spec.buttons = sheet
            .buttons
            .iter()
            .zip(&choices)
            .enumerate()
            .map(|(index, (label, choice))| DialogButton {
                id: index.to_string(),
                label: (*label).into(),
                enabled: *choice != QuitChoice::Leave || wait.is_zero(),
            })
            .collect();
        spec.default_button = Some("0".into());
        let generation = self.generic.sequence;
        let id = self.ask(spec, move |app, answer| {
            if app.generic.sequence != generation {
                return;
            }
            let now = app.now();
            let Some(run) = app.generic.run.as_mut() else {
                return;
            };
            run.sheet = None;
            let choice = answer
                .button
                .as_deref()
                .and_then(|id| id.parse::<usize>().ok())
                .and_then(|index| choices.get(index))
                .copied()
                .unwrap_or(QuitChoice::KeepWorking);
            if choice == QuitChoice::Leave && now < earliest {
                return;
            }
            let effects = run.flow.sheet_answered(choice);
            app.generic_effects(effects);
        });
        if let Some(run) = self.generic.run.as_mut() {
            run.sheet = Some(id);
        }
        if !wait.is_zero() {
            self.after(wait, move |app| {
                if app.generic.sequence == generation
                    && app
                        .generic
                        .run
                        .as_ref()
                        .is_some_and(|run| run.sheet == Some(id))
                {
                    app.dismiss(id);
                    if let Some(run) = app.generic.run.as_mut() {
                        run.sheet = None;
                    }
                    app.generic_sheet(sheet, earliest);
                }
            });
        }
    }

    fn generic_effects(&mut self, effects: Vec<FlowEffect>) {
        for effect in effects {
            match effect {
                FlowEffect::PresentSheet(sheet) => {
                    let earliest = self.now() + Duration::from_secs(sheet.wait_seconds);
                    self.generic_sheet(sheet, earliest);
                }
                FlowEffect::ShowNotice { text, .. } => self.notice(text, false),
                FlowEffect::ClearNotice => self.notice("", false),
                FlowEffect::SetKeepWorkingVisible(visible) => {
                    if let Some(run) = self.generic.run.as_mut() {
                        run.keep_working = visible;
                    }
                    self.generic_toolbar();
                }
                FlowEffect::ShowCover(text) => {
                    if let Some(exam) = self.generic.exam.as_ref() {
                        self.emit(UiCommand::CoverView {
                            view: exam.view,
                            text: Some(text),
                        });
                    }
                }
                FlowEffect::CloseView => {
                    if let Some(exam) = self.generic.exam.as_ref() {
                        self.view_command(exam.view, UiCommand::StopLoading { view: exam.view });
                    }
                }
                FlowEffect::Wipe(_) => {
                    if let Some(exam) = self.generic.exam.as_ref() {
                        self.view_command(
                            exam.view,
                            UiCommand::ClearSiteData {
                                view: exam.view,
                                keep_hosts: Vec::new(),
                            },
                        );
                    }
                }
                FlowEffect::StartTimer(kind, seconds) => {
                    let index = timer_index(kind);
                    if let Some(old) = self
                        .generic
                        .run
                        .as_mut()
                        .and_then(|run| run.timers.remove(&index))
                    {
                        self.cancel(old);
                    }
                    let generation = self.generic.sequence;
                    let timer = self.after(Duration::from_secs_f64(seconds.max(0.0)), move |app| {
                        if app.generic.sequence != generation {
                            return;
                        }
                        if let Some(run) = app.generic.run.as_mut() {
                            run.timers.remove(&index);
                            let effects = run.flow.timer_elapsed(kind);
                            app.generic_effects(effects);
                        }
                    });
                    if let Some(run) = self.generic.run.as_mut() {
                        run.timers.insert(index, timer);
                    }
                }
                FlowEffect::CancelTimer(kind) => {
                    if let Some(timer) = self
                        .generic
                        .run
                        .as_mut()
                        .and_then(|run| run.timers.remove(&timer_index(kind)))
                    {
                        self.cancel(timer);
                    }
                }
                FlowEffect::CheckHandIn => self.external_hand_in_check(|app, confirmed| {
                    if let Some(run) = app.generic.run.as_mut() {
                        let effects = run.flow.hand_in_checked(confirmed);
                        app.generic_effects(effects);
                    }
                }),
                FlowEffect::EnterExitCode => self.server_prompt_exit(),
                FlowEffect::LeaveCompleted(reason) => self.external_finish(&reason),
                FlowEffect::AbortCompleted => {
                    self.generic_external_released();
                    self.server_go_home();
                }
                FlowEffect::SelfStartedLeaving | FlowEffect::SelfStartedLeft => {}
            }
        }
    }

    pub(crate) fn external_finish(&mut self, reason: &str) {
        let Some(exam) = self.generic.exam.as_ref() else {
            return;
        };
        if exam.finishing || exam.released {
            return;
        }
        let attempt = exam.attempt.clone();
        self.external_post_event("external_finished", reason);
        self.generic_cleanup(true);
        let view = self.server_view();
        let Ok(mut done) = self
            .cfg
            .server_url()
            .join(&format!("student/external-done/{attempt}"))
        else {
            return;
        };
        done.query_pairs_mut().append_pair("reason", reason);
        self.view_command(
            view,
            UiCommand::Navigate {
                view,
                url: done.into(),
            },
        );
        self.view_command(view, UiCommand::ShowView { view });
    }

    pub(crate) fn generic_aborting(&self) -> bool {
        self.generic.exam.as_ref().is_some_and(|exam| exam.released)
    }

    pub(crate) fn generic_abort_on_unlock(&mut self) -> bool {
        if self.lock_held() || self.generic.run.is_none() {
            return false;
        }
        let Some(exam) = self.generic.exam.as_mut() else {
            return false;
        };
        if exam.released {
            return true;
        }
        exam.released = true;
        exam.heartbeat_busy = false;
        if let Some(info) = self.views.get_mut(&exam.view) {
            info.queued.clear();
        }
        self.generic.managed = None;
        self.generic.ticket_wait = None;
        self.generic.ticket_generation = self.generic.ticket_generation.wrapping_add(1);
        let run = self.generic.run.as_mut().expect("generic run");
        let sheet = run.sheet.take();
        let effects = run.flow.abort();
        if let Some(id) = sheet {
            self.dismiss(id);
        }
        self.generic_effects(effects);
        self.emit(UiCommand::SetToolbar(ToolbarState::default()));
        true
    }

    pub(crate) fn generic_external_released(&mut self) {
        self.generic_cleanup(false);
    }

    fn generic_cleanup(&mut self, keep_canvas_marker: bool) {
        self.canvas_clear(keep_canvas_marker);
        if let Some(mut run) = self.generic.run.take() {
            let _ = run.flow.dispose();
            for (_, timer) in run.timers {
                self.cancel(timer);
            }
            if let Some(id) = run.sheet {
                self.dismiss(id);
            }
        }
        if let Some(exam) = self.generic.exam.take() {
            self.close_view(exam.view, true);
        }
        self.generic.managed = None;
        self.generic.ticket_wait = None;
        self.generic.starting = false;
        self.canvas.exam = None;
        self.srv.session.set_external_active(false);
        self.srv.session.set_canvas_active(false);
        if !self.p.lock.is_locked() {
            self.p.lock.polite_reset();
        }
        self.emit(UiCommand::SetToolbar(ToolbarState::default()));
    }

    pub(crate) fn generic_recover(&mut self) {
        let mut marker = StateMarker(self.p.state.clone());
        if let Some(left) = marker.load() {
            marker.clear();
            if fp_core::crypto::is_safe_token(&left.attempt_id, 3, 32) && self.lock_held() {
                let view = self.server_view();
                if let Ok(done) = self.cfg.server_url().join(&format!(
                    "student/external-done/{}?reason=interrupted_leave",
                    left.attempt_id
                )) {
                    self.view_command(
                        view,
                        UiCommand::Navigate {
                            view,
                            url: done.into(),
                        },
                    );
                    self.view_command(view, UiCommand::ShowView { view });
                }
            }
        }
    }

    fn generic_finish_page(&mut self, url: &str) {
        let Some(exam) = self.generic.exam.as_ref() else {
            return;
        };
        let Some(url) = web_url(url) else {
            return;
        };
        if !exam
            .finish
            .as_deref()
            .is_some_and(|needle| finish_matches(&url, needle))
        {
            return;
        }
        if let Some(run) = self.generic.run.as_mut() {
            let effects = run.flow.finish_page_seen(&url);
            self.generic_effects(effects);
        } else {
            self.external_finish("finish_url");
        }
    }

    fn external_reopen_after_crash(&mut self) {
        let Some(exam) = self.generic.exam.as_ref() else {
            return;
        };
        if exam.finishing
            || exam.released
            || self
                .generic
                .run
                .as_ref()
                .is_some_and(|run| run.flow.leaving())
            || self.lock_owner() != Some(LockOwner::Managed)
            || !self.p.lock.is_locked()
        {
            return;
        }
        let view = exam.view;
        let start = exam.start.clone();
        let ticket = self.generic.run.as_ref().is_some_and(|run| {
            run.flow.setup().site() == SiteState::Connected && !run.flow.self_started()
        });
        self.external_guard(crate::server::kinds::WEBVIEW_PROCESS_FAILED, "Crashed");
        if ticket {
            self.external_open_with_ticket(start);
        } else {
            self.view_command(
                view,
                UiCommand::Navigate {
                    view,
                    url: start.into(),
                },
            );
        }
    }

    pub(crate) fn generic_event(&mut self, event: &Event) {
        match event {
            Event::SiteDataCleared { view, ok }
                if self
                    .generic
                    .exam
                    .as_ref()
                    .is_some_and(|exam| exam.view == *view) =>
            {
                if !ok {
                    self.generic_notice("The exam data could not be completely cleared. FairPlay will remove the private profile.", true);
                }
                if let Some(run) = self.generic.run.as_mut() {
                    let effects = run.flow.wipe_done();
                    self.generic_effects(effects);
                }
            }
            Event::CloseRequested if self.generic.exam.is_some() => self.generic_quit(),
            Event::Toolbar(ToolbarAction::Button(id)) if id == "external_finish" => {
                self.generic_quit()
            }
            Event::Toolbar(ToolbarAction::Button(id)) if id == "external_keep" => {
                if let Some(run) = self.generic.run.as_mut() {
                    let effects = run.flow.keep_working_pressed();
                    self.generic_effects(effects);
                }
            }
            Event::Toolbar(ToolbarAction::Button(id)) if id == "external_reload" => {
                if let Some(exam) = self.generic.exam.as_ref() {
                    self.view_command(exam.view, UiCommand::Reload { view: exam.view });
                }
            }
            Event::SourceChanged { view, url }
                if self
                    .generic
                    .exam
                    .as_ref()
                    .is_some_and(|exam| exam.view == *view) =>
            {
                self.generic_finish_page(url)
            }
            Event::NavigationCompleted {
                view,
                url,
                nav_id,
                ok,
                ..
            } if self
                .generic
                .exam
                .as_ref()
                .is_some_and(|exam| exam.view == *view) =>
            {
                if let Some(exam) = self.generic.exam.as_mut()
                    && let Some(scope) = exam.scope.as_mut()
                {
                    if *ok && let Some(url) = web_url(url) {
                        scope.did_commit(&url, Some(*nav_id));
                    }
                    scope.did_end(*nav_id);
                }
                if !ok {
                    self.generic_notice("The exam page did not load. Reload to try again.", true);
                    return;
                }
                self.generic_finish_page(url);
            }
            Event::ProcessFailed {
                view,
                kind: ProcessFailure::Crashed,
            } if self
                .generic
                .exam
                .as_ref()
                .is_some_and(|exam| exam.view == *view) =>
            {
                self.external_reopen_after_crash();
            }
            Event::ViewFailed { view, .. }
                if self
                    .generic
                    .exam
                    .as_ref()
                    .is_some_and(|exam| exam.view == *view) =>
            {
                self.generic_notice(
                    "The exam page stopped. Reload to continue; your PC remains locked.",
                    true,
                );
            }
            _ => {}
        }
    }

    pub(crate) fn generic_query(&mut self, view: ViewId, query: &Query) -> Answer {
        if self
            .generic
            .exam
            .as_ref()
            .is_none_or(|exam| exam.view != view || exam.finishing)
            || (!self.generic_aborting()
                && (self.lock_owner() != Some(LockOwner::Managed) || !self.p.lock.is_locked()))
            || (self.generic_aborting() && !matches!(query, Query::Resource { .. }))
        {
            return Answer::deny(query);
        }
        let exam = self.generic.exam.as_mut().expect("matching view");
        match query {
            Query::Navigation(info) => {
                let Some(url) = web_url(&info.url) else {
                    return Answer::deny(query);
                };
                let allowed = if let Some(scope) = exam.scope.as_mut() {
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
                        true
                    } else {
                        false
                    }
                } else {
                    SiteRule::allows(
                        &exam.rules,
                        &url,
                        self.cfg.is_dev() || exam.start.scheme() == "http",
                    )
                };
                if allowed {
                    Answer::Nav(NavDecision::Allow)
                } else {
                    self.external_guard("blocked_navigation", url.host_str().unwrap_or("?"));
                    Answer::deny(query)
                }
            }
            Query::FrameNavigation { url, .. } => Answer::Allow(
                Url::parse(url).is_ok_and(|url| matches!(url.scheme(), "about" | "blob" | "data"))
                    || web_url(url).is_some_and(|url| {
                        exam.scope.as_ref().map_or_else(
                            || {
                                SiteRule::allows(
                                    &exam.rules,
                                    &url,
                                    self.cfg.is_dev() || exam.start.scheme() == "http",
                                )
                            },
                            |scope| scope.response_allowed(&url, None),
                        )
                    }),
            ),
            Query::Resource { url, kind, .. } => Answer::Allow(
                (*kind == ResourceKind::Subresource
                    && Url::parse(url).is_ok_and(|url| matches!(url.scheme(), "data" | "blob")))
                    || web_url(url).is_some_and(|url| {
                        if *kind == ResourceKind::Subresource {
                            fp_session::generic_flow::sign_in_scheme_ok(
                                &url,
                                &exam.start,
                                self.cfg.is_dev(),
                            )
                        } else {
                            exam.scope.as_ref().map_or_else(
                                || {
                                    SiteRule::allows(
                                        &exam.rules,
                                        &url,
                                        self.cfg.is_dev() || exam.start.scheme() == "http",
                                    )
                                },
                                |scope| scope.response_allowed(&url, None),
                            )
                        }
                    }),
            ),
            Query::NewWindow { url, .. } => {
                if web_url(url).is_some_and(|url| url.origin() == exam.start.origin()) {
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

fn timer_index(timer: FlowTimer) -> u8 {
    match timer {
        FlowTimer::AutoQuit => 0,
        FlowTimer::TimeUp => 1,
        FlowTimer::Gentle => 2,
    }
}
