use crate::{box_sign_in as bx, duke_netid as duke, open_book};
use fp_core::connect::{allowed, scope};
use url::Url;

pub const MAX_TABS: usize = open_book::MAX_TABS - 1;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spec {
    pub entry: String,
    pub start: Url,
}
impl Spec {
    pub fn is_box(&self) -> bool {
        bx::is_box_page(self.start.as_str())
    }
    pub fn sign_in_scope(&self) -> Option<scope::SignInScope> {
        let entries = if self.is_box() {
            bx::SIGN_IN_EXACT
                .iter()
                .chain(bx::ASSET_EXACT.iter())
                .map(|host| (*host).to_owned())
                .chain(
                    bx::SIGN_IN_SUBDOMAINS_OF
                        .iter()
                        .chain(bx::TAB_ASSET_SUBDOMAINS_OF.iter())
                        .map(|host| format!("*.{host}")),
                )
                .collect::<Vec<_>>()
        } else if self.entry == duke::AUTH_HOST {
            vec![duke::SSO_HOST.to_owned(), format!("*.{}", duke::DUO_SUFFIX)]
        } else {
            Vec::new()
        };
        let site_entries = if self.is_box() {
            bx::APP_HOSTS
                .iter()
                .map(|host| (*host).to_owned())
                .collect::<Vec<_>>()
        } else {
            vec![self.entry.clone()]
        };
        let mut site = scope::ExamSiteScope::new(self.start.clone(), &entries)?
            .with_site_entries(&site_entries);
        if self.is_box() {
            site = site.with_duo_jumps_from_chain();
        } else if self.entry == duke::AUTH_HOST {
            let auth =
                Url::parse(&format!("https://{}:{}/", duke::AUTH_HOST, duke::AUTH_PORT)).ok()?;
            site = site.with_extra_https_origins(&[auth]);
        }
        Some(scope::SignInScope::new(site))
    }
    pub fn scoped_rule_allows(
        &self,
        target: &Url,
        current: Option<&Url>,
        main_frame: bool,
    ) -> bool {
        if self.entry == duke::AUTH_HOST
            && target.host_str() == Some(duke::AUTH_HOST)
            && target.port_or_known_default() != Some(443)
        {
            return duke::allows_chain(target.as_str());
        }
        if !self.is_box() {
            return true;
        }
        bx::is_box_page(target.as_str())
            || if main_frame {
                bx::allows_top_level(target.as_str(), current.map(Url::as_str))
            } else {
                bx::allows_subresource(target.as_str())
            }
    }
    /// A page change of this tab that is a step of Box's own fixed sign-in chain (owner decision
    /// 2026-12-11; Mac `isOwnSignInStep`, C# `AllowsPage`): in a Box tab only, to one of
    /// `box_sign_in::SIGN_IN_EXACT` (account hosts on /login and /sso/ping_federate only, https 443),
    /// while the tab is still blank, on Box or on the chain. Duo is not part of it: the hand-over to
    /// Duo keeps its own stricter rule (only from a chain page such as Duke's, by the sign-in
    /// scope). The caller asks only after the sign-in scope refused the step, and lets the step join
    /// the chain (`SignInScope::admit_chain_step`). Never in another tab; leaving the chain ends it.
    pub fn is_own_sign_in_step(&self, target: &Url, current: Option<&Url>) -> bool {
        self.is_box()
            && target
                .host_str()
                .map(str::to_ascii_lowercase)
                .is_some_and(|host| bx::SIGN_IN_EXACT.contains(&host.as_str()))
            && bx::allows_top_level(target.as_str(), current.map(Url::as_str))
    }
    pub fn label(&self) -> String {
        if self.is_box() {
            "Box".into()
        } else {
            open_book::label(&self.start)
        }
    }
    pub fn owns(&self, target: &Url) -> bool {
        plain_https(target)
            && path_covers(self.start.path(), target.path())
            && target
                .host_str()
                .and_then(allowed::normalized_host)
                .is_some_and(|host| {
                    allowed::entry_matches(&host, &self.entry)
                        || self.is_box() && bx::APP_HOSTS.contains(&host.as_str())
                })
    }
    fn netid(&self, target: &Url) -> bool {
        !self.is_box()
            && allowed::entry_matches(duke::AUTH_HOST, &self.entry)
            && duke::allows_chain(target.as_str())
    }
    fn on_chain(&self, current: Option<&Url>) -> bool {
        current.is_none_or(|url| {
            url.as_str() == "about:blank"
                || self.owns(url)
                || if self.is_box() {
                    bx::on_chain(url.as_str())
                } else {
                    sign_in(url, true) || self.netid(url)
                }
        })
    }
    pub fn allows_page(&self, target: &Url, current: Option<&Url>, redirected: bool) -> bool {
        self.owns(target)
            || if self.is_box() {
                bx::allows_top_level(target.as_str(), current.map(Url::as_str))
            } else {
                (sign_in(target, redirected) || self.netid(target)) && self.on_chain(current)
            }
    }
    pub fn allows_frame(&self, target: &Url, current: Option<&Url>) -> bool {
        matches!(target.scheme(), "blob" | "data")
            || matches!(target.as_str(), "about:blank" | "about:srcdoc")
            || self.owns(target)
            || self.on_chain(current)
                && if self.is_box() {
                    bx::allows_subresource(target.as_str())
                } else {
                    sign_in(target, true)
                        || self.netid(target)
                        || plain_https(target)
                            && target.host_str().is_some_and(scope::is_duo_api_host)
                }
    }
}
fn path_covers(base: &str, path: &str) -> bool {
    let base = base.trim_end_matches('/');
    base.is_empty() || path == base || path.starts_with(&format!("{base}/"))
}
fn plain_https(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
}
fn sign_in(url: &Url, redirected: bool) -> bool {
    plain_https(url)
        && url
            .host_str()
            .and_then(allowed::normalized_host)
            .is_some_and(|host| {
                host == duke::SSO_HOST
                    || host.ends_with(&format!(".{}", duke::DUO_SUFFIX))
                    || scope::SIGN_IN_DEFAULTS.iter().any(|entry| {
                        (redirected || !scope::REDIRECT_ONLY.contains(entry))
                            && allowed::entry_matches(&host, entry)
                    })
            })
}
pub fn support_only(entry: &str) -> bool {
    let host = entry.strip_prefix("*.").unwrap_or(entry);
    scope::SIGN_IN_DEFAULTS.contains(&entry)
        || scope::is_duo_api_host(entry)
        || bx::SIGN_IN_EXACT.contains(&host)
        || bx::ASSET_EXACT.contains(&host)
        || host == duke::SSO_HOST
        || bx::SIGN_IN_SUBDOMAINS_OF
            .iter()
            .chain(bx::TAB_ASSET_SUBDOMAINS_OF)
            .any(|base| host == *base || host.ends_with(&format!(".{base}")))
}
pub fn specs(entries: &[String], exam: &Url) -> Vec<Spec> {
    let entries = allowed::parse(entries);
    let mut result: Vec<Spec> = Vec::new();
    let mut box_done = false;
    for entry in &entries {
        if result.len() == MAX_TABS {
            break;
        }
        if support_only(entry) {
            continue;
        }
        let entry = if bx::APP_HOSTS.contains(&entry.as_str()) {
            if box_done {
                continue;
            }
            box_done = true;
            "duke.app.box.com"
        } else {
            entry
        };
        let host = entry.strip_prefix("*.").unwrap_or(entry);
        let Ok(start) = Url::parse(&format!("https://{host}/")) else {
            continue;
        };
        if !bx::APP_HOSTS.contains(&entry)
            && !entry.starts_with("*.")
            && (exam
                .host_str()
                .is_some_and(|h| allowed::entry_matches(h, entry))
                || result
                    .iter()
                    .any(|s| !s.entry.starts_with("*.") && allowed::entry_matches(host, &s.entry)))
        {
            continue;
        }
        result.push(Spec {
            entry: entry.into(),
            start,
        });
    }
    result
}
