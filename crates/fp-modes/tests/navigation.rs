//! Port of the NavigationPolicy, SiteRule, SiteDenyList, DenyLists, FilePicker, SiteFrameScript, SiteData and
//! WebViewArguments checks of Program.cs and NativeLockTests.cs.

mod common;
use common::{check, s};
use fp_modes::deny_lists;
use fp_modes::file_access::{self, site_data};
use fp_modes::navigation::*;
use fp_modes::site_deny;
use fp_modes::site_rule::SiteRule;
use fp_modes::webview;
use url::Url;

fn u(x: &str) -> Url {
    Url::parse(x).unwrap()
}

#[test]
fn locked_paths() {
    let aid = Some("a_Ab12Cd");
    check(
        "locked: own exam page",
        allowed_while_locked("/student/exam/a_Ab12Cd", aid),
    );
    check(
        "locked: own done page",
        allowed_while_locked("/student/done/a_Ab12Cd", aid),
    );
    check(
        "locked: own website-exam pages",
        allowed_while_locked("/student/external/a_Ab12Cd", aid)
            && allowed_while_locked("/student/external-done/a_Ab12Cd", aid),
    );
    check(
        "locked: case-insensitive",
        allowed_while_locked("/Student/Done/A_AB12CD", aid),
    );
    check(
        "locked: dashboard and exams list refused",
        !allowed_while_locked("/student", aid) && !allowed_while_locked("/student/exams", aid),
    );
    check(
        "locked: another attempt refused",
        !allowed_while_locked("/student/exam/a_other", aid),
    );
    check(
        "locked: prefix of another id refused",
        !allowed_while_locked("/student/exam/a_Ab12Cdx", aid),
    );
    check(
        "locked: offline attempt pages",
        allowed_while_locked("/student/exam/offline:e_1", aid)
            && allowed_while_locked("/student/done/offline%3Ae_1", aid),
    );
    check(
        "locked: unknown attempt (offline start) allows the exam pages only",
        allowed_while_locked("/student/exam/whatever", None)
            && !allowed_while_locked("/student/grades", None),
    );
    check(
        "locked: sign-in page allowed",
        allowed_while_locked("/student/login", aid),
    );
    check(
        "teacher paths",
        is_teacher_path("/teacher/exams")
            && is_teacher_path("/DOCS")
            && !is_teacher_path("/teachers-guide")
            && !is_teacher_path("/student"),
    );
    check(
        "exam path of the locked attempt",
        exam_path("a_Ab12Cd") == "student/exam/a_Ab12Cd",
    );
}

#[test]
fn pre_locked_paths() {
    check(
        "start page id",
        start_page_exam_id("/student/exams/e_12Ab/start").as_deref() == Some("e_12Ab")
            && start_page_exam_id("/student/exams/e_12Ab/start/").as_deref() == Some("e_12Ab"),
    );
    check(
        "start page id: other pages",
        start_page_exam_id("/student/exams/e_1").is_none()
            && start_page_exam_id("/student/exams/e_1/start/x").is_none()
            && start_page_exam_id("/student/exams//start").is_none()
            && start_page_exam_id("/student/exams/a|b/start").is_none(),
    );
    check(
        "pre-locked: own start page",
        allowed_while_pre_locked("/student/exams/e_1/start", Some("e_1"))
            && allowed_while_pre_locked("/Student/Exams/E_1/Start", Some("e_1")),
    );
    check(
        "pre-locked: another exam's start page refused",
        !allowed_while_pre_locked("/student/exams/e_2/start", Some("e_1")),
    );
    check(
        "pre-locked: any start page when the exam is not known",
        allowed_while_pre_locked("/student/exams/e_2/start", None),
    );
    check(
        "pre-locked: the new attempt's exam page",
        allowed_while_pre_locked("/student/exam/a_Xy12", Some("e_1")),
    );
    check(
        "pre-locked: sign-in page",
        allowed_while_pre_locked("/student/login", Some("e_1"))
            && allowed_while_pre_locked("/student/login/", None),
    );
    check(
        "pre-locked: the new attempt's done page",
        allowed_while_pre_locked("/student/done/a_Xy12", Some("e_1"))
            && !allowed_while_pre_locked("/student/done/", Some("e_1")),
    );
    check(
        "pre-locked: check-in and other student pages refused",
        !allowed_while_pre_locked("/student/exams/e_1/checkin", Some("e_1"))
            && !allowed_while_pre_locked("/student/exams/e_1/checkin", None)
            && !allowed_while_pre_locked("/student/external/a_1", None)
            && !allowed_while_pre_locked("/student/grades", None)
            && !allowed_while_pre_locked("/student/exams/e_1/started", None),
    );
}

fn site(url: &str, list: &[&str]) -> bool {
    is_allowed_site(&u(url), &s(list))
}

#[test]
fn allowed_sites() {
    let sites = ["docs.python.org"];
    check(
        "site: exact host",
        site("https://docs.python.org/3/library/", &sites),
    );
    check(
        "site: plain entry is that host only",
        !site("https://x.docs.python.org/", &sites)
            && !site("https://a.b.docs.python.org/p?q=1#f", &sites),
    );
    check(
        "site: plain shared-hosting entry opens no subdomain",
        site("https://github.io/", &["github.io"])
            && !site("https://someone.github.io/", &["github.io"])
            && !site("https://cheat.vercel.app/", &["vercel.app"])
            && !site("https://gemini.google.com/", &["google.com"]),
    );
    check(
        "site: www. added or removed",
        site("https://www.cppreference.com/", &["cppreference.com"])
            && site("https://cppreference.com/", &["www.cppreference.com"])
            && site("https://WWW.cppreference.com./", &["cppreference.com"]),
    );
    check(
        "site: other prefixes are not www.",
        !site("https://www2.cppreference.com/", &["cppreference.com"])
            && !site("https://www.www.cppreference.com/", &["cppreference.com"])
            && !site("https://en.cppreference.com/", &["www.cppreference.com"]),
    );
    check(
        "site: www.com never opens com",
        !site_matches("com", "www.com"),
    );
    check(
        "site: wildcard entry",
        site("https://python.org/", &["*.python.org"])
            && site("https://docs.python.org/3/", &["*.python.org"])
            && site("https://a.b.python.org/", &["*.Python.ORG."]),
    );
    check(
        "site: wildcard look-alikes refused",
        !site("https://evilpython.org/", &["*.python.org"])
            && !site("https://python.org.attacker.com/", &["*.python.org"])
            && !site("http://docs.python.org/", &["*.python.org"]),
    );
    let shared = [
        "com",
        "net",
        "org",
        "edu",
        "gov",
        "io",
        "app",
        "dev",
        "cn",
        "uk",
        "co.uk",
        "com.cn",
        "github.io",
        "gitlab.io",
        "vercel.app",
        "netlify.app",
        "pages.dev",
        "web.app",
        "firebaseapp.com",
        "herokuapp.com",
        "blogspot.com",
        "glitch.me",
        "replit.app",
        "repl.co",
        "onrender.com",
        "fly.dev",
        "azurewebsites.net",
        "cloudfront.net",
        "appspot.com",
        "wixsite.com",
        "notion.site",
        "github.com",
        "google.com",
        "com.au",
        "co.jp",
        "ac.kr",
    ];
    check(
        "site: shared-suffix wildcards ignored",
        shared.iter().all(|b| {
            normalize_site(&format!("*.{b}")).is_none()
                && !site(&format!("https://x.{b}/"), &[&format!("*.{b}")])
        }),
    );
    check(
        "site: wildcard on a real site under a shared suffix",
        normalize_site("*.bbc.co.uk").as_deref() == Some("*.bbc.co.uk")
            && site("https://news.bbc.co.uk/", &["*.bbc.co.uk"]),
    );
    check(
        "site: malformed wildcards refused",
        [
            "*.",
            "*. a.com",
            "**.a.com",
            "*a.com",
            "a.*.com",
            "*.1.2.3.4",
            "*.*.a.com",
        ]
        .iter()
        .all(|e| normalize_site(e).is_none()),
    );
    check(
        "site: suffix trick refused",
        !site("https://docs.python.org.attacker.com/", &sites),
    );
    check(
        "site: look-alike refused",
        !site("https://evildocs.python.org/", &sites) && !site("https://python.org/", &sites),
    );
    check(
        "site: case-insensitive",
        site("https://DOCS.Python.ORG/", &sites)
            && site("https://docs.python.org/", &["Docs.Python.Org"]),
    );
    check(
        "site: trailing dot on either side",
        site("https://docs.python.org./", &sites)
            && site("https://docs.python.org/", &["docs.python.org."]),
    );
    check(
        "site: default port written out",
        site("https://docs.python.org:443/", &sites),
    );
    check(
        "site: other port refused",
        !site("https://docs.python.org:8443/", &sites)
            && !site("https://docs.python.org:80/", &sites),
    );
    check(
        "site: http refused",
        !site("http://docs.python.org/", &sites),
    );
    check(
        "site: other schemes refused",
        !site("ftp://docs.python.org/", &sites) && !site("wss://docs.python.org/", &sites),
    );
    check(
        "site: IP literals refused",
        !site("https://1.2.3.4/", &["1.2.3.4"])
            && !site("https://[::1]/", &["::1"])
            && !site("https://1.2.3.4/", &sites),
    );
    check(
        "site: IP-address entries refused",
        normalize_site("10.0.0.5").is_none()
            && normalize_site("[::1]").is_none()
            && normalize_site("fe80::1").is_none(),
    );
    check(
        "site: user info refused",
        !site("https://docs.python.org@evil.com/", &sites)
            && !site("https://user:pw@docs.python.org/", &sites),
    );
    check(
        "site: empty list blocks all",
        !site("https://docs.python.org/", &[]),
    );
    check(
        "site: bad entries ignored, good ones kept",
        site(
            "https://docs.python.org/",
            &[
                "",
                "  ",
                "com",
                "*.org",
                "https://docs.python.org",
                "docs.python.org:443",
                "docs.python.org/3",
                ".org",
                "a..b.org",
                "docs.python.org",
            ],
        ) && !site(
            "https://docs.python.org/",
            &[
                "",
                "com",
                "*.org",
                "python.org",
                "https://docs.python.org",
                "docs.python.org:443",
                "docs.python.org/3",
                "org",
            ],
        ),
    );
    check(
        "site: single-label entry never allows a TLD",
        !site("https://anything.com/", &["com"]),
    );
    check(
        "site: whitespace around an entry",
        site("https://docs.python.org/", &["  docs.python.org \n"]),
    );
    check(
        "site: IDN look-alike refused (Cyrillic o)",
        !site("https://d\u{43e}cs.python.org/", &sites),
    );
    check(
        "site: IDN entry matches its punycode",
        site("https://xn--bcher-kva.example/", &["b\u{fc}cher.example"])
            && site("https://b\u{fc}cher.example/", &["b\u{fc}cher.example"]),
    );
    check(
        "site: several entries",
        site(
            "https://cppreference.com/w/",
            &["docs.python.org", "cppreference.com"],
        ),
    );
    check(
        "site: punycode entries",
        normalize_site("XN--E1AFMKFD.XN--P1AI").as_deref() == Some("xn--e1afmkfd.xn--p1ai")
            && normalize_site("*.xn--e1afmkfd.xn--p1ai").as_deref()
                == Some("*.xn--e1afmkfd.xn--p1ai")
            && normalize_site("*.xn--p1ai").is_none(),
    );
    check(
        "site: punycode host matches",
        site("https://xn--e1afmkfd.xn--p1ai/", &["xn--e1afmkfd.xn--p1ai"])
            && site(
                "https://www.xn--e1afmkfd.xn--p1ai/x",
                &["xn--e1afmkfd.xn--p1ai"],
            )
            && !site(
                "https://x.xn--e1afmkfd.xn--p1ai/",
                &["xn--e1afmkfd.xn--p1ai"],
            )
            && site(
                "https://x.xn--e1afmkfd.xn--p1ai/",
                &["*.xn--e1afmkfd.xn--p1ai"],
            )
            && site(
                "https://\u{43f}\u{440}\u{438}\u{43c}\u{435}\u{440}.\u{440}\u{444}/",
                &["xn--e1afmkfd.xn--p1ai"],
            ),
    );
    let hosting = [
        "s3.amazonaws.com",
        "s3.us-east-1.amazonaws.com",
        "x.cloudfront.net",
        "pythonanywhere.com",
        "r2.dev",
        "azureedge.net",
        "workers.dev",
        "surge.sh",
        "neocities.org",
        "vercel.app",
        "now.sh",
        "deno.dev",
        "streamlit.app",
        "huggingface.co",
        "hf.space",
        "github.dev",
        "gitpod.io",
        "codesandbox.io",
        "stackblitz.io",
        "ngrok.io",
        "ngrok-free.app",
        "trycloudflare.com",
        "loca.lt",
        "user.github.io",
        "a.b.vercel.app",
        "blogspot.co.uk",
        "blogspot.de",
        "blogspot.com.au",
        "me.blogspot.com",
        "me.blogspot.co.uk",
    ];
    check(
        "site: shared-hosting wildcards refused underneath too",
        hosting
            .iter()
            .all(|b| normalize_site(&format!("*.{b}")).is_none() && is_shared_suffix(b)),
    );
    check(
        "site: real sites still take a wildcard",
        normalize_site("*.python.org").as_deref() == Some("*.python.org")
            && normalize_site("*.bbc.co.uk").as_deref() == Some("*.bbc.co.uk")
            && normalize_site("*.blogspot-fan.org").as_deref() == Some("*.blogspot-fan.org")
            && normalize_site("*.dku.edu.cn").as_deref() == Some("*.dku.edu.cn"),
    );
    check(
        "site: a plain shared-hosting entry is that host",
        normalize_site("bucket.s3.amazonaws.com").as_deref() == Some("bucket.s3.amazonaws.com"),
    );
}

#[test]
fn frames_while_locked() {
    let sites = s(&["docs.python.org"]);
    let f = |x: &str| allowed_frame_while_locked(x, &sites);
    let none = s(&[]);
    check(
        "frame: about:blank / about:srcdoc",
        allowed_frame_while_locked("about:blank", &none)
            && allowed_frame_while_locked("about:srcdoc", &none),
    );
    check(
        "frame: about:blank# / about:srcdoc#",
        allowed_frame_while_locked("about:blank#x", &none)
            && allowed_frame_while_locked("About:Srcdoc#", &none)
            && !allowed_frame_while_locked("about:blankx", &none)
            && !allowed_frame_while_locked("about:blank?x", &none),
    );
    check(
        "frame: other about: and data: refused",
        !f("about:version")
            && !f("data:text/html,hi")
            && !f("javascript:alert(1)")
            && !f("blob:https://docs.python.org/x"),
    );
    check("frame: allowed site", f("https://docs.python.org/3/"));
    check(
        "frame: anything else refused",
        !f("https://example.com/") && !f("http://docs.python.org/") && !f("not a url") && !f(""),
    );
    check(
        "frame: odd host spellings fail closed",
        !f("https://docs.python.org\\@evil.com/")
            && !f("https://evil.com\\.docs.python.org/")
            && !f("https://docs.python.org%2eevil.com/"),
    );
    check(
        "frame: exam server pages refused when not allowed",
        !f("https://exam.dku.edu/student"),
    );

    let boxes = s(&[
        "duke.app.box.com",
        "app.box.com",
        "account.box.com",
        "*.boxcdn.net",
        "*.boxcloud.com",
        "*.box.net",
        "*.duosecurity.com",
        "shib.oit.duke.edu",
        "*.box.com",
    ]);
    let b = |x: &str| allowed_frame_while_locked(x, &boxes);
    check(
        "box: entries kept",
        boxes
            .iter()
            .all(|e| normalize_site(e).as_deref() == Some(e.as_str())),
    );
    check(
        "box: any path on an allowed host",
        b("https://duke.app.box.com/folder/0/anything/123")
            && b("https://duke.app.box.com/file/987654?s=abc#page=2")
            && b("https://duke.app.box.com/"),
    );
    check(
        "box: sign-in hosts",
        b("https://account.box.com/login?redirect_url=%2Ffolder%2F0")
            && b("https://api-1234abcd.duosecurity.com/frame/v4/auth/prompt")
            && b("https://shib.oit.duke.edu/idp/profile/SAML2/POST/SSO"),
    );
    check(
        "box: preview and CDN hosts",
        b("https://public.boxcloud.com/api/2.0/internal_files/1/versions/2/representations/pdf")
            && b("https://cdn01.boxcdn.net/app/x.js")
            && b("https://box.com/"),
    );
    check(
        "box: no look-alikes",
        !b("https://evilbox.com/")
            && !b("https://box.com.evil.net/")
            && !b("https://duosecurity.com.attacker.io/")
            && !b("https://notduosecurity.com/")
            && !b("https://shib.oit.duke.edu.evil.com/")
            && !b("https://other.duke.edu/"),
    );
    check(
        "box: https on the default port only, no user info",
        !b("http://duke.app.box.com/folder/0")
            && !b("https://duke.app.box.com:8443/folder/0")
            && !b("https://duke.app.box.com@evil.com/"),
    );
    check(
        "box: a link out stays blocked",
        !b("https://www.google.com/search?q=answer") && !b("https://chat.openai.com/"),
    );
    check(
        "box: no public-suffix wildcards",
        ["*.com", "*.net", "*.github.io", "*.amazonaws.com"]
            .iter()
            .all(|w| normalize_site(w).is_none()),
    );
    check(
        "assets: a pack host is never an allowed frame",
        !allowed_frame_while_locked("https://cdn.example.org/a.js", &s(&["docs.python.org"])),
    );
}

#[test]
fn escape_data() {
    check(
        "escape: unreserved kept, everything else percent-encoded as UTF-8",
        escape_data_string("a_Ab-12.~") == "a_Ab-12.~"
            && escape_data_string("a b/c:d") == "a%20b%2Fc%3Ad"
            && escape_data_string("\u{fc}") == "%C3%BC",
    );
}

#[test]
fn site_rules() {
    let p = |x: &str| SiteRule::parse(x).unwrap();
    let exact = p("canvas.dku.edu");
    check("exact host matches", exact.matches("canvas.dku.edu", "/x"));
    check(
        "exact host no subdomain",
        !exact.matches("x.canvas.dku.edu", "/"),
    );
    let wild = p("*.dku.edu");
    check(
        "wildcard matches sub and apex, rejects unrelated",
        wild.matches("x.dku.edu", "/")
            && wild.matches("dku.edu", "/")
            && !wild.matches("evil.com", "/"),
    );
    let path = p("docs.google.com/forms/d/e/1FAIpQL/");
    check(
        "path prefix",
        path.matches("docs.google.com", "/forms/d/e/1FAIpQL/abc")
            && !path.matches("docs.google.com", "/spreadsheets/")
            && path.matches("docs.google.com", "/forms/d/e/1FAIpQL/"),
    );
    let seg = p("host.edu/courses/12");
    check(
        "path prefix respects segment boundaries",
        seg.matches("host.edu", "/courses/12")
            && seg.matches("host.edu", "/courses/12/syllabus")
            && !seg.matches("host.edu", "/courses/123"),
    );
    check(
        "parse strips the scheme",
        p("https://canvas.dku.edu/foo").host() == "canvas.dku.edu",
    );
    check(
        "parse rejects empty and leftover stars",
        SiteRule::parse("https://").is_none()
            && SiteRule::parse("a*.com").is_none()
            && SiteRule::parse("").is_none(),
    );
    let rules = [exact, wild];
    check(
        "allows https",
        SiteRule::allows(&rules, &u("https://x.dku.edu/q"), false),
    );
    check(
        "rejects http in release",
        !SiteRule::allows(&rules, &u("http://x.dku.edu/q"), false),
    );
    check(
        "allows http in dev",
        SiteRule::allows(&rules, &u("http://x.dku.edu/q"), true),
    );
    check(
        "other schemes never",
        !SiteRule::allows(&rules, &u("ftp://x.dku.edu/q"), true),
    );
}

#[test]
fn site_rule_shared_vectors() {
    // The "site_rules" vectors of shared/test-vectors/protocol.json: (raw, host, path, matches).
    let vectors = [
        ("canvas.dku.edu", "canvas.dku.edu", "/x", true),
        ("canvas.dku.edu", "x.canvas.dku.edu", "/", false),
        ("*.dku.edu", "x.dku.edu", "/", true),
        ("*.dku.edu", "dku.edu", "/", true),
        ("*.dku.edu", "evil.com", "/", false),
        ("host.edu/courses/12", "host.edu", "/courses/123", false),
        (
            "host.edu/courses/12",
            "host.edu",
            "/courses/12/syllabus",
            true,
        ),
    ];
    for (raw, host, path, want) in vectors {
        check(
            &format!("vector {raw} {host}{path}"),
            SiteRule::parse(raw).unwrap().matches(host, path) == want,
        );
    }
}

#[test]
fn site_deny_list() {
    let d = site_deny::host_denied;
    check(
        "open book: wildcards reaching a denied domain are denied by the server's rule too",
        site_deny::entry_denied("*.google.com")
            && site_deny::entry_denied("*.github.com")
            && site_deny::entry_denied("*.box.com")
            && !site_deny::entry_denied("*.cppreference.com")
            && site_deny::entry_denied("chatgpt.com"),
    );
    check(
        "denied: the list covers the server's hosts (AI, messaging, sharing)",
        d("deepseek.com")
            && d("t.me")
            && d("quillbot.com")
            && d("a.b.dropbox.com")
            && !d("python.org")
            && !d("notnotion.so")
            && !d(""),
    );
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
        "deny: every suffix rule refuses the host and its subdomains",
        suffixes
            .iter()
            .all(|x| d(x) && d(&format!("www.{x}")) && d(&format!("a.b.{x}"))),
    );
    check(
        "deny: a suffix rule is not a substring rule",
        !d("notreddit.com") && !d("myzoom.us") && !d("z.ai.example"),
    );
    let exact = [
        "www.google.com",
        "google.com",
        "translate.google.com",
        "meet.google.com",
        "search.brave.com",
    ];
    check(
        "deny: the exact hosts are refused",
        exact.iter().all(|x| d(x)),
    );
    check(
        "deny: their other subdomains stay possible",
        !d("scholar.google.com")
            && !d("developers.google.com")
            && !d("brave.com")
            && !d("a.search.brave.com"),
    );
    check(
        "deny: existing entries and the Box exceptions are kept",
        d("chatgpt.com")
            && d("github.com")
            && d("app.box.com")
            && !d("duke.box.com")
            && !d("duke.app.box.com")
            && !d("docs.github.com"),
    );
    check(
        "deny: a wildcard entry that reaches an exact host is denied",
        site_deny::entry_denied("*.google.com")
            && site_deny::entry_denied("*.brave.com")
            && !site_deny::entry_denied("*.example.org"),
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
            &format!("wildcard reaches exact host: {suffix}"),
            site_deny::wildcard_reaches_exact(suffix),
        );
    }
    check(
        "wildcard: an unrelated suffix and the sibling of a denied exact host still work",
        !site_deny::wildcard_reaches_exact("duosecurity.com")
            && !site_deny::wildcard_reaches_exact("scholar.google.com")
            && !site_deny::wildcard_reaches_exact("docs.github.com"),
    );
    check(
        "the generated list has the server's size",
        site_deny::suffix_count() >= 90,
    );
}

#[test]
fn process_deny_lists() {
    use deny_lists::{Kind, *};
    for n in [
        "TeamViewer",
        "ChatGPT",
        "Doubao",
        "WeChat",
        "QQ",
        "remoting_host",
        "Zoom",
        "wemeetapp",
        "anydesk",
        "TeamViewer.exe",
    ] {
        check(&format!("deny {n}"), is_denied(n));
    }
    check(
        "keep cisco vpn, explorer, vmmem, wireguard",
        ["vpnui", "explorer", "vmmem", "wireguard"]
            .iter()
            .all(|n| is_kept(n, &[])),
    );
    check(
        "kept programs are never denied",
        [
            "vpnui",
            "explorer",
            "notepad",
            "vmmem",
            "vmcompute",
            "osk",
            "Magnify",
            "Narrator",
            "Obsidian",
            "mobsync",
            "Outline",
            "QQPinyin",
            "svchost_anydesk",
        ]
        .iter()
        .all(|n| !is_denied(n)),
    );
    check(
        "third-party IME",
        is_third_party_ime("SogouImeBroker")
            && is_third_party_ime("BaiduIme")
            && is_third_party_ime("QQPinyin")
            && !is_third_party_ime("ChsIME"),
    );
    check(
        "an app containing wg is not auto-kept",
        !is_kept("swgedit", &[]),
    );
    check(
        "accessibility, own shell and helpers are kept",
        [
            "jfw",
            "nvda",
            "FairPlay.Shell",
            "msedgewebview2",
            "FairPlay.Watchdog",
        ]
        .iter()
        .all(|n| is_kept(n, &[])),
    );
    check(
        "match kinds",
        match_kind("AnyDesk") == Kind::RemoteControl
            && match_kind("ChatGPT") == Kind::Ai
            && match_kind("SogouImeBroker") == Kind::Ime
            && match_kind("notepad") == Kind::None,
    );
}

#[test]
fn file_picker_and_pane() {
    check(
        "files: unlocked exam page",
        file_access::picker_allowed(false, true),
    );
    check(
        "files: never while locked",
        !file_access::picker_allowed(true, true),
    );
    check(
        "files: never for another site or frame",
        !file_access::picker_allowed(false, false),
    );
    check(
        "files: origin",
        file_access::origin(&u("https://Exam.Example.edu/x")) == "https://exam.example.edu"
            && file_access::origin(&u("http://192.168.1.5:8000/")) == "http://192.168.1.5:8000",
    );
    let guard = file_access::guard_script(
        "https://exam.example.edu",
        "window.chrome.webview.postMessage",
    );
    check(
        "files: guard off by default, exam page only",
        guard.contains("var allowed = false;")
            && guard.contains("location.origin === 'https://exam.example.edu'")
            && guard.contains("__fairplayFiles")
            && guard.contains("'Files'")
            && guard.contains("showPicker")
            && guard.contains("window.chrome.webview.postMessage({ action: 'fileRefused' })"),
    );
    check(
        "files: set script",
        file_access::set_script(true).contains("__fairplayFiles(true)")
            && file_access::set_script(false).contains("__fairplayFiles(false)"),
    );
    let pane = file_access::site_frame_script("https://exam.example.edu");
    check(
        "pane: new tabs open in the pane",
        pane.contains("'_blank'")
            && pane.contains("'_top'")
            && pane.contains("'_self'")
            && pane.contains("return null;")
            && pane.contains("location.origin !== 'https://exam.example.edu'"),
    );
}

#[test]
fn site_data_rules() {
    use site_data::*;
    check(
        "sign-out: signed-in pages",
        is_signed_in_path("/student")
            && is_signed_in_path("/student/exams/abc/materials")
            && !is_signed_in_path("/student/login")
            && !is_signed_in_path("/teacher"),
    );
    check(
        "sign-out: the sign-in page after a signed-in page, unlocked",
        is_sign_out(true, "/student/login", false) && is_sign_out(true, "/Student/Login/", false),
    );
    check(
        "sign-out: not at app start, not while locked, not another page",
        !is_sign_out(false, "/student/login", false)
            && !is_sign_out(true, "/student/login", true)
            && !is_sign_out(true, "/student/exams", false),
    );
    check(
        "site data: once per day, not after a locked run",
        should_clear_at_launch(None, "2026-10-24", false)
            && should_clear_at_launch(Some("2026-10-23"), "2026-10-24", false)
            && !should_clear_at_launch(Some("2026-10-24"), "2026-10-24", false)
            && !should_clear_at_launch(Some("2026-10-23"), "2026-10-24", true),
    );
    check("site data: day", day(2026, 3, 7) == "2026-03-07");
    check(
        "site data: the exam server's cookies are kept",
        keeps(Some("fairplay.example.edu"), "fairplay.example.edu")
            && keeps(Some(".example.edu"), "fairplay.example.edu")
            && keeps(Some("192.168.1.5"), "192.168.1.5"),
    );
    check(
        "site data: other sites' cookies go",
        !keeps(Some(".box.com"), "fairplay.example.edu")
            && !keeps(Some("duke.app.box.com"), "fairplay.example.edu")
            && !keeps(Some("ample.edu"), "fairplay.example.edu")
            && !keeps(Some(""), "fairplay.example.edu")
            && !keeps(None, "x.edu"),
    );
    let gone = |d: &str| !keeps(Some(d), "exam.dku.edu");
    check(
        "web data: server and parents kept, others cleared",
        !gone("exam.dku.edu")
            && !gone(".EXAM.dku.edu")
            && !gone("dku.edu")
            && !gone(".dku.edu")
            && !gone("edu")
            && gone("microsoftonline.com")
            && gone("instructure.com")
            && gone("canvas.dku.edu")
            && gone("ku.edu")
            && gone("xexam.dku.edu")
            && !keeps(Some("dku.edu"), "exam.example.com")
            && keeps(Some("example.com"), "exam.example.com"),
    );
}

#[test]
fn webview_arguments() {
    check(
        "webview: one argument string turns off translation and the touchpad overscroll navigation",
        webview::STANDARD.contains("Translate")
            && webview::STANDARD.contains("TouchpadOverscrollHistoryNavigation")
            && webview::STANDARD.starts_with("--disable-features="),
    );
}
