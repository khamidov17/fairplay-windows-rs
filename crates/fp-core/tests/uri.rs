use fp_core::connect::allowed::{is_server_shared_suffix, normalized_entry};
use fp_core::uri::{
    decoded_path, idn_host, parse_url, strict_https_parts, truncate_utf16, unescape, utf16_len,
};

#[test]
fn unicode_entries_become_punycode_like_idn_mapping() {
    assert_eq!(
        normalized_entry("bücher.example.com").as_deref(),
        Some("xn--bcher-kva.example.com")
    );
    assert_eq!(
        normalized_entry("*.Bücher.de").as_deref(),
        Some("*.xn--bcher-kva.de")
    );
    assert_eq!(
        normalized_entry("пример.рф").as_deref(),
        Some("xn--e1afmkfd.xn--p1ai")
    );
    assert_eq!(
        normalized_entry("python.org").as_deref(),
        Some("python.org")
    );
}

#[test]
fn unicode_entries_with_separators_or_shared_bases_are_refused() {
    for bad in [
        "bücher.de/path",
        "bücher.de:8080",
        "user@bücher.de",
        "bü cher.de",
        "bücher.de?x",
        "*.*.bücher.de",
        "bücher",
    ] {
        assert_eq!(normalized_entry(bad), None, "{bad}");
    }
    assert_eq!(normalized_entry("*.co.uk"), None);
    assert_eq!(normalized_entry("python.org\n"), None);
}

#[test]
fn server_suffix_rule_matches_the_server_list() {
    for suffix in [
        "com",
        "co.uk",
        "com.sg",
        "blogspot.co.uk",
        "github.io",
        "uz",
    ] {
        assert!(is_server_shared_suffix(suffix), "{suffix}");
    }
    assert!(!is_server_shared_suffix("duosecurity.com"));
    assert!(!is_server_shared_suffix("mycdn.example.org"));
}

#[test]
fn parse_url_fails_closed_on_repaired_spellings() {
    assert!(parse_url("https://example.com/a").is_some());
    for bad in [
        "",
        "https://example.com/a b",
        "https://example.com\\a",
        "https://user@example.com/",
        "https://:@example.com/",
        "https://example.com/\u{0}",
    ] {
        assert!(parse_url(bad).is_none(), "{bad:?}");
    }
}

#[test]
fn host_and_path_helpers_match_uri() {
    let u = parse_url("https://[::1]:8443/a%2Fb%41").unwrap();
    assert_eq!(idn_host(&u), "::1");
    assert_eq!(decoded_path(&u), "/a/bA");
    assert_eq!(unescape("%E4%BD%A0%zz%4"), "你%zz%4");
    let u = parse_url("https://Bücher.de/").unwrap();
    assert_eq!(idn_host(&u), "xn--bcher-kva.de");
}

#[test]
fn utf16_truncation_never_splits_a_character() {
    assert_eq!(truncate_utf16("abc", 2), "ab");
    assert_eq!(truncate_utf16("a😀b", 2), "a");
    assert_eq!(truncate_utf16("a😀b", 3), "a😀");
    assert_eq!(utf16_len("a😀"), 3);
}

#[test]
fn strict_parts_refuse_hidden_separators_and_dot_segments() {
    let parts = strict_https_parts("https://exam.example.com/a/b").unwrap();
    assert_eq!(
        (parts.host.as_str(), parts.port, parts.path.as_str()),
        ("exam.example.com", 443, "/a/b")
    );
    for bad in [
        "http://exam.example.com/",
        "https://exam.example.com/a%2fb",
        "https://exam.example.com/a%5cb",
        "https://exam.example.com//a",
        "https://exam.example.com/a%00b",
        "https://xn--bcher-kva.example.com/",
        "https://localhost/",
    ] {
        assert!(strict_https_parts(bad).is_none(), "{bad}");
    }
}
