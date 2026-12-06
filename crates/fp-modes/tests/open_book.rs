//! Port of OpenBookTabsTests.cs.

mod common;
use common::{NOW, check, hosts, policy, s};
use fp_modes::box_sign_in as bsi;
use fp_modes::open_book::{self, OpenBookAutoOpen};
use fp_modes::university::UniversityPolicy;
use fp_modes::webview;
use url::Url;

fn pages(links: &[&str]) -> Vec<Url> {
    links.iter().map(|l| Url::parse(l).unwrap()).collect()
}
fn urls(p: &[Url]) -> Vec<String> {
    p.iter().map(|u| u.as_str().to_owned()).collect()
}
fn sel(links: &[&str]) -> Vec<Url> {
    open_book::select(&pages(links))
}
fn go(
    a: &mut OpenBookAutoOpen,
    session: &str,
    list: &[Url],
    shown: &[&str],
    tabs: usize,
) -> Vec<Url> {
    let offered = a.next(Some(session), list, shown, tabs);
    for p in &offered {
        a.mark_opened(session, p);
    }
    offered
}
fn refs(p: &mut UniversityPolicy, sites: &[&str], resources: Option<&[&str]>, expires: i64) {
    let r = resources.map(s);
    p.set_references(&s(sites), expires, r.as_deref());
}

#[test]
fn select_and_label() {
    let server = pages(&[
        "https://duke.app.box.com/s/abc123",
        "https://duke.app.box.com/",
        "https://docs.python.org/",
        "https://cppreference.com/",
        "https://docs.python.org/3/library/",
        "https://cppreference.com/w/cpp",
    ]);
    check(
        "select: a start page replaces the bare root of its host, server order kept",
        urls(&open_book::select(&server))
            == [
                "https://duke.app.box.com/s/abc123",
                "https://docs.python.org/3/library/",
                "https://cppreference.com/w/cpp",
            ],
    );
    check(
        "select: a host with only a root keeps it",
        urls(&sel(&["https://only.example/"])) == ["https://only.example/"],
    );
    check(
        "select: the same link twice is one",
        sel(&["https://a.example/x", "https://a.example/x"]).len() == 1,
    );
    check(
        "select: two start pages of one host both stay and the root goes",
        urls(&sel(&[
            "https://a.example/",
            "https://a.example/x",
            "https://a.example/y",
        ])) == ["https://a.example/x", "https://a.example/y"],
    );
    check(
        "select: another port or scheme is another origin, its root stays",
        sel(&["https://a.example/", "https://a.example:8443/x"]).len() == 2,
    );
    check("select: nothing in, nothing out", sel(&[]).is_empty());
    check(
        "label: host alone for a root, host plus path for a start page",
        open_book::label(&Url::parse("https://docs.python.org/").unwrap()) == "docs.python.org"
            && open_book::label(&Url::parse("https://docs.python.org/3/library/").unwrap())
                == "docs.python.org/3/library"
            && open_book::label(
                &Url::parse(&format!("https://x.example/{}", "a".repeat(100))).unwrap(),
            )
            .chars()
            .count()
                == 60,
    );
}

#[test]
fn auto_open() {
    let list = sel(&[
        "https://duke.app.box.com/s/abc123",
        "https://duke.app.box.com/",
        "https://docs.python.org/",
        "https://docs.python.org/3/",
    ]);
    let mut auto = OpenBookAutoOpen::new();
    let first = go(&mut auto, "s1", &list, &[], 1);
    check(
        "the first list opens every page once, the root of a start-page host excluded",
        urls(&first)
            == [
                "https://duke.app.box.com/s/abc123",
                "https://docs.python.org/3/",
            ],
    );
    check(
        "an identical renewal opens nothing, even with the tabs closed",
        go(&mut auto, "s1", &list, &[], 1).is_empty()
            && go(&mut auto, "s1", &list, &[], 1).is_empty(),
    );
    let grown = sel(&[
        "https://duke.app.box.com/s/abc123",
        "https://docs.python.org/3/",
        "https://new.example/start",
    ]);
    check(
        "a page added mid-exam opens once",
        urls(&go(&mut auto, "s1", &grown, &[], 3)) == ["https://new.example/start"]
            && go(&mut auto, "s1", &grown, &[], 4).is_empty(),
    );
    check(
        "a page that leaves the list and comes back opens again",
        go(
            &mut auto,
            "s1",
            &sel(&["https://new.example/start"]),
            &[],
            2,
        )
        .is_empty()
            && urls(&go(&mut auto, "s1", &grown, &[], 2))
                == [
                    "https://duke.app.box.com/s/abc123",
                    "https://docs.python.org/3/",
                ],
    );
    check(
        "an empty list (hold, finishing) resets, the next list opens again",
        go(&mut auto, "s1", &[], &[], 1).is_empty()
            && go(&mut auto, "s1", &list, &[], 1).len() == 2,
    );
    check(
        "a new session opens again when nothing is open",
        go(&mut auto, "s2", &list, &[], 1).len() == 2
            && go(&mut auto, "s2", &list, &[], 1).is_empty(),
    );
    auto.reset();
    check(
        "Reset opens again",
        go(&mut auto, "s2", &list, &[], 1).len() == 2,
    );
    check(
        "no session key (the pre-claim context) opens nothing",
        OpenBookAutoOpen::new().next(None, &list, &[], 1).is_empty(),
    );
    check(
        "a closed-book exam changes nothing",
        go(&mut OpenBookAutoOpen::new(), "s1", &[], &[], 1).is_empty(),
    );

    let mut already = OpenBookAutoOpen::new();
    go(&mut already, "s1", &list, &[], 1);
    let recovered = go(
        &mut already,
        "s2",
        &list,
        &[
            "https://duke.app.box.com/s/abc123",
            "https://docs.python.org/3/",
        ],
        3,
    );
    check(
        "a new session does not reopen pages already open in a tab",
        recovered.is_empty() && go(&mut already, "s2", &list, &[], 1).is_empty(),
    );
    let partial = go(
        &mut OpenBookAutoOpen::new(),
        "s9",
        &list,
        &["https://docs.python.org/3/"],
        2,
    );
    check(
        "only the page that is not open yet opens",
        urls(&partial) == ["https://duke.app.box.com/s/abc123"],
    );
    check(
        "an open page is matched by its address, not its text",
        OpenBookAutoOpen::new()
            .next(
                Some("s1"),
                &sel(&["https://a.example/x"]),
                &["HTTPS://A.EXAMPLE/x", "", "not a uri"],
                2,
            )
            .is_empty(),
    );

    check(
        "a root that redirected to /3/ is the open tab, so nothing is duplicated after a session change",
        OpenBookAutoOpen::new()
            .next(
                Some("s2"),
                &sel(&["https://docs.python.org/"]),
                &["https://docs.python.org/3/"],
                2,
            )
            .is_empty()
            && OpenBookAutoOpen::new()
                .next(
                    Some("s2"),
                    &sel(&["https://docs.python.org/3/library/"]),
                    &["https://docs.python.org/3/library/index.html"],
                    2,
                )
                .is_empty(),
    );
    check(
        "another origin, a sibling path or a shorter path is not the open tab",
        OpenBookAutoOpen::new()
            .next(
                Some("s2"),
                &sel(&["https://docs.python.org/3/"]),
                &["https://docs.python.org.evil.example/3/"],
                2,
            )
            .len()
            == 1
            && OpenBookAutoOpen::new()
                .next(
                    Some("s2"),
                    &sel(&["https://docs.python.org/3/"]),
                    &["https://docs.python.org/3x/"],
                    2,
                )
                .len()
                == 1
            && OpenBookAutoOpen::new()
                .next(
                    Some("s2"),
                    &sel(&["https://docs.python.org/3/library/"]),
                    &["https://docs.python.org/3/"],
                    2,
                )
                .len()
                == 1,
    );

    let mut retry = OpenBookAutoOpen::new();
    check(
        "offered but not reported opened is offered again at the next renewal",
        retry.next(Some("s1"), &list, &[], 1).len() == 2
            && retry.next(Some("s1"), &list, &[], 1).len() == 2,
    );
    retry.mark_opened("s1", &list[0]);
    check(
        "after one is reported, only the other is offered",
        urls(&retry.next(Some("s1"), &list, &[], 1)) == [list[1].as_str().to_owned()],
    );
    retry.mark_opened("other", &list[1]);
    check(
        "a report for another session is ignored",
        retry.next(Some("s1"), &list, &[], 1).len() == 1,
    );
    let mut gone = OpenBookAutoOpen::new();
    gone.next(Some("s1"), &list, &[], 1);
    gone.reset();
    gone.mark_opened("s1", &list[0]);
    check(
        "a report after a reset is ignored",
        gone.next(Some("s1"), &list, &[], 1).len() == 2,
    );

    let ten_links: Vec<String> = (0..10)
        .map(|i| format!("https://s{i}.example/start"))
        .collect();
    let ten = sel(&ten_links.iter().map(String::as_str).collect::<Vec<_>>());
    let mut capped = OpenBookAutoOpen::new();
    let capped_open = go(&mut capped, "s1", &ten, &[], 1);
    check(
        "cap: with only the exam tab open, 7 pages open and the rest stay in the menu",
        capped_open.len() == 7 && urls(&capped_open) == urls(&ten[..7]) && open_book::MAX_TABS == 8,
    );
    check(
        "cap: the pages that did not fit are not opened later by themselves",
        go(&mut capped, "s1", &ten, &[], 1).is_empty(),
    );
    check(
        "cap: a full tab bar opens nothing",
        OpenBookAutoOpen::new()
            .next(Some("s1"), &ten, &[], 8)
            .is_empty(),
    );
    check(
        "cap: 5 tabs open leaves room for 3",
        OpenBookAutoOpen::new().next(Some("s1"), &ten, &[], 5).len() == 3,
    );
}

#[test]
fn query_pages() {
    let u = |x: &str| Url::parse(x).unwrap();
    check(
        "query: /view?id=2 is not 'already open' when a tab shows /view?id=1",
        !open_book::matches(
            &u("https://a.example/view?id=2"),
            &u("https://a.example/view?id=1"),
        ) && urls(&OpenBookAutoOpen::new().next(
            Some("q1"),
            &sel(&["https://a.example/view?id=1", "https://a.example/view?id=2"]),
            &["https://a.example/view?id=1"],
            2,
        )) == ["https://a.example/view?id=2"],
    );
    check(
        "query: the same path and query still deduplicates",
        open_book::matches(
            &u("https://a.example/view?id=1"),
            &u("https://a.example/view?id=1"),
        ) && OpenBookAutoOpen::new()
            .next(
                Some("q2"),
                &sel(&["https://a.example/view?id=1"]),
                &["https://a.example/view?id=1"],
                2,
            )
            .is_empty(),
    );
    check(
        "query: a query page is not matched by a deeper path or a query-less tab",
        !open_book::matches(
            &u("https://a.example/view?id=1"),
            &u("https://a.example/view/x?id=1"),
        ) && !open_book::matches(
            &u("https://a.example/view?id=1"),
            &u("https://a.example/view"),
        ),
    );
    let mut a = OpenBookAutoOpen::new();
    let first = sel(&["https://a.example/view?id=1"]);
    check(
        "query renewal: first list, tab already open",
        a.next(Some("q3"), &first, &["https://a.example/view?id=1"], 2)
            .is_empty(),
    );
    let both = sel(&["https://a.example/view?id=1", "https://a.example/view?id=2"]);
    let offered = a.next(Some("q3"), &both, &["https://a.example/view?id=1"], 2);
    check(
        "query renewal: adding ?id=2 opens it once",
        offered.len() == 1 && offered[0].as_str() == "https://a.example/view?id=2",
    );
    a.mark_opened("q3", &offered[0]);
    check(
        "query renewal: remembered after its tab exists",
        a.next(
            Some("q3"),
            &both,
            &["https://a.example/view?id=1", "https://a.example/view?id=2"],
            3,
        )
        .is_empty(),
    );
    check(
        "a page whose tab moved to another address is offered again",
        OpenBookAutoOpen::new()
            .next(
                Some("s2"),
                &sel(&["https://a.example/start"]),
                &["https://b.example/other"],
                2,
            )
            .len()
            == 1,
    );
}

#[test]
fn policy_limits_and_tab_close() {
    let mut secure = policy(true);
    refs(
        &mut secure,
        &["http://plain.example/a", "https://safe.example/a"],
        None,
        NOW + 300,
    );
    check(
        "an http page is refused when the start page is https",
        secure.approved_pages().len() == 1
            && hosts(&secure) == ["safe.example"]
            && !secure.allows("http://plain.example/a"),
    );
    let mut plain = policy(false);
    refs(
        &mut plain,
        &["http://plain.example/a", "https://safe.example/a"],
        None,
        NOW + 300,
    );
    check(
        "an http page is kept only when the start page itself is http (the Mac's rule)",
        plain.approved_pages().len() == 2 && plain.allows("http://plain.example/a"),
    );
    let many: Vec<String> = (0..70).map(|i| format!("https://r{i}.example")).collect();
    let many_refs: Vec<&str> = many.iter().map(String::as_str).collect();
    let mut p = policy(true);
    refs(
        &mut p,
        &["https://ok.example/a"],
        Some(&many_refs),
        NOW + 300,
    );
    check(
        "64 resource origins are taken, the rest ignored",
        p.allows_resource("https://r63.example/x") && !p.allows_resource("https://r64.example/x"),
    );
    let mut shrink = policy(true);
    refs(
        &mut shrink,
        &["https://a.example/x", "https://b.example/y"],
        None,
        NOW + 300,
    );
    let before = shrink.allows("https://b.example/y");
    refs(&mut shrink, &["https://a.example/x"], None, NOW + 300);
    let after = shrink.allows("https://b.example/y");
    refs(&mut shrink, &[], None, NOW + 300);
    check(
        "a removed page, and every page once the list is empty, is no longer allowed",
        before
            && !after
            && !shrink.allows("https://a.example/x")
            && shrink.approved_pages().is_empty(),
    );
}

#[test]
fn box_tab_chain() {
    check(
        "the Box app hosts are Box pages, nothing else is",
        bsi::is_box_page("https://duke.app.box.com/s/abc")
            && bsi::is_box_page("https://duke.box.com/")
            && !bsi::is_box_page("https://app.box.com/s/x")
            && !bsi::is_box_page("http://duke.box.com/"),
    );
    check(
        "the sign-in chain hosts are the Mac's (Duke SSO, Box SSO, Duo below duosecurity.com)",
        bsi::allows_sign_in("https://shib.oit.duke.edu/idp/profile/SAML2/Redirect/SSO")
            && bsi::allows_sign_in("https://sso.services.box.net/sp/x")
            && bsi::allows_sign_in("https://api-12ab.duosecurity.com/frame/web/v1/auth")
            && !bsi::allows_sign_in("https://duosecurity.com/")
            && !bsi::allows_sign_in("https://evilduosecurity.com/"),
    );
    check(
        "the account hosts on /login (and /sso/ping_federate, below)",
        bsi::allows_sign_in("https://duke.account.box.com/login?x=1")
            && bsi::allows_sign_in("https://account.box.com/login")
            && !bsi::allows_sign_in("https://account.box.com/settings")
            && !bsi::allows_sign_in("https://duke.account.box.com/"),
    );
    // The chain recorded 2026-11-16 from the live Duke Box.
    let chain = [
        "https://duke.account.box.com/login?redirect_url=%2Ffolder%2F0",
        "https://sso.services.box.net/sp/startSSO.ping?PartnerIdpId=urn:mace:incommon:duke.edu&TargetResource=https%3A%2F%2Fduke.account.box.com%2Fsso%2Fping_federate%3Ffrom%3Dbox%26redirect_url%3D%252Ffolder%252F0",
        "https://shib.oit.duke.edu/idp/authn/external?conversation=e1s1",
        "https://api-12ab.duosecurity.com/frame/web/v1/auth?tx=1",
        "https://sso.services.box.net/sp/ACS.saml2",
        "https://duke.account.box.com/sso/ping_federate?from=box&redirect_url=%2Ffolder%2F0",
    ];
    let mut cur = "https://duke.app.box.com/folder/0";
    let mut walk = true;
    for step in chain {
        walk &= bsi::allows_top_level(step, Some(cur))
            && bsi::allows_sign_in(step)
            && bsi::allows_subresource(step);
        cur = step;
    }
    check(
        "the recorded Duke Box chain, including the return to duke.account.box.com/sso/ping_federate, is allowed in a tab on the chain",
        walk && bsi::is_box_page("https://duke.app.box.com/folder/0")
            && bsi::allows_top_level(chain[5], None)
            && bsi::allows_top_level(chain[5], Some("about:blank")),
    );
    let bad = [
        "https://duke.account.box.com/folder/0",
        "https://duke.account.box.com/settings",
        "https://duke.account.box.com/sso/other",
        "https://duke.account.box.com/sso/ping_federate/../login%2e",
        "https://duke.account.box.com/sso/ping_federate/%2e%2e/settings",
        "https://account.box.com/sso/other",
        "https://duke.account.box.com.evil.com/sso/ping_federate",
        "https://duke.account.box.com.evil.com/login",
        "https://duke-account.box.com/sso/ping_federate",
        "http://duke.account.box.com/sso/ping_federate",
        "https://duke.account.box.com:8443/sso/ping_federate",
        "https://u@duke.account.box.com/sso/ping_federate",
        "https://app.box.com/sso/ping_federate",
        "https://duke.app.box.com.evil.com/sso/ping_federate",
    ];
    check(
        "the account hosts allow exactly /login and /sso/ping_federate, a tab off the chain gets nothing",
        bad.iter().all(|u| {
            !bsi::allows_sign_in(u)
                && !bsi::allows_top_level(u, Some("https://duke.account.box.com/login"))
                && !bsi::allows_subresource(u)
        }) && bsi::allows_sign_in("https://account.box.com/sso/ping_federate?from=box")
            && !bsi::allows_top_level(chain[5], Some("https://docs.python.org/"))
            && !bsi::allows_top_level(chain[5], Some("https://evil.example/")),
    );
    check(
        "https, the default port, no user name, no punycode, no hidden separators",
        !bsi::allows_sign_in("http://shib.oit.duke.edu/")
            && !bsi::allows_sign_in("https://shib.oit.duke.edu:8443/")
            && !bsi::allows_sign_in("https://u@shib.oit.duke.edu/")
            && !bsi::allows_sign_in("https://xn--shib-oit.duosecurity.com/")
            && !bsi::allows_sign_in("https://shib.oit.duke.edu/a%2fb")
            && !bsi::allows_sign_in("https://shib.oit.duke.edu//x"),
    );
    check(
        "other hosts are refused (also other Box hosts and the AI deny-list)",
        !bsi::allows_sign_in("https://app.box.com/login")
            && !bsi::allows_sign_in("https://chatgpt.com/")
            && !bsi::allows_sign_in("https://duke.app.box.com/s/x"),
    );
    check(
        "subresources add the Box asset hosts, never as a page",
        bsi::allows_subresource("https://cdn01.boxcdn.net/a.js")
            && bsi::allows_subresource("https://dl.boxcloud.com/x")
            && bsi::allows_subresource("https://shib.oit.duke.edu/a.css")
            && !bsi::allows_sign_in("https://cdn01.boxcdn.net/a.js")
            && !bsi::allows_subresource("https://boxcloud.com/x")
            && !bsi::allows_subresource("https://evil.example/x"),
    );
    check(
        "a sign-in step is allowed from a Box page, from the chain and from a blank tab",
        bsi::allows_top_level(
            "https://shib.oit.duke.edu/idp",
            Some("https://duke.app.box.com/s/abc"),
        ) && bsi::allows_top_level(
            "https://api-1.duosecurity.com/frame",
            Some("https://shib.oit.duke.edu/idp"),
        ) && bsi::allows_top_level("https://shib.oit.duke.edu/idp", None)
            && bsi::allows_top_level("https://shib.oit.duke.edu/idp", Some("about:blank")),
    );
    check(
        "once the tab is on another site the sign-in hosts are refused, and a non-chain target never passes",
        !bsi::allows_top_level(
            "https://shib.oit.duke.edu/idp",
            Some("https://docs.python.org/3/"),
        ) && !bsi::allows_top_level(
            "https://docs.python.org/3/",
            Some("https://duke.app.box.com/s/abc"),
        ),
    );
    check(
        "the account /login rule is the Mac's prefix rule",
        bsi::allows_sign_in("https://account.box.com/login/saml")
            && bsi::allows_sign_in("https://account.box.com/loginhelp")
            && !bsi::allows_sign_in("https://account.box.com/log"),
    );
}

#[test]
fn box_defaults_in_the_policy() {
    let mut defaults = policy(true);
    refs(
        &mut defaults,
        &[
            "https://oj.dukekunshan.edu.cn/",
            "https://shib.oit.duke.edu/",
            "https://duke.app.box.com/",
            "https://duke.box.com/",
        ],
        Some(&[
            "https://duke.account.box.com",
            "https://sso.services.box.net",
            "https://api.box.com",
            "https://cdn01.boxcdn.net",
            "https://*.boxcloud.com",
            "https://*.boxcdn.net",
        ]),
        NOW + 300,
    );
    check(
        "every default page is allowed for any path and host case",
        [
            "https://oj.dukekunshan.edu.cn/",
            "https://OJ.DukeKunshan.edu.cn/contest/x?a=1",
            "https://shib.oit.duke.edu/idp/profile/SAML2/Redirect/SSO",
            "https://SHIB.oit.duke.edu/x",
            "https://duke.app.box.com/folder/123",
            "https://DUKE.app.box.com/s/abcdefghij1234",
            "https://duke.box.com/",
            "https://duke.box.com/a/b/c",
        ]
        .iter()
        .all(|u| defaults.allows(u)),
    );
    check(
        "http, other ports and look-alike hosts are refused",
        ![
            "http://shib.oit.duke.edu/",
            "http://duke.box.com/",
            "https://duke.box.com:8443/",
            "https://shib.oit.duke.edu:444/x",
            "https://duke.box.com.evil.example/",
            "https://evilduke.box.com/",
            "https://box.com/",
            "https://app.box.com/",
            "https://other.app.box.com/",
            "https://oj.dukekunshan.edu.cn.evil.example/",
            "https://dukekunshan.edu.cn/",
        ]
        .iter()
        .any(|u| defaults.allows(u)),
    );
    check(
        "Box account and SSO hosts are never pages of their own",
        ![
            "https://duke.account.box.com/",
            "https://duke.account.box.com/login",
            "https://sso.services.box.net/",
            "https://sso.services.box.net/sp/acs",
        ]
        .iter()
        .any(|u| defaults.allows(u) || defaults.allows_frame(u) || defaults.allows_resource(u)),
    );
    let flow = [
        "https://duke.account.box.com/login?redirect_url=%2F",
        "https://sso.services.box.net/sp/startSSO.ping",
        "https://shib.oit.duke.edu/idp/profile/SAML2/Redirect/SSO?SAMLRequest=x",
        "https://api-1a2b3c.duosecurity.com/frame/web/v1/auth?tx=1",
        "https://sso.services.box.net/sp/ACS.saml2",
    ];
    let mut current = "https://duke.app.box.com/";
    let mut ok = true;
    for step in flow {
        ok &= defaults.allows_box_sign_in(step) && bsi::allows_top_level(step, Some(current));
        current = step;
    }
    check(
        "the Box login flow (Box, Duke, Duo and back) is open in a Box tab",
        ok,
    );
    check(
        "embedded content of the login flows loads in a Box tab",
        [
            "https://api-1a2b3c.duosecurity.com/frame/web/v1/auth",
            "https://shib.oit.duke.edu/idp/x",
            "https://sso.services.box.net/sp/x",
            "https://cdn01.boxcdn.net/a.js",
            "https://static.boxcdn.net/fonts/x.woff2",
            "https://public.boxcloud.com/x",
            "https://dl.boxcloud.com/x",
            "https://api.box.com/2.0/x",
        ]
        .iter()
        .all(|u| defaults.allows_box_subresource(u)),
    );
    check(
        "boxcdn.net is not widened past Box's own base",
        ![
            "https://boxcdn.net/x",
            "https://boxcdn.net.evil.example/x",
            "https://evilboxcdn.net/x",
            "http://static.boxcdn.net/x",
        ]
        .iter()
        .any(|u| defaults.allows_box_subresource(u)),
    );
    check(
        "boxcdn.net as a plain list resource is dropped (Box tabs only)",
        bsi::is_chain_resource(Some("https://*.boxcdn.net"))
            && !defaults.allows_resource("https://static.boxcdn.net/x.js"),
    );
    let mut bp = policy(true);
    refs(
        &mut bp,
        &[
            "https://duke.app.box.com/s/abc123",
            "https://docs.python.org/3/",
        ],
        None,
        NOW + 300,
    );
    check(
        "a tab starts as a Box tab only on an approved Box link",
        bp.is_box_start("https://duke.app.box.com/s/abc123")
            && !bp.is_box_start("https://docs.python.org/3/")
            && !bp.is_box_start("https://duke.app.box.com/other"),
    );
    check(
        "the page rules alone still refuse the sign-in hosts (the exam tab and other tabs never get them)",
        !bp.allows("https://shib.oit.duke.edu/idp")
            && !bp.allows_main_navigation("https://shib.oit.duke.edu/idp")
            && !bp.allows_frame("https://api-1.duosecurity.com/frame"),
    );
    check(
        "the Box-tab rule opens the chain while approved pages exist",
        bp.allows_box_sign_in("https://shib.oit.duke.edu/idp")
            && bp.allows_box_subresource("https://e3.boxcdn.net/x.js"),
    );
    let mut none = policy(true);
    refs(&mut none, &[], None, NOW + 300);
    let mut expired = policy(true);
    refs(
        &mut expired,
        &["https://duke.app.box.com/s/abc123"],
        None,
        NOW - 1,
    );
    check(
        "nothing without approved pages or after expiry",
        !none.allows_box_sign_in("https://shib.oit.duke.edu/idp")
            && !expired.allows_box_sign_in("https://shib.oit.duke.edu/idp"),
    );
    check(
        "webview: one argument string turns off translation and the touchpad overscroll navigation",
        webview::STANDARD.contains("Translate")
            && webview::STANDARD.contains("TouchpadOverscrollHistoryNavigation")
            && webview::STANDARD.starts_with("--disable-features="),
    );
}
