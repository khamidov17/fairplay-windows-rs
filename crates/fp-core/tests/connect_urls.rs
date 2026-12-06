use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use fp_core::connect::urls::*;
use serde_json::{Value, json};
use url::Url;

fn u(raw: &str) -> Url {
    Url::parse(raw).unwrap()
}
fn challenge(origin: &str) -> String {
    format!(
        "fpx1.{}.{}",
        URL_SAFE_NO_PAD.encode(json!({"o":origin}).to_string()),
        "a".repeat(64)
    )
}

#[test]
fn header_shape_and_origin_match_vector() {
    let v: Value =
        serde_json::from_str(include_str!("../../../fixtures/connect-v2-vectors.json")).unwrap();
    let cases = v["challenge"]["cases"].as_array().unwrap();
    for case in cases {
        assert!(challenge_header(case["challenge"].as_str().unwrap()).is_some());
    }
    assert!(!challenge_origin_matches(
        cases[0]["challenge"].as_str().unwrap(),
        &u("https://quiz.example.edu/")
    ));
    let header = cases[1]["challenge"].as_str().unwrap();
    assert!(challenge_origin_matches(
        header,
        &u("https://quiz.example.edu/quizzes/42/take?x=1")
    ));
    for wrong in [
        "http://quiz.example.edu/",
        "https://quiz.example.edu:444/",
        "https://www.quiz.example.edu/",
        "https://quiz.example.edu.evil.test/",
    ] {
        assert!(!challenge_origin_matches(header, &u(wrong)));
    }
    for wrong in [
        "fpx1.a.abc",
        "fpx1..",
        "fpx2.a.b",
        "fpx1.!.abcd",
        "fpx1.a.b\r\nInjected: yes",
    ] {
        assert!(challenge_header(wrong).is_none());
    }
    assert!(challenge_header(&format!("fpx1.{}.{}", "a".repeat(2000), "a".repeat(64))).is_none());
}

#[test]
fn site_declared_exam_vector_is_opaque_and_keeps_exact_origin_binding() {
    let vectors: Value =
        serde_json::from_str(include_str!("../../../fixtures/connect-v2-vectors.json")).unwrap();
    let case = vectors["challenge"]["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|case| case["case"] == "site")
        .unwrap();
    let challenge = case["challenge"].as_str().unwrap();
    assert_eq!(challenge_header(challenge), Some(challenge));
    assert!(challenge_origin_matches(
        challenge,
        &u("https://oj.example.edu/problem/two-sum?contest=1")
    ));
    for wrong in [
        "https://evil.example/problem/two-sum",
        "http://oj.example.edu/problem/two-sum",
        "https://oj.example.edu:8443/problem/two-sum",
    ] {
        assert!(!challenge_origin_matches(challenge, &u(wrong)));
    }
    let device = vectors["attempt_request"]["device_id"].as_str().unwrap();
    let message = fp_core::connect::wire::attempt_message(challenge, device, 1796342405000);
    assert_eq!(
        message,
        format!("connect-attempt|{challenge}|{device}|1796342405000")
    );
    let ticket = ticket_address(
        &u("https://oj.example.edu/problem/two-sum?contest=1"),
        Some(challenge),
        Some("ticket_0123456789"),
        None,
    )
    .unwrap();
    assert_eq!(
        ticket.as_str(),
        "https://oj.example.edu/problem/two-sum?contest=1&fp_ticket=ticket_0123456789"
    );
}

#[test]
fn malformed_challenge_origins_do_not_prompt() {
    for origin in [
        "https://quiz.example.edu/path",
        "https://quiz.example.edu/?q=1",
        "https://quiz.example.edu/#x",
        "https://user@quiz.example.edu/",
        "https://@quiz.example.edu/",
        "https://quiz.example.edu\\@evil.test/",
        "file:///quiz.example.edu",
        "",
    ] {
        assert!(
            !challenge_origin_matches(&challenge(origin), &u("https://quiz.example.edu/")),
            "{origin}"
        );
    }
}

#[test]
fn canonical_origins_include_scheme_and_port_and_browser_ip_forms() {
    for (raw, expected) in [
        (
            "https://QUIZ.example.edu:443/path",
            "https://quiz.example.edu",
        ),
        ("http://exam:80/q", "http://exam"),
        ("http://127.1/q", "http://127.0.0.1"),
        ("http://2130706433/q", "http://127.0.0.1"),
        ("http://0x7f.0.0.1/q", "http://127.0.0.1"),
        ("http://[2001:0db8::1]:8080/q", "http://[2001:db8::1]:8080"),
    ] {
        assert_eq!(origin(&web_url(raw).unwrap()).as_deref(), Some(expected));
    }
    assert!(web_url("http://example.123/").is_none());
}

#[test]
fn ticket_preserves_query_bytes_and_removes_all_previous_ticket_fields() {
    let page = u(
        "http://exam.example/mod/quiz/view.php?id=3&x=a%2Bb+c&fp_ticket=old&%66p_ticket=old2&empty=#fragment",
    );
    let ticket = ticket_address(
        &page,
        Some(&challenge("http://exam.example")),
        Some("ticket_0123456789"),
        None,
    )
    .unwrap();
    assert_eq!(
        ticket.as_str(),
        "http://exam.example/mod/quiz/view.php?id=3&x=a%2Bb+c&empty=&fp_ticket=ticket_0123456789"
    );
    assert!(
        ticket_address(
            &page,
            Some(&challenge("https://exam.example")),
            Some("ticket_0123456789"),
            None
        )
        .is_none()
    );
    assert!(
        ticket_address(
            &page,
            Some(&challenge("http://exam.example")),
            Some("unsafe&ticket"),
            None
        )
        .is_none()
    );
}

#[test]
fn fallback_ticket_must_stay_on_exact_origin() {
    let page = u("http://exam.example:8080/quiz");
    assert!(
        ticket_address(
            &page,
            None,
            None,
            Some("http://exam.example:8080/other?fp_ticket=abc")
        )
        .is_some()
    );
    for invalid in [
        "https://exam.example:8080/quiz",
        "http://exam.example/quiz",
        "http://www.exam.example:8080/quiz",
        "http://user@exam.example:8080/quiz",
        "http://@exam.example:8080/quiz",
        "http://exam.example:8080/quiz#x",
        "http://evil.example:8080/quiz",
    ] {
        assert!(
            ticket_address(&page, None, None, Some(invalid)).is_none(),
            "{invalid}"
        );
    }
}

#[test]
fn custom_scheme_links_accept_one_clean_web_target() {
    let valid = "fairplay://open?url=http%3A%2F%2Fexam.example%2Fquiz%3Fid%3D3";
    assert_eq!(
        fairplay_link_target(valid).unwrap().as_str(),
        "http://exam.example/quiz?id=3"
    );
    for invalid in [
        "fairplay://open?url=https://example.org&url=https://evil.org",
        "fairplay://open?url=file:///tmp/example",
        "fairplay://open?url=https://user@example.org",
        "fairplay://open?url=https://example.org%23fragment",
        "fairplay://other?url=https://example.org",
        "fairplay://user@open?url=https://example.org",
        "fairplay://open:80?url=https://example.org",
        "fairplay://open?url=https://example.org#fragment",
    ] {
        assert!(fairplay_link_target(invalid).is_none(), "{invalid}");
    }
}
