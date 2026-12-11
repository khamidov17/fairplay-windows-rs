use super::*;
use fp_core::connect::scope::{NavigationAction, NavigationKind, SignInScope, Verdict};
use fp_modes::connect_tabs::{self, Spec};
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Tabs {
    wanted: Vec<Spec>,
    views: BTreeMap<ViewId, Spec>,
    scopes: BTreeMap<ViewId, SignInScope>,
    opened: BTreeSet<String>,
    titles: BTreeMap<ViewId, String>,
    active: Option<ViewId>,
    loading: BTreeSet<ViewId>,
}

fn reference_source(raw: &str) -> Result<Option<Url>, ()> {
    if raw.is_empty() {
        Ok(None)
    } else {
        fp_core::uri::parse_url(raw).map(Some).ok_or(())
    }
}
impl App {
    pub(super) fn connect_sync_tabs(&mut self) {
        if !self.connect_owns_lock() {
            return;
        }
        let Some(owner) = self.connect.view else {
            return;
        };
        if !self.views.get(&owner).is_some_and(|v| v.ready) {
            return;
        }
        let Some(page) = self.connect.page.as_ref() else {
            return;
        };
        let Some(session) = self.connect.session.as_ref() else {
            return;
        };
        let wanted = connect_tabs::specs(session.allowed(), page);
        self.connect
            .tabs
            .opened
            .retain(|entry| wanted.iter().any(|s| &s.entry == entry));
        let removed: Vec<_> = self
            .connect
            .tabs
            .views
            .iter()
            .filter(|(_, spec)| !wanted.contains(spec))
            .map(|(view, _)| *view)
            .collect();
        self.connect.tabs.wanted = wanted;
        for view in removed {
            self.connect_close_tab(view);
        }
        let missing: Vec<_> = self
            .connect
            .tabs
            .wanted
            .iter()
            .filter(|spec| {
                !self.connect.tabs.opened.contains(&spec.entry)
                    && !self
                        .connect
                        .tabs
                        .views
                        .values()
                        .any(|s| s.entry == spec.entry)
            })
            .cloned()
            .collect();
        for spec in missing {
            let start = spec.start.clone();
            self.connect_open_tab(spec, start, false);
        }
        self.connect_toolbar(self.connect.status_text.clone());
    }
    fn connect_open_tab(&mut self, spec: Spec, url: Url, select: bool) {
        if !self.connect_owns_lock() || !self.connect.tabs.wanted.contains(&spec) {
            return;
        }
        if let Some(view) = self
            .connect
            .tabs
            .views
            .iter()
            .find_map(|(view, s)| (s.entry == spec.entry).then_some(*view))
        {
            if select {
                self.connect_select_tab(view);
            }
            if url != spec.start
                && self
                    .views
                    .get(&view)
                    .is_some_and(|v| v.source != url.as_str())
            {
                self.connect_mark_loading(view);
                self.connect_toolbar(self.connect.status_text.clone());
                self.view_command(
                    view,
                    UiCommand::Navigate {
                        view,
                        url: url.into(),
                    },
                );
            }
            return;
        }
        if self.connect.tabs.views.len() >= connect_tabs::MAX_TABS {
            return;
        }
        if self.connect.view.is_none() {
            return;
        }
        // The same profile as the exam and the site browser (one sign-in).
        let view = self.open_view(ViewKind::ConnectExam, ProfileKind::Connect);
        let Some(scope) = spec.sign_in_scope() else {
            self.close_view(view, false);
            return;
        };
        self.connect.tabs.scopes.insert(view, scope);
        self.connect.tabs.views.insert(view, spec);
        self.connect.tabs.loading.insert(view);
        self.view_command(
            view,
            UiCommand::Navigate {
                view,
                url: url.into(),
            },
        );
        if select {
            self.connect_select_tab(view);
        }
        let generation = self.lock_generation();
        self.after(Duration::from_secs(25), move |app| {
            if app.lock_generation() == generation
                && app.connect.tabs.views.contains_key(&view)
                && app.views.get(&view).is_some_and(|v| !v.ready)
            {
                app.connect_close_tab(view);
                app.connect_toolbar(Some("An allowed website could not be opened.".into()));
            }
        });
    }
    fn connect_select_tab(&mut self, view: ViewId) {
        if !self.connect_owns_lock()
            || self.connect.exit_dialog.is_some()
            || !(self.connect.view == Some(view) || self.connect.tabs.views.contains_key(&view))
        {
            return;
        }
        if self.connect.tabs.active.or(self.connect.view) == self.connect.view
            && self.connect.view != Some(view)
        {
            self.p.lock.clear_clipboard();
        }
        self.connect.tabs.active = Some(view);
        self.view_command(view, UiCommand::ShowView { view });
        self.connect_toolbar(self.connect.status_text.clone());
    }
    fn connect_close_tab(&mut self, view: ViewId) {
        if self.connect.tabs.views.remove(&view).is_none() {
            return;
        }
        self.connect.tabs.scopes.remove(&view);
        self.connect.tabs.titles.remove(&view);
        self.connect.tabs.loading.remove(&view);
        self.close_view(view, false);
        if self.connect.tabs.active == Some(view) {
            self.connect.tabs.active = self.connect.view;
            if self.connect.exit_dialog.is_none()
                && let Some(owner) = self.connect.view
            {
                self.view_command(owner, UiCommand::ShowView { view: owner });
            }
        }
        self.connect_toolbar(self.connect.status_text.clone());
    }
    pub(super) fn connect_resume_tab(&mut self) {
        if let Some(view) = self.connect.tabs.active.or(self.connect.view) {
            self.connect_select_tab(view);
        }
    }
    pub(super) fn connect_clear_tabs(&mut self) {
        let views = std::mem::take(&mut self.connect.tabs.views);
        for view in views.keys() {
            self.close_view(*view, false);
        }
        self.connect.tabs = Tabs::default();
        if let Some(view) = self.connect.view {
            self.view_command(view, UiCommand::ShowView { view });
        }
    }
    pub(super) fn connect_active_host(&self) -> Option<String> {
        let view = self.connect.tabs.active.or(self.connect.view)?;
        self.views
            .get(&view)
            .and_then(|info| web_url(&info.source))
            .or_else(|| {
                self.connect
                    .tabs
                    .views
                    .get(&view)
                    .map(|spec| spec.start.clone())
            })
            .or_else(|| self.connect.page.clone())
            .and_then(|url| url.host_str().map(str::to_owned))
    }
    pub(super) fn connect_loading(&self) -> Option<f32> {
        self.connect
            .tabs
            .active
            .or(self.connect.view)
            .filter(|view| self.connect.tabs.loading.contains(view))
            .map(|_| 0.25)
    }
    pub(super) fn connect_mark_loading(&mut self, view: ViewId) {
        self.connect.tabs.loading.insert(view);
    }
    pub(super) fn connect_tab_buttons(&self) -> Vec<ToolbarButton> {
        if self.connect.tabs.views.is_empty() {
            return Vec::new();
        }
        let mut buttons = Vec::new();
        if let Some(view) = self.connect.view {
            buttons.push(ToolbarButton {
                id: format!("connect_tab_{view}"),
                label: "Exam".into(),
                enabled: true,
            });
        }
        for spec in &self.connect.tabs.wanted {
            let Some(view) = self
                .connect
                .tabs
                .views
                .iter()
                .find_map(|(view, current)| (current.entry == spec.entry).then_some(view))
            else {
                continue;
            };
            if !self.views.get(view).is_some_and(|v| v.ready) {
                continue;
            }
            let label = self
                .connect
                .tabs
                .titles
                .get(view)
                .cloned()
                .unwrap_or_else(|| spec.label());
            buttons.push(ToolbarButton {
                id: format!("connect_tab_{view}"),
                label: label.clone(),
                enabled: true,
            });
            buttons.push(ToolbarButton {
                id: format!("connect_close_{view}"),
                label: format!("Close {label}"),
                enabled: true,
            });
        }
        buttons
    }
    pub(super) fn connect_tabs_event(&mut self, event: &Event) -> bool {
        match event {
            Event::ContentLoading { view } => {
                self.connect.tabs.loading.insert(*view);
                self.connect_toolbar(self.connect.status_text.clone());
            }
            Event::NavigationCompleted {
                view,
                nav_id,
                url,
                ok,
                ..
            } => {
                if let Some(scope) = self.connect.tabs.scopes.get_mut(view) {
                    if *ok && let Some(url) = web_url(url) {
                        scope.did_commit(&url, Some(*nav_id));
                    }
                    scope.did_end(*nav_id);
                }
                self.connect.tabs.loading.remove(view);
                self.connect_toolbar(self.connect.status_text.clone());
            }
            Event::SourceChanged { view, url } => {
                if let Some(scope) = self.connect.tabs.scopes.get_mut(view)
                    && let Some(url) = web_url(url)
                {
                    scope.did_commit(&url, None);
                }
                self.connect_toolbar(self.connect.status_text.clone());
            }
            Event::Toolbar(ToolbarAction::Stop) if self.connect_owns_lock() => {
                if let Some(view) = self.connect.tabs.active.or(self.connect.view) {
                    self.connect.tabs.loading.remove(&view);
                    self.view_command(view, UiCommand::StopLoading { view });
                    self.connect_toolbar(self.connect.status_text.clone());
                }
                return true;
            }
            Event::ViewReady { view } if self.connect.view == Some(*view) => {
                self.connect_sync_tabs()
            }
            Event::ViewReady { view } => {
                if let Some(spec) = self.connect.tabs.views.get(view) {
                    self.connect.tabs.opened.insert(spec.entry.clone());
                    self.connect_toolbar(self.connect.status_text.clone());
                }
            }
            Event::ViewFailed { view, .. } if self.connect.tabs.views.contains_key(view) => {
                self.connect_close_tab(*view);
                self.connect_toolbar(Some("An allowed website could not be opened.".into()));
                return true;
            }
            Event::ProcessFailed { view, .. } if self.connect.tabs.views.contains_key(view) => {
                self.connect_toolbar(Some(
                    "An allowed website stopped. Close its tab and open its link again.".into(),
                ));
                return true;
            }
            Event::ViewCloseRequested { view } if self.connect.tabs.views.contains_key(view) => {
                self.connect_close_tab(*view);
                return true;
            }
            Event::TitleChanged { view, title } if self.connect.tabs.views.contains_key(view) => {
                let spec = &self.connect.tabs.views[view];
                let title: String = title.chars().filter(|c| !c.is_control()).take(28).collect();
                if !spec.is_box() && !title.trim().is_empty() {
                    self.connect.tabs.titles.insert(*view, title);
                }
                self.connect_toolbar(self.connect.status_text.clone());
            }
            Event::Toolbar(ToolbarAction::Button(id)) => {
                if id == "connect_retry"
                    && self
                        .connect
                        .tabs
                        .active
                        .is_some_and(|v| Some(v) != self.connect.view)
                    && self.connect_owns_lock()
                {
                    let view = self.connect.tabs.active.unwrap();
                    self.connect_mark_loading(view);
                    self.connect_toolbar(self.connect.status_text.clone());
                    self.view_command(view, UiCommand::Reload { view });
                    return true;
                }
                if let Some(view) = id.strip_prefix("connect_tab_").and_then(|s| s.parse().ok()) {
                    self.connect_select_tab(view);
                    return true;
                }
                if let Some(view) = id
                    .strip_prefix("connect_close_")
                    .and_then(|s| s.parse().ok())
                {
                    if self.connect_owns_lock() {
                        self.connect_close_tab(view);
                    }
                    return true;
                }
            }
            Event::Toolbar(
                action @ (ToolbarAction::Back | ToolbarAction::Forward | ToolbarAction::Reload),
            ) if self.connect_owns_lock() => {
                if let Some(view) = self.connect.tabs.active.or(self.connect.view) {
                    let command = match action {
                        ToolbarAction::Back => UiCommand::GoBack { view },
                        ToolbarAction::Forward => UiCommand::GoForward { view },
                        ToolbarAction::Reload if self.connect.view != Some(view) => {
                            UiCommand::Reload { view }
                        }
                        _ => return false,
                    };
                    if matches!(action, ToolbarAction::Reload) {
                        self.connect_mark_loading(view);
                        self.connect_toolbar(self.connect.status_text.clone());
                    }
                    self.view_command(view, command);
                    return true;
                }
            }
            _ => {}
        }
        false
    }
    fn connect_scoped_tab_frame(
        &self,
        view: ViewId,
        spec: &Spec,
        target: &Url,
        source: Option<&Url>,
    ) -> bool {
        matches!(target.scheme(), "blob" | "data")
            || matches!(target.as_str(), "about:blank" | "about:srcdoc")
            || self.connect.tabs.scopes.get(&view).is_some_and(|scope| {
                scope.response_allowed(target, None)
                    && (scope.site().is_exam(target)
                        || source.is_none_or(|source| {
                            source.as_str() == "about:blank" || scope.response_allowed(source, None)
                        }))
            }) && spec.scoped_rule_allows(target, source, false)
    }
    fn connect_scoped_tab_navigation(
        &mut self,
        view: ViewId,
        query: &Query,
        target: &Url,
        source: Option<&Url>,
    ) -> bool {
        let Some(scope) = self.connect.tabs.scopes.get_mut(&view) else {
            return false;
        };
        let Query::Navigation(info) = query else {
            return scope.site().is_exam(target);
        };
        if !scope.site().is_exam(target)
            && source.is_some_and(|source| {
                source.as_str() != "about:blank" && !scope.response_allowed(source, None)
            })
        {
            return false;
        }
        let verdict = scope.decide(&NavigationAction {
            url: target,
            main_frame: true,
            kind: info.kind,
            navigation_id: info.redirected.then_some(info.nav_id),
            source,
            source_origin: source.map(Url::origin),
            method: &info.method,
        });
        match verdict {
            Verdict::Allow => {
                if !info.redirected {
                    scope.note_first_request(info.nav_id, target);
                    scope.did_start(info.nav_id);
                }
                true
            }
            Verdict::AllowPending if info.redirected => {
                scope.did_redirect(info.nav_id);
                true
            }
            _ => false,
        }
    }
    pub(super) fn connect_tabs_query(&mut self, view: ViewId, query: &Query) -> Option<Answer> {
        if !self.connect_owns_lock()
            || !(self.connect.view == Some(view) || self.connect.tabs.views.contains_key(&view))
        {
            return Some(Answer::deny(query));
        }
        let tab = self.connect.tabs.views.get(&view).cloned();
        let reference_current = if tab.is_some() {
            let source = match query {
                Query::Navigation(info) => Some(info.source.as_str()),
                Query::NewWindow { source, .. }
                | Query::FrameNavigation { source, .. }
                | Query::Resource { source, .. } => Some(source.as_str()),
                _ => None,
            };
            match source.map(reference_source).transpose() {
                Ok(source) => source.flatten(),
                Err(()) => return Some(Answer::deny(query)),
            }
        } else {
            None
        };
        let (target, link, popup) = match query {
            Query::Navigation(info) => (
                web_url(&info.url),
                info.user_initiated
                    && !info.redirected
                    && info.kind == NavigationKind::Link
                    && info.method.eq_ignore_ascii_case("GET"),
                false,
            ),
            Query::NewWindow {
                url,
                user_initiated,
                ..
            } => (web_url(url), *user_initiated, true),
            Query::FrameNavigation { url, .. } => {
                return tab.map(|spec| {
                    Answer::Allow(Url::parse(url).is_ok_and(|target| {
                        self.connect_scoped_tab_frame(
                            view,
                            &spec,
                            &target,
                            reference_current.as_ref(),
                        )
                    }))
                });
            }
            Query::Resource { url, kind, .. } => {
                return tab.map(|spec| {
                    Answer::Allow(Url::parse(url).is_ok_and(|target| {
                        if *kind == ResourceKind::Subresource {
                            matches!(target.scheme(), "https" | "blob" | "data")
                                && target.username().is_empty()
                                && target.password().is_none()
                        } else {
                            self.connect_scoped_tab_frame(
                                view,
                                &spec,
                                &target,
                                reference_current.as_ref(),
                            )
                        }
                    }))
                });
            }
            _ => return tab.map(|_| Answer::deny(query)),
        };
        let Some(target) = target else {
            return Some(Answer::deny(query));
        };
        let scoped = tab.as_ref().is_some_and(|spec| {
            spec.scoped_rule_allows(&target, reference_current.as_ref(), true)
                && self.connect_scoped_tab_navigation(
                    view,
                    query,
                    &target,
                    reference_current.as_ref(),
                )
        });
        // Box's own pages move between its sign-in hosts by link, script or form, not only by
        // server redirect, which the sign-in scope does not see. When the scope refused such a
        // step, the Box rules may still admit it; it then joins the chain like a confirmed redirect
        // (so Duo's hand-over from Duke's page still applies). Duo itself is not such a step.
        let own_sign_in_step = !scoped
            && tab
                .as_ref()
                .is_some_and(|spec| spec.is_own_sign_in_step(&target, reference_current.as_ref()));
        if own_sign_in_step && let Some(scope) = self.connect.tabs.scopes.get_mut(&view) {
            scope.admit_chain_step(&target);
            if let Query::Navigation(info) = query
                && !info.redirected
            {
                scope.did_start(info.nav_id);
            }
        }
        if tab.is_some() && (scoped || own_sign_in_step) {
            self.connect_mark_loading(view);
            self.connect_toolbar(self.connect.status_text.clone());
            if popup {
                self.view_command(
                    view,
                    UiCommand::Navigate {
                        view,
                        url: target.into(),
                    },
                );
            }
            return Some(if popup {
                Answer::NewWindow(NewWindowDecision::Refuse)
            } else {
                Answer::Nav(NavDecision::Allow)
            });
        }
        if link
            && let Some(owner) = self
                .connect
                .tabs
                .wanted
                .iter()
                .find(|s| s.owns(&target))
                .cloned()
        {
            self.connect_open_tab(owner, target, true);
            return Some(Answer::deny(query));
        }
        if tab.is_some() {
            let notice = target.host_str().map_or_else(
                || "This website is not allowed during this exam.".to_owned(),
                |host| format!("This website is not allowed during this exam: {host}"),
            );
            if popup {
                self.notice(notice, true);
                return Some(Answer::deny(query));
            }
            return Some(Answer::Nav(NavDecision::Block { notice }));
        }
        None
    }
}
