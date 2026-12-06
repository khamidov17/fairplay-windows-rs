//! Port of `CanvasTests.cs`.
use fp_session::canvas::*;
use fp_session::canvas_finish as finish;
use fp_session::canvas_state::CanvasExamState;
use fp_session::site_rule::SiteRule;
use serde_json::Value;
use std::time::Duration;

const HOST: &str = "canvas.dku.edu";
const START: &str = "https://canvas.dku.edu/courses/123/quizzes/456";

fn sc(kind: &str, open: bool) -> CanvasScope {
    let mut s = CanvasScope::new("123", kind, "456", open);
    s.sign_in_hosts = vec!["login.microsoftonline.com".into(), "*.sso.dku.edu".into()];
    if kind == "quizzes" {
        s.quiz_lti_hosts = vec!["*.quiz-lti-iad-prod.instructure.com".into()];
    }
    s
}
fn q() -> CanvasScope {
    sc("quizzes", false)
}

fn decide_h(path: &str, phase: CanvasPhase, kind: &str, open: bool, host: &str) -> CanvasDecision {
    CanvasNavigation::decide(
        Some(&format!("https://{host}{path}")),
        HOST,
        &sc(kind, open),
        phase,
        false,
    )
}
fn decide(path: &str, phase: CanvasPhase) -> CanvasDecision {
    decide_h(path, phase, "quizzes", false, HOST)
}
fn decide_open(path: &str, phase: CanvasPhase, open: bool) -> CanvasDecision {
    decide_h(path, phase, "quizzes", open, HOST)
}
fn page(path: &str) -> String {
    format!("https://canvas.dku.edu{path}")
}
fn domains() -> Vec<String> {
    vec!["canvas.dku.edu".into(), "login.microsoftonline.com".into()]
}
fn make_with(url: &str, scope: CanvasScope, restored: bool) -> CanvasExamState {
    CanvasExamState::try_create(Some(url), &domains(), true, Some(&scope), restored, false).unwrap()
}
fn make() -> CanvasExamState {
    make_with(START, q(), false)
}
fn scope_of(json: &str) -> Option<CanvasScope> {
    CanvasScope::from_json(&serde_json::from_str::<Value>(json).unwrap())
}
fn rules(raw: &[&str]) -> Vec<SiteRule> {
    raw.iter().filter_map(|r| SiteRule::parse(r)).collect()
}
use CanvasDecision::{Allow, Block};
use CanvasPhase::{Lobby, Quiz};

#[test]
fn host_policy() {
    let r = rules(&[
        "canvas.dku.edu",
        "*.instructure.com",
        "login.microsoftonline.com",
    ]);
    let a = |s: &str| CanvasPolicy::allows(Some(s), &r);
    assert!(
        a("https://canvas.dku.edu/courses/1/quizzes/2")
            && a("https://x.instructure.com/a")
            && a("https://login.microsoftonline.com/common/oauth2")
    );
    assert!(!a("http://canvas.dku.edu/courses/1"));
    assert!(
        !a("https://x.canvas.dku.edu/")
            && !a("https://canvas.dku.edu.evil.com/")
            && !a("https://evilcanvas.dku.edu/")
            && !a("https://canvas.dku.edu./")
    );
    assert!(
        !a("https://canvas.dku.edu:8443/")
            && !a("https://user:pw@canvas.dku.edu/")
            && !a("https://canvas.dku.edu@evil.com/")
            && a("https://canvas.dku.edu:443/x")
    );
    assert!(!a("data:text/html,hi") && !a("javascript:alert(1)") && !a("") && !a("not a url"));
}

#[test]
fn lobby_pages() {
    let allowed = [
        "/",
        "",
        "/login",
        "/login/",
        "/login/saml",
        "/login/canvas/x/y",
        "/courses/123",
        "/courses/123/",
        "/courses/123/quizzes",
        "/courses/123/quizzes/",
        "/courses/123/assignments",
        "/courses/123/quizzes/456",
        "/courses/123/quizzes/456/",
        "/courses/123/quizzes/456/take",
        "/courses/123/quizzes/456/take/questions/9",
        "/courses/123/quizzes/456/submissions/7",
        "/courses/123/quizzes/456?x=1",
        "/courses/123/quizzes/456#frag",
        "/courses/123/quizzes/456/take?user_id=1&x=/inbox",
    ];
    for p in allowed {
        assert_eq!(decide(p, Lobby), Allow, "lobby allow {p}");
    }
    assert_eq!(
        decide_h(
            "/courses/123/assignments/456",
            Lobby,
            "assignments",
            false,
            HOST
        ),
        Allow
    );
    assert_eq!(
        decide_h(
            "/courses/123/assignments/456/submissions/1",
            Lobby,
            "assignments",
            false,
            HOST
        ),
        Allow
    );
    let blocked = [
        "/dashboard",
        "/courses",
        "/courses/",
        "/courses/12",
        "/courses/1234",
        "/courses/124",
        "/courses/12/quizzes/456",
        "/courses/124/quizzes/456",
        "/courses/999/quizzes/456",
        "/courses/123/quizzes/4567",
        "/courses/123/quizzes/45",
        "/courses/123/quizzes/456x",
        "/courses/123/quizzes/x456",
        "/courses/123/quizzes/0456",
        "/courses/123/quizzes/457",
        "/courses/123/assignments/456",
        "/courses/123/quizzes/456abc/take",
        "/courses/123/pages",
        "/courses/123/pages/home",
        "/courses/123/modules",
        "/courses/123/files",
        "/courses/123/grades",
        "/courses/123/discussion_topics",
        "/courses/123/users",
        "/courses/123/quizzes/new",
        "/courses/123/quizzes/456a",
        "/courses/123x/quizzes/456",
        "/loginx",
        "/login-evil",
        "/files/1",
        "/conversations",
        "/conversations/1",
        "/inbox",
        "/inbox/",
        "/profile",
        "/profile/settings",
        "/groups/1",
        "/calendar",
        "/calendar?include_contexts=course_123",
        "/accounts/1",
        "/api/v1/courses",
        "/users/5",
        "/users/self/files",
    ];
    for p in blocked {
        assert_eq!(decide(p, Lobby), Block, "lobby block {p}");
    }
    assert_eq!(
        decide_h(
            "/courses/123/quizzes/456",
            Lobby,
            "assignments",
            false,
            HOST
        ),
        Block
    );
    assert_eq!(
        decide_h(
            "/courses/123/assignments/4567",
            Lobby,
            "assignments",
            false,
            HOST
        ),
        Block
    );
}

#[test]
fn look_alikes_are_blocked_in_both_phases() {
    let paths = [
        "/courses/123/quizzes/456/../../../inbox",
        "/courses/123/quizzes/456/..",
        "/courses/123/quizzes/456/../789",
        "/courses/123/./quizzes/456",
        "/courses/123/quizzes/456/.",
        "/courses/123/quizzes/456%2f..%2f..%2finbox",
        "/courses/123%2fquizzes/456",
        "/courses/123/quizzes%2F456",
        "/courses/123/quizzes/456%5c..",
        "/courses/123/quizzes/456/%2e%2e/x",
        "/courses/123/quizzes/456/%2E%2E/x",
        "/courses/123/quizzes/456/.%2e/inbox",
        "/courses/123/quizzes/456/%2e/x",
        "/courses/123//quizzes/456",
        "//courses/123/quizzes/456",
        "/courses/123/quizzes/456//",
        "/courses/123/quizzes/456//take",
        "/courses/123/quizzes/456%00",
        "/courses/123/quizzes/456%20",
        "/courses/123/quizzes/456;x",
        "/courses/%31%32%33/quizzes/456",
        "/courses/123/quizzes/456\\..\\inbox",
    ];
    for p in paths {
        for phase in [Lobby, Quiz] {
            assert_eq!(decide(p, phase), Block, "look-alike {phase:?} {p}");
        }
    }
}

#[test]
fn case_and_query() {
    for p in [
        "/Courses/123/quizzes/456",
        "/courses/123/Quizzes/456",
        "/COURSES/123/QUIZZES/456",
        "/Login",
        "/Courses/123",
        "/courses/123/quizzes/456/TAKE/../x",
    ] {
        assert_eq!(decide(p, Lobby), Block, "{p}");
    }
    assert_eq!(decide("/courses/123/quizzes/456/Take", Lobby), Allow);
    for p in [
        "/Inbox",
        "/INBOX/1",
        "/Conversations",
        "/API/v1/x",
        "/Users/self",
        "/CALENDAR",
        "/Courses/999/pages",
    ] {
        assert_eq!(decide(p, Lobby), Block);
        assert_eq!(decide_open(p, Quiz, true), Block);
    }
    assert_eq!(decide("/inbox?next=/courses/123/quizzes/456", Lobby), Block);
    assert_eq!(decide("/inbox#/courses/123/quizzes/456", Lobby), Block);
    assert_eq!(
        decide("/courses/999?next=/courses/123/quizzes/456", Lobby),
        Block
    );
    assert_eq!(
        decide("/courses/123/quizzes/456?return_to=/inbox", Lobby),
        Allow
    );
    assert_eq!(decide("/courses/123/quizzes/456#/inbox", Quiz), Allow);
    assert_eq!(
        decide("/courses/123/quizzes/4567?x=/courses/123/quizzes/456", Quiz),
        Block
    );
    assert_eq!(decide("/courses/123/quizzes/456%3F/x", Quiz), Block);
    assert_eq!(decide("/courses/123/quizzes/456%23/x", Quiz), Block);
}

#[test]
fn quiz_phase() {
    for p in [
        "/courses/123/quizzes/456",
        "/courses/123/quizzes/456/",
        "/courses/123/quizzes/456/take",
        "/courses/123/quizzes/456/submissions/9",
        "/courses/123/quizzes/456/history?version=1",
    ] {
        assert_eq!(decide(p, Quiz), Allow, "{p}");
    }
    for p in [
        "/login",
        "/login/",
        "/login/saml",
        "/login/session_token?return_to=/inbox",
    ] {
        assert_eq!(decide(p, Quiz), Allow);
        assert_eq!(decide_h(p, Quiz, "assignments", false, HOST), Allow);
    }
    for p in [
        "/loginx",
        "/Login",
        "/login/../inbox",
        "/login/%2e%2e/inbox",
        "/login%2f..%2finbox",
    ] {
        assert_eq!(decide(p, Quiz), Block, "{p}");
    }
    let blocked = [
        "/",
        "/courses/123",
        "/courses/123/quizzes",
        "/courses/123/assignments",
        "/courses/123/pages/x",
        "/courses/123/modules",
        "/courses/123/files/1",
        "/courses/123/wiki/x",
        "/files/1",
        "/courses/12",
        "/courses/123/quizzes/4567",
        "/courses/123/quizzes/456x",
        "/courses/999/quizzes/456",
        "/conversations",
        "/inbox",
        "/profile",
        "/groups/1",
        "/calendar",
        "/accounts/1",
        "/api/v1/users/self",
        "/users/1",
        "/dashboard",
    ];
    for p in blocked {
        assert_eq!(decide(p, Quiz), Block, "{p}");
    }
    assert_eq!(
        decide_h(
            "/courses/123/assignments/456/anything",
            Quiz,
            "assignments",
            false,
            HOST
        ),
        Allow
    );
    assert_eq!(
        decide_h("/courses/123/quizzes/456", Quiz, "assignments", false, HOST),
        Block
    );
}

#[test]
fn open_book() {
    let material = [
        "/courses/123/pages",
        "/courses/123/pages/week-1",
        "/courses/123/modules",
        "/courses/123/modules/items/5",
        "/courses/123/files",
        "/courses/123/files/77",
        "/courses/123/files/folder/a/b",
        "/courses/123/wiki/page",
        "/courses/123/pages/",
        "/courses/123/quizzes/456/take",
    ];
    for p in material {
        assert_eq!(decide_open(p, Quiz, true), Allow, "{p}");
        let closed = if p.contains("quizzes") { Allow } else { Block };
        assert_eq!(decide_open(p, Quiz, false), closed, "{p}");
    }
    let blocked = [
        "/courses/123/files/77/download",
        "/files/77/download",
        "/courses/123/files/77/download/x",
        "/courses/12/pages/x",
        "/courses/1234/modules",
        "/courses/999/files/1",
        "/courses/123/pagesx",
        "/courses/123/modulesx/1",
        "/courses/123/filesx",
        "/courses/123/grades",
        "/courses/123/users",
        "/courses/123/discussion_topics",
        "/courses/123/quizzes",
        "/courses/123/assignments",
        "/courses/123",
        "/filesx/1",
        "/file/1",
        "/",
        "/files",
        "/files/77",
        "/files/77/preview",
        "/files/folder/courses_999",
        "/files/folder/groups_9",
        "/files/folder/users_5",
        "/courses/123/pages/../../999/pages",
        "/courses/123/files/1%2f..%2f..",
        "/courses/123/modules/%2e%2e/x",
    ];
    for p in blocked {
        assert_eq!(decide_open(p, Quiz, true), Block, "{p}");
    }
    assert_eq!(decide_open("/courses/123/pages/x", Lobby, true), Block);
    assert_eq!(decide_open("/courses/123/modules", Lobby, true), Block);
}

#[test]
fn always_blocked_everywhere() {
    let paths = [
        "/conversations",
        "/conversations/1/x",
        "/inbox",
        "/inbox/compose",
        "/profile",
        "/profile/communication",
        "/groups",
        "/groups/9/pages",
        "/calendar",
        "/calendar/x",
        "/courses/999",
        "/courses/999/pages",
        "/courses/999/quizzes/456",
        "/accounts",
        "/accounts/1/x",
        "/api/v1/courses",
        "/users",
        "/users/self/files",
    ];
    for p in paths {
        for phase in [Lobby, Quiz] {
            for open in [false, true] {
                assert_eq!(decide_open(p, phase, open), Block, "{p}");
                assert_eq!(decide_h(p, phase, "assignments", open, HOST), Block, "{p}");
            }
        }
    }
}

#[test]
fn other_hosts() {
    assert_eq!(
        decide_h(
            "/inbox",
            Lobby,
            "quizzes",
            false,
            "login.microsoftonline.com"
        ),
        Allow
    );
    assert_eq!(
        decide_h("/inbox", Lobby, "quizzes", false, "canvas.dku.edu.evil.com"),
        Allow
    );
    assert_eq!(
        decide_h("/inbox", Lobby, "quizzes", false, "CANVAS.dku.edu"),
        Block
    );
    let d = |p: &str, h: &str| decide_h(p, Quiz, "quizzes", false, h);
    assert_eq!(d("/anything", "login.microsoftonline.com"), Allow);
    assert_eq!(d("/x", "a.sso.dku.edu"), Allow);
    assert_eq!(d("/x", "sso.dku.edu"), Block);
    assert_eq!(d("/x", "login.example.com"), Block);
    assert_eq!(d("/x", "LOGIN.microsoftonline.com"), Allow);
    assert_eq!(d("/x", "login.microsoftonline.com.evil.com"), Block);
    assert_eq!(
        CanvasNavigation::decide(
            Some("http://login.microsoftonline.com/x"),
            HOST,
            &q(),
            Quiz,
            false
        ),
        Block
    );
    assert_eq!(
        CanvasNavigation::decide(
            Some("https://login.microsoftonline.com:8443/x"),
            HOST,
            &q(),
            Quiz,
            false
        ),
        Block
    );
    assert_eq!(d("/anything", "x.quiz-lti-iad-prod.instructure.com"), Allow);
    assert_eq!(d("/inbox", "canvas.dku.edu.evil.com"), Block);
    assert_eq!(d("/", "files.example.com"), Block);
    assert_eq!(d("/", "notlogin.example.com"), Block);
    let other = CanvasUrl::parse(Some("https://files.example.com/x")).unwrap();
    assert_eq!(
        CanvasNavigation::decide_url(&other, HOST, &q(), Quiz, true),
        Block
    );
    assert_eq!(
        CanvasNavigation::decide_url(&other, HOST, &q(), Lobby, true),
        Allow
    );
    assert_eq!(
        CanvasNavigation::decide(
            Some("https://login.microsoftonline.com/x"),
            HOST,
            &q(),
            Quiz,
            true
        ),
        Allow
    );
}

#[test]
fn segments_and_urls() {
    let s = |p: &str| CanvasNavigation::segments(p);
    assert!(s("").unwrap().is_empty() && s("/").unwrap().is_empty());
    assert_eq!(s("/a/b/").unwrap(), ["a", "b"]);
    for bad in [
        "/a//b",
        "/a/b//",
        "/a/../b",
        "/a/%2E%2e/b",
        "/a%2Fb",
        "a/b",
        "/a\\b",
        "/a/./b",
    ] {
        assert!(s(bad).is_none(), "{bad}");
    }
    assert_eq!(s("/a%20b").unwrap(), ["a%20b"]);
    assert!(
        CanvasNavigation::segments_of(&CanvasUrl::parse(Some("https://c.example.edu")).unwrap())
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        CanvasNavigation::segments_of(
            &CanvasUrl::parse(Some("https://c.example.edu/a/b?x=/y#/z")).unwrap()
        )
        .unwrap(),
        ["a", "b"]
    );
    let u = CanvasUrl::parse(Some("HTTPS://User@Canvas.DKU.edu:8443/p?q#f")).unwrap();
    assert_eq!(
        (
            u.scheme.as_str(),
            u.host.as_str(),
            u.port,
            u.has_user_info,
            u.encoded_path.as_str(),
            u.query.as_deref()
        ),
        ("https", "canvas.dku.edu", Some(8443), true, "/p", Some("q"))
    );
    for bad in [
        "https://exa mple.com/",
        "https://h:99999/",
        "https://h:ab/",
        "",
        "noscheme",
    ] {
        assert!(CanvasUrl::parse(Some(bad)).is_none(), "{bad}");
    }
}

#[test]
fn phase_entry_landing_and_sign_in() {
    let enters =
        |p: &str, kind: &str| CanvasNavigation::enters_quiz(Some(&page(p)), HOST, &sc(kind, false));
    for p in [
        "/courses/123/quizzes/456/take",
        "/courses/123/quizzes/456/take/",
        "/courses/123/quizzes/456/take?preview=1",
    ] {
        assert!(enters(p, "quizzes"), "{p}");
    }
    for p in [
        "/courses/123/quizzes/456",
        "/courses/123/quizzes/456/submissions/1",
        "/courses/123/quizzes/4567/take",
        "/courses/12/quizzes/456/take",
        "/courses/123/quizzes/456/taken",
        "/courses/123/quizzes/456/%2e%2e/take",
        "/courses/123/quizzes",
        "/",
    ] {
        assert!(!enters(p, "quizzes"), "{p}");
    }
    for p in [
        "/courses/123/assignments/456",
        "/courses/123/assignments/456/",
        "/courses/123/assignments/456/submissions/2",
    ] {
        assert!(enters(p, "assignments"), "{p}");
    }
    for p in [
        "/courses/123/assignments/4567",
        "/courses/123/assignments",
        "/courses/999/assignments/456",
    ] {
        assert!(!enters(p, "assignments"), "{p}");
    }
    assert!(!CanvasNavigation::enters_quiz(
        Some("https://evil.example.com/courses/123/quizzes/456/take"),
        HOST,
        &q()
    ));
    let landing = |s: &str| CanvasNavigation::is_landing(Some(s), HOST, &q());
    for s in [
        "https://canvas.dku.edu/",
        "https://canvas.dku.edu",
        "https://canvas.dku.edu/?login_success=1",
        "https://canvas.dku.edu/courses/123",
        "https://canvas.dku.edu/courses/123/",
    ] {
        assert!(landing(s), "{s}");
    }
    for s in [
        "https://canvas.dku.edu/courses/12",
        "https://canvas.dku.edu/courses/1234",
        "https://canvas.dku.edu/courses/123/pages",
        "https://canvas.dku.edu/login",
        "https://other.example.com/",
    ] {
        assert!(!landing(s), "{s}");
    }
    let sign_in = |s: &str| CanvasNavigation::is_sign_in(Some(s), HOST);
    assert!(
        sign_in("https://canvas.dku.edu/login/saml")
            && sign_in("https://login.microsoftonline.com/x")
    );
    assert!(!sign_in("https://canvas.dku.edu/") && !sign_in("https://canvas.dku.edu/courses/123"));
}

#[test]
fn scope_parsing() {
    assert_eq!(
        scope_of(r#"{"course_id":"123","item_kind":"quizzes","item_id":"456","open_book":true}"#),
        Some(CanvasScope::new("123", "quizzes", "456", true))
    );
    let a = scope_of(r#"{"course_id":"1","item_kind":"assignments","item_id":"2"}"#).unwrap();
    assert!(!a.open_book && a.item_kind == "assignments");
    assert_eq!(
        scope_of(r#"{"course_id":7,"item_kind":"quizzes","item_id":8,"open_book":false}"#)
            .unwrap()
            .course_id,
        "7"
    );
    assert!(
        !scope_of(r#"{"course_id":"1","item_kind":"quizzes","item_id":"2","open_book":"yes"}"#)
            .unwrap()
            .open_book
    );
    let w = scope_of(r#"{"course_id":"1","item_kind":"quizzes","item_id":"2","sign_in_hosts":["Login.Example.edu","*.sso.example.edu"],"quiz_lti_hosts":["*.lti.example.com"]}"#).unwrap();
    assert_eq!(w.sign_in_hosts, ["login.example.edu", "*.sso.example.edu"]);
    assert_eq!(w.quiz_lti_hosts, ["*.lti.example.com"]);
    assert!(
        w.is_sign_in_host("login.example.edu")
            && w.is_sign_in_host("a.b.sso.example.edu")
            && !w.is_sign_in_host("sso.example.edu")
            && !w.is_sign_in_host("evil-login.example.edu")
            && w.is_quiz_lti_host("x.lti.example.com")
    );
    let e = scope_of(r#"{"course_id":"1","item_kind":"quizzes","item_id":"2","sign_in_hosts":[],"quiz_lti_hosts":null}"#).unwrap();
    assert!(e.sign_in_hosts.is_empty() && e.quiz_lti_hosts.is_empty());
    for bad_hosts in [
        "\"x\"",
        "[5]",
        "[\"\"]",
        "[\"a b.com\"]",
        "[\"a.com/x\"]",
        "[\"*x.com\"]",
        "[\"*.\"]",
        "[\"a..com\"]",
        "[\"a.com:443\"]",
        "{}",
    ] {
        let json = format!(
            "{{\"course_id\":\"1\",\"item_kind\":\"quizzes\",\"item_id\":\"2\",\"sign_in_hosts\":{bad_hosts}}}"
        );
        assert!(scope_of(&json).is_none(), "{bad_hosts}");
    }
    let bad = [
        "\"x\"".to_owned(),
        "5".into(),
        "{}".into(),
        "[]".into(),
        r#"{"course_id":"12a","item_kind":"quizzes","item_id":"2"}"#.into(),
        r#"{"course_id":"","item_kind":"quizzes","item_id":"2"}"#.into(),
        r#"{"course_id":"1","item_kind":"pages","item_id":"2"}"#.into(),
        r#"{"course_id":"1","item_kind":"quizzes"}"#.into(),
        r#"{"course_id":"1/2","item_kind":"quizzes","item_id":"2"}"#.into(),
        r#"{"course_id":"1","item_kind":"quizzes","item_id":-2}"#.into(),
        r#"{"course_id":"1","item_kind":"quizzes","item_id":2.5}"#.into(),
        r#"{"course_id":"1","item_kind":7,"item_id":2}"#.into(),
        "{\"course_id\":\"\\u0661\",\"item_kind\":\"quizzes\",\"item_id\":\"2\"}".into(),
        format!(
            "{{\"course_id\":\"{}\",\"item_kind\":\"quizzes\",\"item_id\":\"2\"}}",
            "9".repeat(21)
        ),
    ];
    for json in &bad {
        assert!(scope_of(json).is_none(), "{json}");
    }
    assert!(
        scope_of(&format!(
            "{{\"course_id\":\"{}\",\"item_kind\":\"quizzes\",\"item_id\":\"2\"}}",
            "9".repeat(20)
        ))
        .is_some()
    );
    assert_eq!(q().item_path(), "/courses/123/quizzes/456");
}

#[test]
fn download_queries() {
    for qs in [
        "?download=1",
        "?download",
        "?Download=1",
        "?DOWNLOAD_FRD=1",
        "?download_frd=1",
        "?x=1&download_frd=1",
        "?x=1&Download=true#frag",
        "?%64ownload=1",
    ] {
        assert_eq!(
            decide_open(&format!("/courses/123/files/77{qs}"), Quiz, true),
            Block,
            "{qs}"
        );
        assert_eq!(decide_open(&format!("/files/77{qs}"), Quiz, true), Block);
        assert_eq!(
            decide(&format!("/courses/123/quizzes/456{qs}"), Lobby),
            Block
        );
    }
    for ok in [
        "/courses/123/files/77?wrap=1&x=download",
        "/courses/123/files/77?downloads=1",
        "/courses/123/files/77?wrap=1",
    ] {
        assert_eq!(decide_open(ok, Quiz, true), Allow, "{ok}");
    }
}

#[test]
fn recovery_gate() {
    let mut gate = CanvasRecoveryGate::new();
    let t0 = Duration::from_secs(1000);
    let first = gate.should_recover(t0);
    let too_soon = gate.should_recover(t0 + Duration::from_millis(500));
    let still_soon = gate.should_recover(t0 + Duration::from_millis(990));
    let later = gate.should_recover(t0 + Duration::from_millis(1000));
    let after = gate.should_recover(t0 + Duration::from_millis(2500));
    assert!(first && !too_soon && !still_soon && later && after);
    let mut log = CanvasRecoveryGate::new();
    assert!(
        log.first_time("canvas page /inbox")
            && !log.first_time("canvas page /inbox")
            && log.first_time("canvas page /calendar")
    );
    for i in 0..CanvasRecoveryGate::MAX_REMEMBERED + 5 {
        log.first_time(&format!("p{i}"));
    }
    assert!(log.first_time("canvas page /inbox"));
}

#[test]
fn start_validation() {
    let d = domains();
    assert!(CanvasExamState::try_create(Some(START), &d, true, Some(&q()), false, false).is_some());
    assert!(CanvasExamState::try_create(Some(START), &d, false, None, false, false).is_none());
    assert!(CanvasExamState::try_create(Some(START), &d, true, None, false, false).is_none());
    let wrong = [
        "https://canvas.dku.edu/courses/123/quizzes/4567",
        "https://canvas.dku.edu/courses/12/quizzes/456",
        "https://canvas.dku.edu/inbox",
        "https://canvas.dku.edu/courses/123/assignments/456",
        "https://canvas.dku.edu/courses/123/quizzes/456/../789",
        "http://canvas.dku.edu/courses/123/quizzes/456",
        "https://canvas.dku.edu:8443/courses/123/quizzes/456",
        "https://user@canvas.dku.edu/courses/123/quizzes/456",
        "https://canvas.dku.edu/courses/123/quizzes/456?download=1",
        "",
    ];
    for url in wrong {
        assert!(
            CanvasExamState::try_create(Some(url), &d, true, Some(&q()), false, false).is_none(),
            "{url}"
        );
    }
    assert!(
        CanvasExamState::try_create(
            Some("https://canvas.dku.edu/courses/123/quizzes/456/edit"),
            &d,
            true,
            Some(&q()),
            false,
            false
        )
        .is_some()
    );
    let only_login = vec!["login.microsoftonline.com".to_owned()];
    let s = CanvasExamState::try_create(Some(START), &only_login, true, Some(&q()), false, false)
        .unwrap();
    assert!(s.allows(Some(START)) && s.rules().len() == 2);
    assert_eq!(make().rules().len(), 2);
    assert!(
        CanvasExamState::try_create(
            Some(START),
            &d,
            true,
            Some(&CanvasScope::new("123", "assignments", "456", false)),
            false,
            false
        )
        .is_none()
    );
}

#[test]
fn phase_follows_commits() {
    let mut c = make();
    assert!(c.phase() == Lobby && !c.locked_in());
    assert!(
        !c.blocks_main_frame(Some(&page("/")), false)
            && !c.blocks_main_frame(Some(&page("/courses/123")), false)
    );
    assert!(
        c.blocks_main_frame(Some(&page("/courses/999")), false)
            && c.blocks_main_frame(Some(&page("/inbox")), false)
    );
    assert!(
        c.allows_main_frame(Some(&page("/courses/123/quizzes/456")), false)
            && !c.allows_main_frame(Some("https://evil.example.com/"), false)
    );
    let a = c.committed(Some(&page("/courses/123/quizzes/456")));
    let b = c.committed(Some(&page("/courses/123/quizzes/4567/take")));
    assert!(!a && !b && c.phase() == Lobby);
    let started = c.committed(Some(&page("/courses/123/quizzes/456/take")));
    assert!(started && c.phase() == Quiz && c.locked_in());
    assert!(
        c.blocks_main_frame(Some(&page("/")), false)
            && c.blocks_main_frame(Some(&page("/courses/123")), false)
            && c.blocks_main_frame(Some(&page("/courses/123/quizzes")), false)
    );
    assert!(
        !c.blocks_main_frame(Some(&page("/courses/123/quizzes/456/take")), false)
            && !c.blocks_main_frame(Some(&page("/login/saml")), false)
            && !c.blocks_main_frame(Some("https://login.microsoftonline.com/x"), false)
    );
    let again = c.committed(Some(&page("/courses/123/quizzes/456/take")));
    c.committed(Some(&page("/")));
    assert!(!again && c.phase() == Quiz);
    assert_eq!(make().phase(), Lobby);

    let mut assignment = make_with(
        "https://canvas.dku.edu/courses/123/assignments/456",
        sc("assignments", false),
        false,
    );
    let entered = assignment.committed(Some(&page("/courses/123/assignments/456")));
    assert!(
        entered
            && assignment.phase() == Quiz
            && assignment.blocks_main_frame(Some(&page("/courses/123")), false)
    );

    let mut restored = make_with(START, q(), true);
    let second = restored.committed(Some(&page("/courses/123/quizzes/456/take")));
    assert!(
        restored.phase() == Quiz
            && restored.locked_in()
            && !second
            && restored.blocks_main_frame(Some(&page("/courses/123")), false)
    );
    assert!(
        CanvasExamState::try_create(Some(START), &domains(), false, None, true, false).is_none()
    );
}

#[test]
fn armed() {
    let mut c = make();
    assert!(!c.armed());
    c.committed(Some(&page("/courses/123/quizzes/456")));
    assert!(!c.armed() && c.phase() == Lobby);
    let started = c.committed(Some(&page("/courses/123/quizzes/456/take")));
    assert!(started && c.armed() && c.consume_armed_change() && !c.consume_armed_change());
    c.committed(Some(&page("/courses/123/quizzes/456/submissions/9")));
    assert!(c.armed() && !c.consume_armed_change());
    c.committed(Some(&page("/courses/123/quizzes/456")));
    assert!(!c.armed() && c.consume_armed_change());
    c.committed(Some(&page("/courses/123/quizzes/456/take")));
    c.go_to_quiz();
    assert!(!c.armed() && c.consume_armed_change());
    c.committed(Some(&page("/courses/123/quizzes/456/take")));
    c.committed(Some("https://login.microsoftonline.com/x"));
    c.committed(Some("about:blank"));
    assert!(c.armed());
    let mut a = make_with(
        "https://canvas.dku.edu/courses/123/assignments/456",
        CanvasScope::new("123", "assignments", "456", false),
        false,
    );
    a.committed(Some(&page("/courses/123/assignments/456")));
    assert!(a.armed() && a.phase() == Quiz);
    let d = domains();
    let new =
        || CanvasExamState::try_create(Some(START), &d, true, Some(&q()), true, true).unwrap();
    let r = new();
    assert!(r.armed() && r.locked_in());
    let mut r2 = new();
    r2.committed(Some(&page("/courses/123/quizzes/456")));
    assert!(r2.armed());
    r2.committed(Some(&page("/courses/123/quizzes/456/submissions/9")));
    r2.committed(Some(&page("/courses/123/quizzes/456")));
    assert!(!r2.armed());
    let mut r3 = new();
    r3.committed(Some(&page("/courses/123/quizzes/456/submissions/9")));
    r3.committed(Some(&page("/courses/123/quizzes/456")));
    assert!(!r3.armed());
    let history = finish::compile(Some(r"/quizzes/\d+/(submissions/\d+|history)"));
    let only_sub = finish::compile(Some(r"/submissions/\d+"));
    assert!(finish::matches(
        Some(&page("/courses/123/quizzes/456/history")),
        history.as_ref()
    ));
    assert!(!finish::matches(
        Some(&page("/courses/123/quizzes/456/history")),
        only_sub.as_ref()
    ));
    assert!(
        !CanvasExamState::try_create(Some(START), &d, true, Some(&q()), false, true)
            .unwrap()
            .armed()
    );
}

#[test]
fn not_https_counts_as_nothing() {
    let mut c = make();
    c.committed(Some("about:blank"));
    c.committed(Some("data:text/html,offline"));
    c.committed(Some("http://canvas.dku.edu/"));
    assert!(!c.auto_open_due(Some(&page("/"))));
    c.committed(Some(&page("/login/saml")));
    assert!(c.auto_open_due(Some(&page("/"))));
}

#[test]
fn popups() {
    let mut c = make();
    assert_eq!(c.popup_plan(None), CanvasPopupPlan::Child);
    assert_eq!(c.popup_plan(Some("about:blank")), CanvasPopupPlan::Child);
    assert_eq!(
        c.popup_plan(Some(&page("/courses/123/quizzes/456"))),
        CanvasPopupPlan::SameView
    );
    assert_eq!(
        c.popup_plan(Some(&page("/login/saml"))),
        CanvasPopupPlan::SameView
    );
    assert_eq!(
        c.popup_plan(Some("https://login.microsoftonline.com/x")),
        CanvasPopupPlan::Child
    );
    for blocked in [
        page("/inbox"),
        page("/courses/999"),
        "https://evil.example.com/".to_owned(),
        "http://canvas.dku.edu/courses/123/quizzes/456".to_owned(),
    ] {
        assert_eq!(
            c.popup_plan(Some(&blocked)),
            CanvasPopupPlan::Block,
            "{blocked}"
        );
    }
    c.committed(Some(&page("/courses/123/quizzes/456/take")));
    assert_eq!(
        c.popup_plan(Some(&page("/courses/123/pages/x"))),
        CanvasPopupPlan::Block
    );
    assert_eq!(
        c.popup_plan(Some(&page("/courses/123/quizzes/456/take"))),
        CanvasPopupPlan::SameView
    );
    assert_eq!(
        c.popup_plan(Some("https://login.microsoftonline.com/x")),
        CanvasPopupPlan::Child
    );
    assert_eq!(
        c.popup_plan(Some("https://evil.example.com/")),
        CanvasPopupPlan::Block
    );
    assert_eq!(c.popup_plan(Some("about:blank")), CanvasPopupPlan::Child);
    assert!(CanvasExamState::is_cross_host(
        Some("https://login.microsoftonline.com/"),
        Some(HOST)
    ));
    assert!(
        !CanvasExamState::is_cross_host(Some(&page("/x")), Some(HOST))
            && !CanvasExamState::is_cross_host(None, Some(HOST))
    );
}

#[test]
fn back_predicate_and_history() {
    let mut c = make();
    let b = |c: &CanvasExamState, p: &str| c.back_allowed(Some(&page(p)));
    assert!(
        b(&c, "/")
            && b(&c, "/login/saml")
            && b(&c, "/courses/123")
            && b(&c, "/courses/123/quizzes/456")
            && !b(&c, "/inbox")
    );
    assert!(!c.back_allowed(Some("https://exam.example.com/student/external/a1b2c3")));
    c.committed(Some(&page("/courses/123/quizzes/456/take")));
    assert!(
        b(&c, "/courses/123/quizzes/456")
            && b(&c, "/courses/123/quizzes/456/take")
            && !b(&c, "/")
            && !b(&c, "/login")
            && !b(&c, "/login/saml")
    );
    assert!(
        !c.back_allowed(Some("https://login.microsoftonline.com/x"))
            && !b(&c, "/courses/999/quizzes/456")
    );
    let mut open = make_with(START, sc("quizzes", true), false);
    open.committed(Some(&page("/courses/123/quizzes/456/take")));
    assert!(!open.back_allowed(Some(&page("/courses/123/pages/x"))));

    let mut c = make();
    assert!(c.back_target(None).is_none());
    for p in ["/login/saml", "/", "/courses/123", "/courses/123"] {
        c.committed(Some(&page(p)));
    }
    assert_eq!(c.back_target(Some(&page("/courses/123"))), Some(page("/")));
    c.go_back(Some(&page("/courses/123")));
    c.committed(Some(&page("/")));
    assert_eq!(c.back_target(Some(&page("/"))), Some(page("/login/saml")));
    c.committed(Some(&page("/inbox")));
    assert_eq!(c.back_target(Some(&page("/"))), Some(page("/login/saml")));
    c.committed(Some(&page("/courses/123/quizzes/456/take")));
    assert!(
        c.back_target(Some(&page("/courses/123/quizzes/456/take")))
            .is_none()
    );
    c.committed(Some(&page("/courses/123/quizzes/456")));
    assert_eq!(
        c.back_target(Some(&page("/courses/123/quizzes/456"))),
        Some(page("/courses/123/quizzes/456/take"))
    );
    let mut big = make();
    for i in 0..CanvasExamState::MAX_HISTORY + 20 {
        big.committed(Some(&page(&format!("/courses/123/quizzes/456?p={i}"))));
    }
    assert!(
        big.back_target(Some(&page(&format!(
            "/courses/123/quizzes/456?p={}",
            CanvasExamState::MAX_HISTORY + 19
        ))))
        .is_some()
    );
}

#[test]
fn block_reports() {
    let mut c = make();
    assert_eq!(
        c.report_blocked(Some(&page("/inbox?token=secret#frag")))
            .as_deref(),
        Some("canvas page /inbox")
    );
    assert!(c.report_blocked(Some(&page("/inbox?other=1"))).is_none());
    assert_eq!(
        c.report_blocked(Some(&page("/calendar"))).as_deref(),
        Some("canvas page /calendar")
    );
    assert!(
        CanvasExamState::block_detail(Some(&page(&format!("/{}", "a".repeat(400))))).len() <= 140
    );
    let mut many = make();
    let sent = (0..300)
        .filter(|i| {
            many.report_blocked(Some(&page(&format!("/p{i}"))))
                .is_some()
        })
        .count();
    assert_eq!(sent, CanvasExamState::MAX_BLOCK_REPORTS);
    assert_eq!(
        make()
            .report_blocked_host(Some("https://evil.example.com/a"))
            .as_deref(),
        Some("evil.example.com")
    );
    let mut hosts = make();
    hosts.report_blocked_host(Some("https://evil.example.com/a"));
    assert!(
        hosts
            .report_blocked_host(Some("https://evil.example.com/b"))
            .is_none()
    );
}

#[test]
fn recovery() {
    let mut c = make();
    c.committed(Some(&page("/courses/123/quizzes/456/take")));
    let mut clock = Duration::from_secs(10_000);
    let blocked = page("/inbox");
    let mut loads = Vec::new();
    for _ in 0..CanvasExamState::MAX_RECOVERIES {
        clock += Duration::from_secs(2);
        loads.push(c.recover(Some(&blocked), clock).load_url);
    }
    assert!(loads.iter().all(|l| l.as_deref() == Some(START)));
    clock += Duration::from_secs(2);
    assert_eq!(
        c.recover(Some(&blocked), clock).load_url.as_deref(),
        Some(START)
    );
    clock += Duration::from_secs(2);
    let stopped = c.recover(Some(&blocked), clock);
    clock += Duration::from_secs(2);
    let stopped2 = c.recover(Some(&blocked), clock);
    assert!(
        stopped.load_url.is_none()
            && stopped2.load_url.is_none()
            && stopped.blocked
            && !stopped.recheck
    );
    c.recover(Some(&page("/courses/123/quizzes/456/take")), clock);
    clock += Duration::from_secs(2);
    assert_eq!(
        c.recover(Some(&blocked), clock).load_url.as_deref(),
        Some(START)
    );

    let mut lobby = make();
    let t = Duration::from_secs(50_000);
    assert!(
        !lobby
            .recover(Some(&page("/courses/123/quizzes/456")), t)
            .blocked
            && !lobby.recover(Some("https://evil.example.com/"), t).blocked
            && !lobby.recover(None, t).blocked
    );
    let r1 = lobby.recover(Some(&page("/inbox")), t);
    let r2 = lobby.recover(Some(&page("/inbox")), t);
    let r3 = lobby.recover(Some(&page("/calendar")), t);
    assert!(
        r1.load_url.as_deref() == Some(START)
            && r2.load_url.is_none()
            && r3.load_url.is_none()
            && r2.recheck
            && r3.recheck
    );
    assert_eq!(
        r1.report_detail.as_deref(),
        Some("canvas page /inbox (in page)")
    );
    assert!(r2.report_detail.is_none());
    assert_eq!(
        r3.report_detail.as_deref(),
        Some("canvas page /calendar (in page)")
    );

    let mut back = make();
    back.committed(Some(&page("/")));
    back.committed(Some(&page("/courses/123")));
    assert_eq!(
        back.recover(Some(&page("/inbox")), t).load_url,
        Some(page("/courses/123"))
    );
}

#[test]
fn auto_open() {
    let mut c = make();
    assert!(!c.auto_open_due(Some(&page("/"))));
    c.committed(Some(&page("/login/saml")));
    assert!(
        !c.auto_open_due(Some(&page("/courses/123/pages")))
            && !c.auto_open_due(Some(&page("/courses/12")))
    );
    assert!(
        c.auto_open_due(Some(&page("/")))
            && !c.auto_open_due(Some(&page("/")))
            && !c.auto_open_due(Some(&page("/courses/123")))
    );
    for landing in ["/", "/courses/123"] {
        let mut warm = make();
        warm.committed(Some(&page(landing)));
        assert!(
            warm.auto_open_due(Some(&page(landing))) && !warm.auto_open_due(Some(&page(landing))),
            "{landing}"
        );
    }
    let mut on_item = make();
    on_item.committed(Some(&page("/courses/123/quizzes/456")));
    assert!(!on_item.auto_open_due(Some(&page("/courses/123/quizzes/456"))));
    on_item.committed(Some(&page("/")));
    assert!(!on_item.auto_open_due(Some(&page("/"))));
    let mut late = make();
    late.committed(Some(&page("/courses/123/pages/x")));
    late.committed(Some(&page("/")));
    assert!(!late.auto_open_due(Some(&page("/"))));
    let mut foreign = make();
    foreign.committed(Some("https://other.example.com/"));
    assert!(foreign.auto_open_due(Some(&page("/"))));
    let mut in_quiz = make();
    in_quiz.committed(Some(&page("/login")));
    in_quiz.committed(Some(&page("/courses/123/quizzes/456/take")));
    assert!(!in_quiz.auto_open_due(Some(&page("/"))));
}

#[test]
fn lock_in() {
    let mut c = make();
    assert!(!c.locked_in());
    c.committed(Some(&page("/courses/123/quizzes/456/take")));
    assert!(c.locked_in());
    assert!(
        c.blocks_main_frame(Some(&page("/")), false)
            && c.blocks_main_frame(Some(&page("/inbox")), false)
            && !c.blocks_main_frame(Some(&page("/courses/123/quizzes/456")), false)
    );
    let re = finish::compile(Some(r"/quizzes/\d+/(submissions/\d+|history)"));
    assert!(
        finish::matches(
            Some(&page("/courses/123/quizzes/456/submissions/9")),
            re.as_ref()
        ) && !c.blocks_main_frame(Some(&page("/courses/123/quizzes/456/submissions/9")), false)
    );
    c.set_finish_usable(false);
    assert!(!c.locked_in());
    c.set_finish_usable(true);
    assert!(c.locked_in());
}

#[test]
fn quiz_marker() {
    use std::time::SystemTime;
    let dir = std::env::temp_dir().join(format!("fp-session-canvas-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let now = SystemTime::now();
    assert!(!CanvasQuizMarker::is_set(&dir, "a1b2c3"));
    CanvasQuizMarker::set(&dir, "a1b2c3", false, now);
    assert!(CanvasQuizMarker::is_set(&dir, "a1b2c3") && !CanvasQuizMarker::is_set(&dir, "a1b2c4"));
    assert!(
        !CanvasQuizMarker::path_for(&dir, "a1b2c3")
            .file_name()
            .unwrap()
            .to_string_lossy()
            .contains("a1b2c3")
    );
    assert_eq!(
        CanvasQuizMarker::path_for(&dir, "../../x\\y")
            .parent()
            .unwrap(),
        dir
    );
    CanvasQuizMarker::clear(&dir, "a1b2c3");
    assert!(!CanvasQuizMarker::is_set(&dir, "a1b2c3"));
    CanvasQuizMarker::clear(&dir, "never-set");
    assert_eq!(
        make_with(START, q(), CanvasQuizMarker::is_set(&dir, "x")).phase(),
        Lobby
    );
    CanvasQuizMarker::set(&dir, "x", false, now);
    assert_eq!(
        make_with(START, q(), CanvasQuizMarker::is_set(&dir, "x")).phase(),
        Quiz
    );
    assert!(!CanvasQuizMarker::is_armed(&dir, "x"));
    CanvasQuizMarker::set(&dir, "x", true, now);
    assert!(
        CanvasQuizMarker::is_armed(&dir, "x")
            && CanvasQuizMarker::is_set(&dir, "x")
            && !CanvasQuizMarker::is_armed(&dir, "y")
    );
    CanvasQuizMarker::set(&dir, "x", false, now);
    assert!(!CanvasQuizMarker::is_armed(&dir, "x"));
    let _ = std::fs::remove_dir_all(&dir);
}
