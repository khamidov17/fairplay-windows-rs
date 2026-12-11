use fp_modes::connect_tabs::{self, Spec};
use url::Url;
fn url(raw: &str) -> Url {
    Url::parse(raw).unwrap()
}
fn entries(raw: &[&str]) -> Vec<String> {
    raw.iter().map(|s| (*s).into()).collect()
}
#[test]
fn specs_coalesce_box_filter_support_and_preserve_site_order() {
    let tabs = connect_tabs::specs(
        &entries(&[
            "school.test",
            "docs.python.org",
            "www.docs.python.org",
            "duke.box.com",
            "shib.oit.duke.edu",
            "duke.app.box.com",
            "*.boxcdn.net",
            "api.box.com",
            "*.duosecurity.com",
            "*.reference.test",
        ]),
        &url("https://school.test/exam"),
    );
    assert_eq!(
        tabs.iter().map(|t| t.entry.as_str()).collect::<Vec<_>>(),
        ["docs.python.org", "duke.app.box.com", "*.reference.test"]
    );
    assert_eq!(tabs[1].label(), "Box");
    assert_eq!(tabs[2].start.as_str(), "https://reference.test/");
}
#[test]
fn box_signin_chain_is_restricted_to_box_and_live_chain() {
    let tab = Spec {
        entry: "duke.app.box.com".into(),
        start: url("https://duke.app.box.com/"),
    };
    for target in [
        "https://duke.box.com/s/123",
        "https://duke.account.box.com/login",
        "https://shib.oit.duke.edu/idp",
        "https://api-a.duosecurity.com/frame",
    ] {
        assert!(
            tab.allows_page(&url(target), Some(&tab.start), false),
            "{target}"
        );
    }
    assert!(!tab.allows_page(
        &url("https://account.box.com/account"),
        Some(&tab.start),
        false
    ));
    assert!(!tab.allows_page(
        &url("https://shib.oit.duke.edu/idp"),
        Some(&url("https://outside.test/")),
        false
    ));
    assert!(tab.allows_frame(&url("https://cdn01.boxcdn.net/asset"), Some(&tab.start)));
    assert!(!tab.allows_page(
        &url("https://cdn01.boxcdn.net/asset"),
        Some(&tab.start),
        false
    ));
}
#[test]
fn generic_signin_redirect_hosts_ports_paths_and_spoofs_are_bounded() {
    let tab = Spec {
        entry: "docs.python.org".into(),
        start: url("https://docs.python.org/reference/"),
    };
    assert!(tab.owns(&url("https://docs.python.org./reference/a")));
    assert!(!tab.owns(&url("https://docs.python.org/reference-escape")));
    for target in [
        "http://docs.python.org/reference/",
        "https://docs.python.org:8443/reference/",
        "https://user@docs.python.org/reference/",
        "https://docs.python.org.evil.test/reference/",
    ] {
        assert!(!tab.owns(&url(target)));
    }
    let okta = url("https://tenant.okta.com/login");
    assert!(!tab.allows_page(&okta, Some(&tab.start), false));
    assert!(tab.allows_page(&okta, Some(&tab.start), true));
    assert!(!tab.allows_page(&okta, Some(&url("https://other.test/")), true));
    assert!(tab.allows_frame(&url("about:srcdoc"), Some(&tab.start)));
    assert!(!tab.allows_frame(&url("about:settings"), Some(&tab.start)));
}
#[test]
fn oj_netid_exception_and_tab_limit_match_source() {
    let oj = Spec {
        entry: "oj.dukekunshan.edu.cn".into(),
        start: url("https://oj.dukekunshan.edu.cn/"),
    };
    assert!(oj.allows_page(
        &url("https://oj.dukekunshan.edu.cn:4431/auth"),
        Some(&oj.start),
        true
    ));
    assert!(!oj.allows_page(
        &url("https://oj.dukekunshan.edu.cn:4432/auth"),
        Some(&oj.start),
        true
    ));
    let sites: Vec<_> = (0..100).map(|n| format!("site{n}.example.org")).collect();
    assert_eq!(
        connect_tabs::specs(&sites, &url("https://school.test/")).len(),
        connect_tabs::MAX_TABS
    );
}

#[test]
fn mac_default_signin_companions_never_consume_tabs_and_box_always_uses_app_host() {
    let mut sites: Vec<String> = fp_core::connect::scope::SIGN_IN_DEFAULTS
        .iter()
        .map(|s| (*s).into())
        .collect();
    sites.extend(entries(&[
        "api-a.duosecurity.com",
        "duke.box.com",
        "docs.python.org",
    ]));
    let tabs = connect_tabs::specs(&sites, &url("https://school.test/exam"));
    assert_eq!(
        tabs.iter().map(|t| t.entry.as_str()).collect::<Vec<_>>(),
        ["duke.app.box.com", "docs.python.org"]
    );
    assert_eq!(tabs[0].start.as_str(), "https://duke.app.box.com/");
    assert!(tabs[0].owns(&url("https://duke.box.com/s/test")));
}

#[test]
fn companion_scopes_restrict_duke_exceptions_to_box_and_exact_oj() {
    let make = |entry: &str| Spec {
        entry: entry.into(),
        start: url(&format!("https://{}/", entry.trim_start_matches("*."))),
    };
    let generic = make("docs.python.org").sign_in_scope().unwrap();
    let wildcard = make("*.oj.dukekunshan.edu.cn").sign_in_scope().unwrap();
    let oj = make("oj.dukekunshan.edu.cn").sign_in_scope().unwrap();
    let bx = make("duke.app.box.com").sign_in_scope().unwrap();
    for raw in [
        "https://shib.oit.duke.edu/idp",
        "https://tenant.duosecurity.com/",
    ] {
        assert!(!generic.site().is_declared(&url(raw)));
        assert!(!wildcard.site().is_declared(&url(raw)));
        assert!(oj.site().is_declared(&url(raw)));
        assert!(bx.site().is_declared(&url(raw)));
    }
    let auth = url("https://oj.dukekunshan.edu.cn:4431/auth");
    assert!(oj.site().is_declared(&auth));
    assert!(!wildcard.site().is_declared(&auth));
    assert!(!bx.site().is_declared(&auth));
    assert!(bx.site().is_exam(&url("https://duke.box.com/s/123")));
    assert!(bx.site().is_exam(&url("https://duke.app.box.com/s/123")));
    assert!(!make("duke.app.box.com").scoped_rule_allows(
        &url("https://account.box.com/account"),
        Some(&url("https://duke.app.box.com/")),
        true
    ));
}
#[test]
fn own_sign_in_step_is_box_only_chain_only_and_only_while_on_box_or_the_chain() {
    let boxtab = Spec {
        entry: "duke.app.box.com".into(),
        start: url("https://duke.app.box.com/"),
    };
    let other = Spec {
        entry: "docs.python.org".into(),
        start: url("https://docs.python.org/"),
    };
    let chain = [
        "https://duke.account.box.com/login",
        "https://duke.account.box.com/sso/ping_federate?from=box&redirect_url=%2F",
        "https://account.box.com/login",
        "https://sso.services.box.net/sp/startSSO.ping?PartnerIdpId=x",
        "https://shib.oit.duke.edu/idp/profile/SAML2/Redirect/SSO",
    ];
    let on_box_or_chain = [
        None,
        Some("about:blank"),
        Some("https://duke.app.box.com/"),
        Some("https://duke.box.com/s/123"),
        Some("https://duke.account.box.com/login"),
        Some("https://sso.services.box.net/sp/startSSO.ping"),
        Some("https://shib.oit.duke.edu/idp/authn/external"),
        Some("https://api-1a2b3c4d.duosecurity.com/x"),
    ];
    for target in chain {
        for current in on_box_or_chain {
            let current = current.map(url);
            assert!(
                boxtab.is_own_sign_in_step(&url(target), current.as_ref()),
                "{target} from {current:?}"
            );
            // the same decision as the page rule, whatever moved the tab
            assert!(boxtab.allows_page(&url(target), current.as_ref(), false));
            assert!(!other.is_own_sign_in_step(&url(target), current.as_ref()));
        }
        // leaving the chain ends it
        for current in [
            "https://example.org/",
            "https://www.box.com/",
            "https://duke.account.box.com/settings",
        ] {
            assert!(
                !boxtab.is_own_sign_in_step(&url(target), Some(&url(current))),
                "{target} from {current}"
            );
        }
    }
    // Duo is not a sign-in step of Box: its hand-over is the sign-in scope's rule.
    for current in on_box_or_chain {
        assert!(!boxtab.is_own_sign_in_step(
            &url("https://api-1a2b3c4d.duosecurity.com/oidc/v1/authorize"),
            current.map(url).as_ref()
        ));
    }
    for target in [
        "https://duke.account.box.com/settings",
        "https://account.box.com/account",
        "http://sso.services.box.net/sp/startSSO.ping",
        "https://sso.services.box.net:8443/sp/startSSO.ping",
        "https://sso.services.box.net.evil.example/",
        "https://www.box.com/",
        "https://evil.example/",
        "https://static.boxcdn.net/x.js",
    ] {
        assert!(
            !boxtab.is_own_sign_in_step(&url(target), Some(&url("https://duke.app.box.com/"))),
            "{target}"
        );
    }
}
#[test]
fn redirected_tab_hops_never_reach_undeclared_hosts() {
    let generic = Spec {
        entry: "docs.python.org".into(),
        start: url("https://docs.python.org/reference/"),
    };
    let oj = Spec {
        entry: "oj.dukekunshan.edu.cn".into(),
        start: url("https://oj.dukekunshan.edu.cn/"),
    };
    let boxtab = Spec {
        entry: "duke.app.box.com".into(),
        start: url("https://duke.app.box.com/"),
    };
    for tab in [&generic, &oj, &boxtab] {
        for target in [
            "https://evil.example/landing",
            "https://tenant.okta.com.evil.example/",
            "https://okta.com.evil.example/login",
            "http://tenant.okta.com/login",
        ] {
            assert!(
                !tab.allows_page(&url(target), Some(&tab.start), true),
                "{} -> {target}",
                tab.entry
            );
            // ... and from a sign-in page of the chain.
            assert!(
                !tab.allows_page(
                    &url(target),
                    Some(&url("https://tenant.okta.com/login")),
                    true
                ),
                "{} chain -> {target}",
                tab.entry
            );
        }
    }
    // The scope of a tab refuses an open redirect of the tab's own site as well.
    let mut scope = generic.sign_in_scope().unwrap();
    scope.note_first_request(1, &generic.start);
    scope.did_start(1);
    let hop = |scope: &mut fp_core::connect::scope::SignInScope, target: &str| {
        scope.decide(&fp_core::connect::scope::NavigationAction {
            url: &url(target),
            main_frame: true,
            kind: fp_core::connect::scope::NavigationKind::Other,
            navigation_id: Some(1),
            source: None,
            source_origin: None,
            method: "GET",
        })
    };
    assert!(matches!(
        hop(&mut scope, "https://evil.example/"),
        fp_core::connect::scope::Verdict::Block(_)
    ));
    assert_eq!(
        hop(&mut scope, "https://tenant.okta.com/login"),
        fp_core::connect::scope::Verdict::AllowPending
    );
}
