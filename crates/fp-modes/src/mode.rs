//! `ModePolicy`: the single entry point the shell calls for the DKU OJ browsing mode.
//!
//! It owns the university policy (institution, approved pages, resources, assets), the optional Duke Box
//! overlay and the open-book auto-open memory, and answers one question per WebView2 event. The rules are
//! exactly the ones `UniversityBrowserView.cs` applies, moved out of the view:
//!
//! | WebView2 event | method |
//! |---|---|
//! | `NavigationStarting` | [`ModePolicy::on_navigation`] |
//! | `FrameNavigationStarting` | [`ModePolicy::on_frame_navigation`] |
//! | `WebResourceRequested` (response 403 when refused) | [`ModePolicy::on_resource_request`] |
//! | `NewWindowRequested` | [`ModePolicy::on_new_window`] |
//! | `DownloadStarting` | [`ModePolicy::on_download`] |
//! | a top-level window appears | [`ModePolicy::on_dialog`] |
//! | tab selection changed | [`ModePolicy::on_tab_switch`] |
//! | approved list changed, or a tab finished loading | [`ModePolicy::tabs_to_close`] |
//! | renewal with an open-book list | [`ModePolicy::open_book_next`], [`ModePolicy::open_book_opened`] |
//! | Reload / F5 / Retry now | [`ModePolicy::plan_reload`] |
//! | signed context accepted | [`ModePolicy::apply_context`] |
//!
//! Every decision method takes `owns_lock`: the view that does not own the native lock refuses everything,
//! as `_ownsLock()` does in the C# view. Decisions never block and never do I/O.

use crate::box_policy::{BoxPolicy, BoxSpec};
use crate::box_sign_in;
use crate::dialog;
use crate::download::{self, DownloadDecision, DownloadVerdict};
use crate::duke_netid;
use crate::native_request::{BrowserNavigation, ReloadAction};
use crate::navigation;
use crate::open_book::{self, OpenBookAutoOpen};
use crate::university::{Clock, UniversityPolicy};
use fp_core::native_trust::Context;
use serde_json::Value;
use url::Url;

/// What a tab was opened for. Only the main tab may use the Duke NetID chain; only a Box tab may use the Box
/// sign-in chain; both rights are per tab and never widen the policy for another tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabKind {
    /// The first tab: the DKU OJ itself.
    Main,
    /// A tab opened on an approved Duke Box link (or on a sign-in page reached from one).
    Box,
    /// Any other approved reference site.
    Reference,
}

/// The tab an event comes from.
#[derive(Debug, Clone, Copy)]
pub struct TabContext<'a> {
    pub kind: TabKind,
    /// The tab's current top-level address (`CoreWebView2.Source`), `None` before it showed anything.
    pub source: Option<&'a str>,
    /// How many tabs are open now, the main tab included (the cap is `open_book::MAX_TABS`).
    pub open_tabs: usize,
}

/// A tab as `tabs_to_close` judges it.
#[derive(Debug, Clone, Copy)]
pub struct TabState<'a> {
    pub kind: TabKind,
    pub source: Option<&'a str>,
    /// The address the tab was asked to open; judges a tab that has not navigated yet.
    pub requested: Option<&'a str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceKind {
    /// A page or frame document (`CoreWebView2WebResourceContext.Document`).
    Document,
    /// Script, image, XHR, font, ...
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavigationVerdict {
    Allow,
    /// Cancel here and open the address in a new tab of its own (the main tab met an approved site).
    /// `box_tab`: the new tab is a Box tab.
    OpenInNewTab {
        box_tab: bool,
        notice: &'static str,
    },
    /// Cancel and show the notice.
    Block {
        notice: &'static str,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewWindowVerdict {
    /// Handled, nothing opens.
    Refuse,
    /// Open a tab for the address; `box_tab` marks it as a Box tab.
    OpenTab { box_tab: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogAction {
    /// Send WM_CLOSE: a common file dialog of the browser process.
    Close,
    /// A script alert / confirm / prompt or anything else: leave it.
    Leave,
}

/// The lock a student's exam-server page is shown under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LockPhase {
    Unlocked,
    /// The pre-exam lock; `exam_id` when known.
    PreLocked {
        exam_id: Option<String>,
    },
    /// The exam lock; `attempt_id` when known (offline start).
    Locked {
        attempt_id: Option<String>,
    },
}

pub const NOTICE_NOT_ALLOWED: &str = "This website is not allowed.";
pub const NOTICE_OWN_TAB: &str = "Allowed websites open in their own tab.";

pub struct ModePolicy {
    university: UniversityPolicy,
    box_overlay: Option<BoxPolicy>,
    auto_open: OpenBookAutoOpen,
    dev: bool,
}

impl ModePolicy {
    /// `protected_transport`: the DKU OJ gateway (https :8443); `dev`: a dev build (Box `fakebox-*.test` hosts);
    /// `clock`: unix seconds, normally the server-corrected clock (`fp_core::clock::ServerClock`).
    pub fn new(protected_transport: bool, dev: bool, clock: Clock) -> Self {
        Self {
            university: UniversityPolicy::new(protected_transport, clock),
            box_overlay: None,
            auto_open: OpenBookAutoOpen::new(),
            dev,
        }
    }

    pub fn university(&self) -> &UniversityPolicy {
        &self.university
    }

    pub fn university_mut(&mut self) -> &mut UniversityPolicy {
        &mut self.university
    }

    // ---- state ----

    /// A signed OJ context was accepted: its sites, resources and assets become the policy until
    /// `policy_expiry` (unix seconds; the renew schedule computes it from the signed expiry).
    pub fn apply_context(&mut self, context: &Context, policy_expiry: i64) {
        self.university.set_assets(Some(context.assets()));
        self.university
            .set_references(context.sites(), policy_expiry, Some(context.resources()));
    }

    /// Replaces the approved pages (`UniversityPolicy::set_references`).
    pub fn set_references(&mut self, sites: &[String], expires: i64, resources: Option<&[String]>) {
        self.university.set_references(sites, expires, resources);
    }

    pub fn set_assets(&mut self, assets: Option<&[String]>) {
        self.university.set_assets(assets);
    }

    // ---- navigation ----

    /// `NavigationStarting` of a tab (top-level navigation).
    pub fn on_navigation(
        &self,
        owns_lock: bool,
        tab: &TabContext<'_>,
        url: &str,
    ) -> NavigationVerdict {
        if !owns_lock {
            return NavigationVerdict::Block {
                notice: NOTICE_NOT_ALLOWED,
            };
        }
        let allowed = match tab.kind {
            TabKind::Main => self.university.allows_main_navigation_from(url, tab.source),
            _ => self.allows_in_tab(tab, url),
        };
        if allowed {
            return NavigationVerdict::Allow;
        }
        // The main DKU OJ tab stays inside the institution: an approved site opens only in its own tab.
        if tab.kind == TabKind::Main
            && self.university.allows(url)
            && tab.open_tabs < open_book::MAX_TABS
        {
            return NavigationVerdict::OpenInNewTab {
                box_tab: self.university.is_box_start(url),
                notice: NOTICE_OWN_TAB,
            };
        }
        NavigationVerdict::Block {
            notice: NOTICE_NOT_ALLOWED,
        }
    }

    fn allows_in_tab(&self, tab: &TabContext<'_>, url: &str) -> bool {
        self.university.allows(url)
            || (tab.kind == TabKind::Box
                && self.university.allows_box_sign_in(url)
                && box_sign_in::allows_top_level(url, tab.source))
    }

    /// A Box tab keeps its sign-in rights only while its own top-level address is on the Box chain (or blank).
    fn box_chain_active(tab: &TabContext<'_>) -> bool {
        tab.kind == TabKind::Box
            && match tab.source {
                None => true,
                Some(s) => s.is_empty() || s == "about:blank" || box_sign_in::on_chain(s),
            }
    }

    /// `FrameNavigationStarting`: returns whether the frame may navigate.
    pub fn on_frame_navigation(&self, owns_lock: bool, tab: &TabContext<'_>, url: &str) -> bool {
        owns_lock
            && (url == "about:blank"
                || url == "about:srcdoc"
                || self.university.allows_frame(url)
                || (tab.kind == TabKind::Main
                    && self.university.allows_main_frame(url, tab.source))
                || (Self::box_chain_active(tab) && self.university.allows_box_sign_in(url)))
    }

    /// `WebResourceRequested`: returns whether the request may go out; answer 403 "Blocked" when it may not.
    pub fn on_resource_request(
        &self,
        owns_lock: bool,
        tab: &TabContext<'_>,
        url: &str,
        kind: ResourceKind,
    ) -> bool {
        if !owns_lock {
            return false;
        }
        let main = tab.kind == TabKind::Main;
        let box_tab = Self::box_chain_active(tab);
        match kind {
            ResourceKind::Document => {
                self.university.allows_resource(url)
                    || (main && self.university.allows_main_document(url, tab.source))
                    || (box_tab && self.university.allows_box_sign_in(url))
            }
            ResourceKind::Other => {
                (if main {
                    self.university.allows_main_subresource(url, tab.source)
                } else {
                    self.university.allows_subresource(url, tab.source)
                }) || (box_tab && self.university.allows_box_subresource(url))
            }
        }
    }

    /// `NewWindowRequested`. A popup of a Box tab reaches the sign-in chain only by the same rule as a
    /// navigation (still on the chain, or blank), and is a Box tab only then.
    pub fn on_new_window(
        &self,
        owns_lock: bool,
        tab: &TabContext<'_>,
        url: &str,
    ) -> NewWindowVerdict {
        let from_box = tab.kind == TabKind::Box;
        let chain = from_box
            && self.university.allows_box_sign_in(url)
            && box_sign_in::allows_top_level(url, tab.source);
        if !owns_lock
            || !(self.university.allows(url) || chain)
            || tab.open_tabs >= open_book::MAX_TABS
        {
            return NewWindowVerdict::Refuse;
        }
        NewWindowVerdict::OpenTab {
            box_tab: chain || self.university.is_box_start(url),
        }
    }

    // ---- downloads ----

    /// `DownloadStarting`. A view that does not own the lock refuses every download. The shell then checks the
    /// save folder with `download::folder_safe`, the final name with `download::name_safe`, picks
    /// `download::unique_name` and enforces `download::MAX_BYTES` while receiving.
    pub fn on_download(
        &self,
        owns_lock: bool,
        url: Option<&str>,
        suggested_name: Option<&str>,
        total_bytes: i64,
    ) -> DownloadDecision {
        if owns_lock {
            download::decide(&self.university, url, suggested_name, total_bytes)
        } else {
            DownloadDecision {
                verdict: DownloadVerdict::WrongOrigin,
                file_name: String::new(),
            }
        }
    }

    // ---- dialogs and tabs ----

    /// A top-level window of the browser process appeared: only a common file dialog is closed.
    pub fn on_dialog(
        &self,
        class_name: &str,
        owned_by_browser_process: bool,
        child_classes: &[&str],
    ) -> DialogAction {
        if dialog::should_close(class_name, owned_by_browser_process, child_classes) {
            DialogAction::Close
        } else {
            DialogAction::Leave
        }
    }

    /// The selected tab changed. True when the clipboard must be cleared once (exam tab to a reference tab).
    pub fn on_tab_switch(&self, from_index: i32, to_index: i32) -> bool {
        crate::clipboard::should_clear(from_index, to_index)
    }

    /// Indices of tabs to close because the policy no longer allows their page (the approved list shrank or
    /// the approval expired). The main tab (never in this list's input) is never closed. A tab that has not
    /// navigated yet is judged by the address it was asked to open; a tab with no address, or on a non-web
    /// page, is kept.
    pub fn tabs_to_close(&self, tabs: &[TabState<'_>]) -> Vec<usize> {
        let mut close = Vec::new();
        for (i, t) in tabs.iter().enumerate() {
            if t.kind == TabKind::Main {
                continue;
            }
            let mut source = t.source.unwrap_or("");
            if (source.is_empty() || source == "about:blank")
                && let Some(asked) = t.requested
            {
                source = asked;
            }
            let web = Url::parse(source).is_ok_and(|u| matches!(u.scheme(), "http" | "https"));
            if source.is_empty() || !web {
                continue;
            }
            let keep = self.university.allows(source)
                || (t.kind == TabKind::Box && self.university.allows_box_sign_in(source));
            if !keep {
                close.push(i);
            }
        }
        close
    }

    // ---- open book ----

    /// The pages of the "Allowed websites" menu (in the server's order) with their labels.
    pub fn open_book_menu(&self) -> Vec<(Url, String)> {
        open_book::select(self.university.approved_pages())
            .into_iter()
            .map(|p| {
                let label = open_book::label(&p);
                (p, label)
            })
            .collect()
    }

    /// The pages to open now as tabs for this renewal. Report each one that got its tab with
    /// `open_book_opened`.
    pub fn open_book_next(
        &mut self,
        session: Option<&str>,
        open_pages: &[&str],
        open_tabs: usize,
    ) -> Vec<Url> {
        let pages = open_book::select(self.university.approved_pages());
        self.auto_open.next(session, &pages, open_pages, open_tabs)
    }

    pub fn open_book_opened(&mut self, session: &str, page: &Url) {
        self.auto_open.mark_opened(session, page);
    }

    pub fn open_book_failed(&mut self, session: &str, page: &Url) {
        self.auto_open.failed(session, page);
    }

    pub fn open_book_reset(&mut self) {
        self.auto_open.reset();
    }

    /// A tab opened on this address is a Box tab.
    pub fn is_box_start(&self, url: &str) -> bool {
        self.university.is_box_start(url)
    }

    // ---- reload ----

    /// Reload does what Chrome's does; a target the policy refuses is never loaded.
    pub fn plan_reload(
        &self,
        nav: &BrowserNavigation,
        shown: Option<&str>,
    ) -> (ReloadAction, Option<String>) {
        nav.plan_reload(&|u| {
            self.university.allows(u) || self.university.allows_main_navigation_from(u, shown)
        })
    }

    /// Whether the main tab's page counts as committed (the OJ, or a Duke NetID chain page).
    pub fn counts_as_main_page(&self, url: &str) -> bool {
        self.university.allows(url) || duke_netid::on_chain(url)
    }

    // ---- Duke Box overlay ----

    /// `open_box` from the exam page: builds the overlay policy from the page's `box` object. `None` (and no
    /// overlay) when the box is missing, malformed or outside the built-in ceiling. Box opens only inside a
    /// running exam lock bound to an attempt (`BoxPolicy::may_be_open`), which the caller checks first.
    pub fn open_box(&mut self, spec: &Value) -> bool {
        let policy =
            BoxSpec::from_json(spec).and_then(|s| BoxPolicy::try_create(Some(&s), self.dev));
        self.box_overlay = policy;
        self.box_overlay.is_some()
    }

    pub fn close_box(&mut self) {
        self.box_overlay = None;
    }

    pub fn box_overlay(&self) -> Option<&BoxPolicy> {
        self.box_overlay.as_ref()
    }

    /// Navigation or frame of the overlay.
    pub fn box_allows_page(&self, url: &str, top_level: bool) -> bool {
        self.box_overlay
            .as_ref()
            .is_some_and(|b| b.allows_page(url, top_level))
    }

    /// True when the overlay's request must be answered 403.
    pub fn box_refuses_request(&self, url: &str, method: Option<&str>, document: bool) -> bool {
        self.box_overlay
            .as_ref()
            .is_none_or(|b| b.refuses_request(url, method, document))
    }

    pub fn box_allows_popup(&self, url: &str) -> bool {
        self.box_overlay
            .as_ref()
            .is_some_and(|b| b.allows_popup(url))
    }

    // ---- exam-server pages (website and OJ-less exams) ----

    /// Whether the student app may show this exam-server path now. Teacher pages and the API docs are never
    /// shown; a locked or pre-locked PC stays on the attempt's own pages.
    pub fn server_page_allowed(phase: &LockPhase, path: &str) -> bool {
        if navigation::is_teacher_path(path) {
            return false;
        }
        match phase {
            LockPhase::Unlocked => true,
            LockPhase::PreLocked { exam_id } => {
                navigation::allowed_while_pre_locked(path, exam_id.as_deref())
            }
            LockPhase::Locked { attempt_id } => {
                navigation::allowed_while_locked(path, attempt_id.as_deref())
            }
        }
    }

    /// Whether a sub-frame of the exam page may load this address while locked: an empty frame, or a
    /// teacher-allowed website.
    pub fn server_frame_allowed(url: &str, allowed_sites: &[String]) -> bool {
        navigation::allowed_frame_while_locked(url, allowed_sites)
    }
}
