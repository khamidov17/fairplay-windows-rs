//! Port of BoxPolicyTests.cs.

mod common;
use common::check;
use fp_modes::box_policy::*;
use serde_json::{Value, json};

const TOKEN: &str = "AbCdEf0123456789";

fn prefix() -> String {
    format!("/s/{TOKEN}")
}
fn start() -> String {
    format!("https://duke.app.box.com{}", prefix())
}

fn si(host: &str, paths: Option<&[&str]>) -> BoxSignInSpec {
    BoxSignInSpec {
        host: host.into(),
        paths: paths.map(|p| p.iter().map(|x| x.to_string()).collect()),
    }
}
fn bl(host: &str, path: &str, methods: Option<&[&str]>) -> BoxBlockSpec {
    BoxBlockSpec {
        host: host.into(),
        path: path.into(),
        methods: methods.map(|p| p.iter().map(|x| x.to_string()).collect()),
    }
}
fn v(items: &[&str]) -> Vec<String> {
    items.iter().map(|x| x.to_string()).collect()
}

fn default_spec() -> BoxSpec {
    BoxSpec {
        start_url: start(),
        app_hosts: v(&["duke.app.box.com", "duke.box.com"]),
        path_prefix: prefix(),
        sign_in_hosts: vec![
            si("duke.account.box.com", Some(&["/login*"])),
            si("sso.services.box.net", None),
            si("shib.oit.duke.edu", None),
            si("*.duosecurity.com", None),
        ],
        asset_hosts: v(&["cdn01.boxcdn.net", "*.boxcloud.com", "api.box.com"]),
        blocked: vec![
            bl("*", "/upload*", None),
            bl("*", "/api/2.0/folders", Some(&["POST"])),
            bl("*", "/api/2.0/files/*/upload_sessions*", None),
            bl("*", "/folder/*", None),
        ],
    }
}

fn with(f: impl FnOnce(&mut BoxSpec)) -> BoxSpec {
    let mut s = default_spec();
    f(&mut s);
    s
}
fn refused(s: &BoxSpec) -> bool {
    BoxPolicy::try_create(Some(s), false).is_none()
}
fn accepted(s: &BoxSpec) -> bool {
    BoxPolicy::try_create(Some(s), false).is_some()
}
fn make() -> BoxPolicy {
    BoxPolicy::try_create(Some(&default_spec()), false).unwrap()
}
fn rules_json(rules: usize) -> Value {
    let blocked: Vec<Value> = (0..rules)
        .map(|i| json!({"host":"*","path":format!("/x{i}")}))
        .collect();
    json!({"start_url": start(), "app_hosts": ["duke.app.box.com"], "path_prefix": prefix(), "sign_in_hosts": [], "asset_hosts": [], "blocked_requests": blocked})
}

#[test]
fn pages() {
    let p = make();
    let pre = prefix();
    let page = |u: &str| p.allows_page(u, true);
    check("config accepted", accepted(&default_spec()));
    check("start page allowed", page(&start()));
    check(
        "app path with query allowed",
        page(&format!("{}?x=1#f", start())),
    );
    check(
        "deeper path under the share allowed",
        page(&format!("https://duke.box.com{pre}/folder/123")),
    );
    check(
        "other app host allowed under the prefix",
        page(&format!("https://duke.box.com{pre}")),
    );
    check(
        "other path under the app host refused",
        !page("https://duke.app.box.com/s/OtherToken123456"),
    );
    check(
        "root of the app host refused",
        !page("https://duke.app.box.com/") && !page("https://duke.box.com/files"),
    );
    check(
        "folder id link outside the prefix refused",
        !page("https://duke.app.box.com/folder/123456"),
    );
    check(
        "prefix is a path boundary",
        !page(&format!("https://duke.app.box.com{pre}x")),
    );
    check(
        "dot segments out of the prefix refused",
        !page(&format!("https://duke.app.box.com{pre}/../../folder/1")),
    );
    check(
        "encoded dot segments refused",
        !page(&format!(
            "https://duke.app.box.com{pre}/%2e%2e/%2e%2e/folder/1"
        )),
    );
    check(
        "encoded slash escape refused",
        !page(&format!("https://duke.app.box.com/s/x%2f..%2f{TOKEN}")),
    );

    check(
        "look-alike suffix refused",
        !page(&format!("https://duke.app.box.com.evil.com{pre}")),
    );
    check(
        "look-alike prefix refused",
        !page(&format!("https://evilduke.app.box.com{pre}")),
    );
    check(
        "look-alike dash host refused",
        !page(&format!("https://duke-app.box.com{pre}")),
    );
    check(
        "other subdomain of box.com refused",
        !page(&format!("https://other.box.com{pre}")),
    );
    check(
        "punycode look-alike refused",
        !page(&format!("https://xn--duke-box-9ya.com{pre}"))
            && !page(&format!("https://xn--uke.app.box.com{pre}")),
    );
    check(
        "unicode look-alike refused",
        !page(&format!("https://duk\u{0435}.app.box.com{pre}")),
    );
    check(
        "userinfo refused",
        !page(&format!("https://duke.app.box.com@evil.com{pre}"))
            && !page(&format!("https://u:p@duke.app.box.com{pre}")),
    );
    check(
        "odd port refused",
        !page(&format!("https://duke.app.box.com:8443{pre}")),
    );
    check(
        "explicit 443 is the same host",
        page(&format!("https://duke.app.box.com:443{pre}")),
    );
    check(
        "http refused",
        !page(&format!("http://duke.app.box.com{pre}")),
    );
    check(
        "other schemes refused",
        !page("file:///c:/x")
            && !page("javascript:alert(1)")
            && !page("data:text/html,x")
            && !page("blob:https://duke.app.box.com/1"),
    );
    check(
        "about:blank only in a subframe",
        !page("about:blank")
            && p.allows_page("about:blank", false)
            && p.allows_page("about:srcdoc", false),
    );
    check("empty refused", !page(""));

    check(
        "sign-in login path allowed",
        page("https://duke.account.box.com/login?x=1"),
    );
    check(
        "sign-in path constraint refuses other paths",
        !page("https://duke.account.box.com/folder/1") && !page("https://duke.account.box.com/"),
    );
    check(
        "sign-in host with no constraint allows any path",
        page("https://sso.services.box.net/a/b?c=d")
            && page("https://shib.oit.duke.edu/idp/profile/SAML2"),
    );
    check(
        "wildcard sign-in host allows subdomains",
        page("https://api-1234.duosecurity.com/frame/web/v1/auth"),
    );
    check(
        "wildcard sign-in host refuses the bare domain and look-alikes",
        !page("https://duosecurity.com/")
            && !page("https://x.duosecurity.com.evil.com/")
            && !page("https://xduosecurity.com/"),
    );
    check(
        "sign-in frames follow the page rule",
        p.allows_page("https://sso.services.box.net/x", false)
            && !p.allows_page("https://evil.com/", false),
    );
    check(
        "asset host is not a page",
        !page("https://cdn01.boxcdn.net/a.js")
            && !page("https://x.boxcloud.com/y")
            && !page("https://api.box.com/z"),
    );
    check(
        "off-host redirect refused",
        !page(&format!("https://evil.com/s/{TOKEN}"))
            && !page(&format!("https://www.box.com{pre}")),
    );
}

#[test]
fn subresources_and_popups() {
    let p = make();
    let pre = prefix();
    check(
        "asset host allowed as subresource",
        p.allows_subresource("https://cdn01.boxcdn.net/a.js")
            && p.allows_subresource("https://dl.boxcloud.com/x?y=1"),
    );
    check(
        "app and sign-in hosts allowed as subresource",
        p.allows_subresource("https://duke.app.box.com/app-api/x")
            && p.allows_subresource("https://sso.services.box.net/a.css"),
    );
    check(
        "other host refused as subresource",
        !p.allows_subresource("https://evil.com/a.js")
            && !p.allows_subresource("https://boxcloud.com/a")
            && !p.allows_subresource("https://cdn02.boxcdn.net/a.js"),
    );
    check(
        "http subresource refused",
        !p.allows_subresource("http://cdn01.boxcdn.net/a.js"),
    );
    check(
        "popup to a sign-in host is allowed (same view)",
        p.allows_popup("https://sso.services.box.net/auth")
            && p.allows_popup("https://duke.account.box.com/login"),
    );
    check(
        "popup to the app host refused",
        !p.allows_popup(&start()) && !p.allows_popup(&format!("https://duke.box.com{pre}")),
    );
    check(
        "popup to anything else refused",
        !p.allows_popup("https://evil.com/")
            && !p.allows_popup("https://cdn01.boxcdn.net/a")
            && !p.allows_popup("about:blank")
            && !p.allows_popup("https://duke.account.box.com/folder/1"),
    );
    check(
        "assets: allowed in subframes only",
        p.allows_page("https://cdn01.boxcdn.net/frame.html", false)
            && p.allows_page("https://x.boxcloud.com/preview", false)
            && p.allows_page("https://api.box.com/x", false),
    );
    check(
        "assets: never as the main frame",
        !p.allows_page("https://cdn01.boxcdn.net/frame.html", true)
            && !p.allows_page("https://x.boxcloud.com/preview", true)
            && !p.allows_page("https://api.box.com/x", true),
    );
    check(
        "assets: a popup to an asset host is refused",
        !p.allows_popup("https://x.boxcloud.com/preview"),
    );
    check(
        "assets: other hosts are still refused in subframes",
        !p.allows_page("https://evil.com/", false)
            && !p.allows_page("https://boxcloud.com/", false)
            && !p.allows_page("https://cdn02.boxcdn.net/", false)
            && !p.allows_page("http://cdn01.boxcdn.net/", false),
    );
}

#[test]
fn blocked_requests() {
    let p = make();
    let pre = prefix();
    let b = |u: &str, m: &str| p.is_blocked_request(u, Some(m));
    check(
        "glob refuses on any host",
        b("https://duke.app.box.com/upload/chunk", "POST")
            && b("https://api.box.com/upload", "GET"),
    );
    check(
        "glob is case-insensitive",
        b("https://api.box.com/UPLOAD", "GET"),
    );
    check(
        "encoded path still matches",
        b("https://api.box.com/%75pload", "GET"),
    );
    check(
        "methods narrow a rule",
        b("https://api.box.com/api/2.0/folders", "POST")
            && !b("https://api.box.com/api/2.0/folders", "GET"),
    );
    check(
        "method compare ignores case",
        b("https://api.box.com/api/2.0/folders", "post"),
    );
    check(
        "exact path rule is not a prefix",
        !b("https://api.box.com/api/2.0/folders/123", "POST"),
    );
    check(
        "star in the middle",
        b(
            "https://api.box.com/api/2.0/files/99/upload_sessions/x",
            "POST",
        ) && !b("https://api.box.com/api/2.0/files/99/content", "GET"),
    );
    check(
        "anchored at the start of the path",
        !b(&format!("https://duke.app.box.com{pre}/folder/1"), "GET")
            && b("https://duke.app.box.com/folder/1", "GET"),
    );
    check(
        "unrelated request passes",
        !b("https://cdn01.boxcdn.net/a.js", "GET"),
    );
    let named = BoxPolicy::try_create(
        Some(&with(|s| s.blocked = vec![bl("api.box.com", "/x*", None)])),
        false,
    )
    .unwrap();
    check(
        "a named host rule",
        named.is_blocked_request("https://api.box.com/x1", Some("GET"))
            && !named.is_blocked_request("https://cdn01.boxcdn.net/x1", Some("GET")),
    );
    check("unparsable url is not blocked here", !b("not a url", "GET"));
    check(
        "a trailing slash does not get past a rule",
        b("https://api.box.com/api/2.0/folders/", "POST")
            && !b("https://api.box.com/api/2.0/folders/", "GET")
            && !b("https://api.box.com/api/2.0/folders/123", "POST"),
    );
    let slash = BoxPolicy::try_create(
        Some(&with(|s| {
            s.blocked = vec![bl("*", "/api/2.0/folders/", Some(&["POST"]))]
        })),
        false,
    )
    .unwrap();
    check(
        "a rule with a trailing slash also matches without it",
        slash.is_blocked_request("https://api.box.com/api/2.0/folders", Some("POST"))
            && slash.is_blocked_request("https://api.box.com/api/2.0/folders/", Some("POST")),
    );
}

#[test]
fn ceiling() {
    check(
        "app host must be a Duke Box host",
        refused(&with(|s| {
            s.app_hosts = v(&["duke.app.box.com", "www.box.com"])
        })),
    );
    check(
        "app host look-alike refused",
        refused(&with(|s| s.app_hosts = v(&["duke.box.com.evil.com"])))
            && refused(&with(|s| s.app_hosts = v(&["xduke.box.com"]))),
    );
    check(
        "empty app hosts refused",
        refused(&with(|s| s.app_hosts = vec![])),
    );
    check(
        "start host must be an app host",
        refused(&with(|s| {
            s.start_url = format!("https://duke.box.com{}", prefix());
            s.app_hosts = v(&["duke.app.box.com"]);
        })),
    );
    check(
        "start url outside the prefix refused",
        refused(&with(|s| {
            s.start_url = "https://duke.app.box.com/s/OtherToken123456".into()
        })),
    );
    check(
        "start url http or userinfo or port refused",
        refused(&with(|s| {
            s.start_url = format!("http://duke.app.box.com{}", prefix())
        })) && refused(&with(|s| {
            s.start_url = format!("https://u@duke.app.box.com{}", prefix())
        })) && refused(&with(|s| {
            s.start_url = format!("https://duke.app.box.com:444{}", prefix())
        })),
    );
    check(
        "bad path prefix refused",
        refused(&with(|s| s.path_prefix = "/s/short".into()))
            && refused(&with(|s| s.path_prefix = "/folder/AbCdEf0123456789".into()))
            && refused(&with(|s| s.path_prefix = "/s/".into())),
    );
    let sign = |h: &str, paths: Option<&[&str]>| with(|s| s.sign_in_hosts = vec![si(h, paths)]);
    check(
        "sign-in host outside the ceiling refused",
        refused(&sign("login.evil.com", None)),
    );
    check(
        "sign-in look-alike refused",
        refused(&sign("sso.box.com.evil.com", None))
            && refused(&sign("evilbox.com", None))
            && refused(&sign("xn--box-xyz.box.com", None)),
    );
    check(
        "bare ceiling domain as an exact host refused",
        refused(&sign("box.com", None)),
    );
    check(
        "wildcard over a foreign or too wide base refused",
        refused(&sign("*.evil.com", None))
            && refused(&sign("*.com", None))
            && refused(&sign("*", None)),
    );
    check(
        "every exact ceiling host is accepted",
        accepted(&with(|s| {
            s.sign_in_hosts = vec![
                si("duke.account.box.com", Some(&["/login*"])),
                si("account.box.com", Some(&["/login"])),
                si("sso.services.box.net", None),
                si("shib.oit.duke.edu", None),
                si("*.duosecurity.com", None),
                si("api-1.duosecurity.com", None),
            ];
            s.asset_hosts = v(&[
                "cdn01.boxcdn.net",
                "e3.boxcdn.net",
                "api.box.com",
                "*.boxcloud.com",
                "public.boxcloud.com",
            ]);
        })),
    );
    for h in [
        "a.box.com",
        "www.box.com",
        "a.box.net",
        "a.duke.edu",
        "login.duke.edu",
        "duosecurity.com",
        "*.box.com",
        "*.duke.edu",
        "*.box.net",
        "evil.duosecurity.com.evil.com",
    ] {
        check(
            &format!("other box, duke and duo host refused as sign-in: {h}"),
            refused(&sign(h, None)),
        );
    }
    check(
        "account hosts need login paths",
        refused(&sign("account.box.com", None))
            && refused(&sign("duke.account.box.com", None))
            && refused(&sign(
                "duke.account.box.com",
                Some(&["/login*", "/folder/*"]),
            ))
            && refused(&sign("account.box.com", Some(&["/*"]))),
    );
    check(
        "account hosts also accept the SSO return path",
        accepted(&with(|s| {
            s.sign_in_hosts = vec![
                si(
                    "duke.account.box.com",
                    Some(&["/login*", "/sso/ping_federate*"]),
                ),
                si("account.box.com", Some(&["/sso/ping_federate*"])),
            ]
        })),
    );
    for bad in [
        "/sso/other*",
        "/sso*",
        "/sso/",
        "/folder/*",
        "/settings",
        "/*",
        "/ping_federate*",
    ] {
        check(
            &format!("account hosts refuse {bad}"),
            refused(&sign("duke.account.box.com", Some(&["/login*", bad])))
                && refused(&sign("account.box.com", Some(&["/login*", bad]))),
        );
    }
    for h in [
        "a.boxcdn.net",
        "cdn02.boxcdn.net",
        "*.boxcdn.net",
        "www.box.com",
        "*.box.com",
        "x.duke.edu",
        "boxcloud.com",
        "x.boxcloud.com.evil.com",
        "*.box.net",
    ] {
        check(
            &format!("asset host refused: {h}"),
            refused(&with(|s| s.asset_hosts = v(&[h]))),
        );
    }
    let many =
        |n: usize| with(|s| s.blocked = (0..n).map(|i| bl("*", &format!("/x{i}"), None)).collect());
    check(
        "blocked rules at most 128",
        accepted(&many(128)) && refused(&many(129)),
    );
    check(
        "json with 128 rules parses and 129 does not",
        BoxSpec::from_json(&rules_json(128)).is_some()
            && BoxSpec::from_json(&rules_json(129)).is_none(),
    );
    let verb = |m: &str| with(|s| s.blocked = vec![bl("*", "/x", Some(&[m]))]);
    check(
        "only the known HTTP methods",
        ["GET", "post", "Put", "PATCH", "delete", "HEAD", "OPTIONS"]
            .iter()
            .all(|m| accepted(&verb(m)))
            && ["TRACE", "CONNECT", "PROPFIND", "G", ""]
                .iter()
                .all(|m| refused(&verb(m))),
    );
    check(
        "asset host outside the ceiling refused",
        refused(&with(|s| s.asset_hosts = v(&["cdn.evil.com"])))
            && refused(&with(|s| {
                s.asset_hosts = v(&["cdn01.boxcdn.net", "evil.com"])
            })),
    );
    check(
        "blocked host must be * or a host",
        refused(&with(|s| s.blocked = vec![bl("a b", "/x", None)])),
    );
    check(
        "blocked path must start with /",
        refused(&with(|s| s.blocked = vec![bl("*", "upload*", None)])),
    );
    check(
        "blocked method must be letters",
        refused(&with(|s| s.blocked = vec![bl("*", "/x", Some(&["PO ST"]))])),
    );
    check(
        "sign-in paths must start with /",
        refused(&sign("sso.services.box.net", Some(&["login*"]))),
    );
    check(
        "null spec refused",
        BoxPolicy::try_create(None, false).is_none(),
    );
}

#[test]
fn dev_hosts() {
    let fake_start = format!("https://fakebox-app.test{}", prefix());
    let fake = with(|s| {
        s.start_url = fake_start.clone();
        s.app_hosts = v(&["fakebox-app.test"]);
        s.sign_in_hosts = vec![si("fakebox-login.test", Some(&["/login*"]))];
        s.asset_hosts = v(&["fakebox-assets.test"]);
        s.blocked = vec![bl("*", "/blocked*", None)];
    });
    check(
        "fakebox-*.test refused in a release build",
        BoxPolicy::try_create(Some(&fake), false).is_none(),
    );
    let dev = BoxPolicy::try_create(Some(&fake), true);
    check(
        "fakebox-*.test accepted in a dev build",
        dev.as_ref().is_some_and(|d| {
            d.allows_page(&fake_start, true)
                && d.allows_page("https://fakebox-login.test/login", true)
                && d.allows_subresource("https://fakebox-assets.test/a")
                && d.is_blocked_request("https://fakebox-app.test/blocked/x", Some("GET"))
        }),
    );
    let evil = with(|s| {
        s.start_url = format!("https://evil.test{}", prefix());
        s.app_hosts = v(&["evil.test"]);
    });
    let deep = with(|s| {
        s.start_url = format!("https://fakebox-a.b.test{}", prefix());
        s.app_hosts = v(&["fakebox-a.b.test"]);
    });
    check(
        "any .test app host is not enough",
        BoxPolicy::try_create(Some(&evil), true).is_none()
            && BoxPolicy::try_create(Some(&deep), true).is_none(),
    );
    let any = with(|s| s.sign_in_hosts = vec![si("anything.test", None)]);
    check(
        "a .test sign-in host only in a dev build",
        BoxPolicy::try_create(Some(&any), true).is_some()
            && BoxPolicy::try_create(Some(&any), false).is_none(),
    );
    check(
        "duke hosts still work in a dev build",
        BoxPolicy::try_create(Some(&default_spec()), true).is_some(),
    );
}

#[test]
fn detail_and_host() {
    let st = start();
    check(
        "detail: host and first segment only",
        BoxPolicy::detail("https://duke.app.box.com/folder/123456?token=abc#x")
            == "box duke.app.box.com folder",
    );
    check(
        "detail: the shared-link token is never in it",
        !BoxPolicy::detail(&format!("{st}?a=b")).contains(TOKEN)
            && BoxPolicy::detail(&st) == "box duke.app.box.com s",
    );
    check(
        "detail: root path",
        BoxPolicy::detail("https://evil.com/") == "box evil.com /"
            && BoxPolicy::detail("https://evil.com") == "box evil.com /",
    );
    check(
        "detail: a token-like first segment becomes ?",
        BoxPolicy::detail(&format!("https://evil.com/{}/x", "A".repeat(30))) == "box evil.com ?",
    );
    check(
        "detail: odd characters become ?",
        BoxPolicy::detail("https://evil.com/a%20b/x") == "box evil.com ?"
            && BoxPolicy::detail("https://evil.com/a.b/x") == "box evil.com ?",
    );
    check(
        "detail: lowercase and at most 16 characters",
        BoxPolicy::detail("https://evil.com/Folder_1-x/y") == "box evil.com folder_1-x"
            && BoxPolicy::detail(&format!("https://evil.com/{}", "a".repeat(16)))
                == format!("box evil.com {}", "a".repeat(16))
            && BoxPolicy::detail(&format!("https://evil.com/{}", "a".repeat(17)))
                == "box evil.com ?",
    );
    check(
        "detail: not https or not a url",
        BoxPolicy::detail("http://evil.com/x") == "box (other) -"
            && BoxPolicy::detail("javascript:1") == "box (other) -"
            && BoxPolicy::detail("") == "box (other) -",
    );
    check(
        "detail: userinfo is not in it",
        !BoxPolicy::detail("https://user:pw@evil.com/x").contains("pw"),
    );
    check(
        "host of: host only",
        BoxPolicy::host_of(&format!("{st}?a=b")) == "duke.app.box.com"
            && BoxPolicy::host_of("about:blank").is_empty(),
    );
}

#[test]
fn case_rules() {
    let p = make();
    check(
        "sign-in path constraint is case-sensitive",
        p.allows_page("https://duke.account.box.com/login", true)
            && !p.allows_page("https://duke.account.box.com/LOGIN", true)
            && !p.allows_page("https://duke.account.box.com/Login/x", true),
    );
    check(
        "host and blocked paths stay case-insensitive",
        p.allows_page("https://DUKE.Account.Box.com/login", true)
            && p.is_blocked_request("https://API.box.com/Api/2.0/Folders", Some("POST")),
    );
    check(
        "share prefix is case-sensitive",
        !p.allows_page(
            &format!("https://duke.app.box.com{}", prefix().to_lowercase()),
            true,
        ),
    );
}

#[test]
fn outside_prefix_and_decisions() {
    let p = make();
    let pre = prefix();
    let st = start();
    check(
        "inside the share is fine",
        !p.is_outside_prefix(&st)
            && !p.is_outside_prefix(&format!("{st}/folder/9?x=1#y"))
            && !p.is_outside_prefix(&format!("https://duke.box.com{pre}/file/3")),
    );
    check(
        "app host path outside the share",
        p.is_outside_prefix("https://duke.app.box.com/folder/0")
            && p.is_outside_prefix("https://duke.app.box.com/")
            && p.is_outside_prefix("https://duke.box.com/files")
            && p.is_outside_prefix("https://duke.app.box.com/s/OtherToken123456")
            && p.is_outside_prefix(&format!("https://duke.app.box.com{pre}x")),
    );
    check(
        "dot segments and encoded escapes count as outside",
        p.is_outside_prefix(&format!(
            "https://duke.app.box.com{pre}/%2e%2e/%2e%2e/folder/1"
        )) && p.is_outside_prefix(&format!("https://duke.app.box.com{pre}/..%2f..%2ffolder")),
    );
    check(
        "other hosts and non-pages are not judged here",
        !p.is_outside_prefix("https://sso.services.box.net/x")
            && !p.is_outside_prefix("about:blank")
            && !p.is_outside_prefix(""),
    );
    let t0 = 1_000_000.0;
    use UrlDecision::*;
    check(
        "inside the share stays",
        BoxPolicy::decide_url_change(false, None, t0) == Stay
            && BoxPolicy::decide_url_change(false, Some(t0), t0) == Stay,
    );
    check(
        "first time outside goes back to the start",
        BoxPolicy::decide_url_change(true, None, t0) == NavigateToStart,
    );
    check(
        "outside again within seconds closes",
        BoxPolicy::decide_url_change(true, Some(t0), t0 + 1.0) == Close
            && BoxPolicy::decide_url_change(true, Some(t0), t0 + 4.9) == Close,
    );
    check(
        "outside much later goes back again",
        BoxPolicy::decide_url_change(true, Some(t0), t0 + 5.0) == NavigateToStart
            && BoxPolicy::decide_url_change(true, Some(t0), t0 + 120.0) == NavigateToStart,
    );
}

#[test]
fn requests_lifecycle_and_bridge() {
    let p = make();
    let st = start();
    check(
        "https subresource of a listed host passes",
        !p.refuses_request("https://cdn01.boxcdn.net/a.js", Some("GET"), false)
            && !p.refuses_request(&st, Some("GET"), true),
    );
    check(
        "http, ws, ftp, data, blob and file are refused",
        [
            "http://cdn01.boxcdn.net/a.js",
            "ws://duke.app.box.com/x",
            "ftp://duke.app.box.com/x",
            "data:text/plain,x",
            "blob:https://duke.app.box.com/1",
            "file:///c:/x",
            "",
            "about:blank",
        ]
        .iter()
        .all(|u| {
            p.refuses_request(u, Some("GET"), false) && p.refuses_request(u, Some("GET"), true)
        }),
    );
    check(
        "wss to a listed host passes, to another host is refused",
        !p.refuses_request("wss://duke.app.box.com/socket", Some("GET"), false)
            && p.refuses_request("wss://evil.com/socket", Some("GET"), false)
            && p.refuses_request("wss://duke.app.box.com/socket", Some("GET"), true),
    );
    check(
        "blocked rules still apply to wss and https",
        p.refuses_request("https://api.box.com/upload", Some("POST"), false)
            && p.refuses_request("wss://api.box.com/upload", Some("GET"), false),
    );
    check(
        "a subframe document on an asset host passes, an off-list one does not",
        !p.refuses_request("https://x.boxcloud.com/preview", Some("GET"), true)
            && p.refuses_request("https://evil.com/f", Some("GET"), true),
    );
    check("duplicate open answer text", ALREADY_OPEN == "Already open");
    check(
        "lifecycle: refused unlocked",
        !BoxPolicy::may_be_open(false, false, true),
    );
    check(
        "lifecycle: refused in the pre-exam lock",
        !BoxPolicy::may_be_open(true, true, false) && !BoxPolicy::may_be_open(true, true, true),
    );
    check(
        "lifecycle: refused locked without an attempt",
        !BoxPolicy::may_be_open(true, false, false),
    );
    check(
        "lifecycle: allowed in a running exam lock",
        BoxPolicy::may_be_open(true, false, true),
    );
    check(
        "lifecycle: an unlock ends it",
        !BoxPolicy::may_be_open(false, false, false),
    );

    let open = json!({"start_url": st, "app_hosts": ["duke.app.box.com","duke.box.com"], "path_prefix": prefix(),
        "sign_in_hosts": [{"host":"duke.account.box.com","paths":["/login*"]},{"host":"sso.services.box.net","paths":null}],
        "asset_hosts": ["cdn01.boxcdn.net","*.boxcloud.com"],
        "blocked_requests": [{"host":"*","path":"/upload*"},{"host":"*","path":"/api/2.0/folders","methods":["POST"]}]});
    let parsed = BoxSpec::from_json(&open).and_then(|s| BoxPolicy::try_create(Some(&s), false));
    check(
        "open_box parses into a policy",
        parsed.as_ref().is_some_and(|b| {
            b.allows_page(&st, true)
                && b.is_blocked_request("https://x.boxcloud.com/upload", Some("GET"))
                && b.is_blocked_request("https://x.boxcloud.com/api/2.0/folders", Some("POST"))
                && b.allows_page("https://sso.services.box.net/x", true)
                && !b.allows_page("https://duke.account.box.com/x", true)
        }),
    );
    check(
        "box of the wrong shape",
        BoxSpec::from_json(&json!([])).is_none()
            && BoxSpec::from_json(&json!({"start_url": 1})).is_none(),
    );
    let mut bad = open.clone();
    bad["asset_hosts"] = json!([5, "*.boxcloud.com"]);
    check(
        "a bad list entry refuses the whole box",
        BoxSpec::from_json(&bad).is_none(),
    );
    let r = BoxPolicy::result("error", Some(NOT_AVAILABLE));
    check(
        "boxResult error shape",
        r["type"] == "boxResult" && r["state"] == "error" && r["error"] == "Not available",
    );
    let r = BoxPolicy::result("opened", None);
    check(
        "boxResult opened has no error",
        r["state"] == "opened" && r.get("error").is_none(),
    );
}
