//! Open-book exams: which allowed pages open by themselves as tabs, and what the "Allowed websites" menu
//! lists (port of `OpenBookTabs.cs`). Pure logic, no UI. A host that has a start-page link is opened at that
//! link, not at the bare root the server adds for the same host.

use crate::util::{idn_host, port};
use std::collections::HashSet;
use url::Url;

/// The tab cap of the locked browser, the exam tab included.
pub const MAX_TABS: usize = 8;

fn is_root(page: &Url) -> bool {
    page.path() == "/" && page.query().is_none()
}

fn origin_of(page: &Url) -> String {
    format!(
        "{}://{}:{}",
        page.scheme(),
        idn_host(page),
        port(page).map(|p| p.to_string()).unwrap_or_default()
    )
}

fn query_of(u: &Url) -> &str {
    u.query().unwrap_or("")
}

/// The pages to offer, in the server's order: duplicates dropped, and a bare root dropped when another page
/// of the same origin has a path.
pub fn select(approved: &[Url]) -> Vec<Url> {
    let mut distinct: Vec<Url> = Vec::new();
    let mut seen = HashSet::new();
    for page in approved {
        if seen.insert(page.as_str().to_owned()) {
            distinct.push(page.clone());
        }
    }
    let with_path: HashSet<String> = distinct
        .iter()
        .filter(|p| !is_root(p))
        .map(|p| origin_of(p).to_lowercase())
        .collect();
    distinct
        .into_iter()
        .filter(|p| !(is_root(p) && with_path.contains(&origin_of(p).to_lowercase())))
        .collect()
}

/// Whether a tab showing (or asked to show) `open` already is the allowed `page`: the same address, or the
/// same origin and a path inside the page's path (a start page that redirects, `/` to `/3/`, still counts).
/// A bare root matches any tab of its origin. A page with a query matches only a tab with the same path and
/// the same query.
pub fn matches(page: &Url, open: &Url) -> bool {
    if page.as_str() == open.as_str() {
        return true;
    }
    if !origin_of(page).eq_ignore_ascii_case(&origin_of(open)) {
        return false;
    }
    // A page whose address carries a query (/view?id=1) is identified by its path AND its query: another
    // query (/view?id=2) is another page, never "already open". The redirect tolerance below is only for
    // query-less start pages and bare roots.
    if page.query().is_some_and(|q| !q.is_empty()) {
        return page.path().trim_end_matches('/') == open.path().trim_end_matches('/')
            && query_of(page) == query_of(open);
    }
    let prefix = page.path().trim_end_matches('/');
    prefix.is_empty() || open.path() == prefix || open.path().starts_with(&format!("{prefix}/"))
}

/// Menu text: the host, plus the path when the page has one, so a start page is told apart from the bare host.
pub fn label(page: &Url) -> String {
    let path = if page.path() == "/" {
        ""
    } else {
        page.path().trim_end_matches('/')
    };
    let text = format!("{}{}", page.host_str().unwrap_or(""), path);
    if text.chars().count() > 60 {
        let cut: String = text.chars().take(59).collect();
        format!("{cut}\u{2026}")
    } else {
        text
    }
}

/// Remembers what was already opened for the current lock session, so only new pages open: an identical
/// renewal opens nothing and a tab the student closed stays closed. A new session does not duplicate a page
/// that is already open in a tab. An empty list (hold, finishing, release) or a new instance (relaunch)
/// starts over. A page counts as opened only when the caller reports it with `mark_opened`, so a page that
/// could not be opened is offered again at the next renewal.
#[derive(Debug, Default)]
pub struct OpenBookAutoOpen {
    session: Option<String>,
    opened: HashSet<String>,
}

impl OpenBookAutoOpen {
    pub fn new() -> Self {
        Self::default()
    }

    /// Forget everything: the next list opens again.
    pub fn reset(&mut self) {
        self.session = None;
        self.opened.clear();
    }

    /// The pages to open now. `pages` is what `select` returned (already filtered); `open_pages` are the
    /// addresses the open tabs show (an address that does not parse is ignored) and `open_tabs` counts those
    /// tabs, the exam tab included. A page already open in a tab (by address, or by origin and path prefix
    /// after a redirect) is never offered, even in a new session. Pages that do not fit under the cap are not
    /// offered and not retried; they stay in the menu. The offered pages are NOT remembered until `mark_opened`.
    pub fn next(
        &mut self,
        session: Option<&str>,
        pages: &[Url],
        open_pages: &[&str],
        open_tabs: usize,
    ) -> Vec<Url> {
        let Some(session) = session.filter(|_| !pages.is_empty()) else {
            self.reset();
            return Vec::new();
        };
        if self.session.as_deref() != Some(session) {
            self.opened.clear();
            self.session = Some(session.to_owned());
        }
        // a page that left the list and returns opens once more
        let listed: HashSet<&str> = pages.iter().map(Url::as_str).collect();
        self.opened.retain(|k| listed.contains(k.as_str()));
        let shown: Vec<Url> = open_pages
            .iter()
            .filter_map(|raw| crate::util::parse_url(raw))
            .collect();
        let room = MAX_TABS.saturating_sub(open_tabs);
        let mut open = Vec::new();
        for page in pages {
            if self.opened.contains(page.as_str()) {
                continue;
            }
            if shown.iter().any(|u| matches(page, u)) {
                self.opened.insert(page.as_str().to_owned()); // already there: nothing to open, nothing to repeat
                continue;
            }
            if open.len() < room {
                open.push(page.clone());
            } else {
                self.opened.insert(page.as_str().to_owned()); // no room: stays in the menu only
            }
        }
        open
    }

    pub fn failed(&mut self, session: &str, page: &Url) {
        if self.session.as_deref() == Some(session) {
            self.opened.remove(page.as_str());
        }
    }

    /// The tab of `page` now exists. Ignored when the session has changed or been reset meanwhile.
    pub fn mark_opened(&mut self, session: &str, page: &Url) {
        if self.session.as_deref() == Some(session) {
            self.opened.insert(page.as_str().to_owned());
        }
    }
}
