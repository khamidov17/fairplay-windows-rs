//! What the Duke Box overlay of an open exam may load (port of `BoxPolicy.cs`, with `BoxSpec`).
//!
//! The lists come from the server (data) but a built-in ceiling bounds them to an exact host list: app hosts
//! duke.box.com / duke.app.box.com, sign-in hosts duke.account.box.com and account.box.com (/login and
//! /sso/ping_federate paths only), sso.services.box.net, shib.oit.duke.edu and *.duosecurity.com, asset hosts
//! cdn01.boxcdn.net, e3.boxcdn.net, api.box.com and *.boxcloud.com (dev builds also fakebox-*.test / *.test).
//! A config outside the ceiling is refused whole. Asset hosts load in subframes and as subresources, never as
//! the main page. Same rules as the Mac app.

use crate::box_sign_in::ACCOUNT_PATH_PREFIXES;
use crate::util::{decoded_path, idn_host, is_plain_host, port, starts_with_ignore_case};
use serde_json::{Map, Value, json};
use url::Url;

pub const NOT_AVAILABLE: &str = "Not available";
pub const LOAD_FAILED: &str = "Box could not be loaded";
pub const ALREADY_OPEN: &str = "Already open";
/// Seconds: outside the share again within this window closes the view.
pub const BOUNCE_WINDOW_SECS: f64 = 5.0;
/// Bridge message type of the answer to open_box.
pub const RESULT_TYPE: &str = "boxResult";
pub const MAX_BLOCKED_RULES: usize = 128;
const MAX_ITEMS: usize = 64;

const VERBS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];
const APP_HOST_CEILING: &[&str] = &["duke.box.com", "duke.app.box.com"];
const SIGN_IN_CEILING: &[&str] = &["sso.services.box.net", "shib.oit.duke.edu"];
const ACCOUNT_HOSTS: &[&str] = &["duke.account.box.com", "account.box.com"];
const ASSET_CEILING: &[&str] = &["cdn01.boxcdn.net", "e3.boxcdn.net", "api.box.com"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoxSignInSpec {
    pub host: String,
    pub paths: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoxBlockSpec {
    pub host: String,
    pub path: String,
    pub methods: Option<Vec<String>>,
}

/// The "box" object of an open_box message as the page sent it, before `BoxPolicy::try_create`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoxSpec {
    pub start_url: String,
    pub app_hosts: Vec<String>,
    pub path_prefix: String,
    pub sign_in_hosts: Vec<BoxSignInSpec>,
    pub asset_hosts: Vec<String>,
    pub blocked: Vec<BoxBlockSpec>,
}

fn string_field(e: &Map<String, Value>, name: &str) -> Option<String> {
    e.get(name)?.as_str().map(str::to_owned)
}

fn strings(e: &Map<String, Value>, name: &str) -> Option<Vec<String>> {
    let arr = e.get(name)?.as_array()?;
    let mut list = Vec::new();
    for item in arr {
        let s = item.as_str()?;
        if list.len() >= MAX_ITEMS {
            return None;
        }
        list.push(s.to_owned());
    }
    Some(list)
}

impl BoxSpec {
    /// `None` when the object is missing a field or any field has the wrong shape.
    pub fn from_json(value: &Value) -> Option<Self> {
        let e = value.as_object()?;
        let start = string_field(e, "start_url")?;
        let prefix = string_field(e, "path_prefix")?;
        let app = strings(e, "app_hosts")?;
        let assets = strings(e, "asset_hosts")?;
        let mut sign_in = Vec::new();
        for item in e.get("sign_in_hosts")?.as_array()? {
            let item = item.as_object()?;
            if sign_in.len() >= MAX_ITEMS {
                return None;
            }
            let host = string_field(item, "host")?;
            let paths = match item.get("paths") {
                None | Some(Value::Null) => None,
                Some(_) => Some(strings(item, "paths")?),
            };
            sign_in.push(BoxSignInSpec { host, paths });
        }
        let mut blocked = Vec::new();
        for item in e.get("blocked_requests")?.as_array()? {
            let item = item.as_object()?;
            if blocked.len() >= MAX_BLOCKED_RULES {
                return None;
            }
            let host = string_field(item, "host")?;
            let path = string_field(item, "path")?;
            let methods = match item.get("methods") {
                None | Some(Value::Null) => None,
                Some(_) => Some(strings(item, "methods")?),
            };
            blocked.push(BoxBlockSpec {
                host,
                path,
                methods,
            });
        }
        Some(Self {
            start_url: start,
            app_hosts: app,
            path_prefix: prefix,
            sign_in_hosts: sign_in,
            asset_hosts: assets,
            blocked,
        })
    }
}

/// What to do when the view's address changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UrlDecision {
    Stay,
    NavigateToStart,
    Close,
}

#[derive(Debug, Clone)]
struct BlockRule {
    host: String,
    path: String,
    methods: Option<Vec<String>>,
}

#[derive(Debug, Clone)]
pub struct BoxPolicy {
    start: Url,
    app_hosts: Vec<String>,
    prefix: String,
    sign_in: Vec<(String, Option<Vec<String>>)>,
    assets: Vec<String>,
    blocked: Vec<BlockRule>,
}

impl BoxPolicy {
    /// Box opens only inside a running exam lock that is bound to an attempt.
    pub fn may_be_open(locked: bool, pre_lock: bool, has_attempt: bool) -> bool {
        locked && !pre_lock && has_attempt
    }

    /// The `boxResult` bridge message.
    pub fn result(state: &str, error: Option<&str>) -> Value {
        let mut m = json!({ "type": RESULT_TYPE, "state": state });
        if let Some(e) = error {
            m["error"] = json!(e);
        }
        m
    }

    pub fn start_url(&self) -> &Url {
        &self.start
    }

    pub fn start_host(&self) -> String {
        idn_host(&self.start)
    }

    pub fn try_create(spec: Option<&BoxSpec>, dev: bool) -> Option<Self> {
        let spec = spec?;
        if spec.app_hosts.is_empty()
            || spec.sign_in_hosts.len() > 64
            || spec.asset_hosts.len() > 64
            || spec.blocked.len() > MAX_BLOCKED_RULES
        {
            return None;
        }
        let mut app: Vec<String> = Vec::new();
        for raw in &spec.app_hosts {
            let h = raw.trim().to_lowercase();
            if !(APP_HOST_CEILING.contains(&h.as_str()) || (dev && is_dev_app_host(&h))) {
                return None;
            }
            if !app.contains(&h) {
                app.push(h);
            }
        }
        let prefix = spec.path_prefix.clone();
        if !is_share_prefix(&prefix) {
            return None;
        }
        let start = try_parse(&spec.start_url)?;
        let start_host = idn_host(&start).to_lowercase();
        if !app.contains(&start_host) || !under_prefix(&decoded_path(&start), &prefix) {
            return None;
        }

        let mut sign_in = Vec::new();
        for s in &spec.sign_in_hosts {
            let host = s.host.trim().to_lowercase();
            if !valid_host_pattern(&host) {
                return None;
            }
            let mut paths = None;
            if let Some(p) = &s.paths {
                if p.is_empty() || p.len() > 32 || !p.iter().all(|g| valid_glob(g)) {
                    return None;
                }
                paths = Some(p.clone());
            }
            if !sign_in_allowed(&host, paths.as_deref(), dev) {
                return None;
            }
            sign_in.push((host, paths));
        }

        let mut assets = Vec::new();
        for a in &spec.asset_hosts {
            let host = a.trim().to_lowercase();
            if !valid_host_pattern(&host) || !asset_allowed(&host, dev) {
                return None;
            }
            assets.push(host);
        }

        let mut blocked = Vec::new();
        for b in &spec.blocked {
            let host = b.host.trim().to_lowercase();
            if host != "*" && !valid_host_pattern(&host) {
                return None;
            }
            if !valid_glob(&b.path) {
                return None;
            }
            let mut methods = None;
            if let Some(list) = &b.methods {
                if list.is_empty() || list.len() > 8 {
                    return None;
                }
                let mut v = Vec::new();
                for m in list {
                    let m = m.trim().to_uppercase();
                    if !VERBS.contains(&m.as_str()) {
                        return None;
                    }
                    v.push(m);
                }
                methods = Some(v);
            }
            blocked.push(BlockRule {
                host,
                path: b.path.clone(),
                methods,
            });
        }

        Some(Self {
            start,
            app_hosts: app,
            prefix,
            sign_in,
            assets,
            blocked,
        })
    }

    // ---- decisions ----

    /// A top-level page or a subframe may load this URL. Empty frames (about:blank) are fine in frames.
    pub fn allows_page(&self, url: &str, top_level: bool) -> bool {
        if !top_level
            && (url.eq_ignore_ascii_case("about:blank") || url.eq_ignore_ascii_case("about:srcdoc"))
        {
            return true;
        }
        let Some(u) = try_parse(url) else {
            return false;
        };
        let host = idn_host(&u).to_lowercase();
        let path = decoded_path(&u);
        if self.app_hosts.contains(&host) {
            return under_prefix(&path, &self.prefix);
        }
        for (h, paths) in &self.sign_in {
            if !host_matches(h, &host) {
                continue;
            }
            match paths {
                None => return true,
                Some(globs) => {
                    if globs.iter().any(|g| glob_match(g, &path, false)) {
                        return true;
                    }
                }
            }
        }
        !top_level && self.assets.iter().any(|a| host_matches(a, &host))
    }

    /// The page is on an app host but outside the share (a single-page app changed its own address).
    pub fn is_outside_prefix(&self, url: &str) -> bool {
        if url.is_empty() || url.len() > 4096 {
            return false;
        }
        let Some(u) = crate::util::parse_url(url) else {
            return false;
        };
        if u.scheme() != "https" || !self.app_hosts.contains(&idn_host(&u).to_lowercase()) {
            return false;
        }
        match try_parse(url) {
            Some(ok) => !under_prefix(&decoded_path(&ok), &self.prefix),
            None => true,
        }
    }

    /// Stay, load the start page again, or close the view when that happened a moment ago too.
    /// Times are seconds on any monotonic or wall scale, only the difference counts.
    pub fn decide_url_change(
        outside_prefix: bool,
        last_bounce: Option<f64>,
        now: f64,
    ) -> UrlDecision {
        if !outside_prefix {
            return UrlDecision::Stay;
        }
        match last_bounce {
            Some(t) if now - t < BOUNCE_WINDOW_SECS => UrlDecision::Close,
            _ => UrlDecision::NavigateToStart,
        }
    }

    /// A WebView2 resource request of the view must be answered 403. Only https (and wss for sockets) is
    /// judged at all; a document request is a subframe here (a top-level navigation is judged by
    /// `allows_page` before it starts).
    pub fn refuses_request(&self, url: &str, method: Option<&str>, document: bool) -> bool {
        if url.is_empty() {
            return true;
        }
        let judged = if starts_with_ignore_case(url, "wss://") {
            if document {
                return true;
            }
            format!("https://{}", &url[6..])
        } else if starts_with_ignore_case(url, "https://") {
            url.to_owned()
        } else {
            return true;
        };
        self.is_blocked_request(&judged, method)
            || if document {
                !self.allows_page(&judged, false)
            } else {
                !self.allows_subresource(&judged)
            }
    }

    /// A popup: only a sign-in page, and it loads in the same view.
    pub fn allows_popup(&self, url: &str) -> bool {
        let Some(u) = try_parse(url) else {
            return false;
        };
        if self.app_hosts.contains(&idn_host(&u).to_lowercase()) {
            return false;
        }
        self.allows_page(url, true)
    }

    /// A script, image, XHR ... request: any listed host, any path (blocked_requests still apply).
    pub fn allows_subresource(&self, url: &str) -> bool {
        let Some(u) = try_parse(url) else {
            return false;
        };
        let host = idn_host(&u).to_lowercase();
        self.app_hosts.contains(&host)
            || self.sign_in.iter().any(|(h, _)| host_matches(h, &host))
            || self.assets.iter().any(|a| host_matches(a, &host))
    }

    pub fn is_blocked_request(&self, url: &str, method: Option<&str>) -> bool {
        let Some(u) = try_parse(url) else {
            return false;
        };
        let host = idn_host(&u).to_lowercase();
        let path = decoded_path(&u);
        let mut alt = if path.len() > 1 && path.ends_with('/') {
            path.trim_end_matches('/').to_owned()
        } else {
            format!("{path}/")
        };
        if alt.is_empty() {
            alt = "/".to_owned();
        }
        let verb = method.unwrap_or("GET").to_uppercase();
        self.blocked.iter().any(|b| {
            (b.host == "*" || host_matches(&b.host, &host))
                && b.methods.as_ref().is_none_or(|m| m.contains(&verb))
                && (glob_match(&b.path, &path, true) || glob_match(&b.path, &alt, true))
        })
    }

    /// "box <host> <first path segment>" for a refusal: never the full URL, query or token.
    pub fn detail(url: &str) -> String {
        match Url::parse(url) {
            Ok(u) if u.scheme() == "https" => {
                format!("box {} {}", idn_host(&u).to_lowercase(), path_class(&u))
            }
            _ => "box (other) -".to_owned(),
        }
    }

    pub fn host_of(url: &str) -> String {
        match Url::parse(url) {
            Ok(u) if u.scheme() == "https" => idn_host(&u).to_lowercase(),
            _ => String::new(),
        }
    }
}

fn path_class(u: &Url) -> String {
    let p = u.path();
    if p.len() <= 1 {
        return "/".to_owned();
    }
    let rest = &p[1..];
    let seg = rest.split('/').next().unwrap_or("").to_lowercase();
    if seg.is_empty() || seg.len() > 16 {
        return "?".to_owned();
    }
    if seg
        .bytes()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-' || c == b'_')
    {
        seg
    } else {
        "?".to_owned()
    }
}

// ---- helpers ----

fn try_parse(url: &str) -> Option<Url> {
    if url.is_empty() || url.len() > 4096 {
        return None;
    }
    let u = crate::util::parse_url(url)?;
    if u.scheme() != "https" || port(&u) != Some(443) {
        return None;
    }
    if !is_plain_host(&idn_host(&u).to_lowercase()) {
        return None;
    }
    let path = decoded_path(&u);
    if path.contains('\\') || path.chars().any(char::is_control) {
        return None;
    }
    if path.split('/').any(|s| s == ".." || s == ".") {
        return None;
    }
    Some(u)
}

fn under_prefix(path: &str, prefix: &str) -> bool {
    path == prefix || path.starts_with(&format!("{prefix}/"))
}

fn is_share_prefix(p: &str) -> bool {
    let Some(token) = p.strip_prefix("/s/") else {
        return false;
    };
    (10..=64).contains(&token.len()) && token.bytes().all(|c| c.is_ascii_alphanumeric())
}

fn is_dev_app_host(h: &str) -> bool {
    h.starts_with("fakebox-")
        && h.ends_with(".test")
        && h.matches('.').count() == 1
        && is_plain_host(h)
}

fn valid_host_pattern(h: &str) -> bool {
    match h.strip_prefix("*.") {
        Some(rest) => is_plain_host(rest),
        None => is_plain_host(h),
    }
}

fn pattern_name(host: &str) -> &str {
    host.strip_prefix("*.").unwrap_or(host)
}

fn under_base(host: &str, b: &str) -> bool {
    pattern_name(host).ends_with(&format!(".{b}"))
        || (host.starts_with("*.") && pattern_name(host) == b)
}

/// Sign-in hosts are an exact list; the Box account hosts only for /login and /sso/ping_federate paths.
fn sign_in_allowed(host: &str, paths: Option<&[String]>, dev: bool) -> bool {
    if dev && pattern_name(host).ends_with(".test") {
        return true;
    }
    if ACCOUNT_HOSTS.contains(&host) {
        return paths.is_some_and(|ps| {
            ps.iter()
                .all(|g| ACCOUNT_PATH_PREFIXES.iter().any(|p| g.starts_with(p)))
        });
    }
    SIGN_IN_CEILING.contains(&host) || under_base(host, "duosecurity.com")
}

fn asset_allowed(host: &str, dev: bool) -> bool {
    ASSET_CEILING.contains(&host)
        || under_base(host, "boxcloud.com")
        || (dev && pattern_name(host).ends_with(".test"))
}

fn host_matches(pattern: &str, host: &str) -> bool {
    match pattern.strip_prefix('*') {
        Some(suffix) if pattern.starts_with("*.") => host.ends_with(suffix),
        _ => pattern == host,
    }
}

fn valid_glob(g: &str) -> bool {
    !g.is_empty()
        && crate::util::utf16_len(g) <= 200
        && g.starts_with('/')
        && !g.chars().any(char::is_control)
}

/// Path glob: "*" matches any run of characters; the rest is literal. Blocked rules ignore case, sign-in
/// constraints do not.
pub(crate) fn glob_match(glob: &str, text: &str, ignore_case: bool) -> bool {
    let g: Vec<char> = glob.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let eq = |a: char, b: char| {
        if ignore_case {
            a.to_lowercase().eq(b.to_lowercase())
        } else {
            a == b
        }
    };
    let (mut gi, mut ti) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut mark = 0usize;
    while ti < t.len() {
        if gi < g.len() && g[gi] == '*' {
            star = Some(gi);
            gi += 1;
            mark = ti;
        } else if gi < g.len() && eq(g[gi], t[ti]) {
            gi += 1;
            ti += 1;
        } else if let Some(s) = star {
            gi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while gi < g.len() && g[gi] == '*' {
        gi += 1;
    }
    gi == g.len()
}
