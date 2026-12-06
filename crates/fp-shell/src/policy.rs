//! The seam between a WebView2 pane and the crates that decide. Every WebView2 event of a pane becomes a call
//! on a [`PanePolicy`]; each implementation only translates the event into the arguments of the owning crate
//! (fp-modes `ModePolicy`, fp-core `SignInScope`, fp-session canvas/homework/site rules) and the answer back. The
//! shell keeps no exam rule of its own: a policy with nothing to say refuses.

use fp_core::connect::scope::{
    ExamSiteScope, NavigationAction, NavigationKind, SignInScope, Verdict,
};
use fp_modes::TabKind;
use fp_modes::mode::{ModePolicy, NavigationVerdict, NewWindowVerdict, ResourceKind, TabContext};
use fp_session::canvas::{CanvasDecision, CanvasNavigation, CanvasPhase, CanvasScope};
use fp_session::homework::{HomeworkLogin, HomeworkNavKind};
use fp_session::site_browser::{SiteNavigation, scheme_decision};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use url::Url;

/// How a view makes the policy of each pane it opens (a tab asks for its own kind).
#[derive(Clone)]
pub struct Rules(pub Rc<PolicyFactory>);

type PolicyFactory = dyn Fn(TabKind, Rc<Cell<usize>>) -> Box<dyn PanePolicy>;

impl Rules {
    /// `make(kind, open_tabs)`: the policy of a pane of that kind; `open_tabs` is the live tab count of the view.
    pub fn new(make: impl Fn(TabKind, Rc<Cell<usize>>) -> Box<dyn PanePolicy> + 'static) -> Self {
        Self(Rc::new(make))
    }
    pub fn site() -> Self {
        Self::new(|_, _| Box::new(SitePolicy))
    }
    pub fn policy(&self, kind: TabKind, open_tabs: Rc<Cell<usize>>) -> Box<dyn PanePolicy> {
        (self.0)(kind, open_tabs)
    }
}

impl std::fmt::Debug for Rules {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Rules")
    }
}

impl PartialEq for Rules {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavKind {
    NewDocument,
    Reload,
    BackOrForward,
}

/// One `NavigationStarting` / `FrameNavigationStarting`, as WebView2 reports it.
#[derive(Clone, Debug)]
pub struct NavInfo {
    pub url: String,
    pub main_frame: bool,
    pub id: u64,
    pub redirected: bool,
    pub user_initiated: bool,
    pub method: Option<String>,
    pub kind: NavKind,
    /// The pane's current top-level address (`Source`).
    pub source: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NavVerdict {
    Allow,
    Cancel {
        notice: Option<String>,
    },
    /// Cancel here and open the address in a tab of its own.
    OpenTab {
        url: String,
        box_tab: bool,
        notice: Option<String>,
    },
    /// A `fairplay://open` link: cancel and hand the target to the app.
    FairPlayLink(Url),
}

impl NavVerdict {
    pub fn cancel() -> Self {
        Self::Cancel { notice: None }
    }
    pub fn blocked(notice: &str) -> Self {
        Self::Cancel {
            notice: Some(notice.to_owned()),
        }
    }
    pub fn is_allow(&self) -> bool {
        matches!(self, Self::Allow)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PopupVerdict {
    ApplicationChild {
        view: u32,
    },
    Refuse {
        notice: Option<String>,
    },
    /// Open it in this same pane.
    SameView(String),
    NewTab {
        url: String,
        box_tab: bool,
    },
}

/// Something a policy noticed that the app must hear about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PolicyEvent {
    HomeworkTicket(String),
    HomeworkResume(String),
}

pub trait PanePolicy {
    fn asset_origin(&self) -> Option<&str> {
        None
    }
    fn download(&mut self, _url: &str, _name: &str, _total: i64) -> fp_app::api::DownloadDecision {
        fp_app::api::DownloadDecision::Refuse
    }
    fn download_finished(&mut self, _id: u64, _ok: bool) {}
    fn document_scripts(&self) -> Vec<String> {
        Vec::new()
    }
    fn committed_script(&mut self, _url: &str) -> Option<String> {
        None
    }
    fn navigation(&mut self, n: &NavInfo) -> NavVerdict;
    fn frame_navigation(&mut self, n: &NavInfo) -> bool;
    /// False: answer the request with 403.
    fn resource(&mut self, _url: &str, _document: bool, _method: Option<&str>) -> bool {
        true
    }
    fn new_window(&mut self, url: &str, user_initiated: bool, source: Option<&str>)
    -> PopupVerdict;
    fn committed(&mut self, _url: &str, _id: u64) {}
    fn ended(&mut self, _url: &str, _id: u64, _success: bool) {}
    fn navigation_result(&mut self, url: &str, id: u64, success: bool, _http_status: Option<u16>) {
        self.ended(url, id, success);
    }
    fn navigation_failure(
        &mut self,
        _url: &str,
        _id: u64,
        _connection: bool,
        _cancelled: bool,
        _tls: bool,
    ) {
    }
    fn certificate_error(
        &mut self,
        _url: &str,
        _leaf: &[u8],
        _issuers: &[Vec<u8>],
        _name_mismatch: bool,
    ) -> fp_app::api::CertificateAction {
        fp_app::api::CertificateAction::Cancel
    }
    fn take_events(&mut self) -> Vec<PolicyEvent> {
        Vec::new()
    }
}

fn is_internal_frame(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("about:") || lower.starts_with("blob:") || lower.starts_with("data:")
}

// ---------------------------------------------------------------- pages embedded in the exe

/// The start screen and the dialogs: a page the exe hosts itself (`NavigateToString`), loaded once per arm, with
/// no way to reach anything else.
pub struct HostedPagePolicy {
    nav: Rc<RefCell<crate::navigation::OfflineNavigation>>,
}

impl HostedPagePolicy {
    pub fn new(nav: Rc<RefCell<crate::navigation::OfflineNavigation>>) -> Self {
        Self { nav }
    }
}

impl PanePolicy for HostedPagePolicy {
    fn navigation(&mut self, n: &NavInfo) -> NavVerdict {
        if self.nav.borrow_mut().starting(&n.url, n.id, n.redirected) {
            NavVerdict::Allow
        } else {
            NavVerdict::cancel()
        }
    }
    fn resource(&mut self, url: &str, _document: bool, _method: Option<&str>) -> bool {
        url == "about:blank" || url.starts_with("data:")
    }
    fn frame_navigation(&mut self, _n: &NavInfo) -> bool {
        false
    }
    fn new_window(&mut self, _url: &str, _user: bool, _source: Option<&str>) -> PopupVerdict {
        PopupVerdict::Refuse { notice: None }
    }
}

// ---------------------------------------------------------------- the unlocked site browser

/// SiteBrowserPolicy.Scheme: web addresses and `fairplay://open` links only; a new window opens in the same view.
#[derive(Default)]
pub struct SitePolicy;

impl PanePolicy for SitePolicy {
    fn navigation(&mut self, n: &NavInfo) -> NavVerdict {
        let Ok(url) = Url::parse(&n.url) else {
            return NavVerdict::cancel();
        };
        match scheme_decision(&url) {
            SiteNavigation::OpenFairPlayLink => {
                match fp_core::connect::urls::fairplay_link_target(&n.url) {
                    Some(target) => NavVerdict::FairPlayLink(target),
                    None => NavVerdict::cancel(),
                }
            }
            SiteNavigation::Allow => NavVerdict::Allow,
            SiteNavigation::Cancel => NavVerdict::cancel(),
        }
    }
    fn frame_navigation(&mut self, _n: &NavInfo) -> bool {
        true
    }
    fn new_window(&mut self, url: &str, _user: bool, _source: Option<&str>) -> PopupVerdict {
        match Url::parse(url).map(|u| scheme_decision(&u)) {
            Ok(SiteNavigation::Allow) => PopupVerdict::SameView(url.to_owned()),
            _ => PopupVerdict::Refuse { notice: None },
        }
    }
}

// ---------------------------------------------------------------- Connect exam lock and generic exams

/// ExamNavigationAdapter.cs: what WebView2 says about a navigation, fed to fp-core's `SignInScope`.
pub struct ExamNavigator {
    scope: SignInScope,
}

impl ExamNavigator {
    pub fn new(site: ExamSiteScope) -> Self {
        Self {
            scope: SignInScope::new(site),
        }
    }

    pub fn scope(&self) -> &SignInScope {
        &self.scope
    }

    pub fn update_allowed(&mut self, entries: &[String]) {
        self.scope.update_allowed(entries);
    }

    pub fn kind_of(n: &NavInfo, new_window: bool) -> NavigationKind {
        if new_window {
            return NavigationKind::WindowOpen;
        }
        match n.kind {
            NavKind::Reload => return NavigationKind::Reload,
            NavKind::BackOrForward => return NavigationKind::BackForward,
            NavKind::NewDocument => {}
        }
        if n.method
            .as_deref()
            .is_some_and(|m| m.eq_ignore_ascii_case("POST"))
        {
            NavigationKind::Form
        } else if n.user_initiated {
            NavigationKind::Link
        } else {
            NavigationKind::Other
        }
    }

    pub fn decide(&mut self, n: &NavInfo, new_window: bool) -> Verdict {
        let Ok(url) = Url::parse(&n.url) else {
            return Verdict::Block(fp_core::connect::scope::BlockReason::BadScheme);
        };
        if !n.main_frame && is_internal_frame(&n.url) {
            return Verdict::Allow;
        }
        let source = n.source.as_deref().and_then(|s| Url::parse(s).ok());
        let nav = n.main_frame.then_some(n.id);
        let action = NavigationAction {
            url: &url,
            main_frame: n.main_frame,
            kind: Self::kind_of(n, new_window),
            navigation_id: nav,
            source: source.as_ref(),
            source_origin: source.as_ref().map(Url::origin),
            method: n.method.as_deref().unwrap_or("GET"),
        };
        let verdict = self.scope.decide(&action);
        if !n.main_frame || matches!(verdict, Verdict::Block(_)) || new_window {
            return verdict;
        }
        if !n.redirected {
            if verdict == Verdict::Allow {
                self.scope.note_first_request(n.id, &url);
            }
            self.scope.did_start(n.id);
        } else if verdict == Verdict::AllowPending {
            self.scope.did_redirect(n.id);
        }
        verdict
    }

    pub fn allows_popup(&self, url: &Url) -> bool {
        self.scope.site().is_exam(url)
    }
}

/// The exam lock view and the generic website exam: one sign-in scope over the exam's own site.
pub struct ExamPolicy {
    nav: Rc<RefCell<ExamNavigator>>,
}

impl ExamPolicy {
    pub fn new(nav: Rc<RefCell<ExamNavigator>>) -> Self {
        Self { nav }
    }
}

/// "{host} is not part of this exam, so it was not opened."
pub fn not_part_of_exam(url: &str) -> String {
    let host = Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_default();
    format!("{host} {}", crate::ui::NOT_PART_OF_EXAM)
}

impl PanePolicy for ExamPolicy {
    fn navigation(&mut self, n: &NavInfo) -> NavVerdict {
        let verdict = self.nav.borrow_mut().decide(n, false);
        if matches!(verdict, Verdict::Block(_)) {
            return NavVerdict::Cancel {
                notice: Some(not_part_of_exam(&n.url)),
            };
        }
        NavVerdict::Allow
    }
    fn frame_navigation(&mut self, n: &NavInfo) -> bool {
        !matches!(self.nav.borrow_mut().decide(n, false), Verdict::Block(_))
    }
    fn new_window(&mut self, url: &str, user: bool, source: Option<&str>) -> PopupVerdict {
        let Ok(parsed) = Url::parse(url) else {
            return PopupVerdict::Refuse { notice: None };
        };
        let info = NavInfo {
            url: url.to_owned(),
            main_frame: true,
            id: 0,
            redirected: false,
            user_initiated: user,
            method: None,
            kind: NavKind::NewDocument,
            source: source.map(str::to_owned),
        };
        let verdict = self.nav.borrow_mut().decide(&info, true);
        if matches!(verdict, Verdict::Block(_)) {
            return PopupVerdict::Refuse {
                notice: Some(not_part_of_exam(url)),
            };
        }
        if self.nav.borrow().allows_popup(&parsed) {
            PopupVerdict::SameView(url.to_owned())
        } else {
            PopupVerdict::Refuse {
                notice: Some(not_part_of_exam(url)),
            }
        }
    }
    fn committed(&mut self, url: &str, id: u64) {
        if let Ok(u) = Url::parse(url) {
            self.nav.borrow_mut().scope.did_commit(&u, Some(id));
        }
    }
    fn ended(&mut self, _url: &str, id: u64, _ok: bool) {
        self.nav.borrow_mut().scope.did_end(id);
    }
}

// ---------------------------------------------------------------- the DKU OJ browser and Duke Box

/// One tab of the university browser. The rules live in fp-modes `ModePolicy`; a tab only tells it what it is.
pub struct UniversityPolicy {
    mode: Rc<RefCell<ModePolicy>>,
    kind: TabKind,
    owns_lock: Rc<Cell<bool>>,
    open_tabs: Rc<Cell<usize>>,
}

impl UniversityPolicy {
    pub fn new(
        mode: Rc<RefCell<ModePolicy>>,
        kind: TabKind,
        owns_lock: Rc<Cell<bool>>,
        open_tabs: Rc<Cell<usize>>,
    ) -> Self {
        Self {
            mode,
            kind,
            owns_lock,
            open_tabs,
        }
    }

    fn tab<'a>(&self, source: Option<&'a str>) -> TabContext<'a> {
        TabContext {
            kind: self.kind,
            source,
            open_tabs: self.open_tabs.get(),
        }
    }
}

impl PanePolicy for UniversityPolicy {
    fn navigation(&mut self, n: &NavInfo) -> NavVerdict {
        let tab = self.tab(n.source.as_deref());
        match self
            .mode
            .borrow()
            .on_navigation(self.owns_lock.get(), &tab, &n.url)
        {
            NavigationVerdict::Allow => NavVerdict::Allow,
            NavigationVerdict::OpenInNewTab { box_tab, notice } => NavVerdict::OpenTab {
                url: n.url.clone(),
                box_tab,
                notice: Some(notice.to_owned()),
            },
            NavigationVerdict::Block { notice } => NavVerdict::blocked(notice),
        }
    }
    fn frame_navigation(&mut self, n: &NavInfo) -> bool {
        let tab = self.tab(n.source.as_deref());
        self.mode
            .borrow()
            .on_frame_navigation(self.owns_lock.get(), &tab, &n.url)
    }
    fn resource(&mut self, url: &str, document: bool, _method: Option<&str>) -> bool {
        let tab = self.tab(None);
        self.mode.borrow().on_resource_request(
            self.owns_lock.get(),
            &tab,
            url,
            if document {
                ResourceKind::Document
            } else {
                ResourceKind::Other
            },
        )
    }
    fn new_window(&mut self, url: &str, _user: bool, source: Option<&str>) -> PopupVerdict {
        let tab = self.tab(source);
        match self
            .mode
            .borrow()
            .on_new_window(self.owns_lock.get(), &tab, url)
        {
            NewWindowVerdict::Refuse => PopupVerdict::Refuse { notice: None },
            NewWindowVerdict::OpenTab { box_tab } => PopupVerdict::NewTab {
                url: url.to_owned(),
                box_tab,
            },
        }
    }
}

/// The Duke Box overlay window: the overlay's own rules in `ModePolicy`.
pub struct BoxOverlayPolicy {
    mode: Rc<RefCell<ModePolicy>>,
}

impl BoxOverlayPolicy {
    pub fn new(mode: Rc<RefCell<ModePolicy>>) -> Self {
        Self { mode }
    }
}

impl PanePolicy for BoxOverlayPolicy {
    fn navigation(&mut self, n: &NavInfo) -> NavVerdict {
        if is_internal_frame(&n.url) && n.url.eq_ignore_ascii_case("about:blank") {
            return NavVerdict::Allow;
        }
        if self.mode.borrow().box_allows_page(&n.url, true) {
            NavVerdict::Allow
        } else {
            NavVerdict::blocked(crate::ui::BOX_BLOCKED)
        }
    }
    fn frame_navigation(&mut self, n: &NavInfo) -> bool {
        is_internal_frame(&n.url) && !n.url.to_ascii_lowercase().starts_with("data:")
            || self.mode.borrow().box_allows_page(&n.url, false)
    }
    fn resource(&mut self, url: &str, document: bool, method: Option<&str>) -> bool {
        !self
            .mode
            .borrow()
            .box_refuses_request(url, method, document)
    }
    fn new_window(&mut self, url: &str, _user: bool, _source: Option<&str>) -> PopupVerdict {
        if self.mode.borrow().box_allows_popup(url) {
            PopupVerdict::SameView(url.to_owned())
        } else {
            PopupVerdict::Refuse { notice: None }
        }
    }
}

// ---------------------------------------------------------------- Canvas

/// A Canvas exam page: fp-session's `CanvasNavigation` with the phase the exam state is in.
pub struct CanvasPolicy {
    exam_host: String,
    scope: CanvasScope,
    phase: Rc<Cell<CanvasPhase>>,
}

impl CanvasPolicy {
    pub fn new(exam_host: &str, scope: CanvasScope, phase: Rc<Cell<CanvasPhase>>) -> Self {
        Self {
            exam_host: exam_host.to_owned(),
            scope,
            phase,
        }
    }
    fn decide(&self, url: &str) -> bool {
        CanvasNavigation::decide(
            Some(url),
            &self.exam_host,
            &self.scope,
            self.phase.get(),
            false,
        ) == CanvasDecision::Allow
    }
}

impl PanePolicy for CanvasPolicy {
    fn navigation(&mut self, n: &NavInfo) -> NavVerdict {
        if n.url.eq_ignore_ascii_case("about:blank") || self.decide(&n.url) {
            NavVerdict::Allow
        } else {
            NavVerdict::cancel()
        }
    }
    fn frame_navigation(&mut self, n: &NavInfo) -> bool {
        is_internal_frame(&n.url) || self.decide(&n.url)
    }
    fn new_window(&mut self, url: &str, _user: bool, _source: Option<&str>) -> PopupVerdict {
        if self.decide(url) {
            PopupVerdict::SameView(url.to_owned())
        } else {
            PopupVerdict::Refuse { notice: None }
        }
    }
}

// ---------------------------------------------------------------- homework sign-in

pub struct HomeworkPolicy {
    login: HomeworkLogin,
    events: Vec<PolicyEvent>,
}

impl HomeworkPolicy {
    pub fn new(login: HomeworkLogin) -> Self {
        Self {
            login,
            events: Vec::new(),
        }
    }
    pub fn login(&self) -> &HomeworkLogin {
        &self.login
    }
}

impl PanePolicy for HomeworkPolicy {
    fn navigation(&mut self, n: &NavInfo) -> NavVerdict {
        let nav = self
            .login
            .on_navigation_starting(Some(&n.url), n.main_frame);
        match nav.kind {
            HomeworkNavKind::Allow => NavVerdict::Allow,
            HomeworkNavKind::Block | HomeworkNavKind::IgnoreFinish => NavVerdict::cancel(),
            HomeworkNavKind::Finish => {
                if let Some(ticket) = nav.ticket {
                    self.events.push(PolicyEvent::HomeworkTicket(ticket));
                }
                NavVerdict::cancel()
            }
        }
    }
    fn frame_navigation(&mut self, n: &NavInfo) -> bool {
        is_internal_frame(&n.url) || self.login.is_allowed_url(Some(&n.url))
    }
    fn new_window(&mut self, url: &str, _user: bool, _source: Option<&str>) -> PopupVerdict {
        if self.login.is_allowed_url(Some(url)) {
            PopupVerdict::SameView(url.to_owned())
        } else {
            PopupVerdict::Refuse { notice: None }
        }
    }
    fn ended(&mut self, url: &str, _id: u64, success: bool) {
        if success && self.login.should_resume(Some(url)) {
            self.events.push(PolicyEvent::HomeworkResume(
                self.login.start_url().to_string(),
            ));
        }
    }
    fn take_events(&mut self) -> Vec<PolicyEvent> {
        std::mem::take(&mut self.events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nav(url: &str) -> NavInfo {
        NavInfo {
            url: url.to_owned(),
            main_frame: true,
            id: 1,
            redirected: false,
            user_initiated: true,
            method: None,
            kind: NavKind::NewDocument,
            source: None,
        }
    }

    #[test]
    fn hosted_page_resource_policy_refuses_network_and_file_access() {
        let mut page = HostedPagePolicy::new(Rc::new(RefCell::new(
            crate::navigation::OfflineNavigation::default(),
        )));
        for url in [
            "https://example.test/image.png",
            "http://127.0.0.1/exam",
            "file:///C:/answer.txt",
            "ftp://example.test",
            "about:config",
        ] {
            assert!(!page.resource(url, false, Some("GET")));
        }
        assert!(page.resource("about:blank", true, Some("GET")));
        assert!(page.resource("data:text/plain,local", false, Some("GET")));
    }

    #[test]
    fn a_hosted_page_loads_once_and_goes_nowhere() {
        let nav = Rc::new(RefCell::new(crate::navigation::OfflineNavigation::default()));
        let mut p = HostedPagePolicy::new(nav.clone());
        assert!(matches!(
            p.navigation(&nav_info("data:text/html;base64,AAAA")),
            NavVerdict::Cancel { .. }
        ));
        nav.borrow_mut().arm();
        assert_eq!(
            p.navigation(&nav_info("data:text/html;charset=utf-8;base64,AAAA")),
            NavVerdict::Allow
        );
        assert!(matches!(
            p.navigation(&nav_info("https://example.com/")),
            NavVerdict::Cancel { .. }
        ));
        assert!(!p.frame_navigation(&nav_info("about:blank")));
        assert!(matches!(
            p.new_window("https://example.com/", true, None),
            PopupVerdict::Refuse { .. }
        ));
    }

    fn nav_info(url: &str) -> NavInfo {
        nav(url)
    }

    #[test]
    fn site_policy_allows_the_web_and_routes_fairplay_links() {
        let mut p = SitePolicy;
        assert_eq!(
            p.navigation(&nav("https://example.com/")),
            NavVerdict::Allow
        );
        assert_eq!(
            p.navigation(&nav("http://127.0.0.1:8080/")),
            NavVerdict::Allow
        );
        assert_eq!(p.navigation(&nav("about:blank")), NavVerdict::Allow);
        assert!(matches!(
            p.navigation(&nav("fairplay://open?url=https%3A%2F%2Fa.example%2F")),
            NavVerdict::FairPlayLink(u) if u.as_str() == "https://a.example/"
        ));
        assert_eq!(
            p.navigation(&nav("fairplay://open?url=javascript%3A1")),
            NavVerdict::cancel()
        );
        assert_eq!(
            p.navigation(&nav("file:///c:/windows/win.ini")),
            NavVerdict::cancel()
        );
        assert_eq!(p.navigation(&nav("ms-settings:")), NavVerdict::cancel());
        assert_eq!(p.navigation(&nav("not a url")), NavVerdict::cancel());
        assert_eq!(
            p.new_window("https://a.example/", true, None),
            PopupVerdict::SameView("https://a.example/".into())
        );
        assert_eq!(
            p.new_window("file:///x", true, None),
            PopupVerdict::Refuse { notice: None }
        );
    }

    fn exam_policy(allowed: &[&str]) -> (ExamPolicy, Rc<RefCell<ExamNavigator>>) {
        let site = ExamSiteScope::new(
            Url::parse("https://exam.example/start").unwrap(),
            &allowed.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(),
        )
        .unwrap();
        let nav = Rc::new(RefCell::new(ExamNavigator::new(site)));
        (ExamPolicy::new(nav.clone()), nav)
    }

    #[test]
    fn exam_policy_keeps_the_student_on_the_exam_site_and_names_the_blocked_host() {
        let (mut p, _) = exam_policy(&[]);
        assert_eq!(
            p.navigation(&nav("https://exam.example/q/1")),
            NavVerdict::Allow
        );
        let mut other = nav("https://other.example/");
        other.id = 2;
        assert_eq!(
            p.navigation(&other),
            NavVerdict::blocked("other.example is not part of this exam, so it was not opened.")
        );
        let mut bad = nav("ftp://exam.example/");
        bad.id = 3;
        assert!(matches!(p.navigation(&bad), NavVerdict::Cancel { .. }));
    }

    #[test]
    fn exam_policy_popup_opens_only_exam_pages_in_place() {
        let (mut p, _) = exam_policy(&[]);
        assert_eq!(
            p.new_window(
                "https://exam.example/help",
                true,
                Some("https://exam.example/q")
            ),
            PopupVerdict::SameView("https://exam.example/help".into())
        );
        assert!(matches!(
            p.new_window(
                "https://evil.example/",
                true,
                Some("https://exam.example/q")
            ),
            PopupVerdict::Refuse { notice: Some(_) }
        ));
    }

    #[test]
    fn exam_policy_frames_follow_the_signed_allowed_list() {
        let (mut p, adapter) = exam_policy(&[]);
        let mut frame = nav("https://docs.example/embed");
        frame.main_frame = false;
        assert!(!p.frame_navigation(&frame));
        adapter
            .borrow_mut()
            .update_allowed(&["docs.example".to_owned()]);
        assert!(p.frame_navigation(&frame));
        let mut blank = nav("about:blank");
        blank.main_frame = false;
        assert!(p.frame_navigation(&blank));
    }

    #[test]
    fn a_post_is_a_form_and_a_reload_is_a_reload() {
        let mut n = nav("https://exam.example/");
        n.method = Some("post".into());
        assert_eq!(ExamNavigator::kind_of(&n, false), NavigationKind::Form);
        n.method = None;
        n.user_initiated = false;
        assert_eq!(ExamNavigator::kind_of(&n, false), NavigationKind::Other);
        n.kind = NavKind::Reload;
        assert_eq!(ExamNavigator::kind_of(&n, false), NavigationKind::Reload);
        n.kind = NavKind::BackOrForward;
        assert_eq!(
            ExamNavigator::kind_of(&n, false),
            NavigationKind::BackForward
        );
        assert_eq!(ExamNavigator::kind_of(&n, true), NavigationKind::WindowOpen);
    }

    type ModeFixture = (Rc<RefCell<ModePolicy>>, Rc<Cell<bool>>, Rc<Cell<usize>>);

    fn mode(locked: bool) -> ModeFixture {
        let policy = ModePolicy::new(false, true, std::sync::Arc::new(|| 1_000));
        (
            Rc::new(RefCell::new(policy)),
            Rc::new(Cell::new(locked)),
            Rc::new(Cell::new(1)),
        )
    }

    #[test]
    fn a_university_tab_without_the_lock_refuses_everything() {
        let (mode, owns, tabs) = mode(false);
        let mut p = UniversityPolicy::new(mode, TabKind::Main, owns, tabs);
        let verdict = p.navigation(&nav("https://dkuoj.example/"));
        assert!(matches!(verdict, NavVerdict::Cancel { .. }));
        assert!(!p.frame_navigation(&nav("https://dkuoj.example/")));
        assert!(!p.resource("https://dkuoj.example/", true, None));
        assert_eq!(
            p.new_window("https://dkuoj.example/", true, None),
            PopupVerdict::Refuse { notice: None }
        );
        assert_eq!(
            p.navigation(&nav("https://dkuoj.example/")),
            NavVerdict::blocked("This website is not allowed.")
        );
    }

    #[test]
    fn a_box_overlay_without_a_box_refuses_everything() {
        let (mode, _, _) = mode(true);
        let mut p = BoxOverlayPolicy::new(mode);
        assert!(matches!(
            p.navigation(&nav("https://duke.box.com/s/x")),
            NavVerdict::Cancel { .. }
        ));
        assert_eq!(p.navigation(&nav("about:blank")), NavVerdict::Allow);
        assert!(!p.resource("https://duke.box.com/s/x", true, Some("GET")));
    }

    #[test]
    fn canvas_policy_follows_the_phase() {
        let scope = CanvasScope::new("12", "quizzes", "34", false);
        let phase = Rc::new(Cell::new(CanvasPhase::Lobby));
        let mut p = CanvasPolicy::new("canvas.example", scope, phase.clone());
        assert_eq!(
            p.navigation(&nav("https://canvas.example/courses/12/quizzes/34")),
            NavVerdict::Allow
        );
        assert_eq!(
            p.navigation(&nav("https://canvas.example/conversations")),
            NavVerdict::cancel()
        );
        phase.set(CanvasPhase::Quiz);
        assert_eq!(
            p.navigation(&nav("https://elsewhere.example/")),
            NavVerdict::cancel()
        );
        assert_eq!(p.navigation(&nav("about:blank")), NavVerdict::Allow);
    }

    #[test]
    fn homework_policy_reports_the_ticket_and_never_loads_the_finish_page() {
        let login = HomeworkLogin::try_create(
            Some("state-state-state-1234"),
            Some("https://hw.example/login"),
            Some(&["hw.example".to_owned()]),
            Some("https://hw.example/done"),
            None,
        )
        .unwrap();
        let mut p = HomeworkPolicy::new(login);
        assert_eq!(
            p.navigation(&nav("https://hw.example/login")),
            NavVerdict::Allow
        );
        assert_eq!(
            p.navigation(&nav("https://evil.example/")),
            NavVerdict::cancel()
        );
        let finish = nav(
            "https://hw.example/done#ticket=ticket-ticket-ticket-12&state=state-state-state-1234",
        );
        assert_eq!(p.navigation(&finish), NavVerdict::cancel());
        assert_eq!(
            p.take_events(),
            vec![PolicyEvent::HomeworkTicket(
                "ticket-ticket-ticket-12".into()
            )]
        );
        assert!(p.take_events().is_empty());
    }
}
