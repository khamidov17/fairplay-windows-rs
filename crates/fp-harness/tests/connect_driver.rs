use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

use fp_core::{
    connect::wire::{ExamState, StateMessage},
    crypto::sign,
};
use serde_json::{Value, json};

struct Driver {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
}

impl Driver {
    fn new() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_connect-driver"))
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
    fn call(&mut self, input: Value) -> Value {
        let writer = self.input.as_mut().unwrap();
        serde_json::to_writer(&mut *writer, &input).unwrap();
        writeln!(writer).unwrap();
        writer.flush().unwrap();
        let mut line = String::new();
        assert!(self.output.read_line(&mut line).unwrap() > 0);
        serde_json::from_str(&line).unwrap()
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

fn create_command(now_ms: u64) -> Value {
    json!({"command":"create","page":"https://exam.example/quiz","challenge":format!("fpx1.eyJvIjoiaHR0cHM6Ly9leGFtLmV4YW1wbGUifQ.{}","a".repeat(64)),"wall_ms":1_000_000_000_000_u64+now_ms,"now_ms":now_ms})
}

#[test]
fn persistent_process_enforces_confirmation_durable_gate_and_pending_replay() {
    let mut driver = Driver::new();
    let init =
        driver.call(json!({"command":"init","device_id":"device_0123456789","key":"test-key"}));
    assert_eq!(init["persistence"], "simulated-memory-only");
    let created = driver.call(create_command(0));
    let request = &created["request"];
    let nonce = request["nonce"].as_str().unwrap();
    let aid = "da_0123456789abcdef01234567";
    let message = StateMessage {
        attempt_id: aid,
        state: ExamState::Started,
        reason: None,
        deadline: 2000,
        server_time: 1000,
        nonce,
        allowed: &[],
    }
    .message();
    let reply = driver.call(json!({"command":"reply","id":request["id"],"status":201,"now_ms":0,"body":{
        "attempt_id":aid,"attempt_token":"token_0123456789abcdef","nonce":nonce,"state":"started","deadline":2000,"server_time":1000,"proofs":[sign(b"test-key",&message)]
    }}));
    assert_eq!(reply["created"], true);
    assert_eq!(
        driver.call(json!({"command":"lock","now_ms":0}))["release"],
        Value::Null
    );
    assert_eq!(
        driver.call(json!({"command":"confirm","now_ms":0}))["earliest_ms"],
        10_000
    );
    assert_eq!(
        driver.call(json!({"command":"leave","wall_ms":1_000_000_009_999_u64,"now_ms":9_999}))["error"],
        "NotReady"
    );
    let leave =
        driver.call(json!({"command":"leave","wall_ms":1_000_000_010_000_u64,"now_ms":10_000}));
    let failed = driver
        .call(json!({"command":"reply","id":leave["request"]["id"],"status":null,"now_ms":10_000}));
    assert_eq!(failed["leave"], "unreachable");
    driver.call(json!({"command":"confirm","now_ms":60_000}));
    let offline =
        driver.call(json!({"command":"leave","wall_ms":1_000_000_060_000_u64,"now_ms":60_000}));
    assert_eq!(
        driver.call(
            json!({"command":"reply","id":offline["request"]["id"],"status":null,"now_ms":59_999})
        )["error"],
        "Clock"
    );
    driver.call(json!({"command":"store-failure","enabled":true}));
    let refused = driver.call(json!({"command":"reply","id":offline["request"]["id"],"status":null,"now_ms":60_000,"wall_seconds":1_000_000_060}));
    assert_eq!(refused["error"], "Store(Unavailable)");
    let locked = driver.call(json!({"command":"inspect","now_ms":60_000}));
    assert_eq!(locked["phase"], "Locked");
    assert_eq!(locked["pending_count"], 0);
    driver.call(json!({"command":"store-failure","enabled":false}));
    driver.call(json!({"command":"confirm","now_ms":61_000}));
    let retry =
        driver.call(json!({"command":"leave","wall_ms":1_000_000_061_000_u64,"now_ms":61_000}));
    let released = driver.call(json!({"command":"reply","id":retry["request"]["id"],"status":null,"now_ms":62_000,"wall_seconds":1_000_000_062}));
    assert_eq!(released["release"]["reason"], "LeftOffline");
    assert_eq!(
        driver.call(json!({"command":"inspect","now_ms":62_000}))["pending_count"],
        1
    );
    assert_eq!(
        driver.call(json!({"command":"inspect","now_ms":61_999}))["error"],
        "Clock"
    );
    assert_eq!(
        driver.call(json!({"command":"released"}))["lockdown"],
        "simulated"
    );
    assert_eq!(
        driver.call(create_command(63_000))["error"],
        "PendingLeaves"
    );
    let pending =
        driver.call(json!({"command":"pending","wall_ms":1_000_000_063_000_u64,"now_ms":63_000}));
    assert_eq!(pending["request"]["body"]["ts"], 1_000_000_063_000_u64);
    assert_eq!(
        driver.call(
            json!({"command":"reply","id":pending["request"]["id"],"status":409,"now_ms":63_000})
        )["delivery_complete"],
        true
    );
    assert!(driver.call(create_command(64_000))["request"].is_object());
    driver.finish();
}

#[test]
fn malformed_commands_are_redacted_and_oversized_lines_fail_boundedly() {
    let mut driver = Driver::new();
    let reply = driver.call(json!({"command":"invalid","secret":"never-print-this"}));
    assert_eq!(reply, json!({"error":"invalid-input"}));
    driver.finish();
    let mut child = Command::new(env!("CARGO_BIN_EXE_connect-driver"))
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
    let result = child.wait_with_output().unwrap();
    assert!(!result.status.success());
    assert_eq!(
        String::from_utf8(result.stdout).unwrap(),
        "{\"error\":\"input-too-large\"}\n"
    );
    assert!(result.stderr.is_empty());
}
