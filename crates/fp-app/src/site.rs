//! The start page and the unlocked site browser (`ViewKind::Site`, private profile).
//!
//! The decisions are `fp_session::site_browser` (the coordinator, scheme rules, status cache, loading
//! bar, start-page model) and `fp_session::top_sites`; this module only turns their effects into
//! [`UiCommand`]s and shell events into their calls.
//!
//! * Nothing here opens a site while anything is locked, pre-locked, bound, previewed or busy: the
//!   coordinator's gate is fed the real lock owner and the other flows' busy flags on every decision,
//!   and [`App::site_query`] answers "no" to everything while the PC is locked.
//! * The unlocked browser never downloads, never grants a permission and never starts an external
//!   program. A new window loads in the same view and only for an allowed scheme.
//! * A browser parked at Home is wiped after 15 minutes (a timer) or at the next open that finds it
//!   older (the coordinator), whichever comes first.
//! * What stays on disk: `top-sites.json` (host, title, last address without query, at most 50) in the
//!   app's state folder. Exam pages are never recorded.
//!
//! Notes for the shell: `ToolbarState::can_back` / `can_forward` are always `true` while a site shows
//! (the app does not see the history; the shell ignores a Back that has nowhere to go).

use crate::api::*;
use crate::app::{App, notice_dialog};
use crate::config::{APP_VERSION, AppConfig};
use crate::lockctl::LockOwner;
use crate::ports::{Ports, StateStore};
use fp_core::connect::urls::fairplay_link_target;
use fp_core::http::{ApiRequest, Method};
use fp_session::address;
use fp_session::leave::{GentleLeave, LeaveEffect, LeaveMarkerStore, Marker};
use fp_session::site_browser::{
    ABOUT_SECTIONS, BUSY_TEXT, FREQUENT_CARDS, KEEP_PARKED_MS, LoadingBarModel, OpenSiteResult,
    START_HONESTY, STATUS_PATH, SiteBrowserCoordinator, SiteBrowserState, SiteEffect,
    SiteNavigation, SiteStatusCache, StartPageModel, scheme_decision, short_address,
};
use fp_session::top_sites::{TOP_SITES_FILE, TopSite, TopSites, TopSitesStore};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use url::Url;
use zeroize::Zeroizing;

/// The marker a Connect exam leaves while its page is kept for 60 s (`exam-leave-marker.json`).
pub(crate) const EXAM_LEAVE_MARKER: &str = "exam-leave-marker.json";
/// How long the loading bar stays at 100% before it fades.
const BAR_FADE: Duration = Duration::from_millis(300);

/// `top-sites.json` over the app's [`StateStore`]. A failed read or write is a missing history.
pub(crate) struct StateTopSites(Arc<dyn StateStore>);

impl TopSitesStore for StateTopSites {
    fn load(&self) -> Option<String> {
        let bytes = self.0.read(TOP_SITES_FILE).ok()??;
        String::from_utf8(bytes).ok()
    }
    fn save(&mut self, json: &str) {
        let _ = self.0.write(TOP_SITES_FILE, json.as_bytes());
    }
    fn clear(&mut self) {
        let _ = self.0.remove(TOP_SITES_FILE);
    }
}

/// The leave marker of a Connect exam over the app's [`StateStore`] (same JSON as the file store).
pub(crate) struct StateLeaveMarker(pub Arc<dyn StateStore>);

impl LeaveMarkerStore for StateLeaveMarker {
    fn save(&mut self, marker: &Marker) {
        let json = json!({
            "attemptId": marker.attempt_id,
            "hosts": marker.hosts,
            "startedAt": marker.started_at,
        });
        let _ = self.0.write(EXAM_LEAVE_MARKER, json.to_string().as_bytes());
    }
    fn load(&self) -> Option<Marker> {
        let bytes = self.0.read(EXAM_LEAVE_MARKER).ok()??;
        let v: Value = serde_json::from_slice(&bytes).ok()?;
        Some(Marker {
            attempt_id: v.get("attemptId")?.as_str()?.to_owned(),
            hosts: v
                .get("hosts")?
                .as_array()?
                .iter()
                .filter_map(|h| h.as_str().map(str::to_owned))
                .collect(),
            started_at: v.get("startedAt")?.as_f64()?,
        })
    }
    fn clear(&mut self) {
        let _ = self.0.remove(EXAM_LEAVE_MARKER);
    }
}

/// What the window shows as far as this flow is concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Screen {
    /// Another flow owns the window (an exam, a server page): the toolbar is not ours.
    Away,
    /// The start page.
    Start,
    /// The site view.
    Site,
}

/// The state of this flow, owned by `App`.
pub(crate) struct SiteState {
    coord: SiteBrowserCoordinator<StateTopSites>,
    start: StartPageModel,
    bar: LoadingBarModel,
    screen: Screen,
    view: Option<ViewId>,
    address: Option<String>,
    title: Option<String>,
    connected: Option<bool>,
    park_timer: Option<crate::app::TimerId>,
    /// The main-frame response being loaded carried the exam header (whatever the verdict was):
    /// that page is never recorded as a visit (C# `_examPageInFlight`). Cleared by the next
    /// navigation start (a redirect hop starts one too).
    challenged_page: bool,
    /// The site view showed an http(s) page (a source change was seen) since it was last discarded.
    resume_page: bool,
    /// The view was parked for an exam lock and asked to show its page again.
    lock_parked: bool,
    /// Test builds record the exams the site browser handed to the Connect flow.
    #[cfg(test)]
    pub(crate) begun: Vec<(String, String)>,
}

impl SiteState {
    pub(crate) fn new(cfg: &AppConfig, ports: &Ports) -> Self {
        let store = StateTopSites(ports.state.clone());
        Self {
            coord: SiteBrowserCoordinator::new(TopSites::new(store, !cfg.is_dev())),
            start: StartPageModel::new(None),
            bar: LoadingBarModel::new(),
            screen: Screen::Away,
            view: None,
            address: None,
            title: None,
            connected: None,
            park_timer: None,
            challenged_page: false,
            resume_page: false,
            lock_parked: false,
            #[cfg(test)]
            begun: Vec::new(),
        }
    }

    fn mine(&self, view: ViewId) -> bool {
        self.view == Some(view)
    }
}

impl App {
    /// The facts the coordinator's gate needs, read fresh on every decision.
    fn site_flags(&self) -> SiteBrowserState {
        let owner = self.lock_owner();
        SiteBrowserState {
            locked: self.lock_held(),
            pre_locked: owner == Some(LockOwner::PreLock),
            attempt_bound: owner == Some(LockOwner::Managed),
            native_lock_saved: owner == Some(LockOwner::Native) || self.oj_active(),
            external_active: self.external_active()
                || matches!(owner, Some(LockOwner::Generic | LockOwner::Canvas)),
            exam_lock_busy: self.connect_busy() || owner == Some(LockOwner::Connect),
            device_preview: self.p.lock.is_previewing(),
        }
    }

    fn site_now(&self) -> i64 {
        self.p.clock.wall_ms()
    }

    pub(crate) fn site_event(&mut self, event: &Event) {
        if self.site.screen != Screen::Site {
            match event {
                Event::ContentLoading { .. }
                | Event::TitleChanged { .. }
                | Event::SourceChanged { .. }
                | Event::NavigationCompleted { .. }
                | Event::MainFrameResponse { .. } => return,
                Event::ProcessFailed { view, .. } | Event::ViewFailed { view, .. }
                    if self.site.mine(*view) =>
                {
                    self.site_discard();
                    let _ = self.site.coord.wipe();
                    return;
                }
                _ => {}
            }
        }
        match event {
            Event::Toolbar(action) => self.site_toolbar(action.clone()),
            Event::OpenLink { url } => self.open_fairplay_link(url),
            Event::NetworkChanged { available: true } => self.connect_replay_pending(),
            Event::ViewFailed { view, reason } if self.site.mine(*view) => {
                self.log("site", format!("the site view failed: {reason}"));
                self.site_discard();
                let _ = self.site.coord.wipe();
                self.site_show_start(Some("The browser could not start.".into()));
            }
            Event::ContentLoading { view } if self.site.mine(*view) => {
                if self
                    .site
                    .bar
                    .advance(fp_session::site_browser::BAR_CONTENT_LOADING)
                {
                    self.site_refresh_toolbar();
                }
            }
            Event::TitleChanged { view, title } if self.site.mine(*view) => {
                self.site.title = Some(title.clone());
                if self.site.bar.advance(fp_session::site_browser::BAR_DOM) {
                    self.site_refresh_toolbar();
                }
            }
            Event::SourceChanged { view, url } if self.site.mine(*view) => {
                if url.starts_with("http://") || url.starts_with("https://") {
                    self.site.resume_page = true;
                }
                self.site.address = Some(short_address(url));
                if let Ok(parsed) = Url::parse(url) {
                    let now = self.site_now();
                    let fx = self.site.coord.show_cached_status(&parsed, now);
                    self.site_apply(fx);
                }
                self.site_refresh_toolbar();
            }
            Event::NavigationCompleted { view, ok, url, .. } if self.site.mine(*view) => {
                self.site_navigation_completed(*ok, url)
            }
            Event::MainFrameResponse {
                view,
                challenge_header,
                url,
                ..
            } if self.site.mine(*view) => {
                let Ok(page) = Url::parse(url) else { return };
                if challenge_header.as_deref().is_some_and(|h| !h.is_empty()) {
                    self.site.challenged_page = true;
                }
                // The browser cancels a challenged response (the previous page stays), so no navigation
                // completion follows: the loading bar ends here.
                if fp_session::site_browser::evaluate_challenge(
                    challenge_header.as_deref(),
                    &page,
                    true,
                    true,
                )
                .is_exam_page()
                {
                    let generation = self.site.bar.complete();
                    if generation >= 0 {
                        self.after(BAR_FADE, move |app| app.site_bar_hide(generation));
                    }
                    self.site_refresh_toolbar();
                }
                let flags = self.site_flags();
                let (_, fx) = self.site.coord.on_main_frame_response(
                    challenge_header.as_deref(),
                    &page,
                    true,
                    &flags,
                );
                self.site_apply(fx);
            }
            Event::ProcessFailed { view, .. } if self.site.mine(*view) => {
                self.site.bar.reset();
                self.site_refresh_toolbar();
                self.notice("This page stopped working. Reload it or go Home.", true);
            }
            _ => {}
        }
    }

    pub(crate) fn site_tick(&mut self) {}

    fn site_navigation_completed(&mut self, ok: bool, url: &str) {
        let generation = self.site.bar.complete();
        if generation >= 0 {
            self.after(BAR_FADE, move |app| app.site_bar_hide(generation));
        }
        self.site.address = Some(short_address(url));
        let challenged = std::mem::take(&mut self.site.challenged_page);
        if ok {
            if !challenged && let Ok(parsed) = Url::parse(url) {
                let flags = self.site_flags();
                let now = self.site_now();
                let title = self.site.title.clone();
                let fx = self
                    .site
                    .coord
                    .count_visit(&parsed, title.as_deref(), &flags, now);
                self.site_apply(fx);
            }
        } else {
            self.notice("This page could not be loaded.", true);
        }
        self.site_refresh_toolbar();
    }

    fn site_bar_hide(&mut self, generation: i32) {
        if self.site.bar.hide(generation) {
            self.site_refresh_toolbar();
        }
    }

    // ---- the toolbar and the start page ----

    fn site_toolbar(&mut self, action: ToolbarAction) {
        match (self.site.screen, action) {
            (Screen::Away, _) => {}
            (Screen::Start, ToolbarAction::StartCard(id)) => self.site_start_card(&id),
            (Screen::Start | Screen::Site, ToolbarAction::Address(text)) => {
                self.site_open_typed(&text)
            }
            (Screen::Site, ToolbarAction::Back) => {
                self.site_view_command(|view| UiCommand::GoBack { view })
            }
            (Screen::Site, ToolbarAction::Forward) => {
                self.site_view_command(|view| UiCommand::GoForward { view })
            }
            (Screen::Site, ToolbarAction::Reload) => {
                self.site.bar.start();
                self.site_refresh_toolbar();
                self.site_view_command(|view| UiCommand::Reload { view });
            }
            (Screen::Site, ToolbarAction::Stop) => {
                self.site_view_command(|view| UiCommand::StopLoading { view })
            }
            (Screen::Site, ToolbarAction::Home) => self.site_home(),
            _ => {}
        }
    }

    fn site_view_command(&mut self, make: impl FnOnce(ViewId) -> UiCommand) {
        if let Some(view) = self.site.view {
            self.view_command(view, make(view));
        }
    }

    fn site_start_card(&mut self, id: &str) {
        match id {
            "oj" => {
                self.site_wipe();
                self.oj_start();
            }
            "device_test" => {
                self.site_wipe();
                self.server_device_test_from_start();
            }
            "exams" => {
                self.site_wipe();
                self.server_open_my_exams();
            }
            "check" => self.native_device_check(),
            "about" => {
                let body = self.site_about_text();
                self.ask(notice_dialog("What this app does", &body), |_, _| {});
            }
            other => {
                let Some(host) = other.strip_prefix("site:") else {
                    return;
                };
                let card = self
                    .site
                    .coord
                    .top_sites()
                    .all()
                    .into_iter()
                    .find(|s| s.host == host);
                if let Some(text) = card.and_then(|s| self.site.start.pick_card(&s)) {
                    self.site_open_typed(&text);
                }
            }
        }
    }

    fn site_about_text(&self) -> String {
        let mut text = String::new();
        for (heading, paragraphs) in ABOUT_SECTIONS {
            text.push_str(heading);
            text.push('\n');
            for paragraph in paragraphs {
                text.push_str("\u{2022} ");
                text.push_str(paragraph);
                text.push('\n');
            }
            text.push('\n');
        }
        text.push_str(START_HONESTY);
        text.push('\n');
        text.push_str(&self.cfg.version_label());
        text
    }

    fn site_cards(&self) -> Vec<StartCard> {
        self.site
            .coord
            .top_sites()
            .top(FREQUENT_CARDS)
            .into_iter()
            .map(|s: TopSite| StartCard {
                id: format!("site:{}", s.host),
                title: s.display_title().to_owned(),
                address: s.url,
            })
            .collect()
    }

    fn site_emit_start(&mut self, notice: Option<String>) {
        self.startup_start_page_shown();
        self.emit(UiCommand::SetToolbar(ToolbarState::default()));
        let top_sites = self.site_cards();
        self.emit(UiCommand::ShowStart { notice, top_sites });
    }

    /// The address bar or the start page's search box.
    fn site_open_typed(&mut self, typed: &str) {
        if self.site.start.busy() {
            return;
        }
        self.site.start.begin_open();
        let flags = self.site_flags();
        let now = self.site_now();
        let (result, fx) = self.site.coord.open_typed(typed, &flags, now);
        match result {
            OpenSiteResult::Open(_) => {
                self.site.start.end_open(None);
                self.site_apply(fx);
            }
            OpenSiteResult::Problem(text) | OpenSiteResult::Refused(text) => {
                self.site.start.end_open(Some(&text));
                if self.site.screen == Screen::Start {
                    self.site_emit_start(Some(text));
                } else {
                    self.notice(text, true);
                }
            }
        }
    }

    fn site_home(&mut self) {
        let flags = self.site_flags();
        let now = self.site_now();
        let (_, fx) = self.site.coord.home(&flags, now);
        self.site_apply(fx);
    }

    // ---- effects ----

    fn site_apply(&mut self, effects: Vec<SiteEffect>) {
        for effect in effects {
            match effect {
                SiteEffect::Open(url) => self.site_open_url(&url),
                SiteEffect::SetConnected(connected) => {
                    self.site.connected = connected;
                    self.site_refresh_toolbar();
                }
                SiteEffect::ShowMessage { text, error } => self.notice(text, error),
                SiteEffect::HideMessage => self.notice("", false),
                SiteEffect::ParkAndShowFirstScreen => self.site_park(),
                SiteEffect::DiscardBrowser => self.site_discard(),
                SiteEffect::CloseAndResetFirstScreen(notice) => {
                    self.site_discard();
                    self.site_show_start(notice);
                }
                SiteEffect::RefreshTopSites(_) => {
                    if self.site.screen == Screen::Start {
                        self.site_emit_start(None);
                    }
                }
                SiteEffect::ShowWindow => self.emit(UiCommand::BringToFront),
                SiteEffect::BeginExamLock { challenge, page } => {
                    self.site_begin_exam(challenge, page)
                }
                SiteEffect::FetchSiteStatus { origin } => self.site_fetch_status(origin),
            }
        }
    }

    fn site_open_url(&mut self, url: &Url) {
        if let Some(timer) = self.site.park_timer.take() {
            self.cancel(timer);
        }
        let view = match self.site.view {
            Some(view) => view,
            None => {
                let view = self.open_view(ViewKind::Site, ProfileKind::Connect);
                self.site.view = Some(view);
                view
            }
        };
        self.site.screen = Screen::Site;
        self.site.address = Some(short_address(url.as_str()));
        self.site.title = None;
        self.site.bar.start();
        self.emit(UiCommand::ShowView { view });
        self.site_refresh_toolbar();
        self.view_command(
            view,
            UiCommand::Navigate {
                view,
                url: url.to_string(),
            },
        );
    }

    fn site_toolbar_state(&self) -> ToolbarState {
        ToolbarState {
            mode: ToolbarMode::Site,
            address: self.site.address.clone(),
            address_editable: true,
            can_back: true,
            can_forward: true,
            loading: self
                .site
                .bar
                .visible()
                .then(|| self.site.bar.fraction() as f32),
            status: (self.site.connected == Some(true)).then(|| "Connected to FairPlay".into()),
            status_is_error: false,
            time_text: None,
            buttons: Vec::new(),
        }
    }

    fn site_refresh_toolbar(&mut self) {
        if self.site.screen == Screen::Site {
            let state = self.site_toolbar_state();
            self.emit(UiCommand::SetToolbar(state));
        }
    }

    /// Home: the view stays alive but blank and hidden for 15 minutes.
    fn site_park(&mut self) {
        if let Some(view) = self.site.view {
            self.emit(UiCommand::ParkView {
                view,
                resume: false,
            });
            if let Some(timer) = self.site.park_timer.take() {
                self.cancel(timer);
            }
            let timer = self.after(Duration::from_millis(KEEP_PARKED_MS as u64), |app| {
                app.site_park_expired()
            });
            self.site.park_timer = Some(timer);
        }
        self.site.bar.reset();
        self.site.connected = None;
        self.site_show_start(None);
    }

    fn site_park_expired(&mut self) {
        self.site.park_timer = None;
        let fx = self.site.coord.wipe();
        self.site_apply(fx);
    }

    /// Close the view and delete its profile (cookies, storage, cache).
    fn site_discard(&mut self) {
        if let Some(timer) = self.site.park_timer.take() {
            self.cancel(timer);
        }
        if let Some(view) = self.site.view.take() {
            self.close_view(view, true);
        }
        self.site.resume_page = false;
        self.site.lock_parked = false;
        self.site.bar.reset();
        self.site.connected = None;
        self.site.address = None;
        self.site.title = None;
    }

    /// The unlocked browser the student came from stays alive (its profile carries the sign-in
    /// into the exam) but runs nothing under the lock: loading stopped, blank, muted, hidden.
    /// Nothing is cleared; the last view of the shared profile to close does that.
    pub(crate) fn site_park_for_lock(&mut self) {
        if let Some(view) = self.site.view {
            if let Some(timer) = self.site.park_timer.take() {
                self.cancel(timer);
            }
            // 2026-12-11: the page the student was on comes back after the unlock (Mac parity).
            self.site.lock_parked = self.site.resume_page && self.site.screen == Screen::Site;
            self.emit(UiCommand::ParkView {
                view,
                resume: self.site.lock_parked,
            });
        }
    }

    /// The exam lock ended: the site browser shows the page it was parked on; with none, the start page.
    pub(crate) fn site_show_after_lock(&mut self, notice: Option<String>) {
        let resumable = std::mem::take(&mut self.site.lock_parked);
        let view = self
            .site
            .view
            .filter(|_| resumable && !self.site.coord.is_parked());
        let Some(view) = view else {
            self.site_show_start(notice);
            return;
        };
        self.site.screen = Screen::Site;
        self.site.bar.reset();
        self.emit(UiCommand::ShowView { view });
        self.site_refresh_toolbar();
        if let Some(text) = notice {
            self.notice(text, false);
        }
    }

    fn site_begin_exam(&mut self, challenge: String, page: Url) {
        #[cfg(test)]
        self.site.begun.push((challenge.clone(), page.to_string()));
        // Owner decision 2026-12-07: the exam opens on the profile of this browser, so its
        // sign-in carries into the lock. The browser is therefore kept (and parked blank when the
        // lock is on, see `site_park_for_lock`), never wiped here; the last view of the profile to
        // close clears the personal data.
        self.connect_begin(challenge, page);
    }

    fn site_fetch_status(&mut self, origin: String) {
        let mut request = ApiRequest::new(Method::Post, STATUS_PATH, APP_VERSION);
        request.body = Zeroizing::new(SiteStatusCache::request_body(&origin).into_bytes());
        self.http(request, move |app, result| {
            let connected = match result {
                Ok(response) => {
                    let json: Option<Value> = serde_json::from_slice(&response.body).ok();
                    SiteStatusCache::parse_answer(Some(response.status), json.as_ref())
                }
                Err(_) => None,
            };
            let now = app.site_now();
            let fx = app.site.coord.status_answered(&origin, connected, now);
            app.site_apply(fx);
        });
    }

    // ---- the synchronous questions ----

    pub(crate) fn site_query(&mut self, view: ViewId, query: &Query) -> Answer {
        // A site view that outlived a lock answers no to everything.
        if !self.site.mine(view) || self.site.screen != Screen::Site || self.lock_held() {
            return Answer::deny(query);
        }
        match query {
            Query::Navigation(info) => {
                let Ok(url) = Url::parse(&info.url) else {
                    return Answer::deny(query);
                };
                match scheme_decision(&url) {
                    SiteNavigation::Allow => {
                        self.site.challenged_page = false;
                        if self.site.screen == Screen::Site {
                            self.site.bar.start();
                            self.site_refresh_toolbar();
                        }
                        Answer::Nav(NavDecision::Allow)
                    }
                    SiteNavigation::OpenFairPlayLink => {
                        self.open_fairplay_link(&info.url);
                        Answer::deny(query)
                    }
                    SiteNavigation::Cancel => Answer::deny(query),
                }
            }
            Query::FrameNavigation { url, .. } | Query::Resource { url, .. } => Answer::Allow(
                Url::parse(url).is_ok_and(|u| scheme_decision(&u) == SiteNavigation::Allow),
            ),
            Query::NewWindow { url, .. } => {
                if let Ok(target) = Url::parse(url) {
                    match scheme_decision(&target) {
                        SiteNavigation::Allow => self.view_command(
                            view,
                            UiCommand::Navigate {
                                view,
                                url: target.to_string(),
                            },
                        ),
                        SiteNavigation::OpenFairPlayLink => self.open_fairplay_link(url),
                        SiteNavigation::Cancel => {}
                    }
                }
                Answer::NewWindow(NewWindowDecision::Refuse)
            }
            Query::Download { .. } => {
                self.notice("Downloads are turned off here.", true);
                Answer::Download(DownloadDecision::Refuse)
            }
            Query::Permission { .. } | Query::ExternalScheme { .. } | Query::Certificate { .. } => {
                Answer::deny(query)
            }
        }
    }
}

impl App {
    /// A parked unlocked browser never stays through a lock: wipe it (`Command::WipeSite`, exam start).
    pub(crate) fn site_wipe(&mut self) {
        let fx = self.site.coord.wipe();
        self.site_apply(fx);
        // The view goes even when the coordinator did not know it (a failed start).
        self.site_discard();
        self.site.screen = Screen::Away;
    }

    /// Startup: an exam page kept for 60 s when the app ended is swept; only its marker remains.
    pub(crate) fn site_recover(&mut self) {
        let mut leave = GentleLeave::new(StateLeaveMarker(self.p.state.clone()));
        let Some(effects) = leave.finish_after_crash() else {
            return;
        };
        // No view exists in a fresh process and the shell deletes the private profile folders it
        // finds at start; what is left to do is to end the leave so the marker goes.
        let mut wiped = false;
        for effect in &effects {
            if let LeaveEffect::Wipe(hosts) = effect {
                self.log(
                    "site",
                    format!("finishing a leave of {} host(s)", hosts.len()),
                );
                wiped = true;
            }
        }
        if wiped {
            leave.wipe_done();
        }
    }

    /// Show the native start page (search bar, top sites, links), optionally with a notice.
    pub(crate) fn site_show_start(&mut self, notice: Option<String>) {
        if self.site.view.is_some() && !self.site.coord.is_parked() {
            let fx = self.site.coord.wipe();
            self.site_apply(fx);
        }
        self.site.screen = Screen::Start;
        match &notice {
            Some(text) => self.site.start.apply_notice(text),
            None => self.site.start.reset(),
        }
        self.site_emit_start(notice);
    }

    /// A `fairplay://` link: open it in the site browser (never while locked or an exam is busy).
    pub(crate) fn open_fairplay_link(&mut self, url: &str) {
        let Some(target) = fairplay_link_target(url) else {
            self.link_refused("That link cannot be opened.");
            return;
        };
        // The same address checks as a typed address (scheme, user info, local and private hosts).
        let page = match address::normalize(target.as_str()) {
            Ok(n) => n.url,
            Err(problem) => {
                self.link_refused(&address::UrlProblem::message(&problem));
                return;
            }
        };
        let flags = self.site_flags();
        let now = self.site_now();
        let (opened, fx) = self.site.coord.open_fairplay_link(&page, &flags, now);
        if !opened {
            self.link_refused(BUSY_TEXT);
            return;
        }
        self.emit(UiCommand::BringToFront);
        self.site_apply(fx);
    }

    /// A refused link: said out loud only when no exam is on screen.
    fn link_refused(&mut self, text: &str) {
        if self.lock_held() {
            self.log("site", "a fairplay link was refused while locked");
        } else {
            self.notice(text, true);
        }
    }
}
