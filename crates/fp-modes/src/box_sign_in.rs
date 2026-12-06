//! Duke Box sign-in for an allowed-site tab that starts on a Box link (port of `BoxSignIn.cs`):
//! Box, then Duke single sign-on, then Duo, then back to Box.
//!
//! The host lists are the Mac's `BoxPolicy.swift` ceilings, identical. These hosts are otherwise refused
//! (box.com and its sign-in hosts are on the site deny-list); the caller applies this rule ONLY in a tab
//! that was opened on a Box link, never in the exam tab or any other tab. https on the default port only,
//! no user name, a plain ASCII host with no punycode label, no hidden separators or dot segments.

use crate::util::strict_https_parts;

pub const APP_HOSTS: &[&str] = &["duke.box.com", "duke.app.box.com"];
pub const SIGN_IN_EXACT: &[&str] = &[
    "duke.account.box.com",
    "account.box.com",
    "sso.services.box.net",
    "shib.oit.duke.edu",
];
pub const LOGIN_PATH_ONLY: &[&str] = &["duke.account.box.com", "account.box.com"];
/// The only path prefixes of the account hosts: the login page, and where Box returns the browser after
/// Duke single sign-on (`duke.account.box.com/sso/ping_federate?from=box&redirect_url=...`).
pub const ACCOUNT_PATH_PREFIXES: &[&str] = &["/login", "/sso/ping_federate"];
pub const SIGN_IN_SUBDOMAINS_OF: &[&str] = &["duosecurity.com"];
pub const ASSET_EXACT: &[&str] = &["cdn01.boxcdn.net", "e3.boxcdn.net", "api.box.com"];
pub const ASSET_SUBDOMAINS_OF: &[&str] = &["boxcloud.com"];
/// What a Box TAB may load as scripts, fonts, icons and previews: the pane's asset bases plus all of
/// boxcdn.net. The pane (`BoxPolicy`) keeps the narrow `ASSET_SUBDOMAINS_OF`.
pub const TAB_ASSET_SUBDOMAINS_OF: &[&str] = &["boxcloud.com", "boxcdn.net"];

fn under(host: &str, base: &str) -> bool {
    host.ends_with(&format!(".{base}"))
}

/// A Box page (an app host): the page a Box tab starts on.
pub fn is_box_page(url: &str) -> bool {
    try_basic(url).is_some_and(|(host, _)| APP_HOSTS.contains(&host.as_str()))
}

/// A top-level page or frame of the sign-in chain: the sign-in hosts (account hosts only on /login and
/// /sso/ping_federate), Duo below duosecurity.com. The Box app hosts themselves are the approved page's business.
pub fn allows_sign_in(url: &str) -> bool {
    let Some((host, path)) = try_basic(url) else {
        return false;
    };
    if LOGIN_PATH_ONLY.contains(&host.as_str()) {
        return ACCOUNT_PATH_PREFIXES.iter().any(|p| path.starts_with(p));
    }
    SIGN_IN_EXACT.contains(&host.as_str()) || SIGN_IN_SUBDOMAINS_OF.iter().any(|b| under(&host, b))
}

/// On the chain: a Box page or a sign-in page (the Mac's `onChain`).
pub fn on_chain(url: &str) -> bool {
    is_box_page(url) || allows_sign_in(url)
}

/// May a top-level navigation of this tab go to `target` (the Mac's `allowsTopLevel`)? Only the sign-in
/// chain, and only while the tab is still on the chain or has not shown a page yet, so leaving for another
/// site ends it. The caller has already checked that this is a Box tab.
pub fn allows_top_level(target: &str, current: Option<&str>) -> bool {
    allows_sign_in(target)
        && match current {
            None => true,
            Some(c) => c.is_empty() || c == "about:blank" || on_chain(c),
        }
}

/// A subresource of a Box tab: the sign-in hosts, and the Box asset hosts (never as a page).
pub fn allows_subresource(url: &str) -> bool {
    if allows_sign_in(url) {
        return true;
    }
    let Some((host, _)) = try_basic(url) else {
        return false;
    };
    ASSET_EXACT.contains(&host.as_str()) || TAB_ASSET_SUBDOMAINS_OF.iter().any(|b| under(&host, b))
}

/// A host a list sent as a plain resource that only Box tabs may use: Box's own hosts (account, sso, api,
/// cdn, boxcloud), as the Mac's `isChainResource`. Duke's sign-in (shib.oit.duke.edu, *.duosecurity.com) is
/// not dropped: other allowed sites use it and keep it as before. The host is read as the policy reads
/// origins: lowercase, default port and trailing dot removed.
pub fn is_chain_resource(raw: Option<&str>) -> bool {
    let Some(raw) = raw else {
        return false;
    };
    let mut host = raw.trim().to_lowercase();
    if let Some(rest) = host.strip_prefix("https://") {
        host = rest.to_owned();
    }
    if let Some(slash) = host.find('/') {
        host.truncate(slash);
    }
    if let Some(colon) = host.rfind(':')
        && host[colon + 1..].bytes().all(|b| b.is_ascii_digit())
    {
        host.truncate(colon);
    }
    let host = host.trim_end_matches('.');
    if let Some(b) = host.strip_prefix("*.") {
        return TAB_ASSET_SUBDOMAINS_OF
            .iter()
            .any(|d| b == *d || b.ends_with(&format!(".{d}")));
    }
    // duke.box.com / duke.app.box.com are the Box page itself (already an approved page); as a plain
    // resource they would be allowed in every tab, so they are dropped too.
    let exact = (SIGN_IN_EXACT.contains(&host) && host != "shib.oit.duke.edu")
        || ASSET_EXACT.contains(&host)
        || APP_HOSTS.contains(&host);
    exact
        || TAB_ASSET_SUBDOMAINS_OF
            .iter()
            .any(|d| host.ends_with(&format!(".{d}")))
}

/// `(lowercase host, decoded path)` of a plain https URL on the default port, or `None`.
fn try_basic(url: &str) -> Option<(String, String)> {
    let p = strict_https_parts(url)?;
    (p.port == 443).then_some((p.host, p.path))
}
