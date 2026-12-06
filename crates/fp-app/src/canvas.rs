use crate::api::*;
use crate::app::App;
use crate::config::AppConfig;
use crate::lockctl::LockOwner;
use crate::ports::Ports;
use fp_session::bridge::InMessage;
use fp_session::canvas::{CanvasPhase, CanvasPopupPlan, CanvasQuizMarker};
use fp_session::canvas_finish;
use fp_session::canvas_state::CanvasExamState;
use std::path::Path;
use std::time::Duration;
use url::Url;

pub(crate) struct CanvasState {
    pub exam: Option<CanvasExamState>,
    pub finish_pattern: Option<String>,
    pub marker_attempt: Option<String>,
    pub popup: Option<ViewId>,
    finish_due: Option<(Duration, ViewId, String, bool)>,
    recovery_due: Option<Duration>,
}

impl CanvasState {
    pub(crate) fn new(_cfg: &AppConfig, _ports: &Ports) -> Self {
        Self {
            exam: None,
            finish_pattern: None,
            marker_attempt: None,
            popup: None,
            finish_due: None,
            recovery_due: None,
        }
    }
}

fn marker_name(attempt: &str) -> String {
    CanvasQuizMarker::path_for(Path::new(""), attempt)
        .to_string_lossy()
        .into_owned()
}

impl App {
    pub(crate) fn canvas_prepare(&self, message: &InMessage) -> Option<CanvasExamState> {
        let attempt = message.attempt_id.as_ref()?;
        let restored = self.p.state.read(&marker_name(attempt)).ok().flatten();
        let mut state = CanvasExamState::try_create(
            message.url.as_deref(),
            &message.allowed_domains,
            message.canvas_scope_given,
            message.canvas_scope.as_ref(),
            restored.is_some(),
            restored.is_some_and(|bytes| bytes.starts_with(b"armed")),
        )?;
        state.set_finish_usable(
            canvas_finish::compile(message.finish_url_regex.as_deref()).is_some(),
        );
        Some(state)
    }

    pub(crate) fn canvas_clear(&mut self, keep_marker: bool) {
        self.canvas_close_child();
        if !keep_marker && let Some(attempt) = self.canvas.marker_attempt.take() {
            let _ = self.p.state.remove(&marker_name(&attempt));
        }
        self.canvas.exam = None;
        self.canvas.finish_pattern = None;
        self.canvas.finish_due = None;
        self.canvas.recovery_due = None;
    }

    fn canvas_persist(&mut self) {
        if let Some(state) = self.canvas.exam.as_mut() {
            let changed = state.consume_armed_change();
            if state.phase() == CanvasPhase::Quiz
                && let Some(exam) = self.generic.exam.as_ref()
            {
                let bytes: &[u8] = if state.armed() { b"armed" } else { b"quiz" };
                if self
                    .p
                    .state
                    .write(&marker_name(&exam.attempt), bytes)
                    .is_err()
                    && changed
                {
                    self.notice(
                        "The exam recovery state could not be saved. Ask your invigilator.",
                        true,
                    );
                }
            }
        }
    }

    fn canvas_finish_seen(&mut self, view: ViewId, url: &str, frame: bool) {
        if self.canvas.finish_due.is_some() {
            return;
        }
        let Some(state) = self.canvas.exam.as_ref() else {
            return;
        };
        if !state.armed()
            || !state.allows(Some(url))
            || (!frame && !state.allows_main_frame(Some(url), false))
            || !canvas_finish::matches(
                Some(url),
                canvas_finish::compile(self.canvas.finish_pattern.as_deref()).as_ref(),
            )
        {
            return;
        }
        self.canvas.finish_due =
            Some((self.now() + Duration::from_secs(2), view, url.into(), frame));
    }

    fn canvas_recover_page(&mut self, view: ViewId, url: &str) {
        let now = self.now();
        let Some(state) = self.canvas.exam.as_mut() else {
            return;
        };
        let recovery = state.recover(Some(url), now);
        if !recovery.blocked {
            return;
        }
        if let Some(detail) = recovery.report_detail {
            self.external_guard("blocked_navigation", &detail);
        }
        self.notice(CanvasExamState::BLOCKED_NOTICE, false);
        if let Some(url) = recovery.load_url {
            self.view_command(view, UiCommand::Navigate { view, url });
        }
        self.canvas.recovery_due = recovery
            .recheck
            .then_some(now + Duration::from_millis(1100));
    }

    fn canvas_owns_view(&self, view: ViewId) -> bool {
        self.generic.exam.as_ref().is_some_and(|exam| {
            !exam.finishing && (exam.view == view || self.canvas.popup == Some(view))
        }) && self.canvas.exam.is_some()
    }

    fn canvas_close_child(&mut self) {
        let Some(child) = self.canvas.popup.take() else {
            return;
        };
        if self
            .canvas
            .finish_due
            .as_ref()
            .is_some_and(|(_, view, ..)| *view == child)
        {
            self.canvas.finish_due = None;
        }
        self.close_view(child, false);
        if let Some(parent) = self.generic.exam.as_ref().map(|exam| exam.view) {
            self.view_command(parent, UiCommand::ShowView { view: parent });
            self.generic_toolbar();
        }
    }

    pub(crate) fn canvas_event(&mut self, event: &Event) {
        let Some(parent) = self.generic.exam.as_ref().map(|exam| exam.view) else {
            return;
        };
        if self.canvas.exam.is_none() {
            return;
        }
        match event {
            Event::SourceChanged { view, url } if self.canvas_owns_view(*view) => {
                let child = self.canvas.popup == Some(*view);
                let started = self
                    .canvas
                    .exam
                    .as_mut()
                    .is_some_and(|state| state.committed(Some(url)));
                self.canvas_persist();
                if started {
                    self.external_guard("canvas_quiz_started", "");
                }
                if child {
                    if self.canvas.exam.as_ref().is_some_and(|state| {
                        state.allows(Some(url)) && state.blocks_main_frame(Some(url), true)
                    }) {
                        self.external_guard(
                            "blocked_navigation",
                            &CanvasExamState::block_detail(Some(url)),
                        );
                        self.canvas_close_child();
                        return;
                    }
                } else {
                    self.canvas_recover_page(*view, url);
                }
                self.canvas_finish_seen(*view, url, false);
                self.generic_toolbar();
            }
            Event::NavigationCompleted {
                view,
                url,
                ok: true,
                ..
            } if self.canvas_owns_view(*view) => {
                if let Some(state) = self.canvas.exam.as_mut()
                    && state.auto_open_due(Some(url))
                {
                    let url = state.start_url().to_owned();
                    self.canvas_close_child();
                    self.view_command(parent, UiCommand::Navigate { view: parent, url });
                } else {
                    self.canvas_finish_seen(*view, url, false);
                }
            }
            Event::ViewCloseRequested { view } if self.canvas.popup == Some(*view) => {
                self.canvas_close_child()
            }
            Event::Toolbar(ToolbarAction::Button(id)) if id == "close_popup" => {
                self.canvas_close_child()
            }
            Event::Toolbar(ToolbarAction::Button(id)) if id == "canvas_back" => {
                let current = self
                    .views
                    .get(&parent)
                    .map(|info| info.source.clone())
                    .unwrap_or_default();
                if let Some(state) = self.canvas.exam.as_mut()
                    && let Some(url) = state.back_target(Some(&current))
                {
                    state.go_back(Some(&current));
                    self.canvas_close_child();
                    self.view_command(parent, UiCommand::Navigate { view: parent, url });
                }
            }
            Event::Toolbar(ToolbarAction::Button(id)) if id == "canvas_quiz" => {
                if let Some(state) = self.canvas.exam.as_mut() {
                    if self.canvas.finish_due.is_none() {
                        state.go_to_quiz();
                    }
                    let url = state.start_url().to_owned();
                    self.canvas_persist();
                    self.canvas_close_child();
                    self.view_command(parent, UiCommand::Navigate { view: parent, url });
                }
            }
            Event::ViewFailed { view, .. } | Event::ProcessFailed { view, .. }
                if self.canvas.popup == Some(*view) =>
            {
                self.canvas_close_child()
            }
            Event::ViewFailed { .. } | Event::ProcessFailed { .. } => self.generic_event(event),
            _ => {}
        }
    }

    pub(crate) fn canvas_tick(&mut self) {
        let now = self.now();
        if self.canvas.recovery_due.is_some_and(|due| now >= due) {
            self.canvas.recovery_due = None;
            if let Some(view) = self.generic.exam.as_ref().map(|exam| exam.view)
                && let Some(url) = self.views.get(&view).map(|info| info.source.clone())
            {
                self.canvas_recover_page(view, &url);
            }
        }
        if !self
            .canvas
            .finish_due
            .as_ref()
            .is_some_and(|(due, ..)| now >= *due)
        {
            return;
        }
        let (_, view, seen, frame) = self.canvas.finish_due.take().expect("due finish");
        let Some(state) = self.canvas.exam.as_ref() else {
            return;
        };
        if !self.canvas_owns_view(view) {
            return;
        }
        let live_view = if frame {
            self.generic.exam.as_ref().map_or(view, |exam| exam.view)
        } else {
            view
        };
        let live = self.views.get(&live_view).map(|info| info.source.as_str());
        let allowed = state.allows_main_frame(live, self.canvas.popup == Some(view));
        let matched = if frame {
            state.allows(Some(&seen))
        } else {
            canvas_finish::matches(
                live,
                canvas_finish::compile(self.canvas.finish_pattern.as_deref()).as_ref(),
            )
        };
        if allowed && matched {
            self.external_finish("finish_url");
        }
    }

    pub(crate) fn canvas_query(&mut self, view: ViewId, query: &Query) -> Answer {
        if !self.canvas_owns_view(view)
            || self.lock_owner() != Some(LockOwner::Managed)
            || !self.p.lock.is_locked()
        {
            return Answer::deny(query);
        }
        let Some(state) = self.canvas.exam.as_ref() else {
            return Answer::deny(query);
        };
        let child = self.canvas.popup == Some(view);
        let server = |url: &str| {
            Url::parse(url).is_ok_and(|url| url.origin() == self.cfg.server_url().origin())
        };
        match query {
            Query::Navigation(info) => {
                if !server(&info.url)
                    && if child {
                        state.child_allows(Some(&info.url), true)
                    } else {
                        state.allows_main_frame(Some(&info.url), false)
                    }
                {
                    self.canvas_finish_seen(view, &info.url, false);
                    Answer::Nav(NavDecision::Allow)
                } else {
                    self.external_guard(
                        "blocked_navigation",
                        &CanvasExamState::block_detail(Some(&info.url)),
                    );
                    Answer::deny(query)
                }
            }
            Query::FrameNavigation { url, .. } => {
                let allowed = matches!(url.as_str(), "about:blank" | "about:srcdoc")
                    || (!server(url) && state.allows(Some(url)));
                if allowed {
                    self.canvas_finish_seen(view, url, true);
                }
                Answer::Allow(allowed)
            }
            Query::Resource { url, kind, .. } => Answer::Allow(
                !server(url)
                    && match kind {
                        ResourceKind::Document => {
                            if child {
                                state.child_allows(Some(url), true)
                            } else {
                                state.allows_main_frame(Some(url), false)
                            }
                        }
                        ResourceKind::Frame => state.allows(Some(url)),
                        ResourceKind::Subresource => Url::parse(url).is_ok_and(|url| {
                            url.scheme() == "https" || matches!(url.scheme(), "data" | "blob")
                        }),
                    },
            ),
            Query::NewWindow { url, source, .. } => {
                if server(source) || !state.allows(Some(source)) {
                    return Answer::NewWindow(NewWindowDecision::Refuse);
                }
                let plan = if server(url) {
                    CanvasPopupPlan::Block
                } else {
                    state.popup_plan(Some(url))
                };
                if plan == CanvasPopupPlan::Block {
                    return Answer::NewWindow(NewWindowDecision::Refuse);
                }
                if child || plan == CanvasPopupPlan::SameView {
                    if !child {
                        self.canvas_close_child();
                    }
                    self.view_command(
                        view,
                        UiCommand::Navigate {
                            view,
                            url: url.clone(),
                        },
                    );
                    return Answer::NewWindow(NewWindowDecision::Refuse);
                }
                self.canvas_close_child();
                let popup = self.open_view(ViewKind::Canvas, ProfileKind::Private);
                self.canvas.popup = Some(popup);
                self.view_command(popup, UiCommand::ShowView { view: popup });
                self.generic_toolbar();
                Answer::NewWindow(NewWindowDecision::OpenChild { view: popup })
            }
            _ => Answer::deny(query),
        }
    }
}
