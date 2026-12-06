//! Ports of TopSitesConnectTests, StartPageConnectTests, SiteBrowserConnectTests and the gate, link,
//! status and unlocked-browser rules of AddressConnectTests.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use fp_core::connect::urls::fairplay_link_target;
use fp_session::site_browser::*;
use fp_session::top_sites::*;
use serde_json::json;
use url::Url;

fn u(s: &str) -> Url {
    Url::parse(s).unwrap()
}
const T0: i64 = 1_800_000_000_000;
fn sec(n: i64) -> i64 {
    T0 + n * 1000
}
fn make(skip_local: bool) -> TopSites<MemoryTopSitesStore> {
    TopSites::new(MemoryTopSitesStore::default(), skip_local)
}
fn rec(s: &mut TopSites<MemoryTopSitesStore>, url: &str, title: Option<&str>, at: i64) -> bool {
    s.record(&u(url), title, true, false, at)
}
fn hosts(v: &[TopSite]) -> Vec<&str> {
    v.iter().map(|x| x.host.as_str()).collect()
}
fn temp_dir(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "fp-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

// ---------------- TopSites ----------------

#[test]
fn counts_visits_per_host_and_orders_by_count_then_recency() {
    let mut s = make(true);
    rec(&mut s, "https://a.example.com/", Some("A"), sec(0));
    rec(&mut s, "https://b.example.com/", Some("B"), sec(100));
    rec(&mut s, "https://c.example.com/", Some("C"), sec(200));
    assert_eq!(
        hosts(&s.top(3)),
        ["c.example.com", "b.example.com", "a.example.com"]
    );
    rec(&mut s, "https://a.example.com/x", Some("A"), sec(1000));
    rec(&mut s, "https://a.example.com/y", Some("A"), sec(2000));
    rec(&mut s, "https://b.example.com/x", Some("B"), sec(3000));
    assert_eq!(
        hosts(&s.top(3)),
        ["a.example.com", "b.example.com", "c.example.com"]
    );
    assert_eq!(
        s.top(3).iter().map(|x| x.count).collect::<Vec<_>>(),
        [3, 2, 1]
    );
    assert!(s.top(1).len() == 1 && s.top(0).is_empty() && s.top(-4).is_empty());
}

#[test]
fn equal_counts_go_by_recency() {
    let mut s = make(true);
    rec(&mut s, "https://old.example.com/", None, sec(0));
    rec(&mut s, "https://new.example.com/", None, sec(500));
    rec(&mut s, "https://old.example.com/", None, sec(1000));
    rec(&mut s, "https://new.example.com/", None, sec(900));
    assert_eq!(s.top(2)[0].host, "old.example.com");
}

#[test]
fn start_page_row_is_the_best_three() {
    let mut s = make(true);
    for i in 0..6 {
        rec(
            &mut s,
            &format!("https://s{i}.example.com/"),
            None,
            sec(i * 100),
        );
    }
    assert_eq!(frequent_row(&s).len(), 3);
    assert_eq!(frequent_row(&s)[0].host, "s5.example.com");
    assert!(frequent_row(&make(true)).is_empty());
    let mut one = make(true);
    rec(&mut one, "https://x.example.com/", None, T0);
    assert_eq!(frequent_row(&one).len(), 1);
    assert_eq!(frequent_row(&one)[0].url, "https://x.example.com/");
    assert!(FREQUENT_CARDS == 3 && PLACEHOLDER == "Search or enter website");
}

#[test]
fn quick_repeats_inside_the_window_are_one_visit() {
    let mut s = make(true);
    for i in 0..5 {
        rec(
            &mut s,
            &format!("https://a.example.com/p{i}"),
            None,
            sec(i * 5),
        );
    }
    assert_eq!(s.top(1)[0].count, 1);
    rec(&mut s, "https://a.example.com/later", None, sec(90));
    assert_eq!(s.top(1)[0].count, 2);
    rec(&mut s, "https://a.example.com/exactly", None, sec(120));
    assert_eq!(s.top(1)[0].count, 3, "exactly 30 s later counts");
    rec(&mut s, "https://a.example.com/earlier", None, sec(0));
    let t = &s.top(1)[0];
    assert!(
        t.count == 4 && t.last_visit_ms > sec(100),
        "a time before the last visit counts and keeps the later time"
    );
}

#[test]
fn keeps_only_origin_and_path() {
    let mut s = make(true);
    rec(
        &mut s,
        "https://exam.example.com/quizzes/42?fp_ticket=SECRET&x=1#frag",
        Some("Quiz"),
        T0,
    );
    let site = &s.top(1)[0];
    assert_eq!(site.url, "https://exam.example.com/quizzes/42");
    assert!(!site.url.contains("fp_ticket") && !site.url.contains('?') && !site.url.contains('#'));
    let raw = s.store().value.clone().unwrap();
    assert!(!raw.contains("SECRET") && !raw.contains("fp_ticket"));
    rec(&mut s, "http://10.5.5.5:8080/q?id=3", None, sec(5000));
    assert!(s.all().iter().all(|x| x.host != "10.5.5.5"));
}

#[test]
fn user_info_and_odd_schemes_are_not_recorded() {
    let mut s = make(true);
    assert!(!rec(&mut s, "https://user:pw@example.com/", None, T0));
    assert!(!rec(&mut s, "ftp://example.com/", None, T0));
    assert!(!rec(&mut s, "about:blank", None, T0));
    assert!(!rec(&mut s, "data:text/html,hi", None, T0));
    assert!(s.all().is_empty());
}

#[test]
fn exam_lock_and_subframes_are_never_counted() {
    let mut s = make(true);
    assert!(!s.record(&u("https://example.com/"), Some("x"), true, true, T0));
    assert!(!s.record(&u("https://example.com/"), Some("x"), false, false, T0));
    assert!(s.all().is_empty());
    assert!(rec(&mut s, "https://example.com/", Some("x"), T0));
}

#[test]
fn local_addresses_are_skipped_unless_allowed() {
    let mut s = make(true);
    for h in [
        "http://localhost:3000/",
        "http://127.0.0.1:8080/",
        "http://192.168.1.5/",
        "http://intranet/",
        "http://[::1]/",
        "http://printer.local/",
        "http://app.localhost/",
    ] {
        assert!(!rec(&mut s, h, None, T0), "{h}");
    }
    let mut loose = make(false);
    assert!(rec(&mut loose, "http://127.0.0.1:8080/a", None, T0));
    assert_eq!(loose.top(1)[0].url, "http://127.0.0.1:8080/a");
}

#[test]
fn www_and_case_share_an_entry_and_title_falls_back_to_host() {
    let mut s = make(true);
    rec(&mut s, "https://www.Example.com/", None, T0);
    rec(
        &mut s,
        "https://example.com/b",
        Some("  Example \n Domain  "),
        sec(100),
    );
    assert_eq!(s.all().len(), 1);
    let one = &s.top(1)[0];
    assert!(
        one.host == "example.com"
            && one.title.as_deref() == Some("Example Domain")
            && one.count == 2
    );
    let plain = |t: Option<&str>| TopSite {
        host: "x.org".into(),
        title: t.map(str::to_owned),
        url: "https://x.org/".into(),
        count: 1,
        last_visit_ms: T0,
    };
    assert_eq!(plain(None).display_title(), "x.org");
    assert_eq!(plain(Some("")).display_title(), "x.org");
    rec(&mut s, "https://example.com/c", Some(""), sec(500));
    assert_eq!(
        s.top(1)[0].title.as_deref(),
        Some("Example Domain"),
        "an empty title does not erase a known one"
    );
    assert_eq!(s.top(1)[0].url, "https://example.com/c");
}

#[test]
fn long_titles_are_cut() {
    let mut s = make(true);
    rec(&mut s, "https://example.com/", Some(&"w".repeat(500)), T0);
    assert!(s.top(1)[0].title.as_ref().unwrap().chars().count() <= 81);
}

#[test]
fn caps_at_fifty_hosts() {
    let mut s = make(true);
    for i in 0..60 {
        rec(
            &mut s,
            &format!("https://site{i}.example.com/"),
            None,
            sec(i * 100),
        );
    }
    assert_eq!(s.all().len(), MAX_HOSTS);
    for k in 0..3 {
        rec(
            &mut s,
            "https://site30.example.com/",
            None,
            sec(10_000 + k * 100),
        );
    }
    assert!(s.all().len() == 50 && s.top(1)[0].host == "site30.example.com");
    assert!(
        !s.all().iter().any(|x| x.host == "site0.example.com")
            && s.all().iter().any(|x| x.host == "site59.example.com")
    );
}

#[test]
fn persists_across_instances_and_can_be_cleared() {
    let mut s = TopSites::new(MemoryTopSitesStore::default(), true);
    rec_any(&mut s, "https://example.com/a", Some("Ex"), T0);
    let saved = s.store().value.clone();
    let mut again = TopSites::new(
        MemoryTopSitesStore {
            value: saved.clone(),
        },
        true,
    );
    let t = &again.top(3)[0];
    assert!(
        t.host == "example.com"
            && t.url == "https://example.com/a"
            && t.title.as_deref() == Some("Ex")
            && t.last_visit_ms == T0
            && t.count == 1
    );
    again.remove("example.com");
    assert!(
        TopSites::new(
            MemoryTopSitesStore {
                value: again.store().value.clone()
            },
            true
        )
        .all()
        .is_empty()
    );
    rec_any(&mut again, "https://example.com/a", Some("Ex"), T0);
    again.clear();
    assert!(again.store().value.is_none() && again.all().is_empty());
    rec_any(&mut again, "https://example.com/", None, T0);
    again.remove("EXAMPLE.com");
    assert!(again.all().is_empty(), "remove is case-insensitive");
}

fn rec_any<S: TopSitesStore>(s: &mut TopSites<S>, url: &str, title: Option<&str>, at: i64) -> bool {
    s.record(&u(url), title, true, false, at)
}

#[test]
fn a_corrupt_store_starts_empty() {
    for v in ["not json", "{\"a\":1}", "[{\"Host\":null}]"] {
        assert!(
            TopSites::new(
                MemoryTopSitesStore {
                    value: Some(v.to_owned())
                },
                true
            )
            .all()
            .is_empty(),
            "{v}"
        );
    }
}

#[test]
fn top_site_helpers() {
    assert_eq!(
        key_for(&u("https://WWW.Example.com/")).as_deref(),
        Some("example.com")
    );
    assert!(key_for(&u("ftp://a.example/")).is_none() && key_for(&u("about:blank")).is_none());
    assert_eq!(
        key_for(&u("https://www2.example.com/")).as_deref(),
        Some("www2.example.com")
    );
    assert_eq!(
        clean_url(&u("https://a.example:443/x/y?z=1#f")).as_deref(),
        Some("https://a.example/x/y")
    );
    assert_eq!(
        clean_url(&u("http://a.example:8080/")).as_deref(),
        Some("http://a.example:8080/")
    );
    assert_eq!(
        clean_url(&u(&format!("https://a.example/{}", "p".repeat(300)))).as_deref(),
        Some("https://a.example/")
    );
    assert!(clean_url(&u("https://u:p@a.example/")).is_none());
    for h in ["localhost", "x.local", "intranet", "10.0.0.1"] {
        assert!(is_local(h), "{h}");
    }
    assert!(!is_local("example.com") && !is_local("school.edu"));
    assert!(clean_title(Some("  \n ")).is_none() && clean_title(None).is_none());
}

#[test]
fn file_stores_round_trip() {
    let dir = temp_dir("topsites");
    let fs = FileTopSitesStore::new(&dir);
    assert!(fs.load().is_none());
    let mut s = TopSites::new(fs, true);
    rec_any(&mut s, "https://example.com/a?secret=1", Some("Ex"), T0);
    let file = dir.join(TOP_SITES_FILE);
    assert!(file.exists());
    let again = TopSites::new(FileTopSitesStore::new(&dir), true);
    assert_eq!(again.top(1)[0].url, "https://example.com/a");
    assert!(!std::fs::read_to_string(&file).unwrap().contains("secret"));
    std::fs::write(&file, "garbage").unwrap();
    assert!(
        TopSites::new(FileTopSitesStore::new(&dir), true)
            .all()
            .is_empty()
    );
    TopSites::new(FileTopSitesStore::new(&dir), true).clear();
    assert!(!file.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn recent_sites() {
    let dir = temp_dir("recent");
    let mut r = RecentSites::new(Some(&dir));
    assert!(r.items().is_empty());
    r.add("Example.com");
    r.add("b.example.org");
    r.add("example.com");
    assert_eq!(r.items(), ["example.com", "b.example.org"]);
    for i in 0..12 {
        r.add(&format!("h{i}.example.com"));
    }
    assert!(
        r.items().len() == RECENT_MAX
            && r.items()[0] == "h11.example.com"
            && r.items()[7] == "h4.example.com"
    );
    r.add("");
    r.add(&"a".repeat(254));
    assert!(r.items().len() == 8 && r.items()[0] == "h11.example.com");
    assert_eq!(RecentSites::new(Some(&dir)).items(), r.items());
    let file = dir.join("recent-sites.json");
    assert!(!std::fs::read_to_string(&file).unwrap().contains('/'));
    std::fs::write(&file, "{not json").unwrap();
    assert!(RecentSites::new(Some(&dir)).items().is_empty());
    let mut mem = RecentSites::new(None);
    mem.add("a.example.com");
    assert_eq!(mem.items().len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------- StartPageModel ----------------

#[test]
fn start_page_model() {
    let mut top = make(true);
    let mut p = StartPageModel::new(None);
    assert!(START_SEARCH_BARS == 1 && PLACEHOLDER == "Search or enter website");
    assert!(!p.frequent_visible(&top) && p.cards(&top).is_empty());
    let hs = [
        "a.example.com",
        "b.example.com",
        "c.example.com",
        "d.example.com",
        "e.example.com",
    ];
    let visits = [1, 5, 3, 4, 2];
    let mut now = T0;
    for (h, n) in hs.iter().zip(visits) {
        for _ in 0..n {
            now += 120_000;
            top.record(&u(&format!("https://{h}/p")), Some(h), true, false, now);
        }
    }
    let cards = p.cards(&top);
    assert!(
        p.frequent_visible(&top)
            && hosts(&cards) == ["b.example.com", "d.example.com", "c.example.com"]
    );
    assert_eq!(
        p.pick_card(&cards[0]).as_deref(),
        Some("https://b.example.com/p")
    );
    assert_eq!(p.submit("example.com").as_deref(), Some("example.com"));
    assert!(
        p.submit("how to study")
            .unwrap()
            .starts_with("https://duckduckgo.com/?q=how+to+study")
    );
    assert_eq!(
        START_HONESTY,
        "FairPlay locks this PC only when an exam asks you first. It cannot stop other devices."
    );
    p.begin_open();
    assert!(p.busy() && p.submit("example.com").is_none() && p.pick_card(&cards[0]).is_none());
    p.end_open(Some("That does not look like a website address."));
    assert!(p.state().kind == StartStateKind::BadUrl && !p.busy());
    p.apply_notice("n");
    assert_eq!(p.state().kind, StartStateKind::Notice);
    p.end_open(None);
    assert!(p.state().kind == StartStateKind::Empty && p.state().text.is_empty());
    let titles: Vec<_> = START_LINKS.iter().take(3).map(|l| link_title(*l)).collect();
    assert_eq!(
        titles,
        [
            "Open my FairPlay exams",
            "Check this PC",
            "What this app does"
        ]
    );
    assert!(
        START_LINKS.contains(&StartLink::ContinueDkuOj)
            && START_LINKS.contains(&StartLink::TestDevice)
    );
    assert_eq!(link_title(StartLink::ContinueDkuOj), "Continue with DKU OJ");
    assert_eq!(link_title(StartLink::TestDevice), "Test my device");
    assert!(
        StartPageModel::new(Some("x")).compat_notice() == Some("x") && p.compat_notice().is_none()
    );
    assert_eq!(ABOUT_SECTIONS.len(), 4);
    assert!(ABOUT_SECTIONS.iter().all(|(_, l)| !l.is_empty()));
    assert!(
        !ABOUT_SECTIONS
            .iter()
            .flat_map(|(_, l)| l.iter())
            .any(|l| l.contains("Mac") || l.contains("macOS"))
    );
    assert!(
        ABOUT_SECTIONS
            .iter()
            .flat_map(|(_, l)| l.iter())
            .any(|l| l.contains("never forces an app"))
    );
}

// ---------------- gate, link, policy, status ----------------

fn payload_challenge(o: &str) -> String {
    let json = format!("{{\"k\":\"k_1\",\"e\":\"/q/1\",\"n\":\"abcdefgh\",\"t\":1,\"o\":\"{o}\"}}");
    format!("fpx1.{}.{}", URL_SAFE_NO_PAD.encode(json), "a".repeat(64))
}
const VECTOR: &str = "fpx1.eyJrIjoia18wMTIzNDU2Nzg5YWIiLCJlIjoiL3F1aXp6ZXMvNDIiLCJuIjoiRUJFU0V4UVZGaGNZR1JvYkhCMGVIdyIsInQiOjE3OTYzNDI0MDB9.9d128671e29a08c19a651ce67acad438da58b599c3aba28ca5f274434a3259f4";
const WITH_O: &str = "fpx1.eyJrIjoia18wMTIzNDU2Nzg5YWIiLCJlIjoiL3F1aXp6ZXMvNDIiLCJuIjoiRUJFU0V4UVZGaGNZR1JvYkhCMGVIdyIsInQiOjE3OTYzNDI0MDAsIm8iOiJodHRwczovL3F1aXouZXhhbXBsZS5lZHUiLCJwIjoiL3F1aXp6ZXMvNDIvdGFrZSJ9.8a07417fd8c0dbcb2586ab9e25bb0883a06d860b1a1b94c77cb910944eb41968";

#[test]
fn the_challenge_gate() {
    let page = u("https://quiz.example.edu/quizzes/42/take");
    let v = evaluate_challenge(Some(WITH_O), &page, true, true);
    assert!(
        v.kind == ChallengeKind::Accept
            && v.challenge.as_deref() == Some(WITH_O)
            && v.is_exam_page()
    );
    let v = evaluate_challenge(
        Some(WITH_O),
        &u("https://evil.example/quizzes/42"),
        true,
        true,
    );
    assert!(v.kind == ChallengeKind::RefuseOrigin && v.challenge.is_none() && v.is_exam_page());
    assert_eq!(
        evaluate_challenge(
            Some(WITH_O),
            &u("http://quiz.example.edu/quizzes/42"),
            true,
            true
        )
        .kind,
        ChallengeKind::RefuseOrigin
    );
    assert_eq!(
        evaluate_challenge(Some(VECTOR), &page, true, true).kind,
        ChallengeKind::RefuseOrigin,
        "a challenge without o is refused"
    );
    assert_eq!(
        evaluate_challenge(Some(WITH_O), &page, false, true).kind,
        ChallengeKind::None,
        "a frame is never read"
    );
    assert_eq!(
        evaluate_challenge(Some(WITH_O), &page, true, false).kind,
        ChallengeKind::None
    );
    assert_eq!(
        evaluate_challenge(Some(WITH_O), &u("ftp://quiz.example.edu/"), true, true).kind,
        ChallengeKind::None
    );
    let none = evaluate_challenge(None, &page, true, true);
    assert!(none.kind == ChallengeKind::None && !none.is_exam_page());
    assert_eq!(
        evaluate_challenge(Some("fpx1.abc"), &page, true, true).kind,
        ChallengeKind::None
    );
    let http = payload_challenge("http://10.200.31.64");
    assert_eq!(
        evaluate_challenge(
            Some(&http),
            &u("http://10.200.31.64/quizzes/42"),
            true,
            true
        )
        .kind,
        ChallengeKind::Accept
    );
    assert!(REFUSED_TEXT.contains("not locked"));
}

#[test]
fn fairplay_links() {
    let t = |s: &str| fairplay_link_target(s).map(|x| x.to_string());
    assert_eq!(
        t("fairplay://open?url=https%3A%2F%2Fexam.example.edu%2Fquizzes%2F42").as_deref(),
        Some("https://exam.example.edu/quizzes/42")
    );
    assert_eq!(
        t("fairplay://open?url=http%3A%2F%2Fexam.example.edu%2Fq").as_deref(),
        Some("http://exam.example.edu/q")
    );
    assert_eq!(
        t("fairplay://open?url=http%3A%2F%2F10.200.31.64%2F").as_deref(),
        Some("http://10.200.31.64/")
    );
    for refused in [
        "fairplay://open?url=http%3A%2F%2Fu%3Ap%40exam.example.edu%2F",
        "fairplay://open?url=https%3A%2F%2Fuser%3Apw%40exam.example.edu%2F",
        "fairplay://open?url=ftp%3A%2F%2Fexam.example.edu%2F",
        "fairplay://open?url=javascript%3Aalert(1)",
        "fairplay://open?url=file%3A%2F%2F%2Fetc%2Fpasswd",
        "fairplay://open?url=https%3A%2F%2Fa.example%2F%23x",
        "fairplay://open",
        "fairplay://open?x=1",
        "fairplay://open?url=https%3A%2F%2Fa.example%2F&url=https%3A%2F%2Fb.example%2F",
        "fairplay://launch?v=1&exam=abc",
        "https://open?url=https%3A%2F%2Fa.example%2F",
        "fairplay://open?url=",
        "fairplay://open?url=https%3A%2F%2Fa.example%2F%20x",
        "fairplay://open:80?url=https%3A%2F%2Fa.example%2F",
    ] {
        assert!(t(refused).is_none(), "{refused}");
    }
    assert_eq!(
        t("fairplay://open?url=http%3A%2F%2F127.0.0.1%3A3000%2Fq").as_deref(),
        Some("http://127.0.0.1:3000/q")
    );
    assert_eq!(
        t("fairplay://open?url=https%3A%2F%2Fa.example%2Fv.php%3Fid%3D3").as_deref(),
        Some("https://a.example/v.php?id=3")
    );
    let long = format!(
        "fairplay://open?url=https%3A%2F%2Fa.example%2F{}",
        "a".repeat(2100)
    );
    assert!(t(&long).is_none(), "too long refused");
}

#[test]
fn unlocked_browser_rules() {
    assert_eq!(
        scheme_decision(&u("fairplay://open?url=x")),
        SiteNavigation::OpenFairPlayLink
    );
    for s in [
        "http://a.example/",
        "https://a.example/",
        "about:blank",
        "data:text/html,hi",
        "blob:https://a.example/id",
    ] {
        assert_eq!(scheme_decision(&u(s)), SiteNavigation::Allow, "{s}");
    }
    for s in [
        "javascript:alert(1)",
        "file:///etc/passwd",
        "ftp://a.example/",
        "mailto:a@b.c",
        "ms-settings:network",
    ] {
        assert_eq!(scheme_decision(&u(s)), SiteNavigation::Cancel, "{s}");
    }
    assert_eq!(
        response_decision(Some("attachment; filename=a.pdf"), true, true),
        SiteResponse::Download
    );
    assert_eq!(
        response_decision(Some("Attachment"), true, false),
        SiteResponse::Download
    );
    assert_eq!(
        response_decision(Some("inline"), true, true),
        SiteResponse::Allow
    );
    assert_eq!(response_decision(None, true, true), SiteResponse::Allow);
    assert_eq!(response_decision(None, false, true), SiteResponse::Download);
    assert_eq!(response_decision(None, false, false), SiteResponse::Allow);
    assert_eq!(
        short_address("https://www.example.com/a?b=1"),
        "example.com"
    );
    assert_eq!(
        short_address("http://exam.example.edu:8080/q"),
        "exam.example.edu"
    );
    assert_eq!(short_address("how to bake"), "how to bake");
    assert_eq!(short_address("about:blank"), "about:blank");
}

#[test]
fn scheme_args_router() {
    let r = |a: &[&str]| {
        route_scheme_args(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>())
            .map(|x| x.to_string())
    };
    assert_eq!(
        r(&[
            "FairPlay.exe",
            "fairplay://open?url=https%3A%2F%2Fquiz.example.edu%2Fq%2F1"
        ])
        .as_deref(),
        Some("https://quiz.example.edu/q/1")
    );
    assert_eq!(
        route_scheme_args(&["fairplay://open?url=http%3A%2F%2Fexam.campus%2Fq".to_owned()])
            .unwrap()
            .scheme(),
        "http"
    );
    assert!(r(&["fairplay://open?url=javascript%3Aalert(1)"]).is_none());
    assert!(r(&["fairplay://run?url=https%3A%2F%2Fa.example"]).is_none());
    assert!(r(&["fairplay://open?url=https%3A%2F%2Fa.example%2F%23x"]).is_none());
    assert!(r(&["--x"]).is_none() && r(&[]).is_none());
    assert_eq!(
        route_scheme_args(&[
            "fairplay://bad".to_owned(),
            "fairplay://open?url=https%3A%2F%2Fa.example%2F".to_owned()
        ])
        .unwrap()
        .host_str(),
        Some("a.example")
    );
}

#[test]
fn the_status_question() {
    assert_eq!(STATUS_PATH, "api/public/site-status");
    assert_eq!(
        SiteStatusCache::request_body("https://exam.example.edu"),
        "{\"origin\":\"https://exam.example.edu\"}"
    );
    let p = SiteStatusCache::parse_answer;
    assert_eq!(
        p(Some(200), Some(&json!({"state":"connected"}))),
        Some(true)
    );
    assert_eq!(
        p(Some(200), Some(&json!({"state":"not_connected"}))),
        Some(false)
    );
    assert_eq!(p(Some(429), Some(&json!({"state":"connected"}))), None);
    for (s, j) in [
        (None, None),
        (Some(500), None),
        (Some(200), Some(json!({"state":"maybe"}))),
        (Some(200), Some(json!([]))),
        (Some(200), Some(json!({"state":1}))),
        (Some(200), Some(json!({}))),
    ] {
        assert_eq!(p(s, j.as_ref()), None);
    }
    let mut c = SiteStatusCache::new();
    assert!(c.get("https://a.example", T0).is_none());
    c.put("https://a.example", Some(true), T0);
    c.put("https://b.example", Some(false), T0);
    c.put("https://c.example", None, T0);
    assert_eq!(
        (
            c.get("https://a.example", T0),
            c.get("https://b.example", T0),
            c.get("https://c.example", T0)
        ),
        (Some(true), Some(false), None)
    );
    assert_eq!(c.get("https://a.example", T0 + 599_000), Some(true));
    assert!(
        c.get("https://a.example", T0 + 600_000).is_none()
            && c.get("https://b.example", T0 + 600_000).is_none()
    );
    assert!(
        c.get("http://a.example", T0).is_none(),
        "scheme is part of the origin"
    );
    const { assert!(STATUS_REQUEST_TIMEOUT_MS == 3000 && STATUS_TTL_MS == 600_000) };
}

// ---------------- loading bar ----------------

#[test]
fn loading_bar() {
    let mut bar = LoadingBarModel::new();
    let g1 = bar.start();
    assert!(bar.visible() && (bar.fraction() - 0.08).abs() < 1e-9);
    bar.advance(BAR_CONTENT_LOADING);
    bar.advance(BAR_DOM);
    assert!((bar.fraction() - 0.70).abs() < 1e-9);
    assert!(!bar.advance(0.30) && (bar.fraction() - 0.70).abs() < 1e-9);
    bar.advance(0.99);
    assert!((bar.fraction() - 0.90).abs() < 1e-9);
    let done = bar.complete();
    assert!(done == g1 && bar.fraction() == 1.0 && bar.visible());
    assert!(!bar.advance(0.5) && bar.fraction() == 1.0);
    assert!(bar.hide(done) && !bar.visible() && bar.fraction() == 0.0);
    assert!(!bar.hide(done));
    let mut b2 = LoadingBarModel::new();
    let old = b2.start();
    let old_done = b2.complete();
    let g2 = b2.start();
    assert!(g2 != old && (b2.fraction() - 0.08).abs() < 1e-9 && b2.visible() && !b2.completing());
    assert!(
        !b2.hide(old_done) && b2.visible(),
        "an old fade never hides the new load's bar"
    );
    b2.advance(0.30);
    let c = b2.complete();
    assert!(b2.hide(c) && !b2.visible());
    let mut b3 = LoadingBarModel::new();
    b3.start();
    b3.advance(0.7);
    b3.start();
    assert!(
        (b3.fraction() - 0.70).abs() < 1e-9,
        "a redirect hop keeps the progress"
    );
    assert_eq!(LoadingBarModel::new().complete(), -1);
    b3.reset();
    assert!(!b3.visible() && !b3.hide(1));
}

// ---------------- coordinator ----------------

fn coord() -> SiteBrowserCoordinator<MemoryTopSitesStore> {
    SiteBrowserCoordinator::new(make(true))
}
fn fetches(fx: &[SiteEffect]) -> Vec<String> {
    fx.iter()
        .filter_map(|e| {
            if let SiteEffect::FetchSiteStatus { origin } = e {
                Some(origin.clone())
            } else {
                None
            }
        })
        .collect()
}
fn opened(fx: &[SiteEffect]) -> Vec<Url> {
    fx.iter()
        .filter_map(|e| {
            if let SiteEffect::Open(u) = e {
                Some(u.clone())
            } else {
                None
            }
        })
        .collect()
}
fn badge(fx: &[SiteEffect]) -> Option<Option<bool>> {
    fx.iter().rev().find_map(|e| {
        if let SiteEffect::SetConnected(b) = e {
            Some(*b)
        } else {
            None
        }
    })
}
fn count(fx: &[SiteEffect], f: impl Fn(&SiteEffect) -> bool) -> usize {
    fx.iter().filter(|e| f(e)).count()
}
const FREE: SiteBrowserState = SiteBrowserState {
    locked: false,
    pre_locked: false,
    attempt_bound: false,
    native_lock_saved: false,
    external_active: false,
    exam_lock_busy: false,
    device_preview: false,
};

#[test]
fn typed_addresses_open_and_ask_the_status_once() {
    let mut c = coord();
    let (r, fx) = c.open_typed("example.com", &FREE, T0);
    assert!(matches!(&r, OpenSiteResult::Open(x) if x.as_str() == "https://example.com/"));
    assert_eq!(opened(&fx).len(), 1);
    assert_eq!(fetches(&fx), ["https://example.com"]);
    assert_eq!(badge(&fx), Some(None), "badge cleared while asking");
    let fx = c.status_answered("https://example.com", Some(true), T0);
    assert_eq!(badge(&fx), Some(Some(true)));
    let (r, fx) = c.open_typed("http://campus.local/exam", &FREE, T0);
    assert!(
        matches!(&r, OpenSiteResult::Open(x) if x.scheme() == "http" && x.host_str() == Some("campus.local"))
    );
    assert_eq!(fetches(&fx), ["http://campus.local"]);
    assert!(
        matches!(c.open_typed("http://exam", &FREE, T0).0, OpenSiteResult::Open(x) if x.as_str() == "http://exam/")
    );
    assert!(
        matches!(c.open_typed("https://exam", &FREE, T0).0, OpenSiteResult::Open(x) if x.host_str() == Some("exam"))
    );
    assert!(
        matches!(c.open_typed("localhost:3000", &FREE, T0).0, OpenSiteResult::Open(x) if x.scheme() == "http")
    );
    for p in [
        "  ",
        "file:///etc/passwd",
        "javascript:alert(1)",
        "https://a:b@x.com",
    ] {
        assert!(
            matches!(c.open_typed(p, &FREE, T0).0, OpenSiteResult::Problem(_)),
            "{p}"
        );
    }
    assert!(
        matches!(c.open_typed("how to study", &FREE, T0).0, OpenSiteResult::Open(x) if x.host_str() == Some("duckduckgo.com"))
    );
}

#[test]
fn the_status_cache_in_the_coordinator() {
    let mut c = coord();
    c.open_typed("example.com", &FREE, T0);
    c.status_answered("https://example.com", Some(false), T0);
    let (_, fx) = c.open_typed("example.com", &FREE, T0);
    assert!(
        fetches(&fx).is_empty() && badge(&fx) == Some(Some(false)),
        "cached answer: no second request"
    );
    let (_, fx) = c.open_typed("example.com", &FREE, T0 + 11 * 60_000);
    assert_eq!(fetches(&fx).len(), 1, "cache expires after 10 minutes");
    let fx = c.show_cached_status(&u("https://example.com/page"), T0 + 16 * 60_000);
    assert!(fetches(&fx).is_empty(), "commit never asks");
    let fx = c.show_cached_status(&u("https://other.example/x"), T0 + 16 * 60_000);
    assert!(fetches(&fx).is_empty() && badge(&fx) == Some(None));
}

#[test]
fn an_unknown_answer_shows_nothing_and_is_not_cached() {
    let mut c = coord();
    c.open_typed("example.com", &FREE, T0);
    let fx = c.status_answered("https://example.com", None, T0);
    assert_eq!(badge(&fx), Some(None));
    assert_eq!(
        count(&fx, |e| matches!(e, SiteEffect::ShowMessage { .. })),
        0
    );
    let (_, fx) = c.open_typed("example.com", &FREE, T0);
    assert_eq!(fetches(&fx).len(), 1, "unknown is not cached");
}

#[test]
fn a_late_answer_for_another_origin_is_ignored() {
    let mut c = coord();
    c.open_typed("a.example.com", &FREE, T0);
    c.open_typed("b.example.com", &FREE, T0);
    assert!(
        c.status_answered("https://a.example.com", Some(true), T0)
            .is_empty()
    );
    assert_eq!(
        badge(&c.status_answered("https://b.example.com", Some(true), T0)),
        Some(Some(true))
    );
}

#[test]
fn fairplay_links_and_the_busy_gate() {
    let mut c = coord();
    let (ok, fx) = c.open_fairplay_link(&u("https://quiz.example.edu/q/1"), &FREE, T0);
    assert!(ok && fetches(&fx).len() == 1);
    let locked = SiteBrowserState {
        locked: true,
        ..FREE
    };
    let (ok, fx) = c.open_fairplay_link(&u("https://quiz.example.edu/q/1"), &locked, T0);
    assert!(!ok && fx.is_empty());
    let cases = [
        (
            "locked",
            SiteBrowserState {
                locked: true,
                ..FREE
            },
        ),
        (
            "prelocked",
            SiteBrowserState {
                pre_locked: true,
                ..FREE
            },
        ),
        (
            "attempt",
            SiteBrowserState {
                attempt_bound: true,
                ..FREE
            },
        ),
        (
            "native lock saved",
            SiteBrowserState {
                native_lock_saved: true,
                ..FREE
            },
        ),
        (
            "external",
            SiteBrowserState {
                external_active: true,
                ..FREE
            },
        ),
        (
            "exam lock busy",
            SiteBrowserState {
                exam_lock_busy: true,
                ..FREE
            },
        ),
        (
            "device preview",
            SiteBrowserState {
                device_preview: true,
                ..FREE
            },
        ),
    ];
    for (name, s) in cases {
        let mut g = coord();
        let (res, fx) = g.open_typed("example.com", &s, T0);
        assert_eq!(
            res,
            OpenSiteResult::Refused("Finish or leave the current exam first.".into()),
            "{name}"
        );
        assert!(fx.is_empty(), "{name}");
    }
    let mut gp = coord();
    assert!(
        matches!(gp.open_typed("", &locked, T0).0, OpenSiteResult::Problem(_)),
        "bad address is a problem even when busy"
    );
}

#[test]
fn visits_are_counted_only_when_free() {
    let mut v = coord();
    let fx = v.count_visit(
        &u("https://example.com/a?token=1#x"),
        Some("Example"),
        &FREE,
        T0,
    );
    assert_eq!(
        count(&fx, |e| matches!(e, SiteEffect::RefreshTopSites(_))),
        1
    );
    let busy = SiteBrowserState {
        exam_lock_busy: true,
        ..FREE
    };
    assert!(
        v.count_visit(&u("https://other.example.com/"), Some("O"), &busy, T0)
            .is_empty()
    );
    let locked = SiteBrowserState {
        locked: true,
        ..FREE
    };
    assert!(
        v.count_visit(&u("https://other.example.com/"), Some("O"), &locked, T0)
            .is_empty()
    );
    assert!(
        v.count_visit(&u("http://localhost/x"), Some("L"), &FREE, T0)
            .is_empty(),
        "local site not counted"
    );
}

#[test]
fn home_parks_and_reuses_for_fifteen_minutes() {
    let mut hm = coord();
    hm.open_typed("example.com", &FREE, T0);
    let busy = SiteBrowserState {
        exam_lock_busy: true,
        ..FREE
    };
    let (ok, fx) = hm.home(&busy, T0);
    assert!(!ok && fx.is_empty() && hm.is_open());
    let (ok, fx) = hm.home(&FREE, T0);
    assert!(ok && fx == [SiteEffect::ParkAndShowFirstScreen]);
    assert!(!hm.is_open() && hm.has_browser() && hm.is_parked() && hm.status_origin().is_none());

    let mut pk = coord();
    pk.open_typed("example.com", &FREE, T0);
    pk.home(&FREE, T0);
    let mut now = T0 + 14 * 60_000 + 59_000;
    let (r, fx) = pk.open_typed("example.org", &FREE, now);
    assert!(
        matches!(r, OpenSiteResult::Open(_))
            && opened(&fx).len() == 1
            && count(&fx, |e| *e == SiteEffect::DiscardBrowser) == 0
    );
    assert!(
        pk.is_open() && !pk.is_parked(),
        "next search reuses the parked browser"
    );
    pk.home(&FREE, now);
    now += 15 * 60_000;
    let (r, fx) = pk.open_typed("example.net", &FREE, now);
    assert!(
        matches!(r, OpenSiteResult::Open(_))
            && count(&fx, |e| *e == SiteEffect::DiscardBrowser) == 1
            && pk.has_browser(),
        "exactly 15 minutes: wiped, then a fresh one opens"
    );
    assert_eq!(
        fx.first(),
        Some(&SiteEffect::DiscardBrowser),
        "the wipe comes before the open"
    );
    pk.home(&FREE, now);
    now += 2 * 3_600_000;
    let (_, fx) = pk.open_fairplay_link(&u("https://example.edu/x"), &FREE, now);
    assert_eq!(
        count(&fx, |e| *e == SiteEffect::DiscardBrowser),
        1,
        "parked for hours: a link also gets a fresh browser"
    );
    // the 15 minutes count from the last Home
    let mut c = coord();
    c.open_typed("example.com", &FREE, T0);
    c.home(&FREE, T0);
    c.open_typed("example.com", &FREE, T0 + 60_000);
    c.home(&FREE, T0 + 60_000);
    let (_, fx) = c.open_typed("example.com", &FREE, T0 + 60_000 + 14 * 60_000);
    assert_eq!(count(&fx, |e| *e == SiteEffect::DiscardBrowser), 0);
    // a refused open while locked keeps the park untouched
    let mut rk = coord();
    rk.open_typed("example.com", &FREE, T0);
    rk.home(&FREE, T0);
    let (r, fx) = rk.open_typed(
        "example.com",
        &SiteBrowserState {
            locked: true,
            ..FREE
        },
        T0 + 3_600_000,
    );
    assert!(matches!(r, OpenSiteResult::Refused(_)) && fx.is_empty() && rk.is_parked());
}

#[test]
fn every_wipe_path_deletes_the_browser() {
    let mut wp = coord();
    wp.open_typed("example.com", &FREE, T0);
    wp.home(&FREE, T0);
    assert_eq!(wp.wipe(), [SiteEffect::DiscardBrowser]);
    assert!(!wp.has_browser() && !wp.is_parked());
    let (_, fx) = wp.open_typed("example.com", &FREE, T0);
    assert!(
        opened(&fx).len() == 1 && wp.has_browser(),
        "after a wipe the next search is a fresh browser"
    );
    assert_eq!(wp.wipe(), [SiteEffect::DiscardBrowser]);
    assert!(!wp.is_open() && wp.status_origin().is_none());
    assert!(wp.wipe().is_empty(), "wipe with no browser does nothing");
    let mut ex = coord();
    ex.open_typed("example.com", &FREE, T0);
    let good = payload_challenge("https://example.com");
    let (_, fx) = ex.on_main_frame_response(Some(&good), &u("https://example.com/q"), true, &FREE);
    assert_eq!(
        count(&fx, |e| matches!(e, SiteEffect::BeginExamLock { .. })),
        1
    );
    assert_eq!(ex.wipe(), [SiteEffect::DiscardBrowser]);
    assert!(
        !ex.has_browser(),
        "exam lock then wipe leaves no browser behind"
    );
}

#[test]
fn the_challenge_gate_end_to_end() {
    let good = payload_challenge("https://quiz.example.edu");
    let mut ch = coord();
    let page = u("https://quiz.example.edu/quizzes/42/take");
    let (k, fx) = ch.on_main_frame_response(Some(&good), &page, true, &FREE);
    assert_eq!(k, ChallengeKind::Accept);
    assert_eq!(
        fx,
        [SiteEffect::BeginExamLock {
            challenge: good.clone(),
            page: page.clone()
        }]
    );
    let http_page = u("http://quiz.example.edu/quizzes/42/take");
    let (k, fx) = ch.on_main_frame_response(Some(&good), &http_page, true, &FREE);
    assert_eq!(k, ChallengeKind::RefuseOrigin);
    assert_eq!(
        fx,
        [SiteEffect::ShowMessage {
            text: REFUSED_TEXT.to_owned(),
            error: true
        }]
    );
    let http_chal = payload_challenge("http://quiz.example.edu");
    assert_eq!(
        ch.on_main_frame_response(Some(&http_chal), &page, true, &FREE)
            .0,
        ChallengeKind::RefuseOrigin
    );
    assert_eq!(
        ch.on_main_frame_response(Some(&http_chal), &http_page, true, &FREE)
            .0,
        ChallengeKind::Accept
    );
    assert_eq!(
        ch.on_main_frame_response(
            Some(&payload_challenge("https://evil.example")),
            &page,
            true,
            &FREE
        )
        .0,
        ChallengeKind::RefuseOrigin
    );
    let (k, fx) = ch.on_main_frame_response(None, &page, true, &FREE);
    assert!(k == ChallengeKind::None && fx.is_empty());
    let busy = SiteBrowserState {
        exam_lock_busy: true,
        ..FREE
    };
    let (_, fx) = ch.on_main_frame_response(Some(&good), &page, true, &busy);
    assert!(fx.is_empty(), "challenge ignored while an exam is busy");
    assert!(!ch.exam_challenge(&good, &page, &busy).0);
}

#[test]
fn lock_end_and_failures() {
    let c = coord();
    let fx = c.exam_lock_ended(Some(
        "The time limit for this exam passed. Your computer is unlocked.",
    ));
    assert_eq!(fx[0], SiteEffect::ShowWindow);
    assert!(
        matches!(&fx[1], SiteEffect::ShowMessage { text, error: false } if text.contains("time limit"))
    );
    assert_eq!(
        c.exam_lock_ended(None),
        [SiteEffect::ShowWindow, SiteEffect::HideMessage]
    );
    assert_eq!(
        c.exam_failed("x"),
        [SiteEffect::ShowMessage {
            text: "x".into(),
            error: true
        }]
    );
}
