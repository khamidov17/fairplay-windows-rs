//! What the shell asks and what it is told to do. The Win32 host never decides anything: it turns a window or
//! WebView2 event into one call on a [`Brain`] and executes the [`ShellCommand`]s that come back, in order.
//!
//! The production brain is the fp-app `App` (adapter in the binary); [`StandaloneBrain`] is the same contract over
//! the fp-session site-browser coordinator alone: the start screen and the unlocked site browser, with no
//! exam server. Everything a browsing window needs is therefore decided in fp-session, never here.

use crate::dialog::{Choice, Sheet};
use crate::pages::ExitDialogModel;
use crate::policy::Rules;
use crate::ui::{Tool, ViewKind};
use fp_session::address::UrlProblem;
use fp_session::exit::ExitOutcome;
use fp_session::site_browser::{
    OpenSiteResult, SiteBrowserCoordinator, SiteBrowserState, SiteEffect, StartLink, StartPageModel,
};
use fp_session::top_sites::{FileTopSitesStore, TopSite, TopSitesStore};
use std::path::PathBuf;
use url::Url;

/// A window the brain asked for. The id is the brain's own and comes back on every event of the window.
pub type ViewId = u32;

#[derive(Clone, Debug, PartialEq)]
pub struct ViewSpec {
    pub id: ViewId,
    pub kind: ViewKind,
    pub title: String,
    /// The page to open first.
    pub first_url: Option<String>,
    /// Shown in the site-name label of the toolbar.
    pub site_name: String,
    /// Makes the policy of every pane of the view.
    pub rules: Rules,
    pub profile: fp_app::api::ProfileKind,
}

/// An overlay over a view (the exit screen of the exam lock, the blocking screen, the leave cover).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Overlay {
    pub title: String,
    pub body: String,
    /// Buttons, left to right; the first is the default.
    pub buttons: Vec<(Tool, String, bool)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ViewCommand {
    Navigate(String),
    Reload,
    GoBack,
    GoForward,
    SetTitle(String),
    SetNotice(String),
    SetClock(String),
    SetAddress(String),
    ButtonEnabled(Tool, bool),
    ButtonVisible(Tool, bool),
    ButtonLabel(Tool, String),
    Overlay(Option<Overlay>),
    /// A white cover with a centred line (a generic exam being left).
    Cover(Option<String>),
    OpenTab {
        url: String,
        box_tab: bool,
    },
    CloseTab(usize),
    /// Run a script in the main pane (a bridge message to the exam page).
    Script(String),
    Focus,
    /// Close the view; `wipe` destroys its private browsing data first.
    Close {
        wipe: bool,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum ShellCommand {
    /// A site-browser effect of fp-session's coordinator.
    Site(SiteEffect),
    /// Redraw the start screen from the brain's model.
    RefreshStart,
    OpenView(ViewSpec),
    View(ViewId, ViewCommand),
    Notice {
        title: String,
        message: String,
        danger: bool,
    },
    Sheet {
        token: u32,
        sheet: Sheet,
    },
    ExitCode(ExitDialogModel),
    CloseExitCode,
    ExitCodeResult(ExitOutcome),
    Quit(i32),
}

#[derive(Clone, Debug, PartialEq)]
pub enum ViewEvent {
    Tool(Tool),
    /// A web message from the exam page (already bound to the pane's source).
    Message {
        json: String,
        source: String,
    },
    Committed(String),
    Finished {
        url: String,
        title: Option<String>,
        ok: bool,
    },
    /// A page was refused; the notice is already on the toolbar.
    Blocked {
        notice: String,
    },
    PageFailed,
    Typed(String),
    /// The student picked another tab.
    TabSwitched {
        from: usize,
        to: usize,
    },
    /// A policy noticed something the app must hear about (homework ticket, resume).
    Policy(crate::policy::PolicyEvent),
    Closed,
}

pub trait Brain {
    fn application_rules(&self, _view: u32, _server_page: bool) -> Option<Rules> {
        None
    }

    fn application(&self) -> Option<std::sync::Arc<fp_app::host::Host>> {
        None
    }
    fn take_application_commands(&mut self) -> Vec<fp_app::api::UiCommand> {
        Vec::new()
    }

    /// Typed in the start screen's search bar.
    fn start_search(&mut self, typed: &str) -> Vec<ShellCommand>;
    fn start_card(&mut self, index: usize) -> Vec<ShellCommand>;
    fn start_link(&mut self, link: StartLink) -> Vec<ShellCommand>;
    /// The script that draws the start screen (`fpRender(..)`).
    fn start_script(&self) -> String;

    fn site_home(&mut self) -> Vec<ShellCommand>;
    fn site_address(&mut self, typed: &str) -> Vec<ShellCommand>;
    /// The main frame of the site browser committed this address.
    fn site_committed(&mut self, url: &Url) -> Vec<ShellCommand>;
    fn site_finished(&mut self, url: &Url, title: Option<&str>) -> Vec<ShellCommand>;
    /// A main-frame HTTP response: its `X-FairPlay-Exam` header, if any.
    fn site_response(
        &mut self,
        header: Option<&str>,
        url: &Url,
        is_http: bool,
    ) -> Vec<ShellCommand>;
    fn fairplay_link(&mut self, target: &Url) -> Vec<ShellCommand>;
    /// The unlocked browser met an exam page whose signed header was accepted.
    fn begin_exam(&mut self, challenge: &str, page: &Url) -> Vec<ShellCommand>;

    fn view_event(&mut self, view: ViewId, event: ViewEvent) -> Vec<ShellCommand>;
    fn sheet_answered(&mut self, token: u32, choice: Choice) -> Vec<ShellCommand>;
    fn exit_code_submitted(&mut self, code: &str) -> Vec<ShellCommand>;
    fn exit_code_cancelled(&mut self) -> Vec<ShellCommand>;
    fn exit_code_offline(&mut self) -> Vec<ShellCommand>;

    /// Called a few times a second: asynchronous answers (the site status) are delivered from here.
    fn tick(&mut self) -> Vec<ShellCommand>;
    /// The window was asked to close and nothing is locked.
    fn quit_requested(&mut self) -> Vec<ShellCommand>;
}

pub const CHECK_PC_TITLE: &str = "Check this PC";
pub const ABOUT_TITLE: &str = "What this app does";

/// The start screen and the unlocked browser over fp-session, no exam server.
pub struct StandaloneBrain<S: TopSitesStore> {
    model: StartPageModel,
    coordinator: SiteBrowserCoordinator<S>,
    now_ms: Box<dyn Fn() -> i64>,
    state: SiteBrowserState,
    status: String,
    cards: Vec<TopSite>,
    pending_status: Vec<String>,
    quitting: bool,
}

impl StandaloneBrain<FileTopSitesStore> {
    pub fn with_folder(folder: impl Into<PathBuf>, now_ms: Box<dyn Fn() -> i64>) -> Self {
        let store = FileTopSitesStore::new(folder);
        Self::new(store, now_ms)
    }
}

impl<S: TopSitesStore> StandaloneBrain<S> {
    pub fn new(store: S, now_ms: Box<dyn Fn() -> i64>) -> Self {
        let top = fp_session::top_sites::TopSites::new(store, true);
        let coordinator = SiteBrowserCoordinator::new(top);
        let cards = coordinator
            .top_sites()
            .top(fp_session::site_browser::FREQUENT_CARDS);
        Self {
            model: StartPageModel::new(None),
            coordinator,
            now_ms,
            state: SiteBrowserState::default(),
            status: crate::pages::START_STATUS.to_owned(),
            cards,
            pending_status: Vec::new(),
            quitting: false,
        }
    }

    pub fn coordinator(&self) -> &SiteBrowserCoordinator<S> {
        &self.coordinator
    }

    fn now(&self) -> i64 {
        (self.now_ms)()
    }

    fn map(&mut self, effects: Vec<SiteEffect>) -> Vec<ShellCommand> {
        let mut out = Vec::new();
        for effect in effects {
            match &effect {
                SiteEffect::RefreshTopSites(top) => {
                    self.cards = top.clone();
                    out.push(ShellCommand::RefreshStart);
                }
                SiteEffect::ParkAndShowFirstScreen => {
                    out.push(ShellCommand::Site(effect));
                    out.push(ShellCommand::RefreshStart);
                }
                SiteEffect::CloseAndResetFirstScreen(message) => {
                    if let Some(message) = message {
                        self.model.apply_notice(message);
                    }
                    out.push(ShellCommand::Site(effect));
                    out.push(ShellCommand::RefreshStart);
                }
                SiteEffect::FetchSiteStatus { origin } => {
                    self.pending_status.push(origin.clone());
                }
                _ => out.push(ShellCommand::Site(effect)),
            }
        }
        out
    }

    fn open_from_start(&mut self, typed: &str) -> Vec<ShellCommand> {
        if self.model.submit(typed).is_none() {
            return Vec::new();
        }
        self.model.begin_open();
        let (result, effects) = self.coordinator.open_typed(typed, &self.state, self.now());
        let problem = match &result {
            OpenSiteResult::Problem(m) | OpenSiteResult::Refused(m) => Some(m.as_str()),
            OpenSiteResult::Open(_) => None,
        };
        self.model.end_open(problem);
        let mut out = self.map(effects);
        out.push(ShellCommand::RefreshStart);
        out
    }
}

impl<S: TopSitesStore> Brain for StandaloneBrain<S> {
    fn start_search(&mut self, typed: &str) -> Vec<ShellCommand> {
        self.open_from_start(typed)
    }

    fn start_card(&mut self, index: usize) -> Vec<ShellCommand> {
        let Some(site) = self.cards.get(index).cloned() else {
            return Vec::new();
        };
        match self.model.pick_card(&site) {
            Some(url) => self.open_from_start(&url),
            None => Vec::new(),
        }
    }

    fn start_link(&mut self, link: StartLink) -> Vec<ShellCommand> {
        match link {
            StartLink::About => vec![ShellCommand::Notice {
                title: ABOUT_TITLE.to_owned(),
                message: crate::pages::about_text(),
                danger: false,
            }],
            StartLink::CheckPc => vec![ShellCommand::Notice {
                title: CHECK_PC_TITLE.to_owned(),
                message: "FairPlay checks this PC when an exam asks you first.".to_owned(),
                danger: false,
            }],
            StartLink::OpenExams | StartLink::ContinueDkuOj | StartLink::TestDevice => {
                vec![ShellCommand::Notice {
                    title: "FairPlay".to_owned(),
                    message: "This build has no exam server configured.".to_owned(),
                    danger: false,
                }]
            }
        }
    }

    fn start_script(&self) -> String {
        crate::pages::start_render_script(&crate::pages::StartView {
            model: &self.model,
            cards: &self.cards,
            status: &self.status,
        })
    }

    fn site_home(&mut self) -> Vec<ShellCommand> {
        let (_, effects) = self.coordinator.home(&self.state, self.now());
        self.map(effects)
    }

    fn site_address(&mut self, typed: &str) -> Vec<ShellCommand> {
        let (result, effects) = self.coordinator.open_typed(typed, &self.state, self.now());
        let mut out = vec![ShellCommand::Site(SiteEffect::HideMessage)];
        match result {
            OpenSiteResult::Problem(text) | OpenSiteResult::Refused(text) => {
                out.push(ShellCommand::Site(SiteEffect::ShowMessage {
                    text,
                    error: true,
                }));
            }
            OpenSiteResult::Open(_) => {}
        }
        out.extend(self.map(effects));
        out
    }

    fn site_committed(&mut self, url: &Url) -> Vec<ShellCommand> {
        let effects = self.coordinator.show_cached_status(url, self.now());
        self.map(effects)
    }

    fn site_finished(&mut self, url: &Url, title: Option<&str>) -> Vec<ShellCommand> {
        let effects = self
            .coordinator
            .count_visit(url, title, &self.state, self.now());
        self.map(effects)
    }

    fn site_response(
        &mut self,
        header: Option<&str>,
        url: &Url,
        is_http: bool,
    ) -> Vec<ShellCommand> {
        let verdict = fp_session::site_browser::evaluate_challenge(header, url, true, is_http);
        match verdict.kind {
            fp_session::site_browser::ChallengeKind::None => Vec::new(),
            fp_session::site_browser::ChallengeKind::RefuseOrigin => {
                vec![ShellCommand::Site(SiteEffect::ShowMessage {
                    text: fp_session::site_browser::REFUSED_TEXT.to_owned(),
                    error: true,
                })]
            }
            fp_session::site_browser::ChallengeKind::Accept => {
                let challenge = verdict.challenge.unwrap_or_default();
                let (_, effects) = self
                    .coordinator
                    .exam_challenge(&challenge, url, &self.state);
                self.map(effects)
            }
        }
    }

    fn fairplay_link(&mut self, target: &Url) -> Vec<ShellCommand> {
        let (opened, effects) =
            self.coordinator
                .open_fairplay_link(target, &self.state, self.now());
        if !opened {
            return Vec::new();
        }
        let mut out = vec![ShellCommand::Site(SiteEffect::ShowWindow)];
        out.extend(self.map(effects));
        out
    }

    fn begin_exam(&mut self, _challenge: &str, _page: &Url) -> Vec<ShellCommand> {
        vec![ShellCommand::Site(SiteEffect::ShowMessage {
            text: "This build has no exam server configured.".to_owned(),
            error: true,
        })]
    }

    fn view_event(&mut self, _view: ViewId, _event: ViewEvent) -> Vec<ShellCommand> {
        Vec::new()
    }

    fn sheet_answered(&mut self, _token: u32, _choice: Choice) -> Vec<ShellCommand> {
        Vec::new()
    }

    fn exit_code_submitted(&mut self, _code: &str) -> Vec<ShellCommand> {
        vec![ShellCommand::CloseExitCode]
    }

    fn exit_code_cancelled(&mut self) -> Vec<ShellCommand> {
        vec![ShellCommand::CloseExitCode]
    }

    fn exit_code_offline(&mut self) -> Vec<ShellCommand> {
        vec![ShellCommand::CloseExitCode]
    }

    fn tick(&mut self) -> Vec<ShellCommand> {
        let mut out = Vec::new();
        for origin in std::mem::take(&mut self.pending_status) {
            // No exam server in this build: the answer is "unknown", which is never kept.
            let effects = self.coordinator.status_answered(&origin, None, self.now());
            out.extend(self.map(effects));
        }
        out
    }

    fn quit_requested(&mut self) -> Vec<ShellCommand> {
        if self.quitting {
            return Vec::new();
        }
        self.quitting = true;
        let mut out: Vec<ShellCommand> = self
            .coordinator
            .wipe()
            .into_iter()
            .map(ShellCommand::Site)
            .collect();
        out.push(ShellCommand::Quit(0));
        out
    }
}

/// The words of a typed-address problem (re-exported so the host does not import fp-session for one string).
pub fn problem_text(problem: &UrlProblem) -> String {
    problem.message()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fp_session::top_sites::MemoryTopSitesStore;
    use std::cell::Cell;
    use std::rc::Rc;

    fn brain() -> (StandaloneBrain<MemoryTopSitesStore>, Rc<Cell<i64>>) {
        let clock = Rc::new(Cell::new(1_000_000));
        let c = clock.clone();
        (
            StandaloneBrain::new(MemoryTopSitesStore::default(), Box::new(move || c.get())),
            clock,
        )
    }

    fn opened(cmds: &[ShellCommand]) -> Option<&Url> {
        cmds.iter().find_map(|c| match c {
            ShellCommand::Site(SiteEffect::Open(u)) => Some(u),
            _ => None,
        })
    }

    #[test]
    fn typing_an_address_on_the_start_screen_opens_the_site() {
        let (mut b, _) = brain();
        let cmds = b.start_search("example.com");
        assert_eq!(opened(&cmds).unwrap().as_str(), "https://example.com/");
        assert!(cmds.contains(&ShellCommand::RefreshStart));
        assert!(b.start_script().contains("\"kind\":\"empty\""));
    }

    #[test]
    fn a_bad_address_stays_on_the_start_screen_with_the_message() {
        let (mut b, _) = brain();
        let cmds = b.start_search("ftp://example.com");
        assert!(opened(&cmds).is_none());
        let script = b.start_script();
        assert!(script.contains("\"kind\":\"bad_url\""));
        assert!(script.contains("Only web pages"));
    }

    #[test]
    fn a_loopback_page_opens_over_plain_http() {
        let (mut b, _) = brain();
        let cmds = b.start_search("http://127.0.0.1:8080/page");
        assert_eq!(
            opened(&cmds).unwrap().as_str(),
            "http://127.0.0.1:8080/page"
        );
    }

    #[test]
    fn home_parks_the_browser_and_a_later_address_reuses_it() {
        let (mut b, clock) = brain();
        b.start_search("example.com");
        let home = b.site_home();
        assert!(home.contains(&ShellCommand::Site(SiteEffect::ParkAndShowFirstScreen)));
        assert!(home.contains(&ShellCommand::RefreshStart));
        clock.set(clock.get() + 60_000);
        let again = b.start_search("example.org");
        assert!(opened(&again).is_some());
        assert!(!again.contains(&ShellCommand::Site(SiteEffect::DiscardBrowser)));
    }

    #[test]
    fn the_parked_browser_is_wiped_when_it_is_used_after_fifteen_minutes() {
        let (mut b, clock) = brain();
        b.start_search("example.com");
        b.site_home();
        clock.set(clock.get() + 14 * 60_000);
        let young = b.start_search("example.org");
        assert!(!young.contains(&ShellCommand::Site(SiteEffect::DiscardBrowser)));
        b.site_home();
        clock.set(clock.get() + 15 * 60_000);
        let old = b.start_search("example.net");
        let discard = old
            .iter()
            .position(|c| *c == ShellCommand::Site(SiteEffect::DiscardBrowser))
            .expect("the old browser is discarded");
        let open = old
            .iter()
            .position(|c| matches!(c, ShellCommand::Site(SiteEffect::Open(_))))
            .expect("then the address opens");
        assert!(discard < open, "wipe first, then open in a fresh browser");
    }

    #[test]
    fn the_site_status_is_asked_once_and_an_unknown_answer_is_not_kept() {
        let (mut b, _) = brain();
        let cmds = b.start_search("example.com");
        assert!(cmds.contains(&ShellCommand::Site(SiteEffect::SetConnected(None))));
        let answered = b.tick();
        assert!(answered.contains(&ShellCommand::Site(SiteEffect::SetConnected(None))));
    }

    #[test]
    fn a_visit_is_counted_and_the_start_screen_lists_the_top_sites() {
        let (mut b, _) = brain();
        b.start_search("example.com");
        let url = Url::parse("https://example.com/").unwrap();
        let cmds = b.site_finished(&url, Some("Example"));
        assert!(cmds.contains(&ShellCommand::RefreshStart));
        assert!(b.start_script().contains("Example"));
        let picked = b.start_card(0);
        assert_eq!(opened(&picked).unwrap().host_str(), Some("example.com"));
        assert!(b.start_card(9).is_empty());
    }

    #[test]
    fn a_fairplay_link_shows_the_window_and_opens_the_target() {
        let (mut b, _) = brain();
        let target = Url::parse("https://exam.example/start").unwrap();
        let cmds = b.fairplay_link(&target);
        assert_eq!(
            cmds.first(),
            Some(&ShellCommand::Site(SiteEffect::ShowWindow))
        );
        assert_eq!(opened(&cmds).unwrap(), &target);
    }

    #[test]
    fn about_and_the_quiet_links_answer_with_a_notice() {
        let (mut b, _) = brain();
        let cmds = b.start_link(StartLink::About);
        let ShellCommand::Notice { title, message, .. } = &cmds[0] else {
            panic!("no notice")
        };
        assert_eq!(title, "What this app does");
        assert!(message.contains("What it cannot do"));
    }

    #[test]
    fn quitting_wipes_the_browser_once() {
        let (mut b, _) = brain();
        b.start_search("example.com");
        let q = b.quit_requested();
        assert!(q.contains(&ShellCommand::Site(SiteEffect::DiscardBrowser)));
        assert_eq!(q.last(), Some(&ShellCommand::Quit(0)));
        assert!(b.quit_requested().is_empty());
    }
}
