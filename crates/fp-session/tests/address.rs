//! Ports of the typed-address, loopback, punycode and web-search checks of AddressConnectTests.cs.

use fp_session::address::*;
use fp_session::web_search::*;

fn text(s: &str) -> Option<String> {
    normalize(s).ok().map(|r| r.text)
}
fn ok(s: &str) -> NormalizedUrl {
    normalize(s).unwrap_or_else(|e| panic!("{s}: {e:?}"))
}
fn bad(s: &str) -> Option<UrlProblem> {
    normalize(s).err()
}

#[test]
fn single_label_hosts() {
    assert_eq!(
        text("http://exam/quiz/42").as_deref(),
        Some("http://exam/quiz/42")
    );
    assert_eq!(ok("http://exam/quiz/42").host, "exam");
    assert_eq!(
        text("https://exam:8443/").as_deref(),
        Some("https://exam:8443/")
    );
    for bare in ["exam", "exam/quiz/42", "//exam/quiz/42"] {
        assert!(text(bare).is_none(), "bare {bare} stays a search");
    }
    assert!(text("http://-exam").is_none());
    assert_eq!(
        text("https://intranet/x").as_deref(),
        Some("https://intranet/x")
    );
    assert_eq!(text("localhost").as_deref(), Some("http://localhost/"));
}

#[test]
fn typed_addresses_are_normalised() {
    let cases = [
        ("example.com", "https://example.com/"),
        ("http://10.200.31.64/", "http://10.200.31.64/"),
        ("https://localhost:3000/", "https://localhost:3000/"),
        (
            "https://exam.example.com/quiz?a=1#b",
            "https://exam.example.com/quiz?a=1#b",
        ),
        ("http://exam.example.com:80/", "http://exam.example.com:80/"),
        ("example.com:0080", "https://example.com:80/"),
        ("HTTP://Exam.Example.COM/Q", "http://exam.example.com/Q"),
        ("//example.com/x", "https://example.com/x"),
        ("example.com./x", "https://example.com/x"),
        ("example.com?x=1", "https://example.com/?x=1"),
        ("example.com:8080/a/b", "https://example.com:8080/a/b"),
        ("example.com/a%2Bb", "https://example.com/a%2Bb"),
        ("example.com/caf\u{e9}", "https://example.com/caf%C3%A9"),
        ("[::1]:8080/x", "http://[::1]:8080/x"),
        ("https://[2001:db8::1]/", "https://[2001:db8::1]/"),
        ("https://[2001:DB8::1]/", "https://[2001:db8::1]/"),
        ("  example.com \n", "https://example.com/"),
    ];
    for (typed, expected) in cases {
        assert_eq!(text(typed).as_deref(), Some(expected), "{typed}");
    }
    assert_eq!(ok("http://example.com/a").url.scheme(), "http");
    assert_eq!(ok("10.200.31.64").url.scheme(), "https");
    assert_eq!(ok("exam.campus.edu").url.scheme(), "https");
    assert_eq!(ok("localhost:3000").url.scheme(), "http");
    assert_eq!(ok("127.0.0.1:8080/a").url.scheme(), "http");
    assert_eq!(ok("http://127.0.0.1:8080/a").url.scheme(), "http");
    assert_eq!(ok("https://example.com/a").url.scheme(), "https");
    assert_eq!(ok("example.com").url.host_str(), Some("example.com"));
}

#[test]
fn dangerous_or_confusing_addresses_are_refused() {
    for b in [
        "javascript:alert(1)",
        "file:///etc/passwd",
        "data:text/html,hi",
        "ftp://example.com",
        "about:blank",
        "https://user:pw@example.com",
        "https://user@example.com",
        "exa mple.com",
        "",
        "https://",
        "https://exa\\mple.com",
    ] {
        assert!(text(b).is_none(), "{b}");
    }
}

#[test]
fn problems_are_named() {
    assert_eq!(bad("  "), Some(UrlProblem::Empty));
    assert_eq!(bad("exa mple.com"), Some(UrlProblem::HasSpaces));
    assert_eq!(
        bad(&format!("https://example.com/{}", "a".repeat(2100))),
        Some(UrlProblem::TooLong)
    );
    assert_eq!(
        bad("ftp://example.com"),
        Some(UrlProblem::UnsupportedScheme("ftp".into()))
    );
    assert_eq!(
        bad("javascript:alert(1)"),
        Some(UrlProblem::UnsupportedScheme("javascript".into()))
    );
    assert_eq!(
        bad("https://user:pw@example.com"),
        Some(UrlProblem::HasCredentials)
    );
    assert_eq!(bad("https://"), Some(UrlProblem::BadHost));
    assert_eq!(bad("https://exa\\mple.com"), Some(UrlProblem::BadHost));
    assert_eq!(bad("http:example"), Some(UrlProblem::BadHost));
    assert_eq!(bad("exam\u{1}ple.com"), Some(UrlProblem::BadHost));
    for p in [
        "example.com:0",
        "example.com:65536",
        "example.com:abc",
        "example.com:123456",
        "https://example.com:",
    ] {
        assert_eq!(bad(p), Some(UrlProblem::BadPort), "{p}");
    }
    assert_eq!(
        text("example.com:65535").as_deref(),
        Some("https://example.com:65535/")
    );
    assert_eq!(
        text("example.com:1").as_deref(),
        Some("https://example.com:1/")
    );
    assert!(matches!(
        bad("a:b:c"),
        Some(UrlProblem::BadHost) | Some(UrlProblem::UnsupportedScheme(_))
    ));
    assert_eq!(bad("[::1"), Some(UrlProblem::BadHost));
    assert_eq!(bad("[zzz]"), Some(UrlProblem::BadHost));
    assert_eq!(bad("[::1]x"), Some(UrlProblem::BadHost));
    assert!(text("[fe80::1%25en0]").is_none());
}

#[test]
fn problem_messages_are_the_macs() {
    assert_eq!(
        UrlProblem::Empty.message(),
        "Type a website address or an exam code."
    );
    assert_eq!(
        UrlProblem::HasSpaces.message(),
        "Addresses cannot contain spaces. Type a site such as example.com."
    );
    assert_eq!(UrlProblem::TooLong.message(), "That address is too long.");
    assert_eq!(
        UrlProblem::UnsupportedScheme("ftp".into()).message(),
        "Only web pages (http or https) can be opened. \"ftp:\" is not supported."
    );
    assert_eq!(
        UrlProblem::HasCredentials.message(),
        "Addresses with a name or password in front of the host are not accepted."
    );
    assert_eq!(
        UrlProblem::BadHost.message(),
        "That does not look like a website address."
    );
    assert_eq!(
        UrlProblem::BadPort.message(),
        "The port number must be between 1 and 65535."
    );
}

#[test]
fn ipv4_and_host_rules() {
    assert_eq!(
        text("10.200.31.64").as_deref(),
        Some("https://10.200.31.64/")
    );
    assert_eq!(text("0.0.0.0").as_deref(), Some("https://0.0.0.0/"));
    for b in [
        "127.1",
        "2130706433",
        "1.2.3",
        "256.1.1.1",
        "010.0.0.1",
        "1.2.3.04",
        "0x7f.0.0.1",
        "1.2.3.4.5",
        "example.1",
        "a.b.123",
        "exa_mple.com",
        "-a.com",
        "a-.com",
        "a.-b.com",
        "a..com",
        ".com",
    ] {
        assert!(text(b).is_none(), "{b}");
    }
    assert!(text(&format!("{}.com", "a".repeat(64))).is_none());
    assert!(text(&format!("{}.com", "a".repeat(63))).is_some());
    assert!(text(&format!("{}.com", vec!["a".repeat(60); 5].join("."))).is_none());
    assert_eq!(
        text("example\u{3002}com").as_deref(),
        Some("https://example.com/")
    );
    assert_eq!(
        text("xn--e1afmkfd.xn--p1ai").as_deref(),
        Some("https://xn--e1afmkfd.xn--p1ai/")
    );
}

#[test]
fn loopback_hosts() {
    for h in [
        "localhost",
        "LOCALHOST",
        "a.localhost",
        "127.0.0.1",
        "127.9.9.9",
        "::1",
    ] {
        assert!(is_loopback(h), "{h}");
    }
    for h in [
        "example.com",
        "128.0.0.1",
        "10.0.0.1",
        "::2",
        "localhost.example.com",
        "127.0.0",
    ] {
        assert!(!is_loopback(h), "{h}");
    }
}

#[test]
fn look_alike_hosts_are_punycode() {
    let cyr = ok("https://\u{430}pple.com/");
    let lat = ok("https://apple.com/");
    assert!(cyr.host.starts_with("xn--") && cyr.url.host_str() == Some(cyr.host.as_str()));
    assert!(lat.host == "apple.com" && cyr.host != lat.host);
    assert_eq!(
        punycode_encode("m\u{fc}nchen").as_deref(),
        Some("mnchen-3ya")
    );
    assert_eq!(punycode_encode("b\u{fc}cher").as_deref(), Some("bcher-kva"));
    assert_eq!(punycode_encode("\u{440}\u{444}").as_deref(), Some("p1ai"));
    assert_eq!(punycode_encode("\u{430}pple").as_deref(), Some("pple-43d"));
    assert_eq!(
        punycode_encode("\u{4e2d}\u{6587}").as_deref(),
        Some("fiq228c")
    );
    assert_eq!(punycode_encode("\u{2615}").as_deref(), Some("53h"));
    assert_eq!(
        punycode_encode("\u{4f8b}\u{3048}").as_deref(),
        Some("r8jz45g")
    );
    assert_eq!(
        text("m\u{fc}nchen.de").as_deref(),
        Some("https://xn--mnchen-3ya.de/")
    );
    assert_eq!(
        text("M\u{dc}NCHEN.de").as_deref(),
        Some("https://xn--mnchen-3ya.de/")
    );
    assert_eq!(
        text("mu\u{308}nchen.de").as_deref(),
        Some("https://xn--mnchen-3ya.de/"),
        "decomposed form is composed first"
    );
    assert_eq!(
        text("\u{43f}\u{440}\u{438}\u{43c}\u{435}\u{440}.\u{440}\u{444}").as_deref(),
        Some("https://xn--e1afmkfd.xn--p1ai/")
    );
}

#[test]
fn search_passes_addresses_through() {
    for t in [
        "example.com",
        "www.example.com/path?q=1",
        "https://example.com",
        "http://localhost:3000",
        "localhost",
        "localhost:8080/x",
        "192.168.1.5",
        "192.168.1.5:80",
        "example.com:8080",
        "exam.school.edu",
        "//example.com",
        "[::1]:8080",
        "sub.example.co.uk/a%20b",
        "javascript:alert(1)",
        "file:///etc/passwd",
        "ftp://example.com",
        "data:text/html,hi",
        "10.0.0.5/quiz",
        "school.edu",
    ] {
        assert_eq!(resolve(t), t, "{t}");
    }
}

#[test]
fn search_turns_words_into_a_query() {
    assert_eq!(resolve("hello"), format!("{ENGINE_URL}hello"));
    assert_eq!(
        resolve("  how to bake bread "),
        format!("{ENGINE_URL}how+to+bake+bread")
    );
    assert_eq!(resolve("what is 3.14"), format!("{ENGINE_URL}what+is+3.14"));
    assert_eq!(resolve("3.14"), format!("{ENGINE_URL}3.14"));
    assert_eq!(
        resolve("c++ & rust?"),
        format!("{ENGINE_URL}c%2B%2B+%26+rust%3F")
    );
    assert_eq!(
        resolve("caf\u{e9} ol\u{e9}"),
        format!("{ENGINE_URL}caf%C3%A9+ol%C3%A9")
    );
    assert_eq!(resolve(""), "");
    assert_eq!(resolve("   "), "   ");
    assert!(
        ENGINE_URL.starts_with("https://")
            && ENGINE_URL.ends_with("?q=")
            && ENGINE_NAME == "DuckDuckGo"
    );
    assert_eq!(
        url::Url::parse(&search_url("a b&c=d")).unwrap().query(),
        Some("q=a+b%26c%3Dd")
    );
    assert_eq!(resolve("EXAM42"), format!("{ENGINE_URL}EXAM42"));
    assert_eq!(resolve("exam/"), format!("{ENGINE_URL}exam%2F"));
    assert!(resolve("javascript: alert 1").starts_with(ENGINE_URL));
}

#[test]
fn the_address_bar_rule() {
    let submit = |t: &str| normalize(&resolve(t));
    assert_eq!(submit("example.com").unwrap().text, "https://example.com/");
    assert_eq!(
        submit("http://10.0.0.5/quiz").unwrap().text,
        "http://10.0.0.5/quiz"
    );
    assert_eq!(
        submit("how to bake bread").unwrap().text,
        format!("{ENGINE_URL}how+to+bake+bread")
    );
    assert!(
        matches!(
            submit("javascript:alert(1)"),
            Err(UrlProblem::UnsupportedScheme(_))
        ),
        "never searched"
    );
    assert_eq!(submit("").unwrap_err(), UrlProblem::Empty);
}
