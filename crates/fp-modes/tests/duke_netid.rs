//! Port of DukeNetIDSignInTests.cs: every Duke NetID sign-in chain of the main DKU OJ tab.

mod common;
use common::{check, policy};
use fp_modes::box_sign_in;
use fp_modes::duke_netid;
use fp_modes::native_request::{BrowserNavigation, ReloadAction};

const CHAIN: [&str; 5] = [
    "https://oj.dukekunshan.edu.cn:4431/auth/redirect",
    "https://oj.dukekunshan.edu.cn:4431/Shibboleth.sso/SAML2/POST",
    "https://shib.oit.duke.edu/idp/profile/SAML2/Redirect/SSO?SAMLRequest=x",
    "https://shib.oit.duke.edu/idp/authn/external?conversation=e1s1",
    "https://api-1a2b3c.duosecurity.com/frame/web/v1/auth?tx=1",
];

#[test]
fn chain_for_both_transports() {
    for secure in [false, true] {
        let p = policy(secure);
        let oj = if secure {
            "https://10.200.31.64:8443/accounts/login/"
        } else {
            "http://10.200.31.64/accounts/login/"
        };
        let tag = if secure { "gateway" } else { "http" };
        let nav = |u: &str, cur: Option<&str>| p.allows_main_navigation_from(u, cur);

        check(
            &format!("netid {tag}: every chain page is allowed from the OJ tab"),
            CHAIN.iter().all(|u| nav(u, Some(oj))),
        );
        let mut hops = true;
        for i in 1..CHAIN.len() {
            hops &= nav(CHAIN[i], Some(CHAIN[i - 1]));
        }
        check(
            &format!("netid {tag}: each hop follows from the previous chain page"),
            hops,
        );
        check(
            &format!(
                "netid {tag}: the chain loads its own documents, frames and subresources in the main tab"
            ),
            p.allows_main_document(CHAIN[2], Some(oj))
                && p.allows_main_frame("https://api-1.duosecurity.com/frame", Some(CHAIN[3]))
                && p.allows_main_subresource("https://shib.oit.duke.edu/idp/x.js", Some(CHAIN[3]))
                && p.allows_main_subresource("https://api-1.duosecurity.com/a.css", Some(CHAIN[4])),
        );
        let refused = [
            "https://oj.dukekunshan.edu.cn:4432/auth/redirect",
            "https://oj.dukekunshan.edu.cn/",
            "https://oj.dukekunshan.edu.cn/problem/1",
            "http://shib.oit.duke.edu/idp",
            "http://oj.dukekunshan.edu.cn:4431/auth/redirect",
            "https://shib.oit.duke.edu:8443/idp",
            "https://evil-duosecurity.com/",
            "https://duosecurity.com.evil.com/",
            "https://duosecurity.com/",
            "https://user@shib.oit.duke.edu/idp",
            "https://shib.oit.duke.edu.evil.com/",
            "https://xn--shib.oit.duke.edu/",
            "https://shib.oit.duke.edu/a%2fb",
            "https://canvas.duke.edu/",
            "https://duke.box.com/s/abc",
            "https://shib.oit.duke.edu./idp",
        ];
        check(
            &format!("netid {tag}: other ports, hosts, schemes and sneaky paths are refused"),
            refused.iter().all(|u| {
                !nav(u, Some(oj))
                    && !p.allows_main_document(u, Some(oj))
                    && !duke_netid::allows_subframe(u, Some(CHAIN[3]))
            }),
        );
        check(
            &format!("netid {tag}: it never starts from a blank, no or foreign page"),
            !nav(CHAIN[0], None)
                && !nav(CHAIN[0], Some("about:blank"))
                && !nav(CHAIN[2], Some("https://docs.python.org/"))
                && !p.allows_main_frame(CHAIN[4], Some(oj))
                && !p.allows_main_subresource(
                    "https://shib.oit.duke.edu/x.js",
                    Some("https://docs.python.org/"),
                ),
        );
        check(
            &format!(
                "netid {tag}: the real OJ host is only the return step (/accounts/login_netid..., top level)"
            ),
            nav(
                "https://oj.dukekunshan.edu.cn/accounts/login_netid/?token=abc",
                Some(CHAIN[1]),
            ) && nav(
                "https://oj.dukekunshan.edu.cn/accounts/login_netid_redirect/",
                Some(oj),
            ) && !nav(
                "https://oj.dukekunshan.edu.cn/accounts/login/",
                Some(CHAIN[1]),
            ) && !nav(
                "https://oj.dukekunshan.edu.cn/accounts/loginnetid",
                Some(CHAIN[1]),
            ) && !nav(
                "https://oj.dukekunshan.edu.cn:4432/accounts/login_netid/",
                Some(CHAIN[1]),
            ) && !duke_netid::allows_subframe(
                "https://oj.dukekunshan.edu.cn/accounts/login_netid/",
                Some(CHAIN[3]),
            ) && !p.allows_main_subresource(
                "https://oj.dukekunshan.edu.cn/accounts/login_netid/x.js",
                Some(CHAIN[1]),
            ),
        );
        check(
            &format!("netid {tag}: other tabs and the plain policy never get the chain"),
            CHAIN.iter().all(|u| {
                !p.allows(u)
                    && !p.allows_main_navigation(u)
                    && !p.allows_frame(u)
                    && !p.allows_resource(u)
                    && !p.allows_institution(u)
                    && !p.allows_box_sign_in(u)
            }),
        );
        check(
            &format!("netid {tag}: the institution itself is unchanged"),
            nav(oj, None) && nav(oj, Some(CHAIN[3])) && !nav("https://example.com/", Some(oj)),
        );
        check(
            &format!("netid {tag}: the deny-list still wins"),
            [
                "https://duke.box.com/",
                "https://chatgpt.com/",
                "https://api.chatgpt.com/x.js",
            ]
            .iter()
            .all(|u| !duke_netid::on_chain(u) && !nav(u, Some(oj))),
        );
        check(
            &format!("netid {tag}: a chain host from an OJ page keeps the old subresource rule"),
            !p.allows_main_subresource("https://chatgpt.com/x.js", Some(oj)),
        );
    }
}

#[test]
fn failed_hop_is_retried() {
    let p = policy(false);
    let oj = "http://10.200.31.64/accounts/login/";
    let hop = "https://oj.dukekunshan.edu.cn:4431/auth/redirect";
    let rule = |shown: Option<&'static str>| {
        let p = p.clone();
        move |u: &str| p.allows(u) || p.allows_main_navigation_from(u, shown)
    };
    let mut nav = BrowserNavigation::new(oj);
    nav.committed(oj);
    nav.finished();
    nav.requested(hop);
    nav.started();
    nav.failed();
    let plan = nav.plan_reload(&rule(Some(oj)));
    check(
        "a failed first hop is loaded again from the OJ page",
        plan.0 == ReloadAction::LoadRequested && plan.1.as_deref() == Some(hop),
    );
    check(
        "the old predicate (Allows only) would have refused it",
        nav.plan_reload(&|u| p.allows(u)).0 == ReloadAction::None,
    );
    let mut later = BrowserNavigation::new(oj);
    later.committed(oj);
    later.requested("https://shib.oit.duke.edu/idp/x");
    later.started();
    later.failed();
    check(
        "a failed later hop is retried while the tab shows a chain page",
        later.plan_reload(&rule(Some(hop))).0 == ReloadAction::LoadRequested,
    );
    let mut other = BrowserNavigation::new(oj);
    other.committed(oj);
    other.requested("https://oj.dukekunshan.edu.cn:4432/x");
    other.started();
    other.failed();
    check(
        "a failed hop is not retried from a foreign page, and other hosts never are",
        later.plan_reload(&rule(Some("https://docs.python.org/"))).0 == ReloadAction::None
            && other.plan_reload(&rule(Some(oj))).0 == ReloadAction::None,
    );
    let mut ready = BrowserNavigation::new(oj);
    ready.committed(hop);
    ready.finished();
    check(
        "reload of a committed chain page reloads it",
        ready.plan_reload(&rule(Some(hop))).0 == ReloadAction::ReloadCurrent,
    );
    check(
        "Box chain unchanged",
        box_sign_in::allows_sign_in("https://shib.oit.duke.edu/idp/x")
            && box_sign_in::allows_sign_in("https://api-1.duosecurity.com/x")
            && !box_sign_in::allows_sign_in("https://oj.dukekunshan.edu.cn:4431/auth/redirect")
            && box_sign_in::SIGN_IN_SUBDOMAINS_OF == ["duosecurity.com"]
            && box_sign_in::SIGN_IN_EXACT.contains(&"shib.oit.duke.edu"),
    );
}
