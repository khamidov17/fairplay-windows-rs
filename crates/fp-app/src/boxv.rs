//! The Duke Box overlay of a running managed exam (`ViewKind::Box`, private profile).
//!
//! It opens only while the exam lock is on and bound to an attempt (never in the pre-exam lock, never
//! during a website exam), only for a `box` description the exam server signed within the ceiling that
//! `fp_modes::BoxPolicy` enforces, and it closes with the lock, on a hand-in, when it fails to load or
//! when its page leaves the shared folder twice within five seconds.
//!
//! Gaps the shell/api owners know about (see the handoff): `Query::Resource` carries no HTTP method, so a
//! `blocked_requests` rule that names methods is judged as `GET`; the host strip's "Not part of this exam
//! page" text is the app's `Notice`; the Close button reaches the app as `ToolbarAction::Button("close_box")`.

use crate::api::*;
use crate::app::{App, TimerId};
use crate::config::AppConfig;
use crate::lockctl::LockOwner;
use crate::ports::Ports;
use fp_modes::box_policy::{
    ALREADY_OPEN, BoxPolicy, BoxSpec, LOAD_FAILED, NOT_AVAILABLE, UrlDecision,
};
use fp_session::bridge::{InMessage, actions, dispatch_script};
use serde_json::Value;
use std::collections::HashSet;
use std::time::Duration;

/// The first page must load within this time.
const FIRST_LOAD_WAIT: Duration = Duration::from_secs(30);
/// At most this many different refusals are reported to the teacher.
const MAX_REPORTED: usize = 64;
/// The id of the Box strip's Close button.
pub(crate) const CLOSE_BUTTON: &str = "close_box";

/// The state of this flow, owned by `App`.
pub(crate) struct BoxState {
    view: Option<ViewId>,
    policy: Option<BoxPolicy>,
    answered: bool,
    first_load: Option<TimerId>,
    last_bounce: Option<f64>,
    bounced_url: Option<String>,
    reported: HashSet<String>,
}

impl BoxState {
    pub(crate) fn new(_cfg: &AppConfig, _ports: &Ports) -> Self {
        Self {
            view: None,
            policy: None,
            answered: false,
            first_load: None,
            last_bounce: None,
            bounced_url: None,
            reported: HashSet::new(),
        }
    }

    fn mine(&self, view: ViewId) -> bool {
        self.view == Some(view)
    }

    fn reset(&mut self) {
        self.view = None;
        self.policy = None;
        self.answered = false;
        self.first_load = None;
        self.last_bounce = None;
        self.bounced_url = None;
        self.reported.clear();
    }
}

impl App {
    /// Deliver one app-to-page message to the exam server's page. The one place the Box and the homework
    /// flows send from: the nonce-aware sender of the server flow replaces this body.
    pub(crate) fn send_to_exam_page(&mut self, message: &Value) {
        let target = self
            .views
            .iter()
            .filter(|(_, info)| info.kind == ViewKind::ServerPage)
            .map(|(view, _)| *view)
            .min();
        if let Some(view) = target {
            let script = dispatch_script(message, None);
            self.view_command(view, UiCommand::RunScript { view, script });
        }
    }

    pub(crate) fn boxv_event(&mut self, event: &Event) {
        match event {
            Event::Toolbar(ToolbarAction::Button(id))
                if id == CLOSE_BUTTON && self.boxv.view.is_some() =>
            {
                self.close_box(None, true);
            }
            Event::ViewFailed { view, .. } | Event::ProcessFailed { view, .. }
                if self.boxv.mine(*view) =>
            {
                self.close_box(Some(LOAD_FAILED), true);
            }
            Event::NavigationCompleted { view, ok, url, .. } if self.boxv.mine(*view) => {
                self.box_navigation_completed(*ok, url)
            }
            Event::SourceChanged { view, url } if self.boxv.mine(*view) => {
                self.box_enforce(url);
            }
            _ => {}
        }
    }

    /// A Box that outlives its lock closes at once.
    pub(crate) fn boxv_tick(&mut self) {
        if self.boxv.view.is_some() && !self.lock_held() {
            self.close_box(None, true);
        }
    }

    pub(crate) fn boxv_query(&mut self, view: ViewId, query: &Query) -> Answer {
        if !self.boxv.mine(view) || !self.lock_held() {
            return Answer::deny(query);
        }
        let Some(policy) = self.boxv.policy.clone() else {
            return Answer::deny(query);
        };
        match query {
            Query::Navigation(info) => {
                if policy.allows_page(&info.url, true) {
                    return Answer::Nav(NavDecision::Allow);
                }
                self.box_report(&info.url);
                self.box_answer(true, "");
                Answer::deny(query)
            }
            Query::FrameNavigation { url, .. } => {
                let ok = policy.allows_page(url, false);
                if !ok {
                    self.box_report(url);
                }
                Answer::Allow(ok)
            }
            Query::Resource { url, kind, .. } => {
                let document = !matches!(kind, ResourceKind::Subresource);
                let refused = policy.refuses_request(url, None, document);
                if refused {
                    self.box_report(url);
                }
                Answer::Allow(!refused)
            }
            Query::NewWindow { url, .. } => {
                if policy.allows_popup(url) {
                    self.view_command(
                        view,
                        UiCommand::Navigate {
                            view,
                            url: url.clone(),
                        },
                    );
                } else {
                    self.box_report(url);
                }
                Answer::NewWindow(NewWindowDecision::Refuse)
            }
            Query::Download { .. } => Answer::Download(DownloadDecision::Refuse),
            Query::Permission { .. } | Query::ExternalScheme { .. } | Query::Certificate { .. } => {
                Answer::deny(query)
            }
        }
    }

    fn box_navigation_completed(&mut self, ok: bool, url: &str) {
        if ok && self.box_enforce(url) != UrlDecision::Stay {
            return;
        }
        if self.boxv.answered {
            return;
        }
        if ok {
            self.box_answer(false, &BoxPolicy::host_of(url));
        } else if self.boxv.bounced_url.is_none() {
            self.box_answer(true, "");
        }
    }

    /// The first answer of a Box: it opened (a host to report) or it failed.
    fn box_answer(&mut self, mut failed: bool, host: &str) {
        if self.boxv.answered || self.boxv.view.is_none() {
            return;
        }
        if !failed && host.is_empty() {
            failed = true;
        }
        self.boxv.answered = true;
        if let Some(timer) = self.boxv.first_load.take() {
            self.cancel(timer);
        }
        if failed {
            self.close_box(Some(LOAD_FAILED), true);
        } else {
            self.log("box", format!("open {host}"));
            self.handle(Event::GuardEvent {
                kind: "box_opened".into(),
                detail: host.to_owned(),
            });
            self.send_to_exam_page(&BoxPolicy::result("opened", None));
        }
    }

    /// The page moved outside the shared folder: load the start page again, or close when that
    /// happened a moment ago too.
    fn box_enforce(&mut self, url: &str) -> UrlDecision {
        let Some(policy) = self.boxv.policy.clone() else {
            return UrlDecision::Stay;
        };
        let Some(view) = self.boxv.view else {
            return UrlDecision::Stay;
        };
        let outside = policy.is_outside_prefix(url);
        if outside && self.boxv.bounced_url.as_deref() == Some(url) {
            return UrlDecision::NavigateToStart;
        }
        let now = self.now().as_secs_f64();
        let decision = BoxPolicy::decide_url_change(outside, self.boxv.last_bounce, now);
        match decision {
            UrlDecision::Stay => self.boxv.bounced_url = None,
            UrlDecision::NavigateToStart => {
                self.boxv.last_bounce = Some(now);
                self.boxv.bounced_url = Some(url.to_owned());
                self.box_report(url);
                self.view_command(
                    view,
                    UiCommand::Navigate {
                        view,
                        url: policy.start_url().to_string(),
                    },
                );
            }
            UrlDecision::Close => {
                self.box_report(url);
                self.close_box(None, true);
            }
        }
        decision
    }

    /// A refusal: a notice on the strip and (once per kind, 64 at most) an event for the teacher.
    /// Never the full address.
    fn box_report(&mut self, url: &str) {
        let detail = BoxPolicy::detail(url);
        self.notice("Not part of this exam page", false);
        if self.boxv.reported.len() >= MAX_REPORTED || !self.boxv.reported.insert(detail.clone()) {
            return;
        }
        self.handle(Event::GuardEvent {
            kind: "blocked_navigation".into(),
            detail,
        });
    }

    fn close_box(&mut self, error: Option<&str>, announce: bool) {
        let Some(view) = self.boxv.view else { return };
        if let Some(timer) = self.boxv.first_load.take() {
            self.cancel(timer);
        }
        self.boxv.reset();
        self.close_view(view, true);
        self.log("box", "closed");
        if announce {
            let message = match error {
                None => BoxPolicy::result("closed", None),
                Some(e) => BoxPolicy::result("error", Some(e)),
            };
            self.send_to_exam_page(&message);
        }
    }
}

impl App {
    /// `Command::Forward` of `open_box` / `close_box`.
    pub(crate) fn box_forward(&mut self, message: &InMessage) {
        match message.action.as_str() {
            actions::OPEN_BOX => self.box_open(message),
            actions::CLOSE_BOX => {
                if self.boxv.view.is_none() {
                    self.send_to_exam_page(&BoxPolicy::result("closed", None));
                } else {
                    self.close_box(None, true);
                }
            }
            _ => {}
        }
    }

    fn box_open(&mut self, message: &InMessage) {
        let owner = self.lock_owner();
        let allowed = BoxPolicy::may_be_open(
            self.lock_held(),
            owner == Some(LockOwner::PreLock),
            owner == Some(LockOwner::Managed),
        ) && !self.external_active()
            && !self.p.lock.is_previewing();
        if !allowed {
            self.log("box", "refused: not in a running exam lock");
            self.send_to_exam_page(&BoxPolicy::result("error", Some(NOT_AVAILABLE)));
            return;
        }
        if self.boxv.view.is_some() {
            self.send_to_exam_page(&BoxPolicy::result("error", Some(ALREADY_OPEN)));
            return;
        }
        let spec = message.box_spec.as_ref().and_then(BoxSpec::from_json);
        let Some(policy) = BoxPolicy::try_create(spec.as_ref(), self.cfg.is_dev()) else {
            self.log("box", "refused: config outside the ceiling");
            self.send_to_exam_page(&BoxPolicy::result("error", Some(NOT_AVAILABLE)));
            return;
        };
        let view = self.open_view(ViewKind::Box, ProfileKind::Private);
        self.boxv.reset();
        self.boxv.view = Some(view);
        let start = policy.start_url().to_string();
        self.boxv.policy = Some(policy);
        self.view_command(view, UiCommand::ShowView { view });
        self.view_command(view, UiCommand::Navigate { view, url: start });
        let timer = self.after(FIRST_LOAD_WAIT, |app| {
            app.boxv.first_load = None;
            app.box_answer(true, "");
        });
        self.boxv.first_load = Some(timer);
    }

    /// `Command::CloseBox`: the lock ended, the exam was handed in or another attempt locked.
    pub(crate) fn box_close(&mut self) {
        self.close_box(None, true);
    }
}
