use std::collections::{BTreeSet, HashMap, HashSet};

use url::Url;

use super::{allowed, urls};

pub const SIGN_IN_DEFAULTS: &[&str] = &[
    "login.microsoftonline.com",
    "login.live.com",
    "aadcdn.msauth.net",
    "aadcdn.msftauth.net",
    "accounts.google.com",
    "ssl.gstatic.com",
    "www.gstatic.com",
    "*.okta.com",
    "*.instructure.com",
];
pub const REDIRECT_ONLY: &[&str] = &["*.okta.com", "*.instructure.com"];
pub const MAX_FORM_HOSTS: usize = 3;
pub const MAX_SCOPE_HOSTS: usize = 16;
/// Longest server-redirect chain of one navigation that may leave the exam site. The real chains
/// (Duke NetID + Duo, Box + Duke SSO + Duo) take 3 to 8 hops; the margin is deliberate.
pub const MAX_REDIRECT_HOPS: usize = 12;
/// Most distinct hosts one redirect chain may visit (the longest real chain visits 5).
pub const MAX_REDIRECT_HOSTS: usize = 8;

pub fn is_duo_api_host(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    h.strip_suffix(".duosecurity.com")
        .and_then(|s| s.strip_prefix("api-"))
        .is_some_and(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
}

pub struct ExamSiteScope {
    exam_url: Url,
    allowed: Vec<String>,
    site_entries: Vec<String>,
    duo_jumps_from_chain: bool,
    extra_https_origins: Vec<url::Origin>,
}

impl ExamSiteScope {
    pub fn new(exam_url: Url, allowed: &[String]) -> Option<Self> {
        urls::web_url(exam_url.as_str())?;
        Some(Self {
            exam_url,
            allowed: allowed::parse(allowed),
            site_entries: Vec::new(),
            duo_jumps_from_chain: false,
            extra_https_origins: Vec::new(),
        })
    }
    pub fn with_site_entries(mut self, entries: &[String]) -> Self {
        self.site_entries = allowed::parse(entries);
        self
    }
    pub fn with_extra_https_origins(mut self, urls: &[Url]) -> Self {
        self.extra_https_origins = urls
            .iter()
            .filter(|url| {
                url.scheme() == "https" && url.username().is_empty() && url.password().is_none()
            })
            .map(Url::origin)
            .collect();
        self
    }
    pub fn with_duo_jumps_from_chain(mut self) -> Self {
        self.duo_jumps_from_chain = true;
        self
    }
    pub fn update(&mut self, allowed: &[String]) {
        self.allowed = allowed::parse(allowed);
    }
    pub fn allowed(&self) -> &[String] {
        &self.allowed
    }
    pub fn exam_url(&self) -> &Url {
        &self.exam_url
    }
    pub fn scheme_ok(&self, url: &Url) -> bool {
        if !url.username().is_empty() || url.password().is_some() {
            return false;
        }
        match url.scheme() {
            "https" => true,
            "http" => {
                self.exam_url.scheme() == "http"
                    && urls::origin(url) == urls::origin(&self.exam_url)
            }
            _ => false,
        }
    }
    pub fn is_exam(&self, url: &Url) -> bool {
        if url.scheme() == "https" && allowed::frame_allowed(url, &self.site_entries) {
            return true;
        }
        if !self.scheme_ok(url)
            || url.scheme() != self.exam_url.scheme()
            || url.port_or_known_default() != self.exam_url.port_or_known_default()
        {
            return false;
        }
        let (Some(host), Some(exam)) = (url.host_str(), self.exam_url.host_str()) else {
            return false;
        };
        if host == exam {
            return true;
        }
        !allowed::is_ip_literal(host)
            && !allowed::is_ip_literal(exam)
            && (host == format!("www.{exam}") || exam == format!("www.{host}"))
    }
    pub fn entries(&self) -> Vec<String> {
        let raw: Vec<_> = SIGN_IN_DEFAULTS
            .iter()
            .map(|s| (*s).to_owned())
            .chain(self.allowed.iter().cloned())
            .collect();
        allowed::parse(&raw)
    }
    fn is_duo_frame(&self, url: &Url) -> bool {
        self.scheme_ok(url)
            && url.scheme() == "https"
            && url.port_or_known_default() == Some(443)
            && url.host_str().is_some_and(is_duo_api_host)
    }
    pub fn is_declared(&self, url: &Url) -> bool {
        self.scheme_ok(url)
            && (self.is_duo_frame(url)
                || self.extra_https_origins.contains(&url.origin())
                || allowed::frame_allowed(url, &self.entries()))
    }
    pub fn is_redirect_only(&self, url: &Url) -> bool {
        if self.is_duo_frame(url) {
            return true;
        }
        let redirect: Vec<_> = REDIRECT_ONLY.iter().map(|s| (*s).to_owned()).collect();
        allowed::frame_allowed(url, &redirect) && !allowed::frame_allowed(url, &self.allowed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavigationKind {
    Link,
    Form,
    Reload,
    BackForward,
    Other,
    WindowOpen,
}

pub struct NavigationAction<'a> {
    pub url: &'a Url,
    pub main_frame: bool,
    pub kind: NavigationKind,
    pub navigation_id: Option<u64>,
    pub source: Option<&'a Url>,
    pub source_origin: Option<url::Origin>,
    pub method: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockReason {
    ThirdSiteLink,
    ThirdSiteScript,
    ThirdSiteForm,
    ThirdSiteFrame,
    ThirdSitePopup,
    BadScheme,
    /// A redirect hop to a host that is neither declared nor a sign-in host.
    RedirectNotAllowed,
    /// A redirect chain longer than `MAX_REDIRECT_HOPS` or wider than `MAX_REDIRECT_HOSTS`.
    RedirectLimit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    AllowPending,
    Block(BlockReason),
}

pub struct SignInScope {
    site: ExamSiteScope,
    started_allowed: HashSet<u64>,
    started: HashSet<u64>,
    pending: HashMap<u64, HashSet<Url>>,
    confirmed: HashMap<u64, HashSet<Url>>,
    scope: HashSet<String>,
    redirect_hosts: HashSet<String>,
    form_hosts: HashSet<String>,
    first_origin: HashMap<u64, String>,
    chains: HashMap<u64, (usize, HashSet<String>)>,
    visited_hosts: BTreeSet<String>,
    wipe_base: BTreeSet<String>,
}

impl SignInScope {
    pub fn new(site: ExamSiteScope) -> Self {
        let mut wipe_base: BTreeSet<_> = site
            .entries()
            .iter()
            .map(|s| s.strip_prefix("*.").unwrap_or(s).to_owned())
            .collect();
        wipe_base.insert(site.exam_url.host_str().unwrap_or_default().to_owned());
        wipe_base.insert("duosecurity.com".to_owned());
        Self {
            site,
            started_allowed: HashSet::new(),
            started: HashSet::new(),
            pending: HashMap::new(),
            confirmed: HashMap::new(),
            scope: HashSet::new(),
            redirect_hosts: HashSet::new(),
            form_hosts: HashSet::new(),
            first_origin: HashMap::new(),
            chains: HashMap::new(),
            visited_hosts: BTreeSet::new(),
            wipe_base,
        }
    }
    pub fn site(&self) -> &ExamSiteScope {
        &self.site
    }
    pub fn update_allowed(&mut self, entries: &[String]) {
        self.site.update(entries);
        self.wipe_base.extend(
            self.site
                .entries()
                .iter()
                .map(|s| s.strip_prefix("*.").unwrap_or(s).to_owned()),
        );
    }
    pub fn form_host_count(&self) -> usize {
        self.form_hosts.len()
    }
    pub fn in_scope(&self, url: &Url) -> bool {
        self.site.scheme_ok(url) && urls::origin(url).is_some_and(|o| self.scope.contains(&o))
    }
    fn is_allowed_page(&self, url: &Url) -> bool {
        self.site.is_exam(url) || self.site.is_declared(url) || self.in_scope(url)
    }
    pub fn decide(&mut self, action: &NavigationAction<'_>) -> Verdict {
        let url = action.url;
        if !self.site.scheme_ok(url) {
            return Verdict::Block(BlockReason::BadScheme);
        }
        if !action.main_frame {
            return if self.is_allowed_page(url) {
                Verdict::Allow
            } else {
                Verdict::Block(BlockReason::ThirdSiteFrame)
            };
        }
        if action.kind == NavigationKind::WindowOpen {
            return if self.site.is_exam(url) {
                Verdict::Allow
            } else {
                Verdict::Block(BlockReason::ThirdSitePopup)
            };
        }
        if self.site.is_exam(url) {
            return Verdict::Allow;
        }
        if let Some(nav) = action.navigation_id
            && self.started.contains(&nav)
            && self.started_allowed.contains(&nav)
        {
            return self.decide_redirect_hop(nav, url);
        }
        self.decide_strict(action)
    }
    /// A server-redirect hop of a navigation that began on an allowed page. It never widens the
    /// browsing area: only a declared host (signed list, default sign-in host, Duo, a redirect-only
    /// tenant) or a host already in this chain's scope is admitted, within the hop and host bounds.
    /// An undeclared target is refused and never reaches `scope`.
    fn decide_redirect_hop(&mut self, nav: u64, url: &Url) -> Verdict {
        if !(self.site.is_declared(url) || self.in_scope(url)) {
            return Verdict::Block(BlockReason::RedirectNotAllowed);
        }
        let Some(host) = url.host_str() else {
            return Verdict::Block(BlockReason::RedirectNotAllowed);
        };
        let chain = self.chains.entry(nav).or_default();
        chain.0 += 1;
        chain.1.insert(host.to_ascii_lowercase());
        if chain.0 > MAX_REDIRECT_HOPS || chain.1.len() > MAX_REDIRECT_HOSTS {
            return Verdict::Block(BlockReason::RedirectLimit);
        }
        self.pending.entry(nav).or_default().insert(url.clone());
        Verdict::AllowPending
    }
    fn decide_strict(&mut self, action: &NavigationAction<'_>) -> Verdict {
        let target = urls::origin(action.url);
        let source = match &action.source_origin {
            Some(origin @ url::Origin::Tuple(_, _, _)) => Some(origin.ascii_serialization()),
            Some(url::Origin::Opaque(_)) => None,
            None => action.source.and_then(urls::origin),
        };
        let from_exam = source
            .as_ref()
            .and_then(|s| Url::parse(s).ok())
            .is_some_and(|u| self.site.is_exam(&u));
        let from_chain = source
            .as_ref()
            .is_some_and(|s| self.redirect_hosts.contains(s));
        let from_form = source.as_ref().is_some_and(|s| self.form_hosts.contains(s));
        let side_ok = self.in_scope(action.url)
            || (self.site.is_declared(action.url) && !self.site.is_redirect_only(action.url));
        let jump_kind = matches!(action.kind, NavigationKind::Other | NavigationKind::Link)
            || action.kind == NavigationKind::Form && action.method.eq_ignore_ascii_case("POST");
        if jump_kind
            && self.site.duo_jumps_from_chain
            && self.site.is_duo_frame(action.url)
            && (from_chain || from_form)
            && self.scope.len() < MAX_SCOPE_HOSTS
            && let Some(target) = target.as_ref()
            && source.as_ref() != Some(target)
        {
            self.scope.insert(target.clone());
            if !from_form {
                self.redirect_hosts.insert(target.clone());
            }
            if let Some(host) = action.url.host_str() {
                self.visited_hosts.insert(host.to_owned());
            }
            return Verdict::Allow;
        }
        match action.kind {
            NavigationKind::Link => {
                let allowed = if target.is_some() && target == source {
                    self.is_allowed_page(action.url)
                } else {
                    side_ok && (from_exam || from_chain)
                };
                if allowed {
                    Verdict::Allow
                } else {
                    Verdict::Block(BlockReason::ThirdSiteLink)
                }
            }
            NavigationKind::Form => {
                let blocked = Verdict::Block(BlockReason::ThirdSiteForm);
                let Some(target) = target else {
                    return blocked;
                };
                if source.as_ref() == Some(&target) {
                    return if self.is_allowed_page(action.url) {
                        Verdict::Allow
                    } else {
                        blocked
                    };
                }
                if !action.method.eq_ignore_ascii_case("POST") {
                    return blocked;
                }
                let Some(source) = source else {
                    return blocked;
                };
                if self.redirect_hosts.contains(&target) {
                    return if self.scope.contains(&source) || from_exam {
                        Verdict::Allow
                    } else {
                        blocked
                    };
                }
                let hop = from_form
                    && (self.site.is_declared(action.url)
                        || self.site.is_redirect_only(action.url));
                if !(from_exam || from_chain || hop)
                    || (!hop && self.site.is_redirect_only(action.url))
                {
                    return blocked;
                }
                if !self.form_hosts.contains(&target) {
                    if self.form_hosts.len() >= MAX_FORM_HOSTS {
                        return blocked;
                    }
                    self.form_hosts.insert(target.clone());
                }
                self.scope.insert(target);
                if let Some(host) = action.url.host_str() {
                    self.visited_hosts.insert(host.to_owned());
                }
                Verdict::Allow
            }
            NavigationKind::Reload | NavigationKind::BackForward | NavigationKind::Other => {
                if side_ok {
                    Verdict::Allow
                } else {
                    Verdict::Block(BlockReason::ThirdSiteScript)
                }
            }
            NavigationKind::WindowOpen => Verdict::Block(BlockReason::ThirdSitePopup),
        }
    }
    /// A hop the site's own rules allow as a step of its fixed sign-in chain (a Box tab moving
    /// between Box's and Duke's sign-in hosts by link, script or form): it joins the chain exactly
    /// as a confirmed redirect would, so the chain's later rules (Duo's hand-over from Duke's page)
    /// see it. Never the exam site itself.
    pub fn admit_chain_step(&mut self, url: &Url) {
        if self.site.is_exam(url) {
            return;
        }
        let Some(origin) = urls::origin(url) else {
            return;
        };
        if self.scope.len() >= MAX_SCOPE_HOSTS && !self.scope.contains(&origin) {
            return;
        }
        self.scope.insert(origin.clone());
        if let Some(host) = url.host_str() {
            self.visited_hosts.insert(host.to_owned());
        }
        self.redirect_hosts.insert(origin);
    }
    pub fn note_first_request(&mut self, nav: u64, url: &Url) {
        if !self.started.contains(&nav) && self.is_allowed_page(url) {
            self.started_allowed.insert(nav);
            if let Some(origin) = urls::origin(url) {
                self.first_origin.insert(nav, origin);
            }
        }
    }
    pub fn did_start(&mut self, nav: u64) {
        self.started.insert(nav);
    }
    pub fn did_redirect(&mut self, nav: u64) {
        let Some(pending) = self.pending.remove(&nav) else {
            return;
        };
        self.confirmed
            .entry(nav)
            .or_default()
            .extend(pending.iter().cloned());
        let from_form = self
            .first_origin
            .get(&nav)
            .is_some_and(|o| self.form_hosts.contains(o));
        for url in pending {
            if self.site.is_exam(&url) {
                continue;
            }
            if !self.site.is_declared(&url) && !self.in_scope(&url) {
                continue;
            }
            if let Some(origin) = urls::origin(&url) {
                if self.scope.len() >= MAX_SCOPE_HOSTS && !self.scope.contains(&origin) {
                    continue;
                }
                self.scope.insert(origin.clone());
                if !from_form {
                    self.redirect_hosts.insert(origin);
                }
            }
            if let Some(host) = url.host_str() {
                self.visited_hosts.insert(host.to_owned());
            }
        }
    }
    pub fn response_allowed(&self, url: &Url, nav: Option<u64>) -> bool {
        self.site.scheme_ok(url)
            && (self.site.is_exam(url)
                || self.site.is_declared(url)
                || nav
                    .and_then(|n| self.confirmed.get(&n))
                    .is_some_and(|set| set.contains(url))
                || self.in_scope(url))
    }
    pub fn did_commit(&mut self, url: &Url, nav: Option<u64>) {
        if self.site.is_exam(url) {
            self.scope.clear();
            self.redirect_hosts.clear();
            self.form_hosts.clear();
        }
        if let Some(nav) = nav {
            self.pending.remove(&nav);
        }
    }
    pub fn did_end(&mut self, nav: u64) {
        self.started.remove(&nav);
        self.started_allowed.remove(&nav);
        self.pending.remove(&nav);
        self.confirmed.remove(&nav);
        self.first_origin.remove(&nav);
        self.chains.remove(&nav);
    }
    pub fn hosts_for_wipe(&self) -> Vec<String> {
        self.wipe_base.union(&self.visited_hosts).cloned().collect()
    }
}
