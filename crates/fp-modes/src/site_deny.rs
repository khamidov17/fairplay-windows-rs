//! FairPlay's own say over the websites an exam may open (port of `SiteDenyList.cs`, a mirror of the
//! server's `integrations/site_policy.py`, which already filters the signed list): AI assistants, messaging,
//! file sharing and notes are refused even when a signed list names them. An entry covers the domain and its
//! subdomains; github.com itself is refused but docs.github.com is not. Duke's own Box hosts are the
//! server's default exceptions (exact hosts only). The list is part of the build, so a signed context
//! cannot widen it.

#[path = "site_deny_data.rs"]
mod data;

fn under(host: &str, domain: &str) -> bool {
    host == domain
        || (host.len() > domain.len()
            && host.ends_with(domain)
            && host[..host.len() - domain.len()].ends_with('.'))
}

fn clean(host: &str) -> String {
    host.trim().to_lowercase().trim_end_matches('.').to_owned()
}

/// True when this exact host name is refused.
pub fn host_denied(host: &str) -> bool {
    let h = clean(host);
    if h.is_empty() || data::EXCEPTIONS.contains(&h.as_str()) {
        return false;
    }
    data::EXACT.contains(&h.as_str()) || data::SUFFIXES.iter().any(|d| under(&h, d))
}

/// A wildcard whose suffix equals, or is a parent of, an exact deny host (google.com, brave.com,
/// github.com) can never be allowed as a resource pattern.
pub fn wildcard_reaches_exact(suffix: &str) -> bool {
    let s = clean(suffix);
    data::EXACT.iter().any(|d| under(d, &s))
}

/// The server's wildcard rule: "*.x" is refused when x is denied, or when it reaches a denied domain.
pub fn entry_denied(entry: &str) -> bool {
    let e = clean(entry);
    let Some(host) = e.strip_prefix("*.") else {
        return host_denied(&e);
    };
    data::EXACT.iter().any(|d| under(d, host))
        || data::SUFFIXES
            .iter()
            .any(|d| under(host, d) || under(d, host))
}

/// Number of suffix rules (for tests and diagnostics).
pub fn suffix_count() -> usize {
    data::SUFFIXES.len()
}
