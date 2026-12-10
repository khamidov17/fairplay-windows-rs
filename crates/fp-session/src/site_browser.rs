//! The unlocked site browser (SiteBrowserPolicy.cs, SiteBrowserCoordinator.cs, SiteStatus.cs,
//! StartPageModel.cs, LoadingBarModel.cs, AboutText.cs). The coordinator is sans-IO: every call
//! takes the current time and the shell's state and returns the [`SiteEffect`]s the shell performs.

use crate::address::{self, UrlProblem};
use crate::top_sites::{TopSite, TopSites, TopSitesStore};
use crate::web_search;
use fp_core::connect::generic::SelfStartGate;
use fp_core::connect::urls::{
    challenge_header, challenge_origin_matches, fairplay_link_target, origin,
};
use serde_json::Value;
use std::collections::HashMap;
use url::Url;

// ---------------------------------------------------------------- exam challenge gate

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChallengeKind {
    None,
    Accept,
    RefuseOrigin,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChallengeVerdict {
    pub kind: ChallengeKind,
    pub challenge: Option<String>,
}

impl ChallengeVerdict {
    pub fn is_exam_page(&self) -> bool {
        self.kind != ChallengeKind::None
    }
}

pub const REFUSED_TEXT: &str = "FairPlay could not check this exam page. Reload it and try again. Your computer is not locked.";

/// The X-FairPlay-Exam header is read only from a native main-frame HTTP response, and only trusted
/// when its signed origin is the origin that answered.
pub fn evaluate_challenge(
    header: Option<&str>,
    response: &Url,
    is_main_frame: bool,
    is_http_response: bool,
) -> ChallengeVerdict {
    let none = ChallengeVerdict {
        kind: ChallengeKind::None,
        challenge: None,
    };
    if !is_main_frame || !is_http_response || !matches!(response.scheme(), "http" | "https") {
        return none;
    }
    let Some(challenge) = header.and_then(challenge_header) else {
        return none;
    };
    if challenge_origin_matches(challenge, response) {
        ChallengeVerdict {
            kind: ChallengeKind::Accept,
            challenge: Some(challenge.to_owned()),
        }
    } else {
        ChallengeVerdict {
            kind: ChallengeKind::RefuseOrigin,
            challenge: None,
        }
    }
}

// ---------------------------------------------------------------- policy

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SiteNavigation {
    OpenFairPlayLink,
    Allow,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SiteResponse {
    Allow,
    Download,
}

pub const PLACEHOLDER: &str = "Search or enter website";
pub const FREQUENT_CARDS: i64 = 3;
pub const HONESTY: &str =
    "FairPlay locks this computer only when an exam asks you first. It cannot stop other devices.";

/// The host of an http(s) address, without `www.`; any other text is returned unchanged.
pub fn short_address(full: &str) -> String {
    let Ok(u) = Url::parse(full) else {
        return full.to_owned();
    };
    if !matches!(u.scheme(), "http" | "https") {
        return full.to_owned();
    }
    let Some(h) = u.host_str().filter(|h| !h.is_empty()) else {
        return full.to_owned();
    };
    let lower = h.to_ascii_lowercase();
    lower
        .strip_prefix("www.")
        .map_or_else(|| h.to_owned(), str::to_owned)
}

pub fn scheme_decision(url: &Url) -> SiteNavigation {
    match url.scheme() {
        "fairplay" => SiteNavigation::OpenFairPlayLink,
        "http" | "https" | "about" | "blob" | "data" => SiteNavigation::Allow,
        _ => SiteNavigation::Cancel,
    }
}

pub fn response_decision(
    content_disposition: Option<&str>,
    can_show_mime_type: bool,
    is_main_frame: bool,
) -> SiteResponse {
    let attachment =
        content_disposition.is_some_and(|d| d.to_lowercase().starts_with("attachment"));
    if attachment || (!can_show_mime_type && is_main_frame) {
        SiteResponse::Download
    } else {
        SiteResponse::Allow
    }
}

/// What the address bar submits: an address as typed, or a web search, then the address checks.
pub fn submit_address(typed: &str) -> address::UrlResult {
    address::normalize(&web_search::resolve(typed))
}

pub fn frequent_row<S: TopSitesStore>(sites: &TopSites<S>) -> Vec<TopSite> {
    sites.top(FREQUENT_CARDS)
}

/// `fairplay://open?url=...` in the command line: the first valid link wins.
pub fn route_scheme_args(args: &[String]) -> Option<Url> {
    args.iter()
        .filter(|a| a.len() >= 9 && a[..9].eq_ignore_ascii_case("fairplay:"))
        .find_map(|a| Url::parse(a).ok().and_then(|_| fairplay_link_target(a)))
}

/// The origin used for the site-status question: scheme, host and port, never a path.
pub fn site_origin(url: &Url) -> Option<String> {
    origin(url)
}

// ---------------------------------------------------------------- site status cache

pub const STATUS_TTL_MS: i64 = 600_000;
pub const STATUS_PATH: &str = "api/public/site-status";
pub const STATUS_REQUEST_TIMEOUT_MS: i64 = 3_000;

/// Per-origin "is this site connected to FairPlay" answers, kept 10 minutes. Unknown is never kept.
#[derive(Debug, Default)]
pub struct SiteStatusCache {
    cache: HashMap<String, (bool, i64)>,
}

impl SiteStatusCache {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn get(&self, origin: &str, now_ms: i64) -> Option<bool> {
        self.cache
            .get(origin)
            .and_then(|&(c, at)| (now_ms - at < STATUS_TTL_MS).then_some(c))
    }
    pub fn put(&mut self, origin: &str, connected: Option<bool>, now_ms: i64) {
        if let Some(v) = connected {
            self.cache.insert(origin.to_owned(), (v, now_ms));
        }
    }
    pub fn request_body(origin: &str) -> String {
        serde_json::json!({ "origin": origin }).to_string()
    }
    /// 200 with `state` of `connected` or `not_connected`; anything else is unknown.
    pub fn parse_answer(status: Option<u16>, json: Option<&Value>) -> Option<bool> {
        if status != Some(200) {
            return None;
        }
        match json?.as_object()?.get("state")?.as_str()? {
            "connected" => Some(true),
            "not_connected" => Some(false),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------- loading bar

pub const BAR_START: f64 = 0.08;
pub const BAR_CONTENT_LOADING: f64 = 0.30;
pub const BAR_DOM: f64 = 0.70;
pub const BAR_ALMOST: f64 = 0.90;
pub const BAR_STEP_SECONDS: f64 = 0.25;

#[derive(Debug, Default)]
pub struct LoadingBarModel {
    visible: bool,
    fraction: f64,
    generation: i32,
    completing: bool,
}

impl LoadingBarModel {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn visible(&self) -> bool {
        self.visible
    }
    pub fn fraction(&self) -> f64 {
        self.fraction
    }
    pub fn generation(&self) -> i32 {
        self.generation
    }
    pub fn completing(&self) -> bool {
        self.completing
    }
    pub fn start(&mut self) -> i32 {
        self.generation += 1;
        self.fraction = if !self.visible || self.completing {
            BAR_START
        } else {
            self.fraction.max(BAR_START)
        };
        self.visible = true;
        self.completing = false;
        self.generation
    }
    pub fn advance(&mut self, to: f64) -> bool {
        if !self.visible || self.completing {
            return false;
        }
        let to = to.min(BAR_ALMOST);
        if to <= self.fraction {
            return false;
        }
        self.fraction = to;
        true
    }
    /// Runs to 100% and returns the generation the fade must present to [`Self::hide`]; -1 when nothing shows.
    pub fn complete(&mut self) -> i32 {
        if !self.visible {
            return -1;
        }
        self.completing = true;
        self.fraction = 1.0;
        self.generation
    }
    pub fn hide(&mut self, generation: i32) -> bool {
        if generation != self.generation || !self.visible {
            return false;
        }
        self.visible = false;
        self.completing = false;
        self.fraction = 0.0;
        true
    }
    pub fn reset(&mut self) {
        self.generation += 1;
        self.visible = false;
        self.completing = false;
        self.fraction = 0.0;
    }
}

// ---------------------------------------------------------------- start page

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartStateKind {
    Empty,
    BadUrl,
    Checking,
    Notice,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartState {
    pub kind: StartStateKind,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartLink {
    OpenExams,
    CheckPc,
    About,
    ContinueDkuOj,
    TestDevice,
}

pub const START_SEARCH_BARS: usize = 1;
pub const START_HONESTY: &str =
    "FairPlay locks this PC only when an exam asks you first. It cannot stop other devices.";
pub const FREQUENT_HEADER: &str = "Frequently visited";

pub fn link_title(l: StartLink) -> &'static str {
    match l {
        StartLink::OpenExams => "Open my FairPlay exams",
        StartLink::CheckPc => "Check this PC",
        StartLink::About => "What this app does",
        StartLink::ContinueDkuOj => "Continue with DKU OJ",
        StartLink::TestDevice => "Test my device",
    }
}

pub const START_LINKS: [StartLink; 5] = [
    StartLink::OpenExams,
    StartLink::CheckPc,
    StartLink::About,
    StartLink::ContinueDkuOj,
    StartLink::TestDevice,
];

#[derive(Debug)]
pub struct StartPageModel {
    state: StartState,
    compat_notice: Option<String>,
}

impl StartPageModel {
    pub fn new(compat_notice: Option<&str>) -> Self {
        Self {
            state: StartState {
                kind: StartStateKind::Empty,
                text: String::new(),
            },
            compat_notice: compat_notice.map(str::to_owned),
        }
    }
    pub fn compat_notice(&self) -> Option<&str> {
        self.compat_notice.as_deref()
    }
    pub fn state(&self) -> &StartState {
        &self.state
    }
    pub fn busy(&self) -> bool {
        self.state.kind == StartStateKind::Checking
    }
    pub fn cards<S: TopSitesStore>(&self, top: &TopSites<S>) -> Vec<TopSite> {
        top.top(FREQUENT_CARDS)
    }
    pub fn frequent_visible<S: TopSitesStore>(&self, top: &TopSites<S>) -> bool {
        !self.cards(top).is_empty()
    }
    fn set(&mut self, kind: StartStateKind, text: &str) {
        self.state = StartState {
            kind,
            text: text.to_owned(),
        };
    }
    pub fn apply_problem(&mut self, m: &str) {
        self.set(StartStateKind::BadUrl, m);
    }
    pub fn apply_checking(&mut self, m: &str) {
        self.set(StartStateKind::Checking, m);
    }
    pub fn apply_notice(&mut self, m: &str) {
        self.set(StartStateKind::Notice, m);
    }
    pub fn reset(&mut self) {
        self.set(StartStateKind::Empty, "");
    }
    /// The text to open, or None while an open is being checked.
    pub fn submit(&self, typed: &str) -> Option<String> {
        if self.busy() {
            None
        } else {
            Some(web_search::resolve(typed))
        }
    }
    pub fn pick_card(&self, site: &TopSite) -> Option<String> {
        if self.busy() {
            None
        } else {
            Some(site.url.clone())
        }
    }
    pub fn begin_open(&mut self) {
        self.apply_checking("Opening this website...");
    }
    pub fn end_open(&mut self, problem: Option<&str>) {
        match problem {
            None => self.reset(),
            Some(p) => self.apply_problem(p),
        }
    }
}

/// Text of the "What this app does" screen (Windows wording).
pub const ABOUT_SECTIONS: [(&str, &[&str]); 4] = [
    (
        "What runs on this PC",
        &[
            "When an exam asks you first and you agree, a window covers every screen above other windows. FairPlay installs a keyboard hook that swallows escape shortcuts, hides the taskbar, and uses a separate exam desktop when Windows allows it.",
            "A built-in web view uses the same sign-in as the site browser you came from, so you do not sign in twice. Cookies and site data are cleared when the last view closes and before the first page of a run; only cached site files stay on this PC between runs. It opens new windows in the same view, turns off copying out and downloads, and shows file pickers inside the locked window (upload only).",
            "No camera, no microphone and no recording.",
        ],
    ),
    (
        "What it can see",
        &[
            "The names of running apps, to offer to close them before the lock starts. Each app is asked to quit in the normal way, only after you press \"Close them and lock\". FairPlay never forces an app to quit. \"Cancel\" closes nothing. When no app is in the way the exam locks at once and nothing is asked; an app opened while the exam lock is on is asked to quit in the same way.",
            "It does not read the web page and does not record keystrokes.",
            "A website you type yourself is not sent to anyone. Only its address (scheme, host and port, never a path) may be sent to the FairPlay server, to find out whether the site is connected to FairPlay.",
        ],
    ),
    (
        "What it leaves behind",
        &[
            "The sites you open most (host, page title and the last page address without its query), up to 50, in this app's folder on this PC. Exam pages are never recorded and nothing is sent anywhere.",
            "Your own clipboard is held in memory when the lock starts, cleared, and put back when the lock ends. It is never written to disk.",
            "When you leave, the page stays loaded out of sight for 60 seconds so that anything you just submitted can finish sending, then it is closed and the site's data is cleared.",
        ],
    ),
    (
        "What it cannot do",
        &[
            "It cannot stop a phone, a second computer, a camera pointed at the screen or other hardware that captures the display.",
            "It cannot stop the power button, the sign-in screen, or someone unplugging the PC.",
            "If FairPlay cannot reach its server for a minute you can leave an exam you have not answered yet, and a leave is recorded.",
        ],
    ),
];

// ---------------------------------------------------------------- coordinator

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenSiteResult {
    Problem(String),
    Open(Url),
    Refused(String),
}

/// What the shell reports about itself before every decision.
#[derive(Clone, Copy, Debug, Default)]
pub struct SiteBrowserState {
    pub locked: bool,
    pub pre_locked: bool,
    pub attempt_bound: bool,
    pub native_lock_saved: bool,
    pub external_active: bool,
    pub exam_lock_busy: bool,
    pub device_preview: bool,
}

/// What the shell must do. The coordinator never touches a window or the network.
#[derive(Clone, Debug, PartialEq)]
pub enum SiteEffect {
    Open(Url),
    /// The "connected to FairPlay" badge: None clears it.
    SetConnected(Option<bool>),
    ShowMessage {
        text: String,
        error: bool,
    },
    HideMessage,
    ParkAndShowFirstScreen,
    DiscardBrowser,
    CloseAndResetFirstScreen(Option<String>),
    RefreshTopSites(Vec<TopSite>),
    ShowWindow,
    BeginExamLock {
        challenge: String,
        page: Url,
    },
    /// Ask the server about `origin` (POST [`STATUS_PATH`]); answer with [`SiteBrowserCoordinator::status_answered`].
    FetchSiteStatus {
        origin: String,
    },
}

pub const BUSY_TEXT: &str = "Finish or leave the current exam first.";
/// A browser parked at Home for this long is wiped before the next open.
pub const KEEP_PARKED_MS: i64 = 15 * 60 * 1000;

pub struct SiteBrowserCoordinator<S: TopSitesStore> {
    cache: SiteStatusCache,
    top: TopSites<S>,
    status_origin: Option<String>,
    open: bool,
    parked_at: Option<i64>,
    has_browser: bool,
}

impl<S: TopSitesStore> SiteBrowserCoordinator<S> {
    pub fn new(top: TopSites<S>) -> Self {
        Self {
            cache: SiteStatusCache::new(),
            top,
            status_origin: None,
            open: false,
            parked_at: None,
            has_browser: false,
        }
    }
    pub fn is_open(&self) -> bool {
        self.open
    }
    pub fn has_browser(&self) -> bool {
        self.has_browser
    }
    pub fn is_parked(&self) -> bool {
        self.parked_at.is_some()
    }
    pub fn status_origin(&self) -> Option<&str> {
        self.status_origin.as_deref()
    }
    pub fn top_sites(&self) -> &TopSites<S> {
        &self.top
    }
    pub fn top_sites_mut(&mut self) -> &mut TopSites<S> {
        &mut self.top
    }

    /// The same gate that starts a self-started exam: nothing may be locked, bound, pre-locked or busy.
    pub fn may_open_site(state: &SiteBrowserState) -> bool {
        SelfStartGate {
            locked: state.locked,
            pre_locked: state.pre_locked,
            attempt_bound: state.attempt_bound,
            native_lock_saved: state.native_lock_saved,
            external_active: state.external_active || state.exam_lock_busy,
            device_preview: state.device_preview,
        }
        .may_start()
    }

    /// An address or words typed on the start page. A bad address is a problem even when busy.
    pub fn open_typed(
        &mut self,
        typed: &str,
        state: &SiteBrowserState,
        now_ms: i64,
    ) -> (OpenSiteResult, Vec<SiteEffect>) {
        let r = match submit_address(typed) {
            Ok(r) => r,
            Err(p) => return (OpenSiteResult::Problem(UrlProblem::message(&p)), Vec::new()),
        };
        if !Self::may_open_site(state) {
            return (OpenSiteResult::Refused(BUSY_TEXT.to_owned()), Vec::new());
        }
        let mut fx = Vec::new();
        self.show(&r.url, now_ms, &mut fx);
        (OpenSiteResult::Open(r.url), fx)
    }

    /// A `fairplay://open?url=` link that passed [`route_scheme_args`] or the link checks.
    pub fn open_fairplay_link(
        &mut self,
        url: &Url,
        state: &SiteBrowserState,
        now_ms: i64,
    ) -> (bool, Vec<SiteEffect>) {
        if !Self::may_open_site(state) {
            return (false, Vec::new());
        }
        let mut fx = Vec::new();
        self.show(url, now_ms, &mut fx);
        (true, fx)
    }

    fn show(&mut self, url: &Url, now_ms: i64, fx: &mut Vec<SiteEffect>) {
        // A browser parked for 15 minutes or more is wiped first; a younger one is reused as it is.
        if self
            .parked_at
            .is_some_and(|at| now_ms - at >= KEEP_PARKED_MS)
        {
            fx.push(SiteEffect::DiscardBrowser);
            self.has_browser = false;
        }
        self.parked_at = None;
        self.open = true;
        self.has_browser = true;
        fx.push(SiteEffect::Open(url.clone()));
        self.check_site_status(url, now_ms, fx);
    }

    fn check_site_status(&mut self, url: &Url, now_ms: i64, fx: &mut Vec<SiteEffect>) {
        let Some(origin) = site_origin(url) else {
            return;
        };
        self.status_origin = Some(origin.clone());
        if let Some(hit) = self.cache.get(&origin, now_ms) {
            fx.push(SiteEffect::SetConnected(Some(hit)));
            return;
        }
        fx.push(SiteEffect::SetConnected(None));
        fx.push(SiteEffect::FetchSiteStatus { origin });
    }

    /// The server's answer to a [`SiteEffect::FetchSiteStatus`]. A late answer for a site the student
    /// has left is cached but not shown.
    pub fn status_answered(
        &mut self,
        origin: &str,
        connected: Option<bool>,
        now_ms: i64,
    ) -> Vec<SiteEffect> {
        self.cache.put(origin, connected, now_ms);
        if self.status_origin.as_deref() != Some(origin) {
            return Vec::new();
        }
        vec![SiteEffect::SetConnected(connected)]
    }

    /// A page committed: show what is already known, never ask.
    pub fn show_cached_status(&mut self, url: &Url, now_ms: i64) -> Vec<SiteEffect> {
        let Some(origin) = site_origin(url) else {
            return Vec::new();
        };
        let known = self.cache.get(&origin, now_ms);
        self.status_origin = Some(origin);
        vec![SiteEffect::SetConnected(known)]
    }

    pub fn count_visit(
        &mut self,
        url: &Url,
        title: Option<&str>,
        state: &SiteBrowserState,
        now_ms: i64,
    ) -> Vec<SiteEffect> {
        if !Self::may_open_site(state) || state.exam_lock_busy {
            return Vec::new();
        }
        if self.top.record(url, title, true, false, now_ms) {
            vec![SiteEffect::RefreshTopSites(self.top.top(FREQUENT_CARDS))]
        } else {
            Vec::new()
        }
    }

    /// Back to the first screen. The browser is parked (not closed) so the next search reuses it.
    pub fn home(&mut self, state: &SiteBrowserState, now_ms: i64) -> (bool, Vec<SiteEffect>) {
        if state.exam_lock_busy {
            return (false, Vec::new());
        }
        self.open = false;
        self.status_origin = None;
        let fx = if self.has_browser {
            self.parked_at = Some(now_ms);
            vec![SiteEffect::ParkAndShowFirstScreen]
        } else {
            vec![SiteEffect::CloseAndResetFirstScreen(None)]
        };
        (true, fx)
    }

    /// Delete the browser and all its data (exam lock, exam end, "open my exams", first-screen restore, exit).
    pub fn wipe(&mut self) -> Vec<SiteEffect> {
        let had = self.has_browser;
        self.open = false;
        self.status_origin = None;
        self.parked_at = None;
        self.has_browser = false;
        if had {
            vec![SiteEffect::DiscardBrowser]
        } else {
            Vec::new()
        }
    }

    pub fn exam_challenge(
        &mut self,
        challenge: &str,
        page: &Url,
        state: &SiteBrowserState,
    ) -> (bool, Vec<SiteEffect>) {
        if !Self::may_open_site(state) {
            return (false, Vec::new());
        }
        (
            true,
            vec![SiteEffect::BeginExamLock {
                challenge: challenge.to_owned(),
                page: page.clone(),
            }],
        )
    }

    /// A main-frame HTTP response of the site browser. An accepted challenge starts the exam lock; a
    /// challenge for another origin shows the refusal.
    pub fn on_main_frame_response(
        &mut self,
        header: Option<&str>,
        response: &Url,
        is_http_response: bool,
        state: &SiteBrowserState,
    ) -> (ChallengeKind, Vec<SiteEffect>) {
        let v = evaluate_challenge(header, response, true, is_http_response);
        let mut fx = Vec::new();
        match (v.kind, &v.challenge) {
            (ChallengeKind::Accept, Some(c)) => fx = self.exam_challenge(c, response, state).1,
            (ChallengeKind::RefuseOrigin, _) => fx.push(SiteEffect::ShowMessage {
                text: REFUSED_TEXT.to_owned(),
                error: true,
            }),
            _ => {}
        }
        (v.kind, fx)
    }

    pub fn exam_failed(&self, message: &str) -> Vec<SiteEffect> {
        vec![SiteEffect::ShowMessage {
            text: message.to_owned(),
            error: true,
        }]
    }

    /// The exam lock ended: show the window, with the end message when there is one.
    pub fn exam_lock_ended(&self, message: Option<&str>) -> Vec<SiteEffect> {
        let mut fx = vec![SiteEffect::ShowWindow];
        match message {
            Some(m) => fx.push(SiteEffect::ShowMessage {
                text: m.to_owned(),
                error: false,
            }),
            None => fx.push(SiteEffect::HideMessage),
        }
        fx
    }
}
