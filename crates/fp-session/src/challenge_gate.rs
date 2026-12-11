//! The unlocked browser's challenged-response gate, as pure decisions.
//!
//! WebView2 cannot cancel a response from `WebResourceResponseReceived`, so the shell pauses each
//! main-frame document response through the DevTools `Fetch` domain (response stage) and asks this
//! module what to do with it. Mac parity (`SiteBrowser.swift`, `decidePolicyFor navigationResponse`):
//! a final main-frame HTTP(S) document response whose `X-FairPlay-Exam` header has the challenge shape
//! is cancelled, whether or not its signed origin matches (the origin check only decides between the
//! lock question and the refusal message, in `site_browser::evaluate_challenge`). Frames, subresources,
//! redirect hops, script-made requests and every other response continue unchanged.

use fp_core::connect::urls::challenge_header;
use serde_json::{Value, json};

pub const HEADER_NAME: &str = "X-FairPlay-Exam";

/// `Fetch.enable` parameters: main-frame-capable document responses only. Every other request type never
/// leaves the browser's own pipeline, so normal pages pay for one pause per document at most.
pub fn enable_params() -> Value {
    json!({
        "patterns": [{"urlPattern": "*", "resourceType": "Document", "requestStage": "Response"}]
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParseError {
    NotAnObject,
    Missing(&'static str),
}

/// What `Fetch.requestPaused` says about one paused request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paused {
    pub request_id: String,
    pub frame_id: String,
    pub resource_type: String,
    pub url: String,
    /// `None` when the pause carries no response (request stage, or a network error).
    pub status: Option<u16>,
    pub has_location: bool,
    /// The first `X-FairPlay-Exam` header value, raw.
    pub exam_header: Option<String>,
}

pub fn parse_paused(event: &Value) -> Result<Paused, ParseError> {
    let object = event.as_object().ok_or(ParseError::NotAnObject)?;
    let text = |name: &'static str| {
        object
            .get(name)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .ok_or(ParseError::Missing(name))
    };
    let request_id = text("requestId")?;
    let frame_id = text("frameId")?;
    let resource_type = text("resourceType")?;
    let url = object
        .get("request")
        .and_then(|request| request.get("url"))
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .ok_or(ParseError::Missing("request.url"))?;
    let status = if object.contains_key("responseErrorReason") {
        None
    } else {
        object
            .get("responseStatusCode")
            .and_then(Value::as_u64)
            .and_then(|status| u16::try_from(status).ok())
    };
    let mut has_location = false;
    let mut exam_header = None;
    if let Some(headers) = object.get("responseHeaders").and_then(Value::as_array) {
        for header in headers {
            let (Some(name), Some(value)) = (
                header.get("name").and_then(Value::as_str),
                header.get("value").and_then(Value::as_str),
            ) else {
                continue;
            };
            if name.eq_ignore_ascii_case("location") {
                has_location = true;
            } else if name.eq_ignore_ascii_case(HEADER_NAME) && exam_header.is_none() {
                exam_header = Some(value.to_owned());
            }
        }
    }
    Ok(Paused {
        request_id,
        frame_id,
        resource_type,
        url,
        status,
        has_location,
        exam_header,
    })
}

/// How a pause is released when it is not challenged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Release {
    /// No response to judge: `Fetch.continueRequest`.
    Request,
    /// A response that goes on to the page unchanged: `Fetch.continueResponse`.
    Response,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Release(Release),
    /// The page needs the exam lock: fail the request, keep the previous page, then hand `header`
    /// (trimmed, challenge-shaped) and `url` to the challenge policy.
    Challenged {
        header: String,
        url: String,
    },
}

pub fn decide(paused: &Paused, main_frame: &str) -> Decision {
    let Some(status) = paused.status else {
        return Decision::Release(Release::Request);
    };
    let main_document = paused.frame_id == main_frame
        && paused.resource_type == "Document"
        && (paused.url.starts_with("http://") || paused.url.starts_with("https://"));
    // A redirect hop is not the page: only the response the browser would commit is judged.
    let redirect = (300..400).contains(&status) && paused.has_location;
    if !main_document || redirect {
        return Decision::Release(Release::Response);
    }
    match paused.exam_header.as_deref().and_then(challenge_header) {
        Some(header) => Decision::Challenged {
            header: header.to_owned(),
            url: paused.url.clone(),
        },
        None => Decision::Release(Release::Response),
    }
}

/// The DevTools method and parameters that settle a pause.
pub fn command(request_id: &str, decision: &Decision) -> (&'static str, Value) {
    match decision {
        Decision::Release(Release::Request) => {
            ("Fetch.continueRequest", json!({"requestId": request_id}))
        }
        Decision::Release(Release::Response) => {
            ("Fetch.continueResponse", json!({"requestId": request_id}))
        }
        Decision::Challenged { .. } => (
            "Fetch.failRequest",
            json!({"requestId": request_id, "errorReason": "Aborted"}),
        ),
    }
}

/// A settled challenge is handed on only if the navigation it belongs to is still the live one and
/// the pane is still showing: a late answer never starts a lock for a page the student left.
pub fn deliverable(paused_generation: u64, current_generation: u64, parked: bool) -> bool {
    !parked && paused_generation == current_generation
}
