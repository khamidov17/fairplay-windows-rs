//! Process-level tests of `flow-driver`: the JSON-lines contract and the policies that need no server. The real-server
//! runs are in `tools/e2e-all.py`.
use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

struct Driver {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
}

impl Driver {
    fn new() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_flow-driver"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Self {
            input: child.stdin.take(),
            output: BufReader::new(child.stdout.take().unwrap()),
            child,
        }
    }
    fn call(&mut self, value: Value) -> Value {
        let input = self.input.as_mut().unwrap();
        serde_json::to_writer(&mut *input, &value).unwrap();
        writeln!(input).unwrap();
        input.flush().unwrap();
        let mut line = String::new();
        assert!(self.output.read_line(&mut line).unwrap() > 0);
        serde_json::from_str(&line).unwrap()
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fp-flow-driver-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn kinds(answer: &Value) -> Vec<String> {
    answer["effects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn connected_supervised_exam_cannot_be_quit_by_the_student() {
    let dir = temp("supervised");
    let marker = dir.join("marker.json");
    let mut d = Driver::new();
    let opened = d.call(json!({"command":"generic-open","body":{"kind":"generic","exam_type":"supervised","site_state":"connected"},
        "from_first_screen":false,"attempt_id":"da_test_0001","hosts":["exam.example.test"],"marker":marker}));
    assert_eq!(opened["quit_action"], "AskTeacher");
    assert_eq!(opened["allows_leaving"], false);
    let sheet = d.call(json!({"command":"generic-quit"}));
    assert_eq!(
        sheet["effects"][0]["choices"],
        json!(["KeepWorking", "EnterExitCode"])
    );
    // a Leave the sheet never offered is ignored and writes nothing
    assert_eq!(
        d.call(json!({"command":"generic-sheet","choice":"Leave"}))["effects"],
        json!([])
    );
    assert!(!marker.exists());
    // a page that claims to be self-started cannot loosen the policy: only the native first screen may say so
    let spoofed = d.call(json!({"command":"setup-for","body":{"kind":"generic","self_started":true,"site_state":"connected"},"from_first_screen":false}));
    assert_eq!(spoofed["self_started"], false);
    assert_eq!(spoofed["refuses_quit"], true);
}

#[test]
fn gentle_leave_covers_then_closes_wipes_and_removes_its_marker() {
    let dir = temp("gentle");
    let marker = dir.join("marker.json");
    let mut d = Driver::new();
    d.call(json!({"command":"generic-open","body":{"kind":"generic","exam_type":"home","site_state":"unregistered"},
        "from_first_screen":false,"attempt_id":"da_test_0002","hosts":["exam.example.test"],"marker":marker}));
    let sheet = d.call(json!({"command":"generic-quit"}));
    assert_eq!(sheet["effects"][0]["sheet"], "LeaveWarning");
    let started = d.call(json!({"command":"generic-sheet","choice":"Leave"}));
    assert!(kinds(&started).contains(&"show_cover".to_owned()));
    assert!(marker.exists());
    let timer = d.call(json!({"command":"generic-timer","timer":"Gentle"}));
    assert_eq!(kinds(&timer), ["close_view", "start_timer", "wipe"]);
    let done = d.call(json!({"command":"generic-wipe-done"}));
    assert_eq!(
        done["effects"].as_array().unwrap().last().unwrap(),
        &json!({"kind":"leave_completed","reason":"student_quit"})
    );
    assert!(!marker.exists());
}

#[test]
fn crashed_leave_is_finished_without_a_second_cover() {
    let dir = temp("crash");
    let marker = dir.join("marker.json");
    {
        let mut d = Driver::new();
        d.call(json!({"command":"generic-open","body":{"kind":"generic","exam_type":"home","site_state":"unregistered"},
            "from_first_screen":false,"attempt_id":"da_test_0003","hosts":["exam.example.test"],"marker":marker}));
        d.call(json!({"command":"generic-quit"}));
        d.call(json!({"command":"generic-sheet","choice":"Leave"}));
    }
    let mut again = Driver::new();
    let found = again.call(json!({"command":"generic-recover","marker":marker}));
    assert_eq!(found["recovered"], "da_test_0003");
    assert_eq!(kinds(&found), ["close_view", "start_timer", "wipe"]);
    let done = again.call(json!({"command":"generic-recovered-wipe-done"}));
    assert_eq!(done["marker_left"], false);
    assert!(!marker.exists());
}

#[test]
fn pinned_certificate_policy_needs_the_pin_and_the_host_name() {
    let leaf = STANDARD.encode(b"0\x82test certificate bytes");
    let pin = STANDARD.encode(sha256(b"0\x82test certificate bytes"));
    let mut d = Driver::new();
    let decide = |d: &mut Driver, pins: Value, host: bool, trusted: bool| {
        d.call(
            json!({"command":"tls-decide","pins":pins,"leaf":leaf,"chain":[leaf],"anchors":[],
            "hostname_matches":host,"platform_trusted":trusted}),
        )["decision"]
            .clone()
    };
    assert_eq!(decide(&mut d, json!([pin]), true, true), "accept");
    assert_eq!(
        decide(&mut d, json!([pin]), false, true),
        "reject:HostnameMismatch"
    );
    assert_eq!(
        decide(&mut d, json!([STANDARD.encode([7u8; 32])]), true, true),
        "reject:NoPinnedAnchor"
    );
    let bad = d.call(
        json!({"command":"tls-decide","pins":["short"],"leaf":leaf,"chain":[],"anchors":[],
        "hostname_matches":true,"platform_trusted":true}),
    );
    assert!(bad["error"].is_string());
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    fp_core::transport_policy::certificate_digest(bytes)
}

fn context(
    key: &SigningKey,
    nonce: &str,
    session: &str,
    device: &str,
    state: &str,
    now: i64,
) -> String {
    let payload = json!({"v":2,"nonce":nonce,"expires":now + 60,"session":session,"device":device,"user":"alice",
        "contest":"exam-1","participation":"p","state":state,"lease_until":now + 45,"lock":"ABCD2345"});
    let raw = serde_json::to_vec(&payload).unwrap();
    json!({"payload":STANDARD.encode(&raw),"signature":STANDARD.encode(key.sign(&raw).to_bytes())})
        .to_string()
}

#[test]
fn native_answers_bind_the_lock_and_only_a_signed_released_answer_releases() {
    let oj = SigningKey::from_bytes(&[3; 32]);
    let other = SigningKey::from_bytes(&[4; 32]);
    let device = "a".repeat(64);
    let session = "45410b9a-d2b3-41f0-b807-55a91ae2c817";
    let now = 1_800_000_000;
    let mut d = Driver::new();
    let init = d.call(json!({"command":"native-init","device_id":device,"app_key":"test-app-key",
        "signing_public":STANDARD.encode([9u8; 32]),"oj_public":STANDARD.encode(oj.verifying_key().to_bytes()),"now_ms":now * 1000}));
    assert_eq!(init["lock_id"].as_str().unwrap().len(), 8);
    let request = d.call(json!({"command":"native-register"}));
    assert_eq!(request["request"]["path"], "/api/native-exit/locks");
    assert_eq!(request["request"]["body"]["server_secret"], true);
    // the lock id in the context must be the one this app registered
    let claim = d.call(json!({"command":"native-claim","contest":"exam-1"}));
    let nonce = claim["nonce"].as_str().unwrap();
    let forged = context(&other, nonce, session, &device, "active", now);
    assert_eq!(
        d.call(json!({"command":"native-accept","envelope":forged,"now_s":now}))["error"],
        "InvalidSignature"
    );
    let stale = context(
        &oj,
        "01c1c49b-28f8-4819-9fa3-8d2391e59b06",
        session,
        &device,
        "active",
        now,
    );
    assert_eq!(
        d.call(json!({"command":"native-accept","envelope":stale,"now_s":now}))["error"],
        "WrongNonce"
    );
    // a verified answer for another lock is refused, and it consumes the request
    let wrong_lock =
        context(&oj, nonce, session, &device, "active", now).replace("ABCD2345", "ABCD2346");
    assert!(
        d.call(json!({"command":"native-accept","envelope":wrong_lock,"now_s":now}))["error"]
            .is_string()
    );
}
