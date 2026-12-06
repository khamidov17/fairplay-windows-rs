//! Which exam-server pages the student app may show (port of `NavigationPolicy.cs`, itself a port of the
//! Mac's `MainWindowController.swift` isTeacherPath / allowedWhileLocked).
//!
//! While locked the student stays on the locked attempt's own pages: the exam, the website-exam page, its
//! done pages. The lock ends only through the signed hand-in, the invigilator / PC code, or quitting after an
//! unlock; never by leaving the page.
//!
//! The allowed-site grammar (`normalized_entry`, shared-suffix lists, host matching, frame rule) is already
//! ported in `fp_core::connect::allowed`; this module reuses it and adds what C# `NavigationPolicy` has on top:
//! the path rules above, Unicode entries (converted to punycode like .NET `IdnMapping`), the about:blank
//! fragment rule, and the fail-closed spelling checks.

use crate::util::parse_url;
use fp_core::connect::allowed;
use fp_core::crypto::is_safe_token;
use url::Url;

const TEACHER_ROOTS: &[&str] = &["/teacher", "/docs", "/redoc", "/openapi.json"];
const LOCKED_ROOTS: &[&str] = &[
    "/student/exam/",
    "/student/external/",
    "/student/external-done/",
    "/student/done/",
];
const PRE_LOCK_ROOTS: &[&str] = &["/student/exam/", "/student/done/"];
const OFFLINE_ROOTS: &[&str] = &[
    "/student/exam/offline:",
    "/student/exam/offline%3a",
    "/student/done/offline:",
    "/student/done/offline%3a",
];

/// Sign-in page. Not on the Mac's list: allowed here only as the way back when the page lost its token while
/// locked (an exam page without a token sends the student to it; refusing it would bounce between the two
/// pages). Signing in leads to the dashboard, which is sent back to the exam.
pub const LOGIN_PATH: &str = "/student/login";

/// Written in front of an entry that also allows every subdomain: "*.python.org".
pub const WILDCARD_PREFIX: &str = "*.";

pub fn is_login_path(path: &str) -> bool {
    let p = path.to_lowercase();
    p == LOGIN_PATH || p == format!("{LOGIN_PATH}/")
}

/// The student app never opens teacher pages or the API docs (audit M-15).
pub fn is_teacher_path(path: &str) -> bool {
    let p = path.to_lowercase();
    TEACHER_ROOTS
        .iter()
        .any(|t| p == *t || p.starts_with(&format!("{t}/")))
}

/// Pages a locked computer may show: the locked attempt's exam / website-exam / done pages (any attempt's
/// while the attempt is not known yet, i.e. an offline start), offline-attempt pages, and the sign-in page.
pub fn allowed_while_locked(path: &str, attempt_id: Option<&str>) -> bool {
    if is_login_path(path) {
        return true;
    }
    let p = path.to_lowercase();
    let Some(aid) = attempt_id.filter(|a| !a.is_empty()) else {
        return LOCKED_ROOTS.iter().any(|r| p.starts_with(r));
    };
    let aid = aid.to_lowercase();
    if OFFLINE_ROOTS.iter().any(|r| p.starts_with(r)) {
        return true;
    }
    LOCKED_ROOTS
        .iter()
        .any(|r| p == format!("{r}{aid}") || p.starts_with(&format!("{r}{aid}/")))
}

/// The exam id of a "Before you start" / start-code page, `/student/exams/<id>/start` (trailing slash
/// allowed), or `None` for any other path.
pub fn start_page_exam_id(path: &str) -> Option<String> {
    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    if parts.len() != 4 {
        return None;
    }
    if !parts[0].eq_ignore_ascii_case("student")
        || !parts[1].eq_ignore_ascii_case("exams")
        || !parts[3].eq_ignore_ascii_case("start")
    {
        return None;
    }
    let id = parts[2];
    is_safe_token(id, 1, 64).then(|| id.to_owned())
}

/// Pages the pre-exam lock (no attempt yet) may show: the sign-in page; the start page of the exam it was
/// taken for (of any exam when that is not known); the exam page the start code creates
/// (`/student/exam/<any>`, its id is not known yet) and its done page (`/student/done/<any>`). Never the
/// dashboard or the check-in page: the page asks "preunlock" before it goes back there.
pub fn allowed_while_pre_locked(path: &str, exam_id: Option<&str>) -> bool {
    if is_login_path(path) {
        return true;
    }
    let p = path.to_lowercase();
    if PRE_LOCK_ROOTS
        .iter()
        .any(|root| p.starts_with(root) && p.len() > root.len())
    {
        return true;
    }
    match start_page_exam_id(path) {
        Some(id) => exam_id.is_none_or(|e| e.is_empty() || id.eq_ignore_ascii_case(e)),
        None => false,
    }
}

// ---- Exam UI v2: teacher-allowed websites in the exam page's side pane (iframes only) ----

/// A wildcard base nobody may use (see `fp_core::connect::allowed::is_shared_suffix`).
pub fn is_shared_suffix(host: &str) -> bool {
    allowed::is_shared_suffix(host)
}

/// Does a canonical host match one canonical entry? "*.python.org": python.org or any subdomain; a plain
/// entry: that host only, or the same host with "www." added or removed.
pub fn site_matches(host: &str, entry: &str) -> bool {
    allowed::entry_matches(host, entry)
}

/// International names in an entry are converted to their ASCII (punycode) form, like .NET `IdnMapping`.
fn idna_entry(site: &str) -> Option<String> {
    let t = site.trim();
    let (prefix, host) = match t.strip_prefix(WILDCARD_PREFIX) {
        Some(rest) => (WILDCARD_PREFIX, rest),
        None => ("", t),
    };
    if host.is_ascii() {
        return Some(t.to_owned());
    }
    if host != host.trim()
        || host
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || "/\\@:?#[]%*".contains(c))
    {
        return None;
    }
    let url = Url::parse(&format!("https://{host}/")).ok()?;
    Some(format!("{prefix}{}", url.host_str()?))
}

/// An allowed-site entry in canonical form, or `None` when it is not one: a multi-label DNS host name
/// (lowercase ASCII, no scheme, port, path, IP literal or single label), or "*." + such a host name that is
/// not a shared suffix ("*.github.io", "*.co.uk" are refused).
pub fn normalize_site(site: &str) -> Option<String> {
    if site.trim().is_empty() {
        return None;
    }
    allowed::normalized_entry(&idna_entry(site)?)
}

/// Whether a sub-frame may load `u` as a teacher-allowed website: https on the default port, a DNS host name
/// (never an IP literal, never user info) that matches an allowed entry. Case and one trailing dot are
/// ignored on both sides, international names are compared in their ASCII (punycode) form. An empty list
/// allows nothing. Only for frames: the main frame never leaves the exam server.
pub fn is_allowed_site(u: &Url, sites: &[String]) -> bool {
    if sites.is_empty() || u.scheme() != "https" {
        return false;
    }
    let entries: Vec<String> = sites.iter().filter_map(|s| normalize_site(s)).collect();
    allowed::frame_allowed(u, &entries)
}

/// Sub-frame navigations allowed while locked for an exam on the exam server: an empty about:blank /
/// about:srcdoc frame (with a fragment too, "about:blank#x", as on the Mac and iPad), or a teacher-allowed
/// website. Everything else, the exam server's own pages and data: frames included, is cancelled.
pub fn allowed_frame_while_locked(uri: &str, sites: &[String]) -> bool {
    if uri.is_empty() {
        return false;
    }
    let lower = uri.to_ascii_lowercase();
    if ["about:blank", "about:srcdoc"]
        .iter()
        .any(|p| lower == *p || lower.starts_with(&format!("{p}#")))
    {
        return true;
    }
    parse_url(uri).is_some_and(|u| is_allowed_site(&u, sites))
}

/// Relative URL of the locked attempt's exam page (where a locked app goes back to).
pub fn exam_path(attempt_id: &str) -> String {
    format!("student/exam/{}", escape_data_string(attempt_id))
}

/// `Uri.EscapeDataString`: everything except unreserved characters is percent-encoded (UTF-8).
pub fn escape_data_string(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}
