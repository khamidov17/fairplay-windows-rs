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
    /// A main-frame document of the connected site with an unexpected shape (no usable response
    /// status, an error pause): fail the request, never continue it. Nothing is handed to the policy.
    Fail,
}

/// The frames of the page: seeded from `Page.getFrameTree`, then kept current by the page's frame
/// events, because the main frame's id can change when a navigation swaps browsing contexts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameTree {
    pub main: String,
    pub children: Vec<String>,
}

impl FrameTree {
    /// `None` for anything but a frame tree with a main frame id.
    pub fn parse(body: &str) -> Option<Self> {
        fn walk(node: &Value, out: &mut Vec<String>) {
            for child in node
                .get("childFrames")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(id) = child.pointer("/frame/id").and_then(Value::as_str) {
                    out.push(id.to_owned());
                }
                walk(child, out);
            }
        }
        let value: Value = serde_json::from_str(body).ok()?;
        let root = value.get("frameTree")?;
        let main = root
            .pointer("/frame/id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())?
            .to_owned();
        let mut children = Vec::new();
        walk(root, &mut children);
        Some(Self { main, children })
    }
    /// `Page.frameNavigated` (`params`): a frame without a parent is the main frame, whatever its id
    /// was before; one with a parent is a child.
    pub fn navigated(&mut self, params: &Value) {
        let Some(frame) = params.get("frame") else {
            return;
        };
        let Some(id) = frame
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        else {
            return;
        };
        if frame.get("parentId").is_some() {
            self.attach(id);
        } else {
            self.children.retain(|child| child != id);
            self.main = id.to_owned();
        }
    }
    /// `Page.frameAttached`: a child frame exists before its first request is paused.
    pub fn attached(&mut self, params: &Value) {
        if let Some(id) = params.get("frameId").and_then(Value::as_str) {
            self.attach(id);
        }
    }
    /// `Page.frameDetached`.
    pub fn detached(&mut self, params: &Value) {
        if let Some(id) = params.get("frameId").and_then(Value::as_str) {
            self.children.retain(|child| child != id);
        }
    }
    fn attach(&mut self, id: &str) {
        if id != self.main && !self.children.iter().any(|child| child == id) {
            self.children.push(id.to_owned());
        }
    }
    /// Only a frame the tree knows as a child is a sub-frame. The main frame, and a frame the tree
    /// does not know (for example a main frame whose id changed with a browsing-context swap), are
    /// judged as the page: failing closed on the unknown.
    fn is_subframe(&self, frame_id: &str) -> bool {
        frame_id != self.main && self.children.iter().any(|id| id == frame_id)
    }
}

pub fn decide(paused: &Paused, main_frame: &str) -> Decision {
    judge(paused, paused.frame_id == main_frame)
}

/// Like `decide`, for a fresh `FrameTree`: a pause of an unknown frame is judged as the page.
pub fn decide_in(paused: &Paused, frames: &FrameTree) -> Decision {
    judge(paused, !frames.is_subframe(&paused.frame_id))
}

fn judge(paused: &Paused, in_main_frame: bool) -> Decision {
    let main_document = in_main_frame
        && paused.resource_type == "Document"
        && (paused.url.starts_with("http://") || paused.url.starts_with("https://"));
    let Some(status) = paused.status else {
        // A response-stage pause of a page without a usable status (none, out of range, or a network
        // error) cannot be judged: it is failed, never continued.
        return if main_document {
            Decision::Fail
        } else {
            Decision::Release(Release::Request)
        };
    };
    if main_document && !(100..=599).contains(&status) {
        return Decision::Fail;
    }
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
        Decision::Fail => (
            "Fetch.failRequest",
            json!({"requestId": request_id, "errorReason": "Failed"}),
        ),
    }
}

/// A settled challenge is handed on only if the navigation it belongs to is still the live one and
/// the pane is still showing: a late answer never starts a lock for a page the student left.
pub fn deliverable(paused_generation: u64, current_generation: u64, parked: bool) -> bool {
    !parked && paused_generation == current_generation
}
