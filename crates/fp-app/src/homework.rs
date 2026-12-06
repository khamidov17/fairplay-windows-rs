//! The DKU homework sign-in panel (`ViewKind::Homework`, private profile) and "remember me".
//!
//! No lock is involved: the panel never opens while anything is locked, pre-locked or being tested, and
//! it never stays through a lock. Which pages it may show, when the sign-in is finished and when to load
//! the start page again is `fp_session::homework::HomeworkLogin`; the result (a one-time ticket, a
//! cancel or an error) goes to the exam page as a bridge message and the profile is wiped first.
//!
//! "Remember me" keeps one token in a store protected for the Windows user and gives it back only after
//! Windows Hello or the Windows sign-in prompt. The ports have no such store, so the host supplies one
//! with [`App::set_remember_device`]; until it does, remember-me is unavailable and every action fails
//! closed. The token and the name are never logged and never part of the state value.
//!
//! The Close button of the panel reaches the app as `ToolbarAction::Button("close_homework")`.

use crate::api::*;
use crate::app::{App, TimerId};
use crate::config::AppConfig;
use crate::lockctl::LockOwner;
use crate::ports::Ports;
use fp_session::bridge::{InMessage, actions};
use fp_session::homework::{
    FAILED_MESSAGE, HomeworkLogin, HomeworkNavKind, HomeworkOpenDecision, HomeworkPanel,
    HomeworkRemember, NOT_PART_OF_SIGN_IN, PAGE_FAILED_MESSAGE, REMEMBER_UNAVAILABLE,
    RememberGateResult, RememberStore, StoreError,
};
use serde_json::{Value, json};
use std::sync::Arc;

/// The id of the panel's Close button.
pub(crate) const CLOSE_BUTTON: &str = "close_homework";

/// Windows Hello (or the Windows sign-in prompt) and the protected token store, from the host.
pub trait RememberDevice: Send + Sync {
    fn cancel(&self);
    /// The PC can show Windows Hello or the sign-in prompt.
    fn can_gate(&self) -> bool;
    /// The protected store works.
    fn is_working(&self) -> bool;
    fn save(&self, token: &str, name: &str) -> Result<(), StoreError>;
    fn load(&self) -> Result<Option<String>, StoreError>;
    fn forget(&self);
    /// The name stored with the token (never the token).
    fn name(&self) -> Option<String>;
    /// Show the prompt with this reason and wait. Runs on a worker thread, never the UI thread.
    fn prompt(&self, reason: &str) -> RememberGateResult;
}

struct DeviceStore(Arc<dyn RememberDevice>);

impl RememberStore for DeviceStore {
    fn is_working(&self) -> bool {
        self.0.is_working()
    }
    fn save(&mut self, token: &str, name: &str) -> Result<(), StoreError> {
        self.0.save(token, name)
    }
    fn load(&self) -> Result<Option<String>, StoreError> {
        self.0.load()
    }
    fn forget(&mut self) {
        self.0.forget();
    }
    fn name(&self) -> Option<String> {
        self.0.name()
    }
}

struct Remember {
    device: Arc<dyn RememberDevice>,
    logic: HomeworkRemember<DeviceStore>,
}

/// The state of this flow, owned by `App`.
pub(crate) struct HomeworkState {
    login: Option<HomeworkLogin>,
    view: Option<ViewId>,
    done: bool,
    notice_timer: Option<TimerId>,
    remember: Option<Remember>,
}

impl HomeworkState {
    pub(crate) fn new(_cfg: &AppConfig, _ports: &Ports) -> Self {
        Self {
            login: None,
            view: None,
            done: false,
            notice_timer: None,
            remember: None,
        }
    }

    fn mine(&self, view: ViewId) -> bool {
        self.view == Some(view)
    }
}

fn remember_error(error: &str) -> Value {
    json!({ "type": fp_session::bridge::types::REMEMBER_RESULT, "error": error })
}

impl App {
    /// The host gives the app its Windows Hello gate and protected store. Without it remember-me stays
    /// unavailable.
    pub fn set_remember_device(&mut self, device: Arc<dyn RememberDevice>) {
        let gate = device.clone();
        self.homework.remember = Some(Remember {
            device: device.clone(),
            logic: HomeworkRemember::new(DeviceStore(device), move || gate.can_gate()),
        });
        self.homework_refresh_remember(false);
    }

    pub(crate) fn homework_cancel_work(&self) {
        if let Some(remember) = &self.homework.remember {
            remember.device.cancel();
        }
    }

    pub(crate) fn homework_refresh_remember(&mut self, send: bool) {
        let value = self.homework_remember_state();
        self.srv.session.set_homework_remember(Some(value));
        if send && self.srv.view.is_some() {
            self.server_send(self.srv.session.state_message());
        }
    }

    /// The `homeworkRemember` value of the exam page's state message (never the token).
    pub fn homework_remember_state(&self) -> Value {
        match &self.homework.remember {
            Some(r) => r.logic.state_value(),
            None => json!({ "available": false, "name": Value::Null }),
        }
    }

    /// Something that must stop a sign-in or a token hand-out: a lock, a bound exam or a device test.
    fn homework_refusal(&self) -> Option<&'static str> {
        let owner = self.lock_owner();
        HomeworkLogin::refuse_reason(
            self.lock_held(),
            owner.is_some() && owner != Some(LockOwner::PreLock),
            owner == Some(LockOwner::PreLock),
            self.p.lock.is_previewing(),
        )
    }

    pub(crate) fn homework_event(&mut self, event: &Event) {
        match event {
            Event::RememberAvailabilityChanged => self.homework_refresh_remember(true),
            Event::Toolbar(ToolbarAction::Button(id))
                if id == CLOSE_BUTTON && self.homework.view.is_some() =>
            {
                self.homework_finish(HomeworkLogin::result_cancelled);
            }
            Event::ViewFailed { view, .. } if self.homework.mine(*view) => {
                self.homework_finish(|state| HomeworkLogin::result_error(state, FAILED_MESSAGE));
            }
            Event::ProcessFailed { view, .. } if self.homework.mine(*view) => {
                self.homework_finish(|state| {
                    HomeworkLogin::result_error(state, PAGE_FAILED_MESSAGE)
                });
            }
            Event::NavigationCompleted { view, ok, url, .. } if self.homework.mine(*view) => {
                if self.homework.done || !*ok {
                    return;
                }
                let resume = self
                    .homework
                    .login
                    .as_mut()
                    .is_some_and(|login| login.should_resume(Some(url)));
                if resume
                    && let Some(start) = self
                        .homework
                        .login
                        .as_ref()
                        .map(|l| l.start_url().to_string())
                {
                    self.log("homework", "resume start page");
                    self.homework_navigate(start);
                }
            }
            _ => {}
        }
    }

    /// A panel that outlives the start of a lock closes at once (the page asked for it, but a lock
    /// that began meanwhile wins).
    pub(crate) fn homework_tick(&mut self) {
        if self.homework.view.is_some() && self.lock_held() {
            self.homework_close();
        }
    }

    pub(crate) fn homework_query(&mut self, view: ViewId, query: &Query) -> Answer {
        if !self.homework.mine(view) || self.homework.done || self.lock_held() {
            return Answer::deny(query);
        }
        match query {
            Query::Navigation(info) => {
                let Some(login) = self.homework.login.as_mut() else {
                    return Answer::deny(query);
                };
                let nav = login.on_navigation_starting(Some(&info.url), true);
                match nav.kind {
                    HomeworkNavKind::Allow => Answer::Nav(NavDecision::Allow),
                    HomeworkNavKind::Finish => {
                        let ticket = nav.ticket.unwrap_or_default();
                        self.log("homework", "finish");
                        self.homework_finish(move |state| {
                            HomeworkLogin::result_ticket(state, &ticket)
                        });
                        Answer::deny(query)
                    }
                    HomeworkNavKind::IgnoreFinish => {
                        self.log("homework", "finish ignored: state mismatch");
                        Answer::deny(query)
                    }
                    HomeworkNavKind::Block => {
                        self.homework_blocked(&info.url);
                        Answer::deny(query)
                    }
                }
            }
            Query::FrameNavigation { url, .. } => {
                if url.eq_ignore_ascii_case("about:blank") {
                    return Answer::Allow(true);
                }
                let allowed = self.homework.login.as_mut().is_some_and(|l| {
                    l.on_navigation_starting(Some(url), false).kind == HomeworkNavKind::Allow
                });
                if !allowed {
                    self.homework_blocked(url);
                }
                Answer::Allow(allowed)
            }
            Query::Resource { url, kind, .. } => match kind {
                ResourceKind::Subresource => Answer::Allow(true),
                ResourceKind::Document | ResourceKind::Frame => Answer::Allow(
                    self.homework
                        .login
                        .as_ref()
                        .is_some_and(|l| l.is_allowed_url(Some(url))),
                ),
            },
            Query::NewWindow { url, .. } => {
                let allowed = self.homework.login.as_mut().is_some_and(|l| {
                    l.on_navigation_starting(Some(url), false).kind == HomeworkNavKind::Allow
                });
                if allowed {
                    self.homework_navigate(url.clone());
                } else {
                    self.homework_blocked(url);
                }
                Answer::NewWindow(NewWindowDecision::Refuse)
            }
            Query::Download { .. } => Answer::Download(DownloadDecision::Refuse),
            Query::Permission { .. } | Query::ExternalScheme { .. } | Query::Certificate { .. } => {
                Answer::deny(query)
            }
        }
    }

    fn homework_blocked(&mut self, url: &str) {
        let host = HomeworkLogin::host_of(Some(url));
        let shown = if host.is_empty() { "(other)" } else { &host };
        self.log("homework", format!("blocked {shown}"));
        self.notice(NOT_PART_OF_SIGN_IN, false);
        if let Some(timer) = self.homework.notice_timer.take() {
            self.cancel(timer);
        }
        let timer = self.after(std::time::Duration::from_secs(4), |app| {
            app.homework.notice_timer = None;
            app.notice("", false);
        });
        self.homework.notice_timer = Some(timer);
    }

    fn homework_navigate(&mut self, url: String) {
        if let Some(view) = self.homework.view {
            self.view_command(view, UiCommand::Navigate { view, url });
        }
    }

    /// The sign-in ended: the profile is wiped and closed first, then the page hears the result.
    fn homework_finish(&mut self, result: impl FnOnce(&str) -> Value) {
        if self.homework.done {
            return;
        }
        let Some(state) = self.homework.login.as_ref().map(|l| l.state().to_owned()) else {
            return;
        };
        self.homework.done = true;
        self.homework_close();
        let message = result(&state);
        self.send_to_exam_page(&message);
    }

    /// Close the panel and delete its profile; nothing is sent.
    fn homework_close(&mut self) {
        if let Some(timer) = self.homework.notice_timer.take() {
            self.cancel(timer);
        }
        self.homework.login = None;
        self.homework.done = false;
        if let Some(view) = self.homework.view.take() {
            self.close_view(view, true);
        }
    }
}

impl App {
    /// `Command::Forward` of the homework login and remember actions.
    pub(crate) fn homework_forward(&mut self, message: &InMessage) {
        match message.action.as_str() {
            actions::OPEN_HOMEWORK_LOGIN => self.homework_open(message),
            actions::CLEAR_HOMEWORK_LOGIN => self.homework_close(),
            actions::REMEMBER_SAVE => self.remember_save(message),
            actions::REMEMBER_FORGET => {
                if let Some(r) = self.homework.remember.as_mut() {
                    r.logic.forget();
                }
                self.homework_refresh_remember(true);
            }
            actions::REMEMBER_UNLOCK => self.remember_unlock(),
            _ => {}
        }
    }

    /// `Command::AbortHomeworkLogin`: a lock, an exam or a device test starts; no result is sent.
    pub(crate) fn homework_abort(&mut self) {
        self.homework_close();
    }

    fn homework_open(&mut self, message: &InMessage) {
        let state = message.state.clone().unwrap_or_default();
        let refuse = self.homework_refusal();
        let already_open = self.homework.view.is_some();
        let policy = if refuse.is_none() && !already_open {
            HomeworkLogin::try_create(
                message.state.as_deref(),
                message.start_url.as_deref(),
                message.allowed_hosts.as_deref(),
                message.finish_url.as_deref(),
                message.resume_paths.as_deref(),
            )
        } else {
            None
        };
        let decision = HomeworkPanel::decide_open(refuse, already_open, policy.is_some(), true);
        match (decision, policy) {
            (HomeworkOpenDecision::Open, Some(policy)) => {
                let start = policy.start_url().to_string();
                self.log(
                    "homework",
                    format!("open {}", HomeworkLogin::host_of(Some(&start))),
                );
                let view = self.open_view(ViewKind::Homework, ProfileKind::Private);
                self.homework.view = Some(view);
                self.homework.login = Some(policy);
                self.homework.done = false;
                self.view_command(view, UiCommand::ShowView { view });
                self.view_command(view, UiCommand::Navigate { view, url: start });
            }
            (HomeworkOpenDecision::Refused, _) => {
                let reason = refuse.unwrap_or(FAILED_MESSAGE);
                self.send_to_exam_page(&HomeworkLogin::result_error(&state, reason));
            }
            (HomeworkOpenDecision::BadParameters, _) => {
                self.log("homework", "refused: bad parameters");
                self.send_to_exam_page(&HomeworkLogin::result_error(&state, FAILED_MESSAGE));
            }
            _ => {
                self.send_to_exam_page(&HomeworkLogin::result_error(&state, FAILED_MESSAGE));
            }
        }
    }

    fn remember_save(&mut self, message: &InMessage) {
        let saved = match self.homework.remember.as_mut() {
            Some(r) => r
                .logic
                .save(message.token.as_deref(), message.remember_name.as_deref()),
            None => false,
        };
        self.send_to_exam_page(&HomeworkRemember::<DeviceStore>::save_result(saved));
        self.homework_refresh_remember(true);
    }

    fn remember_unlock(&mut self) {
        let busy = self.homework_refusal().is_some();
        let Some(remember) = self.homework.remember.as_mut() else {
            self.send_to_exam_page(&remember_error(REMEMBER_UNAVAILABLE));
            return;
        };
        let reason = match remember.logic.begin_unlock(busy) {
            Ok(reason) => reason,
            Err(reply) => {
                self.send_to_exam_page(&reply);
                return;
            }
        };
        let device = remember.device.clone();
        self.spawn(
            move || device.prompt(reason),
            |app, outcome| {
                // Asked again after the prompt: a lock or exam that began meanwhile gets no token.
                let busy = app.homework_refusal().is_some();
                let reply = match app.homework.remember.as_mut() {
                    Some(r) => r.logic.finish_unlock(outcome, busy),
                    None => remember_error(REMEMBER_UNAVAILABLE),
                };
                app.send_to_exam_page(&reply);
            },
        );
    }
}
