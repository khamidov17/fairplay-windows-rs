//! The page-to-app message protocol. Port of `Bridge.cs`, `StudentSession.cs` and `StudentBridge`.
//!
//! The page posts JSON through `window.chrome.webview.postMessage({action, ...})` and receives app
//! messages as a `CustomEvent('proctora-native', {detail})`. Names and fields are identical to the
//! Mac bridge.

use crate::canvas::CanvasScope;
use crate::device_test::EndReason;
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};
use std::sync::Mutex;
use url::Url;

/// Action names the page may send.
pub mod actions {
    pub const HELLO: &str = "hello";
    pub const ATTEST: &str = "attest";
    pub const SESSION: &str = "session";
    pub const LOCK: &str = "lock";
    pub const UNLOCK: &str = "unlock";
    pub const OPEN_EXTERNAL: &str = "openExternal";
    /// Dev trace only, never drives anything.
    pub const LOG: &str = "log";
    pub const CHECK_DEVICE: &str = "checkDevice";
    pub const SEAL: &str = "seal";
    pub const PREFLIGHT: &str = "preflight";
    pub const QUIT_APPS: &str = "quitApps";
    pub const INSTALL_UPDATE: &str = "installUpdate";
    pub const PRE_LOCK: &str = "prelock";
    pub const PRE_UNLOCK: &str = "preunlock";
    pub const FLUSH_EVENTS: &str = "flushEvents";
    pub const DEVICE_TEST_START: &str = "deviceTestStart";
    pub const DEVICE_TEST_LEAVE: &str = "deviceTestLeave";
    pub const OPEN_HOMEWORK_LOGIN: &str = "openHomeworkLogin";
    pub const CLEAR_HOMEWORK_LOGIN: &str = "clearHomeworkLogin";
    pub const REMEMBER_SAVE: &str = "rememberSave";
    pub const REMEMBER_UNLOCK: &str = "rememberUnlock";
    pub const REMEMBER_FORGET: &str = "rememberForget";
    pub const OPEN_BOX: &str = "open_box";
    pub const CLOSE_BOX: &str = "close_box";
    /// Connect: the signed-in student's token (memory only), main frame of the server page.
    pub const STUDENT: &str = "student";
    pub const EXIT_PROMPT: &str = "exitPrompt";
    /// The page guard refused a file (FilePicker.GuardScript).
    pub const FILE_REFUSED: &str = "fileRefused";
}

/// Message types the app sends back.
pub mod types {
    pub const STATE: &str = "state";
    pub const LOCKED: &str = "locked";
    pub const LOCK_FAILED: &str = "lockFailed";
    pub const UNLOCKED: &str = "unlocked";
    pub const UNLOCK_PENDING: &str = "unlockPending";
    pub const EVENT: &str = "event";
    pub const ATTESTATION: &str = "attestation";
    pub const ATTESTATION_FAILED: &str = "attestationFailed";
    pub const EXTERNAL_FAILED: &str = "externalFailed";
    pub const PREFLIGHT: &str = "preflight";
    pub const APPS_QUIT: &str = "appsQuit";
    pub const UPDATE_PROGRESS: &str = "updateProgress";
    pub const UPDATE_FAILED: &str = "updateFailed";
    pub const PRE_UNLOCK_REFUSED: &str = "preunlockRefused";
    pub const DEVICE_TEST: &str = "deviceTest";
    pub const HOMEWORK_LOGIN_RESULT: &str = "homeworkLoginResult";
    pub const REMEMBER_RESULT: &str = "rememberResult";
    pub const BOX_RESULT: &str = "boxResult";
    /// After a verified invigilator exit: leave the exam screen.
    pub const EXITED: &str = "exited";
}

/// Upper bound on `allowed_sites` entries kept from one message.
pub const MAX_ALLOWED_SITES: usize = 64;

/// Most entries in a string list such as `allowed_hosts` / `resume_paths`.
const MAX_STRING_LIST: usize = 64;

pub fn exited_message(attempt_id: Option<&str>) -> Value {
    json!({ "type": types::EXITED, "attempt_id": attempt_id })
}

/// The student home page on the exam server, the fallback after a verified exit.
pub fn student_home(start: &Url) -> Option<Url> {
    start.join("/student").ok()
}

pub fn device_test_message(started: bool, reason: Option<EndReason>, remaining: i32) -> Value {
    let mut m = json!({
        "type": types::DEVICE_TEST,
        "state": if started { "started" } else { "ended" },
        "remaining": remaining,
    });
    if !started {
        m["reason"] = json!(reason.unwrap_or(EndReason::Error).wire());
    }
    m
}

/// The "state" message (sent on "hello", and again when a background check finds an update).
/// `update` is present only when an update is available. `pre_lock` is true while the lock is the
/// pre-exam lock.
pub fn state(
    locked: bool,
    version: &str,
    previous_run_killed: bool,
    update_version: Option<&str>,
    pre_lock: bool,
    homework_remember: Option<Value>,
) -> Value {
    let mut m = Map::new();
    m.insert("type".into(), json!(types::STATE));
    m.insert("locked".into(), json!(locked));
    m.insert("trusted".into(), json!(true));
    m.insert("version".into(), json!(version));
    m.insert("app_version".into(), json!(version));
    m.insert("platform".into(), json!("windows"));
    m.insert("previous_run_killed".into(), json!(previous_run_killed));
    m.insert("prelock".into(), json!(locked && pre_lock));
    m.insert("deviceTest".into(), json!(true));
    m.insert("homeworkLogin".into(), json!(true));
    m.insert("boxSupported".into(), json!(true));
    if let Some(r) = homework_remember {
        m.insert("homeworkRemember".into(), r);
    }
    if let Some(v) = update_version.filter(|v| !v.trim().is_empty()) {
        m.insert("update".into(), json!({ "version": v }));
    }
    Value::Object(m)
}

/// A parsed inbound message from the page. Unknown/extra fields are ignored.
#[derive(Clone, Default)]
pub struct InMessage {
    pub action: String,
    /// The message exactly as posted (for the generic-exam and student readers).
    pub raw_json: String,
    pub attempt_id: Option<String>,
    pub token: Option<String>,
    pub session: Option<String>,
    pub nonce: Option<String>,
    pub offline: bool,
    pub seconds: Option<i32>,
    pub url: Option<String>,
    pub allowed_domains: Vec<String>,
    pub finish_url_contains: Option<String>,
    pub deadline_at: Option<String>,
    pub server_time: Option<String>,
    pub title: Option<String>,
    pub finish_url_regex: Option<String>,
    pub canvas_scope_given: bool,
    pub canvas_scope: Option<CanvasScope>,
    pub kind: Option<String>,
    pub msg: Option<String>,
    /// The answers object exactly as the page sent it (raw JSON text), or the `answers_json` string.
    pub answers_json: Option<String>,
    pub client_seq: Option<i64>,
    /// `allowed_apps` exactly as sent; the shell parses it with `fp_core::process_policy::AllowedApps`
    /// (that parser enforces the never-allowed lists, so it is not repeated here).
    pub allowed_apps: Option<Value>,
    /// `allowed_sites`: `None` when the key is absent (the list stays as it is); empty for an
    /// explicit `[]`, `null` or a malformed value.
    pub allowed_sites: Option<Vec<String>>,
    pub state: Option<String>,
    pub remember_name: Option<String>,
    pub start_url: Option<String>,
    pub finish_url: Option<String>,
    pub allowed_hosts: Option<Vec<String>>,
    pub resume_paths: Option<Vec<String>>,
    /// The `box` object of `open_box`, unparsed (`BoxSpec` belongs to the Box policy): `None` when absent.
    pub box_spec: Option<Value>,
}

#[derive(Deserialize)]
struct RawAnswers<'a> {
    #[serde(borrow, default)]
    answers: Option<&'a RawValue>,
}

fn str_of(root: &Map<String, Value>, name: &str) -> Option<String> {
    root.get(name)?.as_str().map(str::to_owned)
}

fn strings(root: &Map<String, Value>, name: &str) -> Option<Vec<String>> {
    let arr = root.get(name)?.as_array()?;
    let mut list = Vec::new();
    for item in arr {
        let s = item.as_str()?;
        if list.len() >= MAX_STRING_LIST {
            return None;
        }
        list.push(s.to_owned());
    }
    Some(list)
}

/// Parse the JSON the page posted. `None` when it has no `action` string.
pub fn parse(json: &str) -> Option<InMessage> {
    let value: Value = serde_json::from_str(json).ok()?;
    let root = value.as_object()?;
    let action = root.get("action")?.as_str()?.to_owned();

    let allowed_domains = root
        .get("allowed_domains")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|i| i.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();

    let allowed_sites = root.get("allowed_sites").map(|e| {
        e.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .take(MAX_ALLOWED_SITES)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    });

    let scope_value = root.get("canvas_scope").filter(|v| !v.is_null());
    let seconds = root
        .get("seconds")
        .and_then(Value::as_f64)
        .filter(|s| s.is_finite())
        .map(|s| s.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32);

    let answers_json = match root.get("answers_json") {
        Some(Value::String(s)) => Some(s.clone()),
        _ => {
            if matches!(root.get("answers"), Some(Value::Object(_))) {
                serde_json::from_str::<RawAnswers>(json)
                    .ok()
                    .and_then(|r| r.answers)
                    .map(|r| r.get().to_owned())
            } else {
                None
            }
        }
    };

    Some(InMessage {
        action,
        raw_json: json.to_owned(),
        attempt_id: str_of(root, "attempt_id"),
        token: str_of(root, "token"),
        session: str_of(root, "session"),
        nonce: str_of(root, "nonce"),
        offline: root.get("offline") == Some(&Value::Bool(true)),
        seconds,
        url: str_of(root, "url"),
        allowed_domains,
        finish_url_contains: str_of(root, "finish_url_contains"),
        deadline_at: str_of(root, "deadline_at"),
        server_time: str_of(root, "server_time"),
        title: str_of(root, "title"),
        finish_url_regex: str_of(root, "finish_url_regex"),
        canvas_scope_given: scope_value.is_some(),
        canvas_scope: scope_value.and_then(CanvasScope::from_json),
        kind: str_of(root, "kind"),
        msg: str_of(root, "msg"),
        answers_json,
        client_seq: root.get("client_seq").and_then(Value::as_i64),
        allowed_apps: root.get("allowed_apps").cloned(),
        allowed_sites,
        state: str_of(root, "state"),
        remember_name: str_of(root, "name"),
        start_url: str_of(root, "start_url"),
        finish_url: str_of(root, "finish_url"),
        allowed_hosts: strings(root, "allowed_hosts"),
        resume_paths: strings(root, "resume_paths"),
        box_spec: root.get("box").cloned(),
    })
}

/// The token, session and raw body are secrets: never printed.
impl std::fmt::Debug for InMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InMessage")
            .field("action", &self.action)
            .field("attempt_id", &self.attempt_id)
            .field("offline", &self.offline)
            .finish_non_exhaustive()
    }
}

impl InMessage {
    /// The message body as a JSON value, for the readers that take one (generic exam, student).
    pub fn body(&self) -> Value {
        serde_json::from_str(&self.raw_json).unwrap_or(Value::Null)
    }
}

/// JSON text that is safe to inline in a script: like the .NET default encoder, every non-ASCII
/// character and `<`, `>`, `&`, `'` become `\uXXXX`.
pub fn js_json(value: &Value) -> String {
    let text = serde_json::to_string(value).unwrap_or_else(|_| "null".into());
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '<' | '>' | '&' | '\'' => out.push_str(&format!("\\u{:04X}", c as u32)),
            c if (c as u32) < 0x80 => out.push(c),
            c => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{unit:04X}"));
                }
            }
        }
    }
    out
}

/// The JS that delivers one app-to-page message. Every message is stamped with the per-launch
/// nonce when one is given; the page drops `proctora-native` events without it, so page JS cannot
/// fake "locked"/"unlocked" to its own UI.
pub fn dispatch_script(detail: &Value, bridge_nonce: Option<&str>) -> String {
    let json = match bridge_nonce.filter(|n| !n.is_empty()) {
        None => js_json(detail),
        Some(n) => {
            let mut node = detail.as_object().cloned().unwrap_or_default();
            node.insert("bridge_nonce".into(), json!(n));
            js_json(&Value::Object(node))
        }
    };
    format!("window.dispatchEvent(new CustomEvent('proctora-native', {{ detail: {json} }}));")
}

/// Document-created script that gives the exam server's own top-level page its nonce
/// (`window.__fairplayNonce`) and nothing to any other site or frame.
pub fn nonce_script(bridge_nonce: &str, server: &Url) -> String {
    let port = server.port().map(|p| format!(":{p}")).unwrap_or_default();
    let origin = format!(
        "{}://{}{}",
        server.scheme().to_lowercase(),
        server.host_str().unwrap_or("").to_lowercase(),
        port
    );
    format!(
        "if (window.top === window && location.origin === {}) {{ window.__fairplayNonce = {}; }}",
        js_json(&json!(origin)),
        js_json(&json!(bridge_nonce))
    )
}

/// The signed-in student's token, as the FairPlay page sends it with `{action:"student", token|null}`.
/// Memory only: no file, no registry, no log line, no event. Cleared on null, empty or bad input.
#[derive(Default)]
pub struct StudentSession {
    value: Mutex<Option<String>>,
}

impl std::fmt::Debug for StudentSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StudentSession(<hidden>)")
    }
}

impl StudentSession {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn token(&self) -> Option<String> {
        self.value.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn apply(&self, body: &Value) {
        let t = body.get("token").and_then(Value::as_str);
        let ok = t.filter(|t| {
            let units = t.encode_utf16().count();
            units > 0 && units < 4000 && !t.chars().any(|c| (c as u32) < 0x21 || c == '\u{7f}')
        });
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = ok.map(str::to_owned);
    }

    pub fn clear(&self) {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// Only the FairPlay server's own main frame may set the token. Returns whether it was applied.
pub fn apply_student(body: &Value, from_server_main_frame: bool, session: &StudentSession) -> bool {
    if !from_server_main_frame {
        return false;
    }
    session.apply(body);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detail_of(js: &str) -> Value {
        let pre = "{ detail: ";
        let i = js.find(pre).unwrap() + pre.len();
        let j = js.rfind(" }));").unwrap();
        serde_json::from_str(&js[i..j]).unwrap()
    }

    #[test]
    fn parse_basics() {
        let m = parse(r#"{"action":"lock","attempt_id":"a1","token":"t","session":"s1"}"#).unwrap();
        assert!(
            m.action == "lock"
                && m.attempt_id.as_deref() == Some("a1")
                && m.token.as_deref() == Some("t")
                && m.session.as_deref() == Some("s1")
        );
        assert!(
            parse(r#"{"action":"lock","offline":true}"#)
                .unwrap()
                .offline
        );
        assert!(
            !parse(r#"{"action":"lock","offline":"true"}"#)
                .unwrap()
                .offline
        );
        let ext = parse(
            r#"{"action":"openExternal","url":"https://x","allowed_domains":["a.com","*.b.com"]}"#,
        )
        .unwrap();
        assert!(ext.allowed_domains == ["a.com", "*.b.com"]);
        assert!(
            parse(r#"{"foo":1}"#).is_none()
                && parse("not json").is_none()
                && parse(r#"{"action":5}"#).is_none()
                && parse("[]").is_none()
        );
    }

    #[test]
    fn raw_json_is_kept_for_the_student_reader() {
        let p = parse(r#"{"action":"student","token":"t1"}"#).unwrap();
        assert!(p.action == actions::STUDENT && p.raw_json.contains("t1"));
        assert_eq!(p.body()["token"], "t1");
    }

    #[test]
    fn seal_reads_the_exact_answers() {
        let m = parse(
            r#"{"action":"seal","attempt_id":"a1","answers_json":"{\"q1\":\"B\"}","client_seq":3}"#,
        )
        .unwrap();
        assert_eq!(m.answers_json.as_deref(), Some(r#"{"q1":"B"}"#));
        assert_eq!(m.client_seq, Some(3));
        let old = parse(r#"{"action":"seal","answers":{ "z": 1,  "a":[2, 3] }}"#).unwrap();
        assert_eq!(
            old.answers_json.as_deref(),
            Some(r#"{ "z": 1,  "a":[2, 3] }"#),
            "bytes as posted, order and spacing kept"
        );
        assert!(
            parse(r#"{"action":"seal","answers":5}"#)
                .unwrap()
                .answers_json
                .is_none()
        );
    }

    #[test]
    fn allowed_sites_rules() {
        let m = parse(r#"{"action":"lock","allowed_sites":["docs.python.org",3,null,"x.org"]}"#)
            .unwrap();
        assert_eq!(m.allowed_sites.unwrap(), ["docs.python.org", "x.org"]);
        assert!(
            parse(r#"{"action":"session"}"#)
                .unwrap()
                .allowed_sites
                .is_none()
        );
        for body in [r#"[]"#, r#""docs.python.org""#, "null"] {
            let m = parse(&format!(r#"{{"action":"lock","allowed_sites":{body}}}"#)).unwrap();
            assert_eq!(m.allowed_sites.unwrap().len(), 0, "{body}");
        }
        let many = format!(
            "[{}]",
            (0..100)
                .map(|i| format!("\"s{i}.org\""))
                .collect::<Vec<_>>()
                .join(",")
        );
        let m = parse(&format!(r#"{{"action":"lock","allowed_sites":{many}}}"#)).unwrap();
        assert_eq!(m.allowed_sites.unwrap().len(), MAX_ALLOWED_SITES);
    }

    #[test]
    fn allowed_apps_and_box_are_passed_through() {
        let m = parse(r#"{"action":"lock","allowed_apps":["com.microsoft.Excel","excel"],"box":{"start_url":"x"}}"#).unwrap();
        assert_eq!(m.allowed_apps.unwrap().as_array().unwrap().len(), 2);
        assert_eq!(m.box_spec.unwrap()["start_url"], "x");
        assert!(
            parse(r#"{"action":"lock"}"#)
                .unwrap()
                .allowed_apps
                .is_none()
        );
    }

    #[test]
    fn canvas_fields() {
        let json = r#"{"action":"openExternal","attempt_id":"a1b2c3","url":"https://canvas.dku.edu/courses/123/quizzes/456","token":"tok12345",
            "session":"sess12345","kind":"canvas","title":"Quiz","allowed_domains":["canvas.dku.edu","login.microsoftonline.com"],
            "finish_url_regex":"/quizzes/\\d+/submissions/\\d+",
            "canvas_scope":{"course_id":"123","item_kind":"quizzes","item_id":"456","open_book":false}}"#;
        let m = parse(json).unwrap();
        assert!(
            m.kind.as_deref() == Some("canvas")
                && m.finish_url_regex.as_deref() == Some(r"/quizzes/\d+/submissions/\d+")
                && m.canvas_scope_given
        );
        assert_eq!(
            m.canvas_scope,
            Some(CanvasScope::new("123", "quizzes", "456", false))
        );
        let none =
            parse(r#"{"action":"openExternal","kind":"canvas","url":"https://canvas.dku.edu/x"}"#)
                .unwrap();
        assert!(!none.canvas_scope_given && none.canvas_scope.is_none());
        assert!(
            !parse(r#"{"action":"openExternal","kind":"canvas","canvas_scope":null}"#)
                .unwrap()
                .canvas_scope_given
        );
        let bad = parse(r#"{"action":"openExternal","kind":"canvas","canvas_scope":{"course_id":"1x","item_kind":"quizzes","item_id":"2"}}"#).unwrap();
        assert!(bad.canvas_scope_given && bad.canvas_scope.is_none());
    }

    #[test]
    fn seconds_and_homework_lists() {
        assert_eq!(
            parse(r#"{"action":"deviceTestStart","seconds":25}"#)
                .unwrap()
                .seconds,
            Some(25)
        );
        assert_eq!(
            parse(r#"{"action":"deviceTestStart","seconds":1e20}"#)
                .unwrap()
                .seconds,
            Some(i32::MAX)
        );
        assert_eq!(
            parse(r#"{"action":"deviceTestStart","seconds":-1e20}"#)
                .unwrap()
                .seconds,
            Some(i32::MIN)
        );
        assert_eq!(
            parse(r#"{"action":"deviceTestStart","seconds":"5"}"#)
                .unwrap()
                .seconds,
            None
        );
        let cmd = parse(r#"{"action":"openHomeworkLogin","state":"state-0123456789abcdef","start_url":"https://oj.dukekunshan.edu.cn/login","allowed_hosts":["oj.dukekunshan.edu.cn","*.x.cn"],"finish_url":"https://exam.example.org/homework/done","resume_paths":["/","/home"]}"#).unwrap();
        assert!(
            cmd.action == actions::OPEN_HOMEWORK_LOGIN
                && cmd.state.as_deref() == Some("state-0123456789abcdef")
        );
        assert!(
            cmd.allowed_hosts.as_ref().unwrap().len() == 2
                && cmd.resume_paths.as_ref().unwrap().len() == 2
        );
        assert!(
            parse(r#"{"action":"openHomeworkLogin","allowed_hosts":["a.com",3]}"#)
                .unwrap()
                .allowed_hosts
                .is_none()
        );
        assert!(
            parse(r#"{"action":"openHomeworkLogin"}"#)
                .unwrap()
                .allowed_hosts
                .is_none()
        );
        let sixty_five = format!(
            "[{}]",
            (0..65)
                .map(|i| format!("\"h{i}\""))
                .collect::<Vec<_>>()
                .join(",")
        );
        assert!(
            parse(&format!(r#"{{"action":"x","allowed_hosts":{sixty_five}}}"#))
                .unwrap()
                .allowed_hosts
                .is_none()
        );
        assert_eq!(
            parse(r#"{"action":"rememberSave","token":"t","name":"Ava"}"#)
                .unwrap()
                .remember_name
                .as_deref(),
            Some("Ava")
        );
    }

    #[test]
    fn dispatch_stamps_the_nonce() {
        let with = dispatch_script(&json!({"type": "locked"}), Some("n0nce123"));
        assert!(
            with.contains("proctora-native")
                && with.contains("\"bridge_nonce\":\"n0nce123\"")
                && with.contains("\"locked\"")
        );
        assert!(!dispatch_script(&json!({"type": "locked"}), None).contains("bridge_nonce"));
        assert!(!dispatch_script(&json!({"type": "locked"}), Some("")).contains("bridge_nonce"));
        let exited = exited_message(Some("att-1"));
        let js = dispatch_script(&exited, Some("nn"));
        assert!(js.contains("\"type\":\"exited\"") && js.contains("att-1"));
    }

    #[test]
    fn dispatch_is_safe_to_inline() {
        let js = dispatch_script(&json!({"t": "</script>'é😀"}), None);
        assert!(
            !js.contains("</script>")
                && js.contains("\\u003C/script\\u003E\\u0027\\u00E9\\uD83D\\uDE00")
        );
        assert_eq!(detail_of(&js)["t"], "</script>'é😀");
    }

    #[test]
    fn nonce_script_only_for_the_server_origin() {
        let ns = nonce_script(
            "abc123",
            &Url::parse("https://Exam.EDU/student/login").unwrap(),
        );
        assert!(
            ns.contains("\"https://exam.edu\"")
                && ns.contains("window.top === window")
                && ns.contains("\"abc123\"")
        );
        assert!(
            nonce_script("x", &Url::parse("http://127.0.0.1:8000/").unwrap())
                .contains("\"http://127.0.0.1:8000\"")
        );
        assert!(
            nonce_script("x", &Url::parse("https://exam.edu:443/").unwrap())
                .contains("\"https://exam.edu\"")
        );
    }

    #[test]
    fn state_message() {
        let w = detail_of(&dispatch_script(
            &state(false, "0.5.3", true, Some("0.5.4"), false, None),
            Some("n0nce"),
        ));
        assert!(
            w["type"] == "state"
                && w["locked"] == false
                && w["trusted"] == true
                && w["version"] == "0.5.3"
                && w["previous_run_killed"] == true
                && w["bridge_nonce"] == "n0nce"
        );
        assert!(w["update"].as_object().unwrap().len() == 1 && w["update"]["version"] == "0.5.4");
        let wo = state(true, "0.5.3", false, None, false, None);
        assert!(wo.get("update").is_none() && wo["locked"] == true);
        assert!(
            state(false, "0.5.3", false, Some(" "), false, None)
                .get("update")
                .is_none()
        );
        assert!(state(true, "0.5.6", false, None, true, None)["prelock"] == true);
        assert!(state(true, "0.5.6", false, None, false, None)["prelock"] == false);
        assert!(state(false, "0.5.6", false, None, true, None)["prelock"] == false);
        let s = state(false, "0.6.2", false, None, false, None);
        assert!(
            s["app_version"] == "0.6.2"
                && s["platform"] == "windows"
                && s["deviceTest"] == true
                && s["homeworkLogin"] == true
                && s["boxSupported"] == true
        );
        assert!(state(true, "1", false, None, true, None)["deviceTest"] == true);
        let r = state(
            false,
            "1",
            false,
            None,
            false,
            Some(json!({"available": true})),
        );
        assert_eq!(r["homeworkRemember"]["available"], true);
        assert!(
            state(false, "1", false, None, false, None)
                .get("homeworkRemember")
                .is_none()
        );
    }

    #[test]
    fn device_test_messages() {
        let st = device_test_message(true, None, 42);
        assert!(
            st["type"] == "deviceTest"
                && st["state"] == "started"
                && st["remaining"] == 42
                && st.get("reason").is_none()
        );
        let en = device_test_message(false, Some(EndReason::Refused), 0);
        assert!(en["state"] == "ended" && en["reason"] == "refused" && en["remaining"] == 0);
        assert_eq!(device_test_message(false, None, 0)["reason"], "error");
    }

    #[test]
    fn student_home_and_names() {
        let h = student_home(&Url::parse("https://x.example/student/exam/7?a=1").unwrap()).unwrap();
        assert_eq!(h.as_str(), "https://x.example/student");
        assert_eq!(actions::STUDENT, "student");
        assert_eq!(types::UPDATE_PROGRESS, "updateProgress");
        assert_eq!(actions::INSTALL_UPDATE, "installUpdate");
    }

    #[test]
    fn student_token_rules() {
        let ss = StudentSession::new();
        let j = |s: &str| serde_json::from_str::<Value>(s).unwrap();
        assert!(
            apply_student(
                &j(r#"{"action":"student","token":"abc.def-123"}"#),
                true,
                &ss
            ) && ss.token().as_deref() == Some("abc.def-123")
        );
        assert!(
            !apply_student(&j(r#"{"token":"zzz"}"#), false, &ss)
                && ss.token().as_deref() == Some("abc.def-123")
        );
        apply_student(&j(r#"{"action":"student","token":null}"#), true, &ss);
        assert!(ss.token().is_none());
        let long = format!("{{\"token\":\"{}\"}}", "a".repeat(4000));
        for bad in [
            r#"{"token":""}"#,
            "{}",
            r#"{"token":"has space"}"#,
            r#"{"token":5}"#,
            r#"{"token":"a\u007fb"}"#,
            long.as_str(),
        ] {
            ss.apply(&j(r#"{"token":"x"}"#));
            apply_student(&j(bad), true, &ss);
            assert!(ss.token().is_none(), "{bad}");
        }
        ss.apply(&j(&format!("{{\"token\":\"{}\"}}", "a".repeat(3999))));
        assert!(ss.token().is_some());
        ss.clear();
        assert!(ss.token().is_none());
    }
}
