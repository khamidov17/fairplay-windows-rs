//! One allowed-site entry for website-mode exams: `[*.]host[/path-prefix]` (port of `SiteRule.cs`, itself a
//! port of the Mac's `ExternalExamController.SiteRule` and the server's `allowed_domains` grammar).
//!
//! * `canvas.dku.edu` exact host only (NOT `x.canvas.dku.edu`)
//! * `*.dku.edu` the host and all subdomains
//! * `docs.google.com/forms/d/e/1FAIpQL/` host + path prefix

use url::Url;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SiteRule {
    wildcard: bool,
    host: String,
    path_prefix: String,
}

impl SiteRule {
    pub fn wildcard(&self) -> bool {
        self.wildcard
    }
    pub fn host(&self) -> &str {
        &self.host
    }
    pub fn path_prefix(&self) -> &str {
        &self.path_prefix
    }

    /// Parse one raw entry. `None` for an unusable entry (empty host, leftover `*`).
    pub fn parse(raw: &str) -> Option<Self> {
        let mut s = raw.trim();
        if let Some(i) = s.find("://") {
            s = &s[i + 3..];
        }
        if let Some(i) = s.find(['?', '#']) {
            s = &s[..i];
        }
        let (mut host, path) = match s.find('/') {
            Some(i) => (&s[..i], &s[i..]),
            None => (s, ""),
        };
        let mut wildcard = false;
        if let Some(rest) = host.strip_prefix("*.") {
            wildcard = true;
            host = rest;
        }
        if let Some(i) = host.find(':') {
            host = &host[..i];
        }
        let host = host.to_lowercase();
        let host = host.trim_matches('.');
        if host.is_empty() || host.contains('*') {
            return None;
        }
        Some(Self {
            wildcard,
            host: host.to_owned(),
            path_prefix: if path == "/" {
                String::new()
            } else {
                path.to_owned()
            },
        })
    }

    pub fn matches(&self, host: &str, path: &str) -> bool {
        let h = host.to_lowercase();
        let host_ok = h == self.host || (self.wildcard && h.ends_with(&format!(".{}", self.host)));
        if !host_ok {
            return false;
        }
        if self.path_prefix.is_empty() {
            return true;
        }
        let p = if path.is_empty() { "/" } else { path };
        if !p.starts_with(&self.path_prefix) {
            return false;
        }
        // A rule "host/courses/12" must not match "host/courses/123".
        if self.path_prefix.ends_with('/') || p.len() == self.path_prefix.len() {
            return true;
        }
        p.as_bytes()[self.path_prefix.len()] == b'/'
    }

    /// Does any rule in the list allow this absolute URL? https always; http only in dev.
    pub fn allows(rules: &[SiteRule], url: &Url, allow_http: bool) -> bool {
        let scheme = url.scheme();
        if scheme != "https" && !(allow_http && scheme == "http") {
            return false;
        }
        let host = url.host_str().unwrap_or("");
        rules.iter().any(|r| r.matches(host, url.path()))
    }
}

impl std::fmt::Display for SiteRule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}{}{}",
            if self.wildcard { "*." } else { "" },
            self.host,
            self.path_prefix
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grammar() {
        let exact = SiteRule::parse("canvas.dku.edu").unwrap();
        assert!(exact.matches("canvas.dku.edu", "/x"));
        assert!(!exact.matches("x.canvas.dku.edu", "/"));
        let wild = SiteRule::parse("*.dku.edu").unwrap();
        assert!(wild.matches("dku.edu", "/") && wild.matches("a.b.dku.edu", "/"));
        assert!(!wild.matches("evildku.edu", "/"));
        let path = SiteRule::parse("docs.google.com/forms/d/e/1FAIpQL/").unwrap();
        assert!(path.matches("docs.google.com", "/forms/d/e/1FAIpQL/viewform"));
        assert!(!path.matches("docs.google.com", "/forms/d/e/other"));
        let seg = SiteRule::parse("host.edu/courses/12").unwrap();
        assert!(seg.matches("host.edu", "/courses/12") && seg.matches("host.edu", "/courses/12/x"));
        assert!(!seg.matches("host.edu", "/courses/123"));
        assert!(SiteRule::parse("").is_none() && SiteRule::parse("a*b.com").is_none());
        assert_eq!(
            SiteRule::parse("https://A.com:8080/p?q#f")
                .unwrap()
                .to_string(),
            "a.com/p"
        );
        assert_eq!(SiteRule::parse("a.com/").unwrap().path_prefix(), "");
    }
}
