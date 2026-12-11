//! The challenged-response gate decisions (Mac `decidePolicyFor navigationResponse`, Decision 4).

use fp_session::challenge_gate::*;
use serde_json::{Value, json};

const MAIN: &str = "MAIN-FRAME";
const CHALLENGE: &str = "fpx1.eyJvIjoiaHR0cDovLzEyNy4wLjAuMTo5MCJ9.aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn event(frame: &str, resource: &str, status: Option<u16>, headers: &[(&str, &str)]) -> Value {
    let mut event = json!({
        "requestId": "interception-1",
        "frameId": frame,
        "resourceType": resource,
        "request": {"url": "http://127.0.0.1:90/exam", "method": "GET"},
    });
    if let Some(status) = status {
        event["responseStatusCode"] = json!(status);
        event["responseHeaders"] = Value::Array(
            headers
                .iter()
                .map(|(name, value)| json!({"name": name, "value": value}))
                .collect(),
        );
    }
    event
}

fn decision(event: &Value) -> Decision {
    decide(&parse_paused(event).unwrap(), MAIN)
}

fn challenged() -> Decision {
    Decision::Challenged {
        header: CHALLENGE.into(),
        url: "http://127.0.0.1:90/exam".into(),
    }
}

#[test]
fn main_document_with_the_challenge_is_failed() {
    let e = event(
        MAIN,
        "Document",
        Some(200),
        &[("X-FairPlay-Exam", CHALLENGE)],
    );
    assert_eq!(decision(&e), challenged());
    let (method, params) = command("interception-1", &decision(&e));
    assert_eq!(method, "Fetch.failRequest");
    assert_eq!(params["errorReason"], "Aborted");
    assert_eq!(params["requestId"], "interception-1");
}

#[test]
fn challenge_status_and_header_case_do_not_matter_to_a_final_response() {
    for status in [200, 401, 403, 404, 500] {
        let e = event(
            MAIN,
            "Document",
            Some(status),
            &[("x-fairplay-exam", CHALLENGE)],
        );
        assert_eq!(decision(&e), challenged(), "status {status}");
    }
    let padded = format!(" \t{CHALLENGE}\t");
    let e = event(MAIN, "Document", Some(200), &[("X-FAIRPLAY-EXAM", &padded)]);
    assert_eq!(decision(&e), challenged());
}

#[test]
fn a_post_response_is_judged_like_a_get_response() {
    let mut e = event(
        MAIN,
        "Document",
        Some(200),
        &[("X-FairPlay-Exam", CHALLENGE)],
    );
    e["request"]["method"] = json!("POST");
    e["request"]["postData"] = json!("answer=42");
    assert_eq!(decision(&e), challenged());
}

#[test]
fn a_redirect_hop_is_not_the_page_but_its_target_is() {
    let hop = event(
        MAIN,
        "Document",
        Some(302),
        &[("Location", "/exam"), ("X-FairPlay-Exam", CHALLENGE)],
    );
    assert_eq!(decision(&hop), Decision::Release(Release::Response));
    let target = event(
        MAIN,
        "Document",
        Some(200),
        &[("X-FairPlay-Exam", CHALLENGE)],
    );
    assert_eq!(decision(&target), challenged());
    // A 3xx with no Location is a final response like any other.
    let bare = event(
        MAIN,
        "Document",
        Some(300),
        &[("X-FairPlay-Exam", CHALLENGE)],
    );
    assert_eq!(decision(&bare), challenged());
}

#[test]
fn frames_and_subresources_are_never_a_page_challenge() {
    for (frame, resource) in [
        ("CHILD-FRAME", "Document"),
        (MAIN, "Fetch"),
        (MAIN, "XHR"),
        (MAIN, "Script"),
        (MAIN, "Image"),
        (MAIN, "Other"),
        ("CHILD-FRAME", "Fetch"),
    ] {
        let e = event(
            frame,
            resource,
            Some(200),
            &[("X-FairPlay-Exam", CHALLENGE)],
        );
        assert_eq!(
            decision(&e),
            Decision::Release(Release::Response),
            "{frame} {resource}"
        );
    }
}

#[test]
fn ordinary_and_malformed_responses_continue_unchanged() {
    let plain = event(
        MAIN,
        "Document",
        Some(200),
        &[("Content-Type", "text/html")],
    );
    assert_eq!(decision(&plain), Decision::Release(Release::Response));
    for value in [
        "",
        "native-probe",
        "fpx1.a.b",
        "fpx1.!.aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "fpx2.abc.aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    ] {
        let e = event(MAIN, "Document", Some(200), &[("X-FairPlay-Exam", value)]);
        assert_eq!(
            decision(&e),
            Decision::Release(Release::Response),
            "{value:?}"
        );
    }
    let (method, _) = command("r", &Decision::Release(Release::Response));
    assert_eq!(method, "Fetch.continueResponse");
}

#[test]
fn a_pause_without_a_response_is_released_as_a_request_unless_it_is_the_page() {
    // Sub-frames and non-document pauses have no page to protect.
    for (frame, resource) in [("CHILD-FRAME", "Document"), (MAIN, "Fetch")] {
        let bare = event(frame, resource, None, &[]);
        assert_eq!(decision(&bare), Decision::Release(Release::Request));
    }
    let (method, _) = command("r", &Decision::Release(Release::Request));
    assert_eq!(method, "Fetch.continueRequest");
}

#[test]
fn a_main_document_without_a_usable_response_is_failed_never_continued() {
    let (method, params) = command("r", &Decision::Fail);
    assert_eq!(method, "Fetch.failRequest");
    assert_eq!(params["errorReason"], "Failed");
    // No status at all.
    let bare = event(MAIN, "Document", None, &[]);
    assert_eq!(decision(&bare), Decision::Fail);
    // A status that is not a status, even with a challenge header.
    for status in [0_u64, 99, 600, 70000] {
        let mut e = event(
            MAIN,
            "Document",
            Some(200),
            &[("X-FairPlay-Exam", CHALLENGE)],
        );
        e["responseStatusCode"] = json!(status);
        assert_eq!(decision(&e), Decision::Fail, "status {status}");
    }
    let mut e = event(
        MAIN,
        "Document",
        Some(200),
        &[("X-FairPlay-Exam", CHALLENGE)],
    );
    e["responseStatusCode"] = json!("200");
    assert_eq!(decision(&e), Decision::Fail, "string status");
    // A network-error pause.
    let mut failed = event(
        MAIN,
        "Document",
        Some(200),
        &[("X-FairPlay-Exam", CHALLENGE)],
    );
    failed["responseErrorReason"] = json!("Failed");
    assert_eq!(decision(&failed), Decision::Fail);
}

fn tree(main: &str, children: &[&str]) -> FrameTree {
    FrameTree {
        main: main.into(),
        children: children.iter().map(|c| (*c).into()).collect(),
    }
}

#[test]
fn the_frame_tree_is_read_fresh_and_an_unknown_frame_is_judged_as_the_page() {
    let body = json!({"frameTree": {
        "frame": {"id": "NEW-MAIN"},
        "childFrames": [{"frame": {"id": "A"}, "childFrames": [{"frame": {"id": "B"}}]}]
    }})
    .to_string();
    let frames = FrameTree::parse(&body).unwrap();
    assert_eq!(frames, tree("NEW-MAIN", &["A", "B"]));
    for bad in ["", "{}", "[]", "{\"frameTree\":{\"frame\":{\"id\":\"\"}}}"] {
        assert_eq!(FrameTree::parse(bad), None, "{bad:?}");
    }
    let challenge = |frame: &str| {
        let e = event(
            frame,
            "Document",
            Some(200),
            &[("X-FairPlay-Exam", CHALLENGE)],
        );
        decide_in(&parse_paused(&e).unwrap(), &frames)
    };
    assert_eq!(challenge("NEW-MAIN"), challenged());
    // The id the gate learned at install no longer names the main frame: the old id is unknown to
    // the fresh tree, so the page is still judged and the challenge cannot slip through.
    assert_eq!(challenge(MAIN), challenged());
    // Known sub-frames continue.
    assert_eq!(challenge("A"), Decision::Release(Release::Response));
    assert_eq!(challenge("B"), Decision::Release(Release::Response));
    // The stale-id decision (cached id) is the old behaviour and shows why the id is re-read.
    let e = event(
        "NEW-MAIN",
        "Document",
        Some(200),
        &[("X-FairPlay-Exam", CHALLENGE)],
    );
    assert_eq!(
        decide(&parse_paused(&e).unwrap(), MAIN),
        Decision::Release(Release::Response)
    );
    // Frame events keep the tree current: a swapped main frame and a new child.
    let mut live = frames.clone();
    live.navigated(&json!({"frame": {"id": "SWAPPED"}}));
    assert_eq!(live.main, "SWAPPED");
    live.attached(&json!({"frameId": "C", "parentFrameId": "SWAPPED"}));
    live.navigated(&json!({"frame": {"id": "D", "parentId": "SWAPPED"}}));
    assert_eq!(live.children, ["A", "B", "C", "D"]);
    live.detached(&json!({"frameId": "A"}));
    assert_eq!(live.children, ["B", "C", "D"]);
    let e = event(
        "SWAPPED",
        "Document",
        Some(200),
        &[("X-FairPlay-Exam", CHALLENGE)],
    );
    assert_eq!(decide_in(&parse_paused(&e).unwrap(), &live), challenged());
    // Missing status in an unknown frame is failed too.
    let bare = event("SOMEWHERE", "Document", None, &[]);
    assert_eq!(
        decide_in(&parse_paused(&bare).unwrap(), &frames),
        Decision::Fail
    );
}

#[test]
fn only_http_and_https_documents_can_be_challenged() {
    for url in [
        "data:text/html,x",
        "blob:http://a/b",
        "file:///c:/x.html",
        "about:blank",
    ] {
        let mut e = event(
            MAIN,
            "Document",
            Some(200),
            &[("X-FairPlay-Exam", CHALLENGE)],
        );
        e["request"]["url"] = json!(url);
        assert_eq!(decision(&e), Decision::Release(Release::Response), "{url}");
    }
    let mut e = event(
        MAIN,
        "Document",
        Some(200),
        &[("X-FairPlay-Exam", CHALLENGE)],
    );
    e["request"]["url"] = json!("https://quiz.example.edu/exam");
    assert!(matches!(decision(&e), Decision::Challenged { .. }));
}

#[test]
fn malformed_events_are_errors_never_guesses() {
    assert_eq!(parse_paused(&json!([])), Err(ParseError::NotAnObject));
    for missing in ["requestId", "frameId", "resourceType"] {
        let mut e = event(MAIN, "Document", Some(200), &[]);
        e.as_object_mut().unwrap().remove(missing);
        assert!(
            matches!(parse_paused(&e), Err(ParseError::Missing(_))),
            "{missing}"
        );
    }
    let mut e = event(MAIN, "Document", Some(200), &[]);
    e["request"] = json!({});
    assert_eq!(parse_paused(&e), Err(ParseError::Missing("request.url")));
    // Odd header entries are skipped, not trusted.
    let mut e = event(MAIN, "Document", Some(200), &[]);
    e["responseHeaders"] = json!([{"name": 1}, "x", {"name": "X-FairPlay-Exam"}]);
    assert_eq!(decision(&e), Decision::Release(Release::Response));
}

#[test]
fn the_first_exam_header_wins() {
    let e = event(
        MAIN,
        "Document",
        Some(200),
        &[("X-FairPlay-Exam", "bogus"), ("X-FairPlay-Exam", CHALLENGE)],
    );
    assert_eq!(decision(&e), Decision::Release(Release::Response));
}

#[test]
fn enable_parameters_pause_documents_at_the_response_stage_only() {
    let params = enable_params();
    let patterns = params["patterns"].as_array().unwrap();
    assert_eq!(patterns.len(), 1);
    assert_eq!(patterns[0]["requestStage"], "Response");
    assert_eq!(patterns[0]["resourceType"], "Document");
}

#[test]
fn a_late_challenge_is_not_delivered() {
    assert!(deliverable(4, 4, false));
    assert!(!deliverable(4, 5, false), "a newer navigation started");
    assert!(!deliverable(4, 4, true), "the pane is parked");
}
