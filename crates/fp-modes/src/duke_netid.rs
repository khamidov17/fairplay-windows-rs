//! Duke NetID sign-in of the main DKU OJ tab (port of `DukeNetIDSignIn.cs`): "Log in with NetID" on the OJ
//! goes to the OJ's Shibboleth service provider, then Duke single sign-on, then Duo, then back to the OJ.
//! One source of truth for the hosts, identical to the Mac's `DukeNetIDSignIn.swift`. The caller applies it
//! ONLY in the main (OJ) tab and only while that tab is on the OJ or already on the chain; other tabs never
//! get it, and the site deny-list is never consulted away (no chain host is on it). https only, no user
//! name, a plain ASCII host with no punycode label, no hidden separators or dot segments in the path.

use crate::util::{StrictParts, strict_https_parts};

/// The only Duke-registered service provider: exact host and port, any path.
pub const AUTH_HOST: &str = "oj.dukekunshan.edu.cn";
pub const AUTH_PORT: u16 = 4431;
pub const SSO_HOST: &str = "shib.oit.duke.edu";
/// Duo (Universal Prompt top level and its assets): any subdomain, never the bare suffix or a look-alike.
pub const DUO_SUFFIX: &str = "duosecurity.com";
/// The real OJ (port 443) is NOT an exam page: only where the auth service returns the browser after
/// sign-in, as a top-level document.
pub const RETURN_PATH_PREFIX: &str = "/accounts/login_netid";

fn try_parts(url: &str) -> Option<StrictParts> {
    strict_https_parts(url)
}

/// A page or frame of the chain: the auth service (port 4431), Duke SSO, Duo (default port).
pub fn allows_chain(url: &str) -> bool {
    let Some(p) = try_parts(url) else {
        return false;
    };
    if p.host == AUTH_HOST {
        return p.port == AUTH_PORT;
    }
    p.port == 443 && (p.host == SSO_HOST || p.host.ends_with(&format!(".{DUO_SUFFIX}")))
}

/// The page the auth service sends the browser back to on the real OJ host: only
/// `/accounts/login_netid...`, top level only.
pub fn is_return_page(url: &str) -> bool {
    let Some(p) = try_parts(url) else {
        return false;
    };
    p.host == AUTH_HOST
        && p.port == 443
        && (p.path == RETURN_PATH_PREFIX
            || p.path.starts_with(&format!("{RETURN_PATH_PREFIX}/"))
            || p.path.starts_with(&format!("{RETURN_PATH_PREFIX}_")))
}

pub fn on_chain(url: &str) -> bool {
    allows_chain(url) || is_return_page(url)
}

/// May the main tab go to `target` as a page? Only from the OJ itself or from a chain page (never from a
/// blank or other page).
pub fn allows_top_level(target: &str, current: Option<&str>, current_is_oj: bool) -> bool {
    on_chain(target) && (current_is_oj || current.is_some_and(on_chain))
}

/// May a frame of the main tab load `target`? Only chain hosts, only while the tab is on the chain (Duo iframe).
pub fn allows_subframe(target: &str, current: Option<&str>) -> bool {
    allows_chain(target) && current.is_some_and(allows_chain)
}

/// A subresource of a chain page: chain hosts only (never the OJ return page, never any other host).
pub fn allows_subresource(target: &str, page_source: Option<&str>) -> bool {
    allows_chain(target) && page_source.is_some_and(allows_chain)
}
