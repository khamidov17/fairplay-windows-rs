use fp_core::crypto::signing;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

const KEY: &str = "fixture-managed-key-at-least-thirty-two-bytes";

struct Driver {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
}

impl Driver {
    fn new() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_managed-driver"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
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
    fn init(&mut self) {
        assert_eq!(
            self.call(json!({"command":"init","key":KEY,"device_id":"fixture-device-01"}))["signed_verdicts"],
            true
        );
        assert_eq!(self.call(json!({"command":"bind","attempt":"attempt-01","token":"fixture-bearer","session":"session-01","now_ms":0}))["bound"], true);
        assert_eq!(
            self.call(json!({"command":"lock"}))["lockdown"],
            "simulated"
        );
    }
    fn finish(&mut self) {
        self.input.take();
        assert!(self.child.wait().unwrap().success());
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn nonce(request: &Value) -> &str {
    request["path"]
        .as_str()
        .unwrap()
        .split("nonce=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap()
}

#[test]
fn driver_preserves_exact_signed_request_body_and_native_header_semantics() {
    let mut d = Driver::new();
    d.init();
    let attestation = d.call(json!({"command":"attest","nonce":"challenge-01"}));
    assert_eq!(
        attestation["attestation"]["signature"],
        signing::sign(
            KEY.as_bytes(),
            &signing::start_message("challenge-01", "fixture-device-01")
        )
    );
    let r = d.call(json!({"command":"beat","now_ms":1,"server_ms":1000,"real_locked":false,"checks":"pending=1,blk=1"}));
    let r = &r["request"];
    assert_eq!(r["method"], "POST");
    assert_eq!(r["path"], "/api/student/attempts/attempt-01/app-beat");
    assert_eq!(
        r["headers"],
        json!({"Authorization":"Bearer fixture-bearer","X-FairPlay-Session":"session-01","X-FairPlay-Platform":"windows","X-FairPlay-Version":"0.9.0"})
    );
    let body: Value = serde_json::from_str(r["body"].as_str().unwrap()).unwrap();
    assert_eq!(
        body,
        json!({"session":"session-01","device_id":"fixture-device-01","ts":1000,"locked":false,"checks":"pending=1,blk=1",
        "signature":signing::sign(KEY.as_bytes(), &signing::beat_message("attempt-01","session-01","fixture-device-01",1000,false,"pending=1,blk=1"))})
    );
    assert_eq!(
        d.call(json!({"command":"reply","id":r["id"],"status":409,"body":{},"now_ms":2}))["check_hand_in"],
        true
    );
    assert_eq!(d.call(json!({"command":"inspect"}))["locked"], true);
    assert_eq!(d.call(json!({"command":"release"}))["error"], "Invalid");
    d.finish();
}

#[test]
fn driver_requires_current_signed_hand_in_and_consumes_release_once() {
    let mut d = Driver::new();
    d.init();
    let r = d.call(json!({"command":"hand-in","now_ms":1}));
    let r = &r["request"];
    assert_eq!(r["method"], "GET");
    assert_eq!(r["body"], "");
    let proof = signing::sign(
        KEY.as_bytes(),
        &signing::hand_in_message("attempt-01", "session-01", "submitted", nonce(r)),
    );
    assert_eq!(d.call(json!({"command":"reply","id":r["id"],"status":200,"body":{"status":"submitted","proofs":[proof]},"now_ms":2}))["release"], "Submitted");
    assert_eq!(d.call(json!({"command":"inspect"}))["locked"], true);
    assert_eq!(d.call(json!({"command":"release"}))["released"], true);
    assert_eq!(d.call(json!({"command":"release"}))["error"], "Invalid");
    d.finish();
}

#[test]
fn driver_invalidates_stale_permits_and_expires_pending_requests() {
    let mut d = Driver::new();
    d.init();
    let r = d.call(json!({"command":"hand-in","now_ms":1}));
    let r = &r["request"];
    let proof = signing::sign(
        KEY.as_bytes(),
        &signing::hand_in_message("attempt-01", "session-01", "gone", nonce(r)),
    );
    d.call(json!({"command":"reply","id":r["id"],"status":200,"body":{"status":"gone","proofs":[proof]},"now_ms":2}));
    d.call(json!({"command":"bind","attempt":"attempt-01","token":"new-token","session":"session-02","now_ms":3}));
    assert_eq!(d.call(json!({"command":"release"}))["error"], "Stale");
    let r = d.call(json!({"command":"hand-in","now_ms":4}));
    let r = &r["request"];
    d.call(json!({"command":"expire","now_ms":20_004}));
    assert_eq!(
        d.call(json!({"command":"reply","id":r["id"],"status":200,"body":{},"now_ms":20_005}))["error"],
        "Stale"
    );
    assert_eq!(
        d.call(json!({"command":"hand-in","now_ms":20_003}))["error"],
        "Clock"
    );
    assert!(d.call(json!({"command":"hand-in","now_ms":20_006}))["request"].is_object());
    d.finish();
}

#[test]
fn driver_never_accepts_unsigned_offline_keys_or_exit_verdicts() {
    let mut d = Driver::new();
    d.init();
    let r = d.call(json!({"command":"offline-key","now_ms":1,"server_ms":1000}));
    assert_eq!(d.call(json!({"command":"reply","id":r["request"]["id"],"status":200,"body":{"key":"aa".repeat(32)},"now_ms":2}))["offline_key_accepted"], false);
    let r = d.call(json!({"command":"exit-code","now_ms":3,"code":"123456"}));
    assert_eq!(d.call(json!({"command":"reply","id":r["request"]["id"],"status":200,"body":{"ok":true},"now_ms":4}))["exit"], "wrong");
    assert_eq!(
        d.call(json!({"command":"inspect"}))["offline_key_present"],
        false
    );
    assert_eq!(d.call(json!({"command":"inspect"}))["locked"], true);
    d.finish();
}

#[test]
fn driver_redacts_malformed_input_and_bounds_line_size() {
    let mut d = Driver::new();
    assert_eq!(
        d.call(json!({"command":"bogus","secret":"never-print-this"})),
        json!({"error":"invalid-input"})
    );
    assert_eq!(
        d.call(json!({"command":"init","key":"never-print-this","device_id":"fixture-device-01"})),
        json!({"error":"Invalid"})
    );
    d.finish();
    let mut child = Command::new(env!("CARGO_BIN_EXE_managed-driver"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child
        .stdin
        .take()
        .unwrap()
        .write_all(&vec![b'x'; 128 * 1024 + 1]);
    let out = child.wait_with_output().unwrap();
    assert!(!out.status.success());
    assert_eq!(out.stdout, b"{\"error\":\"input-too-large\"}\n");
    assert!(out.stderr.is_empty());
}

#[test]
fn driver_bounds_undelivered_generations_and_recovers_after_expiry() {
    let mut d = Driver::new();
    d.init();
    for index in 0..64 {
        assert_eq!(d.call(json!({"command":"bind","attempt":"attempt-01","token":"token","session":format!("session-{index:04}"),"now_ms":index}))["bound"], true);
        assert!(d.call(json!({"command":"hand-in","now_ms":index}))["request"].is_object());
    }
    assert_eq!(
        d.call(json!({"command":"hand-in","now_ms":64}))["error"],
        "Busy"
    );
    d.call(json!({"command":"expire","now_ms":21_000}));
    assert_eq!(d.call(json!({"command":"inspect"}))["pending_requests"], 0);
    assert!(d.call(json!({"command":"hand-in","now_ms":21_001}))["request"].is_object());
    d.finish();
}

#[test]
fn sealed_wire_bytes_and_acknowledgments_keep_replacements_and_survive_clear() {
    let mut d = Driver::new();
    d.init();
    let seal = |seq: i64, answers: &str| {
        json!({"command":"seal", "client_seq":seq,
        "answers_json":answers,"sealed_at_ms":1792490400123_i64,"clock_from_server":true})
    };
    assert_eq!(d.call(seal(5, "{ \"q_1\" : 1 }"))["error"], "Invalid");
    let r = d.call(json!({"command":"offline-key","now_ms":1,"server_ms":1000}));
    let key_hex = "aa".repeat(32);
    let proof = signing::sign(
        KEY.as_bytes(),
        &signing::offline_key_response_message("attempt-01", "session-01", &key_hex, 1000),
    );
    assert_eq!(d.call(json!({"command":"reply","id":r["request"]["id"],"now_ms":2,"status":200,"body":{"key":key_hex,"proof":proof}}))["offline_key_accepted"], true);
    assert_eq!(d.call(seal(5, "{ \"q_1\" : 1 }"))["sealed"], true);
    let old = d.call(json!({"command":"seal-upload","attempt":"attempt-01"}));
    let body: Value = serde_json::from_str(old["request"]["body"].as_str().unwrap()).unwrap();
    assert_eq!(body["answers_json"], "{ \"q_1\" : 1 }");
    assert_eq!(body["sealed_at"], "2026-10-20T10:00:00.123Z");
    assert_eq!(
        body["payload"],
        format!(
            "attempt-01|session-01|fixture-device-01|5|2026-10-20T10:00:00.123Z|{}",
            signing::sha256_hex(b"{ \"q_1\" : 1 }")
        )
    );
    assert_eq!(
        body["proof"],
        signing::sign(&[0xaa; 32], body["payload"].as_str().unwrap())
    );
    assert_eq!(d.call(seal(4, "{}"))["error"], "Stale");
    assert_eq!(d.call(seal(5, "{\"q_1\":2}"))["sealed"], true);
    assert_eq!(
        d.call(json!({"command":"seal-reply","id":old["request"]["id"],"status":200}))["removed"],
        false
    );
    let current = d.call(json!({"command":"seal-upload","attempt":"attempt-01"}));
    assert_ne!(current["request"]["body"], old["request"]["body"]);
    d.call(json!({"command":"clear"}));
    assert_eq!(d.call(json!({"command":"inspect"}))["sealed_queued"], 1);
    assert_eq!(
        d.call(json!({"command":"seal-reply","id":current["request"]["id"],"status":null}))["removed"],
        false
    );
    let retry = d.call(json!({"command":"seal-upload","attempt":"attempt-01"}));
    assert_eq!(retry["request"]["body"], current["request"]["body"]);
    assert_eq!(retry["request"]["headers"], current["request"]["headers"]);
    assert_eq!(
        d.call(json!({"command":"seal-reply","id":retry["request"]["id"],"status":200}))["removed"],
        true
    );
    assert_eq!(
        d.call(json!({"command":"seal-reply","id":retry["request"]["id"],"status":200}))["error"],
        "Stale"
    );
    assert_eq!(d.call(json!({"command":"inspect"}))["sealed_queued"], 0);
    d.finish();
}

#[test]
fn event_driver_retains_inflight_events_and_refreshes_only_current_attempt() {
    let mut d = Driver::new();
    d.init();
    assert_eq!(d.call(json!({"command":"event","kind":"blocked_shortcut","detail":"Alt+Tab","client_time":"2026-12-06T00:00:00Z","now_ms":1}))["storage"], "simulated-in-memory");
    assert_eq!(d.call(json!({"command":"event","kind":"blocked_shortcut","detail":"Win","client_time":"2026-12-06T00:00:01Z","now_ms":2}))["events_queued"], 1);
    assert!(d.call(json!({"command":"event-next","now_ms":10000}))["request"].is_null());
    let first = d.call(json!({"command":"event-next","now_ms":10001}));
    let body: Value = serde_json::from_str(first["request"]["body"].as_str().unwrap()).unwrap();
    assert_eq!(body["events"][0]["detail"], "Win (x2 in 10 s)");
    assert_eq!(
        d.call(json!({"command":"event-next","now_ms":10002}))["error"],
        "Busy"
    );
    assert_eq!(d.call(json!({"command":"event","kind":"session_locked","detail":"screen locked","client_time":"2026-12-06T00:00:11Z","now_ms":10003}))["events_queued"], 2);
    d.call(json!({"command":"bind","attempt":"attempt-01","token":"refreshed-token","session":"session-01","now_ms":10004}));
    let refreshed = d.call(json!({"command":"event-reply","id":first["request"]["id"],"status":401,"retry_after":null,"now_ms":10005}));
    assert_eq!(refreshed["refreshed"], true);
    let retry = d.call(json!({"command":"event-next","now_ms":10006}));
    assert_eq!(
        retry["request"]["headers"]["Authorization"],
        "Bearer refreshed-token"
    );
    assert_eq!(retry["request"]["body"], first["request"]["body"]);
    d.call(json!({"command":"clear"}));
    assert_eq!(d.call(json!({"command":"inspect"}))["events_queued"], 2);
    let done = d.call(json!({"command":"event-reply","id":retry["request"]["id"],"status":200,"retry_after":null,"now_ms":10007}));
    assert_eq!(done["delivered"], 1);
    assert_eq!(done["events_queued"], 1);
    assert_eq!(d.call(json!({"command":"event-reply","id":retry["request"]["id"],"status":200,"retry_after":null,"now_ms":10008}))["error"], "Stale");
    let next = d.call(json!({"command":"event-next","now_ms":10009}));
    assert_eq!(
        next["request"]["headers"]["Authorization"],
        "Bearer fixture-bearer"
    );
    let failed = d.call(json!({"command":"event-reply","id":next["request"]["id"],"status":null,"retry_after":null,"now_ms":10010}));
    assert_eq!(failed["retry_at"], 15010);
    assert!(d.call(json!({"command":"event-next","now_ms":15009}))["request"].is_null());
    assert!(d.call(json!({"command":"event-next","now_ms":15010}))["request"].is_object());
    d.finish();
}
