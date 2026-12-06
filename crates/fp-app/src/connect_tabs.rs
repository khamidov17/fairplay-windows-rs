use super::*;
use fp_core::connect::scope::NavigationKind;
use fp_modes::connect_tabs::{self, Spec};
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Tabs {
    wanted: Vec<Spec>,
    views: BTreeMap<ViewId, Spec>,
    opened: BTreeSet<String>,
    titles: BTreeMap<ViewId, String>,
    active: Option<ViewId>,
    loading: BTreeSet<ViewId>,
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
        let Some(owner) = self.connect.view else {
            return;
        };
        let view = self.open_view(ViewKind::ConnectExam, ProfileKind::SharedPrivate { owner });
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
            Event::NavigationCompleted { view, .. } => {
                self.connect.tabs.loading.remove(view);
                self.connect_toolbar(self.connect.status_text.clone());
            }
            Event::SourceChanged { .. } => self.connect_toolbar(self.connect.status_text.clone()),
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
                    self.view_command(view, command);
                    return true;
                }
            }
            _ => {}
        }
        false
    }
    pub(super) fn connect_tabs_query(&mut self, view: ViewId, query: &Query) -> Option<Answer> {
        if !self.connect_owns_lock()
            || !(self.connect.view == Some(view) || self.connect.tabs.views.contains_key(&view))
        {
            return Some(Answer::deny(query));
        }
        let tab = self.connect.tabs.views.get(&view).cloned();
        let (target, current, redirected, link, popup) = match query {
            Query::Navigation(info) => (
                web_url(&info.url),
                web_url(&info.source),
                info.redirected,
                info.user_initiated
                    && !info.redirected
                    && info.kind == NavigationKind::Link
                    && info.method.eq_ignore_ascii_case("GET"),
                false,
            ),
            Query::NewWindow {
                url,
                user_initiated,
                source,
            } => (web_url(url), web_url(source), false, *user_initiated, true),
            Query::FrameNavigation { url, source } => {
                return tab.map(|spec| {
                    Answer::Allow(Url::parse(url).is_ok_and(|target| {
                        spec.allows_frame(&target, Url::parse(source).ok().as_ref())
                    }))
                });
            }
            Query::Resource {
                url, kind, source, ..
            } => {
                return tab.map(|spec| {
                    Answer::Allow(Url::parse(url).is_ok_and(|target| {
                        if *kind == ResourceKind::Subresource {
                            matches!(target.scheme(), "https" | "blob" | "data")
                                && target.username().is_empty()
                                && target.password().is_none()
                        } else {
                            spec.allows_frame(&target, Url::parse(source).ok().as_ref())
                        }
                    }))
                });
            }
            _ => return tab.map(|_| Answer::deny(query)),
        };
        let Some(target) = target else {
            return Some(Answer::deny(query));
        };
        if let Some(spec) = &tab
            && spec.allows_page(&target, current.as_ref(), redirected)
        {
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
        tab.map(|_| Answer::deny(query))
    }
}
