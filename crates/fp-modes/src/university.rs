//! The fixed DKU destination and its approved pages (port of `UniversityBrowserPolicy.cs`). This grants
//! navigation, never exam admission or unlock authority.
//!
//! `UniversityExamContext.cs` (the signed envelope that carries the sites, resources and assets) is already
//! ported as `fp_core::native_trust::Context`; feed its `sites()`, `resources()` and `assets()` to
//! `set_references` and `set_assets`.
//!
//! Time comes from a clock closure (unix seconds) so the shell can hand over the server-corrected clock
//! (`fp_core::clock::ServerClock`), as the C# code uses `ServerClock.UtcNow`.

use crate::box_sign_in;
use crate::duke_netid;
use crate::site_deny::{host_denied, wildcard_reaches_exact};
use crate::util::{has_user_info, idn_host, parse_url, port};
use std::net::{IpAddr, Ipv6Addr};
use std::sync::Arc;
use url::Url;

#[path = "shared_suffix_data.rs"]
mod suffix_data;

pub use suffix_data::SHARED_SUFFIX_LIST;

pub const MAX_ENTRIES: usize = 32;
/// The Mac accepts up to 64 resource entries (the OJ signs at most 31); pages stay at 32.
pub const MAX_RESOURCES: usize = 64;
pub const MAX_ASSETS: usize = 16;

const COUNTRY_SECOND_LEVELS: &[&str] = &[
    "com", "net", "org", "edu", "gov", "mil", "ac", "co", "go", "or", "ne", "gob", "nic", "sch",
    "gv",
];

/// The server's rule: on the list, a single label, a country-code second level (com.au), or a Blogger
/// domain (blogspot.co.uk).
pub fn is_shared_suffix(suffix: &str) -> bool {
    if SHARED_SUFFIX_LIST.binary_search(&suffix).is_ok() {
        return true;
    }
    let labels: Vec<&str> = suffix.split('.').collect();
    if labels.len() < 2 {
        return true;
    }
    if labels.len() == 2 && labels[1].len() == 2 && COUNTRY_SECOND_LEVELS.contains(&labels[0]) {
        return true;
    }
    labels[0] == "blogspot"
}

pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

/// The wall clock, for callers that have no server-corrected clock.
pub fn system_clock() -> Clock {
    Arc::new(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
    })
}

#[derive(Clone)]
pub struct UniversityPolicy {
    start: Url,
    references: Vec<Url>,
    resource_origins: Vec<Url>,
    resource_patterns: Vec<String>,
    asset_origins: Vec<Url>,
    expires: i64,
    clock: Clock,
}

impl UniversityPolicy {
    /// `protected_transport`: the DKU OJ gateway (https :8443) instead of the plain http start page.
    pub fn new(protected_transport: bool, clock: Clock) -> Self {
        let start = if protected_transport {
            "https://10.200.31.64:8443/"
        } else {
            "http://10.200.31.64/"
        };
        Self {
            start: Url::parse(start).expect("fixed start url"),
            references: Vec::new(),
            resource_origins: Vec::new(),
            resource_patterns: Vec::new(),
            asset_origins: Vec::new(),
            expires: 0,
            clock,
        }
    }

    pub fn start(&self) -> &Url {
        &self.start
    }

    fn live(&self) -> bool {
        (self.clock)() < self.expires
    }

    /// The approved pages that parsed, were not denied and are still valid; what the picker lists.
    pub fn approved_pages(&self) -> &[Url] {
        if self.live() { &self.references } else { &[] }
    }

    /// Top-level navigation: the institution, or an approved page by its path. Resource-only origins never navigate.
    pub fn allows(&self, value: &str) -> bool {
        if self.allows_institution(value) {
            return true;
        }
        if !self.live() {
            return false;
        }
        let Some(uri) = parse_url(value) else {
            return false;
        };
        if host_denied(&idn_host(&uri)) {
            return false;
        }
        self.references
            .iter()
            .any(|r| same_origin(r, &uri) && path_covers(r.path(), uri.path()))
    }

    /// An approved page that is a Duke Box page: a tab opened on it is a Box tab (see `box_sign_in`).
    pub fn is_box_start(&self, value: &str) -> bool {
        box_sign_in::is_box_page(value) && self.allows(value)
    }

    /// Box tab only: the sign-in chain pages (Duke SSO, Duo, the Box login) a tab that started on Box may
    /// load as a page or frame, while approved pages exist.
    pub fn allows_box_sign_in(&self, value: &str) -> bool {
        self.live() && !self.references.is_empty() && box_sign_in::allows_sign_in(value)
    }

    /// Box tab only: subresources of the sign-in chain and the Box asset hosts.
    pub fn allows_box_subresource(&self, value: &str) -> bool {
        self.live() && !self.references.is_empty() && box_sign_in::allows_subresource(value)
    }

    /// The main DKU OJ tab stays inside the institution: an approved site opens only in its own tab.
    pub fn allows_main_navigation(&self, value: &str) -> bool {
        self.allows_institution(value)
    }

    /// The main DKU OJ tab, including the Duke NetID sign-in: the institution, or the chain pages while the
    /// tab `current` is on the OJ or already on the chain. Other tabs never use this.
    pub fn allows_main_navigation_from(&self, value: &str, current: Option<&str>) -> bool {
        self.allows_institution(value)
            || duke_netid::allows_top_level(
                value,
                current,
                current.is_some_and(|c| self.allows_institution(c)),
            )
    }

    /// A frame of the main tab: what `allows_frame` allows, and chain frames (Duo) while the tab is on the chain.
    pub fn allows_main_frame(&self, value: &str, current: Option<&str>) -> bool {
        self.allows_frame(value) || duke_netid::allows_subframe(value, current)
    }

    /// A document request of the main tab (page or frame): as `allows_resource`, or the chain from the OJ / the chain.
    pub fn allows_main_document(&self, value: &str, current: Option<&str>) -> bool {
        self.allows_resource(value)
            || duke_netid::allows_top_level(
                value,
                current,
                current.is_some_and(|c| self.allows_institution(c)),
            )
    }

    /// A subresource of the main tab: as `allows_subresource`, or a chain host from a chain page.
    pub fn allows_main_subresource(&self, value: &str, page_source: Option<&str>) -> bool {
        self.allows_subresource(value, page_source)
            || duke_netid::allows_subresource(value, page_source)
    }

    /// A frame inside a page: anything a tab may navigate to, and the origins the OJ listed as resources.
    pub fn allows_frame(&self, value: &str) -> bool {
        self.allows(value) || (self.live() && self.is_resource_origin(value))
    }

    pub fn allows_resource(&self, value: &str) -> bool {
        if self.allows_institution(value) {
            return true;
        }
        // The OJ's own CDNs (math, editor, fonts): subresources only, always, with or without approved
        // pages; the deny-list still wins.
        if self.is_asset_origin(value) {
            return true;
        }
        if !self.live() {
            return false;
        }
        let Some(uri) = parse_url(value) else {
            return false;
        };
        if host_denied(&idn_host(&uri)) {
            return false;
        }
        self.references.iter().any(|r| same_origin(r, &uri)) || self.is_resource_origin(value)
    }

    /// A subresource of a page whose top document is on the OJ origin: everything except the site
    /// deny-list, as stock OJ would load it. Pages elsewhere keep `allows_resource`.
    pub fn allows_subresource(&self, value: &str, page_source: Option<&str>) -> bool {
        if self.allows_resource(value) {
            return true;
        }
        if !page_source.is_some_and(|p| self.allows_institution(p)) {
            return false;
        }
        let Some(uri) = parse_url(value) else {
            return false;
        };
        if !matches!(uri.scheme(), "http" | "https") {
            return false;
        }
        let host = idn_host(&uri);
        if has_user_info(&uri) || host.ends_with('.') || host_denied(&host) {
            return false;
        }
        self.is_oj_host(&host) || !is_private_or_local(&host)
    }

    fn is_oj_host(&self, host: &str) -> bool {
        host.eq_ignore_ascii_case(&idn_host(&self.start))
    }

    /// A download may come only from the institution or a signed OJ asset origin; never from approved
    /// sites or resource patterns.
    pub fn allows_download_origin(&self, value: &str) -> bool {
        self.allows_institution(value) || self.is_asset_origin(value)
    }

    fn is_asset_origin(&self, value: &str) -> bool {
        parse_url(value).is_some_and(|uri| {
            uri.scheme() == "https"
                && !host_denied(&idn_host(&uri))
                && self.asset_origins.iter().any(|o| same_origin(o, &uri))
        })
    }

    /// The signed optional `assets`: exact lowercase https origins the OJ's own pages load subresources
    /// from. Not tied to any approved page or expiry, at most 16, one by one (a bad entry or a denied host
    /// is dropped alone); they never navigate and never load as a frame. Absent means none.
    pub fn set_assets(&mut self, assets: Option<&[String]>) {
        let mut out: Vec<Url> = Vec::new();
        for raw in assets.unwrap_or_default().iter().take(MAX_ASSETS) {
            if let Some(o) = parse_asset(raw)
                && !out.contains(&o)
            {
                out.push(o);
            }
        }
        self.asset_origins = out;
    }

    fn is_resource_origin(&self, value: &str) -> bool {
        let Some(uri) = parse_url(value) else {
            return false;
        };
        if uri.scheme() != "https" || host_denied(&idn_host(&uri)) {
            return false;
        }
        self.resource_origins.iter().any(|o| same_origin(o, &uri))
            || (port(&uri) == Some(443)
                && self.resource_patterns.iter().any(|suffix| {
                    idn_host(&uri)
                        .to_lowercase()
                        .ends_with(&format!(".{suffix}"))
                }))
    }

    /// Each entry stands alone: one that does not parse (a "Title URL" line, a wildcard, userinfo, another
    /// scheme), or names a denied host, is skipped and never affects the others. `resources` are https
    /// origins for subresources and frames only; they are ignored while no page is approved, so an empty
    /// list leaves the lock exactly as it was. `expires` is unix seconds.
    pub fn set_references(&mut self, sites: &[String], expires: i64, resources: Option<&[String]>) {
        let allow_http = self.start.scheme() == "http"; // as the Mac: an http page only when the start page itself is http
        let mut pages: Vec<Url> = Vec::new();
        for raw in sites.iter().take(MAX_ENTRIES) {
            if let Some(page) = parse_page(raw, allow_http)
                && !pages.iter().any(|p| same_without_fragment(p, &page))
            {
                pages.push(page);
            }
        }
        let taken: Vec<&String> = if pages.is_empty() {
            Vec::new()
        } else {
            resources
                .unwrap_or_default()
                .iter()
                .take(MAX_RESOURCES)
                .filter(|r| !box_sign_in::is_chain_resource(Some(r)))
                .collect()
        };
        let mut origins: Vec<Url> = Vec::new();
        for r in &taken {
            if let Some(o) = parse_origin(r)
                && !origins.contains(&o)
            {
                origins.push(o);
            }
        }
        let mut patterns: Vec<String> = Vec::new();
        for r in &taken {
            if let Some(p) = parse_pattern(r)
                && !patterns.contains(&p)
            {
                patterns.push(p);
            }
        }
        self.references = pages;
        self.resource_origins = origins;
        self.resource_patterns = patterns;
        self.expires = expires;
    }

    pub fn allows_institution(&self, value: &str) -> bool {
        let Some(uri) = parse_url(value) else {
            return false;
        };
        if port(&self.start) == Some(8443) {
            return same_origin(&self.start, &uri);
        }
        ((uri.scheme() == "http" && port(&uri) == Some(80))
            || (uri.scheme() == "https" && port(&uri) == Some(443)))
            && idn_host(&uri).eq_ignore_ascii_case(&idn_host(&self.start))
    }
}

/// The path rule, identical on the Mac: an entry that ends with a slash ("/docs/") covers that path with or
/// without the slash ("/docs") and everything under it; an entry without one ("/docs") covers that exact
/// path and everything under "/docs/". Never a sibling ("/docs2").
pub fn path_covers(entry_path: &str, path: &str) -> bool {
    if entry_path == "/" {
        return true;
    }
    let base = entry_path.trim_end_matches('/');
    path == base || path.starts_with(&format!("{base}/"))
}

/// "https://*.suffix": one leading wildcard label, a suffix of at least two labels that is not a public
/// suffix, https, no port, no userinfo, path, query or fragment. It covers the subdomains of the suffix (not
/// the suffix itself) for subresources and frames only. Returns the suffix.
pub fn parse_pattern(raw: &str) -> Option<String> {
    if raw.len() > 2048 || raw.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let suffix = raw.strip_prefix("https://*.")?.to_lowercase();
    let labels: Vec<&str> = suffix.split('.').collect();
    if labels.len() < 2 || is_shared_suffix(&suffix) {
        return None;
    }
    for l in &labels {
        if l.is_empty()
            || l.len() > 63
            || l.starts_with('-')
            || l.ends_with('-')
            || !l
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        {
            return None;
        }
    }
    // The deny-list already exempts exactly the server's exception hosts; nothing else under box.com or dropbox.com passes.
    if host_denied(&suffix) || wildcard_reaches_exact(&suffix) {
        None
    } else {
        Some(suffix)
    }
}

fn plain(raw: &str) -> bool {
    !raw.trim().is_empty()
        && raw.len() <= 2048
        && !raw
            .trim()
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '*')
}

pub fn parse_page(raw: &str, allow_http: bool) -> Option<Url> {
    if !plain(raw) {
        return None;
    }
    let t = raw.trim();
    let text = if t.contains("://") {
        t.to_owned()
    } else {
        format!("https://{t}")
    };
    let uri = parse_url(&text)?;
    let host = idn_host(&uri);
    let scheme_ok = uri.scheme() == "https" || (allow_http && uri.scheme() == "http");
    if !scheme_ok || host.is_empty() || !host.contains('.') || host_denied(&host) {
        return None;
    }
    Some(uri)
}

pub fn parse_origin(raw: &str) -> Option<Url> {
    if !plain(raw) {
        return None;
    }
    let uri = parse_url(raw.trim())?;
    let host = idn_host(&uri);
    if uri.scheme() != "https"
        || uri.query().is_some()
        || uri.fragment().is_some()
        || uri.path() != "/"
        || !host.contains('.')
        || host_denied(&host)
    {
        return None;
    }
    let origin = match uri.port() {
        Some(p) => format!("https://{}:{}/", uri.host_str()?, p),
        None => format!("https://{}/", uri.host_str()?),
    };
    Url::parse(&origin).ok()
}

pub fn parse_asset(raw: &str) -> Option<Url> {
    if raw == raw.to_lowercase() {
        parse_origin(raw)
    } else {
        None
    }
}

fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme() && port(a) == port(b) && idn_host(a).eq_ignore_ascii_case(&idn_host(b))
}

fn same_without_fragment(a: &Url, b: &Url) -> bool {
    let (mut x, mut y) = (a.clone(), b.clone());
    x.set_fragment(None);
    y.set_fragment(None);
    x == y
}

/// Loopback, link-local, private-range, unspecified and local-name hosts: a service on the student's own
/// machine or LAN.
pub fn is_private_or_local(host: &str) -> bool {
    let mut h = host.trim().to_lowercase();
    if h.starts_with('[') && h.ends_with(']') {
        h = h[1..h.len() - 1].to_owned();
    }
    if let Some(zone) = h.find('%') {
        h.truncate(zone);
    }
    if h.is_empty() {
        return true;
    }
    if let Ok(ip) = h.parse::<IpAddr>() {
        let ip = match ip {
            IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
                Some(v4) => IpAddr::V4(v4),
                None => IpAddr::V6(v6),
            },
            v4 => v4,
        };
        return match ip {
            IpAddr::V4(v4) => {
                let b = v4.octets();
                matches!(b[0], 0 | 10 | 127)
                    || (b[0] == 169 && b[1] == 254)
                    || (b[0] == 172 && (16..=31).contains(&b[1]))
                    || (b[0] == 192 && b[1] == 168)
            }
            IpAddr::V6(v6) => {
                let b = v6.octets();
                v6.is_loopback()
                    || v6 == Ipv6Addr::UNSPECIFIED
                    || (b[0] & 0xFE) == 0xFC
                    || (b[0] == 0xFE && matches!(b[1] & 0xC0, 0x80 | 0xC0))
            }
        };
    }
    let h = h.trim_end_matches('.');
    if !h.contains('.') {
        return true;
    }
    ["localhost", "local", "internal", "lan"]
        .iter()
        .any(|x| h == *x || h.ends_with(&format!(".{x}")))
}
