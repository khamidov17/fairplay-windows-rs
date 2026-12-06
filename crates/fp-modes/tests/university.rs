//! Port of the UniversityBrowserPolicy / SiteDenyList parts of NativeLockTests.cs, GatewayAssetsTests.cs and
//! ClockTests.cs.

mod common;
use common::{NOW, check, fake_clock, hosts, pol, policy, s};
use fp_modes::box_sign_in as bsi;
use fp_modes::site_deny;
use fp_modes::university::*;

#[test]
fn box_chain_resources() {
    for raw in [
        "https://api.box.com",
        "https://api.box.com:443",
        "https://API.box.com.",
        "api.box.com",
        "https://*.boxcloud.com",
        "https://duke.account.box.com/",
        "https://cdn01.boxcdn.net",
        "https://*.boxcdn.net",
        "https://static.boxcdn.net",
        "https://sso.services.box.net",
        "https://x.boxcloud.com",
        "https://duke.box.com",
        "https://duke.app.box.com:443/",
    ] {
        check(
            &format!("box chain resource dropped: {raw}"),
            bsi::is_chain_resource(Some(raw)),
        );
    }
    check(
        "Duke SSO, Duo and ordinary hosts are not chain resources",
        !bsi::is_chain_resource(Some("https://shib.oit.duke.edu"))
            && !bsi::is_chain_resource(Some("https://*.duosecurity.com"))
            && !bsi::is_chain_resource(Some("https://cdn.example.org"))
            && !bsi::is_chain_resource(Some("https://evilboxcloud.com"))
            && !bsi::is_chain_resource(None),
    );
    let p = pol(
        &["https://ok.example/course"],
        Some(&[
            "https://api.box.com",
            "https://duke.account.box.com",
            "https://*.boxcloud.com",
            "https://cdn01.boxcdn.net:443",
            "https://shib.oit.duke.edu",
            "https://*.duosecurity.com",
            "https://cdn.example.org",
        ]),
    );
    check(
        "a list's Box hosts never become resources of other tabs",
        !p.allows_resource("https://api.box.com/x")
            && !p.allows_resource("https://duke.account.box.com/login")
            && !p.allows_resource("https://a.boxcloud.com/x")
            && !p.allows_resource("https://cdn01.boxcdn.net/x"),
    );
    check(
        "Duke SSO, Duo and other resources keep working as before",
        p.allows_resource("https://shib.oit.duke.edu/x")
            && p.allows_resource("https://api-1.duosecurity.com/frame")
            && p.allows_resource("https://cdn.example.org/x"),
    );
}

#[test]
fn open_book_entries_and_resources() {
    let mixed = pol(
        &[
            "Allowed Page https://title.example/a",
            "https://ok.example/course",
            "*.cppreference.com",
            "https://user:pw@evil.example/x",
            "ftp://files.example/",
            "",
            "   ",
            "https://also-ok.example/",
            "javascript:alert(1)",
            "https://nodot/",
        ],
        None,
    );
    check(
        "an invalid entry is skipped on its own and the others stay",
        hosts(&mixed) == ["ok.example", "also-ok.example"]
            && mixed.allows("https://ok.example/course/x")
            && mixed.allows("https://also-ok.example/anything"),
    );
    check(
        "a 'Title URL' line or a wildcard never widens access",
        !mixed.allows("https://title.example/a")
            && !mixed.allows("https://en.cppreference.com/")
            && !mixed.allows("https://cppreference.com/")
            && !mixed.allows("https://evil.example/x"),
    );
    check(
        "a wildcard that reaches a denied domain is denied by the server's rule too",
        site_deny::entry_denied("*.google.com")
            && site_deny::entry_denied("*.github.com")
            && site_deny::entry_denied("*.box.com")
            && !site_deny::entry_denied("*.cppreference.com")
            && site_deny::entry_denied("chatgpt.com"),
    );
    let denied = pol(
        &[
            "https://chatgpt.com/",
            "https://www.chatgpt.com/x",
            "https://gemini.google.com/app",
            "https://github.com/foo",
            "https://app.box.com/s/x",
            "https://web.whatsapp.com/",
            "https://docs.github.com/en",
            "https://duke.app.box.com/s/x",
            "https://scholar.google.com/",
            "https://claude.ai/",
        ],
        None,
    );
    check(
        "a denied host is refused even though the signed list names it",
        !denied.allows("https://chatgpt.com/")
            && !denied.allows("https://www.chatgpt.com/x")
            && !denied.allows("https://gemini.google.com/app")
            && !denied.allows("https://github.com/foo")
            && !denied.allows("https://app.box.com/s/x")
            && !denied.allows("https://web.whatsapp.com/")
            && !denied.allows("https://claude.ai/")
            && !denied.allows_resource("https://chatgpt.com/x.js"),
    );
    check(
        "subdomains of an exact-only host and the server's exceptions stay possible",
        denied.allows("https://docs.github.com/en")
            && denied.allows("https://duke.app.box.com/s/x")
            && denied.allows("https://scholar.google.com/")
            && hosts(&denied) == ["docs.github.com", "duke.app.box.com", "scholar.google.com"],
    );
    check(
        "the deny list covers the server's hosts (AI, messaging, sharing)",
        site_deny::host_denied("deepseek.com")
            && site_deny::host_denied("t.me")
            && site_deny::host_denied("quillbot.com")
            && site_deny::host_denied("a.b.dropbox.com")
            && !site_deny::host_denied("python.org")
            && !site_deny::host_denied("notnotion.so")
            && !site_deny::host_denied(""),
    );

    let open = pol(
        &["https://ok.example/course"],
        Some(&[
            "https://cdn.example",
            "https://fonts.example:8443",
            "http://insecure.example",
            "https://cdn2.example/path",
            "https://u:p@cdn3.example",
            "https://chatgpt.com",
            "*.wild.example",
            "https://cdn4.example?q=1",
            "not a url",
        ]),
    );
    check(
        "an origin listed as a resource loads subresources and frames but never navigates",
        open.allows_resource("https://cdn.example/lib.js")
            && open.allows_resource("https://fonts.example:8443/f.woff2")
            && open.allows_frame("https://cdn.example/embed")
            && !open.allows("https://cdn.example/")
            && !open.allows("https://cdn.example/lib.js")
            && !open.allows_main_navigation("https://cdn.example/")
            && !open.allows_institution("https://cdn.example/"),
    );
    check(
        "only well-formed https origins count, one by one",
        !open.allows_resource("http://insecure.example/x")
            && !open.allows_resource("https://cdn2.example/x")
            && !open.allows_resource("https://cdn3.example/x")
            && !open.allows_resource("https://chatgpt.com/x")
            && !open.allows_resource("https://cdn4.example/x")
            && !open.allows_resource("https://fonts.example/x")
            && !open.allows_resource("https://other.example/x"),
    );
    check(
        "resources are ignored with no approved page, so an empty list is today's lock",
        !pol(&[], Some(&["https://cdn.example"])).allows_resource("https://cdn.example/lib.js")
            && !pol(&["Title https://x.example"], Some(&["https://cdn.example"]))
                .allows_resource("https://cdn.example/lib.js"),
    );
    check(
        "the approved page's own origin still loads, and a payload without resources works",
        pol(&["https://ok.example/course"], None).allows_resource("https://ok.example/app.js")
            && !pol(&["https://ok.example/course"], None).allows_frame("https://cdn.example/embed"),
    );
    let mut expired = policy(true);
    expired.set_references(
        &s(&["https://ok.example/course"]),
        NOW - 1,
        Some(&s(&["https://cdn.example"])),
    );
    check(
        "resources expire with the approval",
        !expired.allows_resource("https://cdn.example/x")
            && !expired.allows_frame("https://cdn.example/x")
            && expired.approved_pages().is_empty(),
    );
}

#[test]
fn wildcard_resources() {
    let wild = pol(
        &["https://ok.example/course"],
        Some(&[
            "https://*.duosecurity.com",
            "https://*.cdn-res.example",
            "https://*.com",
            "https://*.co.uk",
            "https://*.github.io",
            "https://*.edu.cn",
            "https://*.bad.example:8443",
            "https://*.bad2.example/path",
            "https://*.bad3.example?x=1",
            "http://*.bad4.example",
            "https://*.*.bad5.example",
            "https://a*.bad6.example",
            "https://*bad7.example",
            "https://*.",
            "https://*.single",
            "https://*.chatgpt.com",
            "https://*.box.com",
            "https://*.ok-res.example",
        ]),
    );
    check(
        "https://*.suffix covers subdomains for subresources and frames",
        wild.allows_resource("https://api-1.duosecurity.com/frame")
            && wild.allows_frame("https://a.b.duosecurity.com/prompt")
            && wild.allows_resource("https://app.cdn-res.example/preview.js")
            && wild.allows_resource("https://x.ok-res.example/a"),
    );
    check(
        "never the apex, another suffix, another port or plain http",
        !wild.allows_resource("https://duosecurity.com/x")
            && !wild.allows_resource("https://evilduosecurity.com/x")
            && !wild.allows_resource("https://a.duosecurity.com.evil.example/x")
            && !wild.allows_resource("https://a.duosecurity.com:8443/x")
            && !wild.allows_resource("http://a.duosecurity.com/x")
            && !wild.allows_resource("https://u:p@a.duosecurity.com/x"),
    );
    check(
        "never top-level navigation, never the main tab, never an institution",
        !wild.allows("https://api.duosecurity.com/")
            && !wild.allows_main_navigation("https://api.duosecurity.com/")
            && !wild.allows_institution("https://api.duosecurity.com/")
            && !wild.allows("https://app.cdn-res.example/"),
    );
    check(
        "a wildcard is not accepted in sites",
        !pol(&["https://*.duosecurity.com/"], None).allows("https://a.duosecurity.com/")
            && pol(&["https://*.duosecurity.com/", "https://ok.example/"], None)
                .approved_pages()
                .len()
                == 1,
    );
    check(
        "a public suffix is refused (com, co.uk, github.io, edu.cn)",
        !wild.allows_resource("https://anything.com/x")
            && !wild.allows_resource("https://a.co.uk/x")
            && !wild.allows_resource("https://me.github.io/x")
            && !wild.allows_resource("https://a.edu.cn/x")
            && [
                "https://*.com",
                "https://*.org",
                "https://*.edu",
                "https://*.gov",
                "https://*.io",
                "https://*.com.cn",
            ]
            .iter()
            .all(|x| parse_pattern(x).is_none()),
    );
    check(
        "malformed patterns are refused one by one",
        [
            "https://*.bad.example:8443",
            "https://*.bad2.example/path",
            "https://*.bad3.example?x=1",
            "http://*.bad4.example",
            "https://*.*.bad5.example",
            "https://a*.bad6.example",
            "https://*bad7.example",
            "https://*.",
            "https://*.single",
            "https://*.bad.example#f",
            "https://u@*.bad.example",
            "*.bad.example",
            "https://*.-bad.example",
            "https://*.bad .example",
        ]
        .iter()
        .all(|x| parse_pattern(x).is_none())
            && parse_pattern("https://*.Duosecurity.com").as_deref() == Some("duosecurity.com"),
    );
    let ms = pol(
        &["https://ok.example/"],
        Some(&["https://*.cloud.microsoft"]),
    );
    check(
        "a denied host is blocked even though an allowed wildcard covers it",
        !wild.allows_resource("https://chatgpt.com/x")
            && !wild.allows_resource("https://api.chatgpt.com/x")
            && !wild.allows_resource("https://app.box.com/x")
            && !wild.allows_resource("https://x.box.com/x")
            && !ms.allows_resource("https://teams.cloud.microsoft/x")
            && !ms.allows_resource("https://m365.cloud.microsoft/x")
            && ms.allows_resource("https://static.cloud.microsoft/x")
            && parse_pattern("https://*.google.com").is_none(),
    );
    check(
        "other hosts under a wildcard still follow the deny-list",
        pol(&["https://ok.example/"], Some(&["https://*.example.org"]))
            .allows_resource("https://cdn.example.org/x")
            && !pol(
                &["https://ok.example/"],
                Some(&["https://*.sharepoint.com"]),
            )
            .allows_resource("https://x.sharepoint.com/f"),
    );
    check(
        "no wildcard counts without an approved page",
        !pol(&[], Some(&["https://*.duosecurity.com"]))
            .allows_resource("https://a.duosecurity.com/x"),
    );
    let mut expiring = policy(true);
    expiring.set_references(
        &s(&["https://ok.example/"]),
        NOW - 1,
        Some(&s(&["https://*.duosecurity.com"])),
    );
    check(
        "an expired approval allows none",
        !expiring.allows_resource("https://a.duosecurity.com/x")
            && !expiring.allows_frame("https://a.duosecurity.com/x"),
    );
    let many: Vec<String> = (0..70).map(|i| format!("https://*.w{i}.example")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    let capped = pol(&["https://ok.example/"], Some(&many));
    check(
        "the 64 cap (the Mac's) covers patterns too",
        capped.allows_resource("https://a.w63.example/x")
            && !capped.allows_resource("https://a.w64.example/x"),
    );
    let mixed = pol(
        &["https://ok.example/"],
        Some(&["https://cdn.example", "https://*.duosecurity.com"]),
    );
    check(
        "exact origins and patterns work together",
        mixed.allows_resource("https://cdn.example/a")
            && mixed.allows_resource("https://a.duosecurity.com/b"),
    );

    let p = pol(
        &["https://ok.example/course"],
        Some(&["https://cdn.example"]),
    );
    check(
        "the main DKU OJ tab refuses an approved site, a tab accepts it",
        !p.allows_main_navigation("https://ok.example/course")
            && p.allows("https://ok.example/course")
            && p.allows_main_navigation("https://10.200.31.64:8443/contests/")
            && !p.allows_main_navigation("https://cdn.example/")
            && !p.allows_main_navigation("https://example.com/"),
    );
    check(
        "with no list it is exactly today's policy",
        !pol(&[], None).allows("https://ok.example/course")
            && pol(&[], None).allows("https://10.200.31.64:8443/x"),
    );
    let many_sites: Vec<String> = (0..40)
        .map(|i| format!("https://site{i}.example/"))
        .collect();
    let many_sites: Vec<&str> = many_sites.iter().map(String::as_str).collect();
    let m = pol(&many_sites, None);
    check(
        "the first 32 are approved and the rest ignored",
        m.approved_pages().len() == 32
            && m.allows("https://site31.example/")
            && !m.allows("https://site32.example/"),
    );
}

#[test]
fn review_fixes() {
    let suffixes = [
        "deepl.com",
        "duckduckgo.com",
        "kagi.com",
        "qwen.ai",
        "tongyi.com",
        "z.ai",
        "metaso.cn",
        "kimi.ai",
        "manus.im",
        "felo.ai",
        "msn.com",
        "github.dev",
        "vscode.dev",
        "replit.com",
        "codepen.io",
        "jsfiddle.net",
        "ideone.com",
        "onlinegdb.com",
        "godbolt.org",
        "rentry.co",
        "dpaste.org",
        "file.io",
        "gofile.io",
        "catbox.moe",
        "notion.com",
        "icloud.com",
        "proton.me",
        "outlook.office365.com",
        "teams.cloud.microsoft",
        "m365.cloud.microsoft",
        "zoom.us",
        "reddit.com",
        "chegg.com",
        "wolframalpha.com",
        "grammarly.com",
        "alipan.com",
        "quark.cn",
    ];
    check(
        "every new suffix rule refuses the host and its subdomains",
        suffixes.iter().all(|d| {
            site_deny::host_denied(d)
                && site_deny::host_denied(&format!("www.{d}"))
                && site_deny::host_denied(&format!("a.b.{d}"))
        }),
    );
    check(
        "a suffix rule is not a substring rule",
        !site_deny::host_denied("notreddit.com")
            && !site_deny::host_denied("myzoom.us")
            && !site_deny::host_denied("z.ai.example"),
    );
    check(
        "the exact hosts are refused",
        [
            "www.google.com",
            "google.com",
            "translate.google.com",
            "meet.google.com",
            "search.brave.com",
        ]
        .iter()
        .all(|h| site_deny::host_denied(h)),
    );
    check(
        "their other subdomains stay possible (scholar, developers, brave.com)",
        !site_deny::host_denied("scholar.google.com")
            && !site_deny::host_denied("developers.google.com")
            && !site_deny::host_denied("brave.com")
            && !site_deny::host_denied("a.search.brave.com"),
    );
    check(
        "the existing entries and the Box exceptions are kept",
        site_deny::host_denied("chatgpt.com")
            && site_deny::host_denied("github.com")
            && site_deny::host_denied("app.box.com")
            && !site_deny::host_denied("duke.box.com")
            && !site_deny::host_denied("duke.app.box.com")
            && !site_deny::host_denied("docs.github.com"),
    );
    check(
        "a wildcard entry that reaches one of the new exact hosts is denied",
        site_deny::entry_denied("*.google.com")
            && site_deny::entry_denied("*.brave.com")
            && !site_deny::entry_denied("*.example.org"),
    );
    let pages = pol(
        &[
            "https://deepl.com/",
            "https://www.google.com/",
            "https://zoom.us/j",
            "https://scholar.google.com/",
            "https://python.org/",
        ],
        None,
    );
    check(
        "signed pages on the new hosts are refused, the rest kept",
        hosts(&pages) == ["scholar.google.com", "python.org"],
    );
    for x in [
        "https://*.box.com",
        "https://*.dropbox.com",
        "https://*.app.box.com",
        "https://*.sharepoint.com",
        "https://*.notion.so",
    ] {
        check(
            &format!("wildcard {x} is refused (only exact exception hosts pass the deny-list)"),
            parse_pattern(x).is_none(),
        );
    }
    check(
        "a pattern under a Duke exception host is allowed but its subdomains still follow the deny-list",
        parse_pattern("https://*.duke.box.com").as_deref() == Some("duke.box.com")
            && !pol(&["https://ok.example/"], Some(&["https://*.duke.box.com"]))
                .allows_resource("https://x.duke.box.com/y"),
    );
    let added = [
        "s3.amazonaws.com",
        "vercel.app",
        "netlify.app",
        "pages.dev",
        "workers.dev",
        "wordpress.com",
        "githubusercontent.com",
        "gitlab.io",
        "onrender.com",
        "fly.dev",
        "replit.dev",
        "r2.dev",
        "hf.space",
        "blogspot.com",
        "web.app",
        "firebaseapp.com",
        "herokuapp.com",
        "azurewebsites.net",
        "cloudfront.net",
        "notion.site",
        "glitch.me",
        "repl.co",
    ];
    check(
        "every shared-hosting suffix is refused as a wildcard",
        added
            .iter()
            .all(|d| parse_pattern(&format!("https://*.{d}")).is_none()),
    );
    check(
        "a name under one is not a public suffix itself",
        parse_pattern("https://*.mycdn.cloudfront.net").as_deref() == Some("mycdn.cloudfront.net")
            && parse_pattern("https://*.duosecurity.com").as_deref() == Some("duosecurity.com"),
    );
}

#[test]
fn path_rule_and_suffix_list() {
    check(
        "an entry with a trailing slash covers the path with and without it and everything under",
        path_covers("/docs/", "/docs")
            && path_covers("/docs/", "/docs/")
            && path_covers("/docs/", "/docs/a/b"),
    );
    check(
        "an entry without one covers that exact path and everything under path/",
        path_covers("/docs", "/docs")
            && path_covers("/docs", "/docs/")
            && path_covers("/docs", "/docs/a"),
    );
    check(
        "never a sibling or a parent",
        !path_covers("/docs/", "/docs2")
            && !path_covers("/docs", "/docs2")
            && !path_covers("/docs/", "/")
            && !path_covers("/docs/a/", "/docs")
            && !path_covers("/docs", "/doc")
            && !path_covers("/docs/", "/other/docs"),
    );
    check(
        "the root entry covers everything",
        path_covers("/", "/anything/at/all"),
    );
    let p = pol(
        &["https://x.example/docs/", "https://y.example/guide"],
        None,
    );
    check(
        "the policy applies it (docs without the slash is allowed for docs/)",
        p.allows("https://x.example/docs")
            && p.allows("https://x.example/docs/")
            && p.allows("https://x.example/docs/a/b")
            && !p.allows("https://x.example/docs2")
            && p.allows("https://y.example/guide")
            && p.allows("https://y.example/guide/ch1")
            && !p.allows("https://y.example/guides"),
    );
    let server = [
        "com",
        "net",
        "org",
        "edu",
        "gov",
        "mil",
        "int",
        "info",
        "biz",
        "io",
        "app",
        "dev",
        "page",
        "site",
        "online",
        "xyz",
        "me",
        "co",
        "ai",
        "cn",
        "uk",
        "us",
        "eu",
        "de",
        "ru",
        "uz",
        "jp",
        "ac",
        "co.uk",
        "org.uk",
        "ac.uk",
        "gov.uk",
        "me.uk",
        "com.cn",
        "net.cn",
        "org.cn",
        "edu.cn",
        "gov.cn",
        "ac.cn",
        "com.au",
        "edu.au",
        "org.au",
        "net.au",
        "co.jp",
        "ac.jp",
        "co.kr",
        "ac.kr",
        "co.in",
        "ac.in",
        "com.br",
        "com.mx",
        "co.nz",
        "co.za",
        "edu.uz",
        "com.uz",
        "com.hk",
        "edu.tw",
        "github.io",
        "githubusercontent.com",
        "github.com",
        "gitlab.io",
        "gitlab.com",
        "bitbucket.io",
        "vercel.app",
        "now.sh",
        "netlify.app",
        "netlify.com",
        "pages.dev",
        "workers.dev",
        "web.app",
        "firebaseapp.com",
        "herokuapp.com",
        "blogspot.com",
        "wordpress.com",
        "glitch.me",
        "replit.app",
        "replit.dev",
        "repl.co",
        "onrender.com",
        "fly.dev",
        "azurewebsites.net",
        "azurestaticapps.net",
        "cloudfront.net",
        "amazonaws.com",
        "appspot.com",
        "wixsite.com",
        "weebly.com",
        "notion.site",
        "carrd.co",
        "surge.sh",
        "neocities.org",
        "codepen.io",
        "jsfiddle.net",
        "stackblitz.io",
        "codesandbox.io",
        "ngrok.io",
        "ngrok-free.app",
        "trycloudflare.com",
        "google.com",
        "googleusercontent.com",
        "sites.google.com",
        "docs.google.com",
        "translate.goog",
        "s3.amazonaws.com",
        "r2.dev",
        "hf.space",
    ];
    check(
        "every entry of the server's lists is refused as a wildcard base",
        server
            .iter()
            .all(|d| is_shared_suffix(d) && parse_pattern(&format!("https://*.{d}")).is_none()),
    );
    check(
        "the country second levels and Blogger domains are refused too",
        is_shared_suffix("com.sg")
            && is_shared_suffix("edu.pk")
            && is_shared_suffix("blogspot.co.uk")
            && is_shared_suffix("com")
            && !is_shared_suffix("duosecurity.com")
            && !is_shared_suffix("mycdn.example.org"),
    );
    let mut sorted = SHARED_SUFFIX_LIST.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    check(
        "there is ONE constant, sorted and without duplicates",
        SHARED_SUFFIX_LIST.len() > 100 && sorted == SHARED_SUFFIX_LIST,
    );
    for suffix in [
        "google.com",
        "www.google.com",
        "translate.google.com",
        "meet.google.com",
        "brave.com",
        "search.brave.com",
        "github.com",
        "www.github.com",
    ] {
        check(
            &format!(
                "wildcard https://*.{suffix} is refused (equals or is a parent of an exact deny host)"
            ),
            parse_pattern(&format!("https://*.{suffix}")).is_none()
                && site_deny::wildcard_reaches_exact(suffix),
        );
    }
    check(
        "an unrelated suffix and a deeper name under a denied exact host's sibling still work",
        !site_deny::wildcard_reaches_exact("duosecurity.com")
            && !site_deny::wildcard_reaches_exact("scholar.google.com")
            && !site_deny::wildcard_reaches_exact("docs.github.com")
            && parse_pattern("https://*.scholar.google.com").as_deref()
                == Some("scholar.google.com"),
    );
}

#[test]
fn assets_and_downloads_origin() {
    let mut closed = policy(true);
    closed.set_assets(Some(&s(&[
        "https://cdn.jsdelivr.net",
        "https://fonts.gstatic.com:443",
        "https://cdnjs.cloudflare.com",
    ])));
    check(
        "a closed-book exam (no sites) allows the OJ's CDNs for subresources",
        closed.allows_resource("https://cdn.jsdelivr.net/npm/mathjax/es5/tex-mml-chtml.js")
            && closed.allows_resource("https://fonts.gstatic.com/s/x.woff2")
            && closed.allows_resource("https://cdnjs.cloudflare.com/ajax/libs/ace/1.4/ace.js"),
    );
    check(
        "but never as a page, a frame, in the main tab or as the institution",
        !closed.allows("https://cdn.jsdelivr.net/")
            && !closed.allows("https://cdn.jsdelivr.net/npm/x")
            && !closed.allows_frame("https://cdn.jsdelivr.net/embed")
            && !closed.allows_main_navigation("https://cdn.jsdelivr.net/")
            && !closed.allows_institution("https://cdn.jsdelivr.net/")
            && closed.approved_pages().is_empty(),
    );
    check(
        "only the exact origin (not a sibling, a subdomain, another port or http)",
        !closed.allows_resource("https://evil.jsdelivr.net/x")
            && !closed.allows_resource("https://jsdelivr.net/x")
            && !closed.allows_resource("http://cdn.jsdelivr.net/x")
            && !closed.allows_resource("https://cdn.jsdelivr.net:8443/x")
            && !closed.allows_resource("https://other.example/x"),
    );
    let mut mixed = policy(true);
    mixed.set_assets(Some(&s(&[
        "https://chatgpt.com",
        "https://api.chatgpt.com",
        "https://web.whatsapp.com",
        "https://cdn.ok.example",
        "http://insecure.example",
        "https://u:p@auth.example",
        "https://path.example/x",
        "https://*.wild.example",
        "https://UPPER.example",
        "not a url",
        "https://dropbox.com",
        "https://www.google.com",
    ])));
    check(
        "a denied host is dropped alone (the deny-list always wins) and so is every malformed entry",
        mixed.allows_resource("https://cdn.ok.example/x")
            && !mixed.allows_resource("https://chatgpt.com/x.js")
            && !mixed.allows_resource("https://api.chatgpt.com/x.js")
            && !mixed.allows_resource("https://web.whatsapp.com/x")
            && !mixed.allows_resource("https://dropbox.com/x")
            && !mixed.allows_resource("https://www.google.com/x")
            && !mixed.allows_resource("http://insecure.example/x")
            && !mixed.allows_resource("https://auth.example/x")
            && !mixed.allows_resource("https://path.example/x")
            && !mixed.allows_resource("https://upper.example/x"),
    );
    check(
        "absent means none (today's lock unchanged)",
        !policy(true).allows_resource("https://cdn.jsdelivr.net/x"),
    );
    closed.set_assets(None);
    check(
        "a newer context without the key clears them",
        !closed.allows_resource("https://cdn.jsdelivr.net/x"),
    );
    let mut many = policy(true);
    let list: Vec<String> = (0..20).map(|i| format!("https://cdn{i}.example")).collect();
    many.set_assets(Some(&list));
    check(
        "at most 16 are taken",
        many.allows_resource("https://cdn15.example/x")
            && !many.allows_resource("https://cdn16.example/x")
            && MAX_ASSETS == 16,
    );
    let mut both = policy(true);
    both.set_assets(Some(&s(&["https://cdn.ok.example"])));
    both.set_references(&s(&["https://ref.example/docs"]), NOW - 1, None);
    check(
        "independent of the sites and their expiry",
        both.allows_resource("https://cdn.ok.example/x")
            && !both.allows_resource("https://ref.example/x"),
    );
    both.set_references(&[], NOW + 60, Some(&s(&["https://res.example"])));
    check(
        "and of the resources (which still need a page)",
        both.allows_resource("https://cdn.ok.example/x")
            && !both.allows_resource("https://res.example/x"),
    );
}

#[test]
fn gateway_assets_and_subresources() {
    let mut p = policy(true);
    let cdn = "https://cdn.example.org/lib.js";
    check("CDN blocked before SetAssets", !p.allows_resource(cdn));
    p.set_assets(Some(&s(&["https://cdn.example.org"])));
    check("CDN allowed after SetAssets", p.allows_resource(cdn));
    check(
        "CDN never navigates",
        !p.allows(cdn) && !p.allows_main_navigation(cdn),
    );
    p.set_assets(None);
    check("null clears the list", !p.allows_resource(cdn));
    let oj = Some("https://10.200.31.64:8443/problem/a");
    check(
        "any host loads from an OJ page",
        p.allows_subresource(cdn, oj)
            && p.allows_subresource("http://other.example/x.png", oj)
            && p.allows_subresource("https://fonts.example:9443/f.woff2", oj),
    );
    check(
        "the deny-list still wins on an OJ page",
        !p.allows_subresource("https://chatgpt.com/x.js", oj)
            && !p.allows_subresource("https://api.chatgpt.com/x.js", oj),
    );
    check(
        "a page that is not on the OJ keeps the old rule",
        !p.allows_subresource(cdn, Some("https://example.com/"))
            && !p.allows_subresource(cdn, None)
            && p.allows_subresource(
                "https://10.200.31.64:8443/a.js",
                Some("https://example.com/"),
            ),
    );
    let local = [
        "http://127.0.0.1:8888/a.png",
        "http://127.1.2.3/a",
        "http://localhost:3000/x",
        "http://[::1]:8080/x",
        "http://10.0.0.5/x",
        "http://172.16.0.1/x",
        "http://172.31.255.1/x",
        "http://192.168.1.2/x",
        "http://169.254.169.254/x",
        "http://[fd12::1]/x",
        "http://[fe80::1]/x",
        "http://printer.local/x",
        "http://a.internal/x",
        "http://nas.lan/x",
        "http://jupyter/x",
        "http://[::ffff:127.0.0.1]/x",
    ];
    check(
        "loopback, private, link-local and local names are refused from an OJ page",
        local.iter().all(|u| !p.allows_subresource(u, oj)),
    );
    check(
        "public hosts next to the private ranges still load",
        p.allows_subresource("http://172.32.0.1/x", oj)
            && p.allows_subresource("http://192.169.1.1/x", oj)
            && p.allows_subresource("http://8.8.8.8/x", oj),
    );
    check(
        "the OJ's own host loads on any port",
        p.allows_subresource("http://10.200.31.64:9000/x.png", oj)
            && p.allows_subresource("https://10.200.31.64:8443/x.png", oj),
    );
    check(
        "text that is not a URL is refused",
        !p.allows_subresource("not a url", oj),
    );
    check("empty is refused", !p.allows_subresource("", oj));
    check(
        "ftp is refused",
        !p.allows_subresource("ftp://x.example/a", oj),
    );
    check(
        "userinfo is refused",
        !p.allows_subresource("https://user@cdn.example.org/a.js", oj),
    );
    check(
        "trailing-dot deny-listed host is refused",
        !p.allows_subresource("https://chatgpt.com./a.js", oj),
    );
    check(
        "trailing-dot ordinary host is refused",
        !p.allows_subresource("https://cdn.example.org./a.js", oj),
    );
    check(
        "trailing-dot localhost is refused",
        !p.allows_subresource("http://localhost./a", oj),
    );
    let mut r = policy(true);
    r.set_assets(Some(&s(&["https://assets.example.org"])));
    check(
        "an asset origin is still allowed",
        r.allows_subresource("https://assets.example.org/a.js", oj),
    );
    check(
        "gateway: https :8443 is the institution",
        p.allows_institution("https://10.200.31.64:8443/problem/a"),
    );
    check(
        "gateway: http port 80 is not the institution on the gateway",
        !p.allows_institution("http://10.200.31.64/problem/a"),
    );
    let plain = policy(false);
    check(
        "plain transport: http port 80 and https 443 are the institution, 8443 is not",
        plain.allows_institution("http://10.200.31.64/problem/a")
            && plain.allows_institution("https://10.200.31.64/problem/a")
            && !plain.allows_institution("https://10.200.31.64:8443/x")
            && !plain.allows_institution("http://10.200.31.64:8080/x"),
    );
    let mut approved = policy(true);
    approved.set_references(&s(&["https://docs.python.org/3/"]), NOW + 300, None);
    check(
        "approved site: main navigation refused, normal Allows true",
        !approved.allows_main_navigation("https://docs.python.org/3/")
            && approved.allows("https://docs.python.org/3/library/"),
    );
}

#[test]
fn private_hosts() {
    for h in [
        "127.0.0.1",
        "::1",
        "[::1]",
        "10.1.2.3",
        "172.20.0.1",
        "192.168.0.1",
        "169.254.1.1",
        "0.0.0.0",
        "fc00::1",
        "fe80::1%eth0",
        "localhost",
        "a.localhost",
        "foo.local",
        "bar.internal",
        "x.lan",
        "single",
        "",
    ] {
        check(&format!("private or local: {h}"), is_private_or_local(h));
    }
    for h in [
        "8.8.8.8",
        "172.32.0.1",
        "192.169.0.1",
        "example.org",
        "cdn.example.com",
    ] {
        check(&format!("public: {h}"), !is_private_or_local(h));
    }
}

#[test]
fn server_clock_expiry() {
    let (cell, clock) = fake_clock(NOW);
    let mut p = UniversityPolicy::new(false, clock);
    p.set_references(&s(&["https://docs.python.org/3/"]), NOW + 300, None);
    check("approved pages stay valid", p.approved_pages().len() == 1);
    cell.store(NOW + 360, std::sync::atomic::Ordering::SeqCst);
    check(
        "approved pages expire on the clock the shell hands over (server time)",
        p.approved_pages().is_empty() && !p.allows("https://docs.python.org/3/x"),
    );
    let fresh = UniversityPolicy::new(true, system_clock());
    check(
        "nothing is approved before any list",
        fresh.approved_pages().is_empty(),
    );
}
