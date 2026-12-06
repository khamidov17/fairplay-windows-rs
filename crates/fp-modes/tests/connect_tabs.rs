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
