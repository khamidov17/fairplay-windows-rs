use std::io::Write;
use std::process::{Command, Output, Stdio};

use fp_core::crypto::sha256_hex;
use serde_json::{Value, json};

fn run_raw(input: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_fp-harness"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input).unwrap();
    drop(stdin);
    child.wait_with_output().unwrap()
}

fn run(input: &Value) -> (Output, Value) {
    let output = run_raw(&serde_json::to_vec(input).unwrap());
    let json = serde_json::from_slice(&output.stdout).unwrap();
    (output, json)
}

fn vectors() -> Value {
    serde_json::from_str(include_str!("../../../fixtures/connect-v2-vectors.json")).unwrap()
}

fn state_command() -> Value {
    let vectors = vectors();
    let group = &vectors["state_answer"];
    let mut response = group["cases"][0].clone();
    response["proofs"] = json!([response["proof_value"]]);
    response["attempt_token"] = json!("sensitive-token-must-never-appear");
    json!({
        "command": "verify-connect-state",
        "aid": group["attempt_id"],
        "nonce": response["nonce"],
        "response": response,
        "key": group["app_key"],
    })
}

#[test]
fn signing_process_matches_all_shared_request_vectors_without_echoing_secrets() {
    let vectors = vectors();
    for (kind, group_name) in [
        ("attempt", "attempt_request"),
        ("ticket", "ticket_request"),
        ("leave", "leave_request"),
        ("beat", "beat"),
    ] {
        let group = &vectors[group_name];
        let mut request = json!({"kind":kind, "device_id":group["device_id"], "ts":group["ts"]});
        if kind == "attempt" {
            request["challenge"] = group["challenge"].clone();
        } else {
            request["aid"] = group["attempt_id"].clone();
        }
        if kind == "leave" {
            request["reason"] = json!("offline");
        }
        let input =
            json!({"command":"sign-connect-request", "key":group["app_key"], "request":request});
        let (output, answer) = run(&input);
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        assert_eq!(answer["ok"], true);
        assert_eq!(
            answer["message_sha256"],
            sha256_hex(group["message"].as_str().unwrap().as_bytes())
        );
        if kind == "beat" {
            assert_eq!(answer["beat_header"], group["header_value"]);
        } else {
            assert_eq!(answer["signature"], group["signature_value"]);
            assert!(answer["beat_header"].is_null());
        }
        let stdout = String::from_utf8(output.stdout.clone()).unwrap();
        assert!(!stdout.contains(group["app_key"].as_str().unwrap()));
        assert!(!stdout.contains(group["device_id"].as_str().unwrap()));
        if kind == "attempt" {
            assert!(!stdout.contains(group["challenge"].as_str().unwrap()));
        }
        assert_eq!(output.stdout, run(&input).0.stdout);
    }
}

#[test]
fn verify_state_only_outputs_verified_fields_and_rejects_tampering() {
    let input = state_command();
    let (output, answer) = run(&input);
    assert!(output.status.success());
    assert_eq!(answer["verified"], true);
    assert_eq!(answer["state"], "progress");
    assert_eq!(answer["deadline"], 1796353200_i64);
    assert!(
        !String::from_utf8(output.stdout)
            .unwrap()
            .contains("sensitive-token")
    );
    for field in ["state", "allowed", "proofs"] {
        let mut changed = input.clone();
        changed["response"][field] = match field {
            "state" => json!("submitted"),
            "allowed" => json!(["evil.example"]),
            _ => json!([]),
        };
        let (output, answer) = run(&changed);
        assert_eq!(output.status.code(), Some(2));
        assert_eq!(answer, json!({"ok":false,"error":"invalid_proof"}));
        assert!(output.stderr.is_empty());
    }
}

#[test]
fn verify_attempt_process_binds_its_request_timestamp() {
    let vectors = vectors();
    let group = &vectors["attempt_answer"];
    let mut response = group["answer"].clone();
    response["proofs"] = json!([group["proof_value"]]);
    let mut input = json!({"command":"verify-connect-attempt", "aid":group["attempt_id"], "ts":group["request_ts"], "key":group["app_key"], "response":response});
    let (output, answer) = run(&input);
    assert!(output.status.success());
    assert_eq!(answer["state"], "started");
    input["ts"] = json!(group["request_ts"].as_i64().unwrap() + 1);
    let (output, answer) = run(&input);
    assert!(!output.status.success());
    assert_eq!(answer["error"], "invalid_proof");
}

#[test]
fn inspect_update_reports_policy_and_only_validated_urls_and_hashes() {
    let input = json!({"command":"inspect-update", "server":"https://exam.example", "current":"0.8.0", "response": {
        "latest_version":"0.9.0", "min_version":"0.8.5", "feed_url":"/updates/windows", "setup_url":"https://evil.example/setup.exe", "setup_sha256":"bad", "package_sha256":{"bad/path":"a".repeat(64),"FairPlay.Exam-0.9.0-full.nupkg":"A".repeat(64)}
    }});
    let (output, answer) = run(&input);
    assert!(output.status.success());
    assert_eq!(answer["mandatory"], true);
    assert_eq!(answer["newer_available"], true);
    assert_eq!(answer["feed_url"], "https://exam.example/updates/windows/");
    assert!(answer["setup_url"].is_null());
    assert!(answer["setup_sha256"].is_null());
    assert_eq!(answer["package_sha256"].as_object().unwrap().len(), 1);
    assert_eq!(
        answer["package_sha256"]["fairplay.exam-0.9.0-full.nupkg"],
        "a".repeat(64)
    );
}

#[test]
fn invalid_update_context_is_not_reported_as_up_to_date() {
    for (server, current, response, error) in [
        (
            "https://exam.example",
            "invalid",
            json!({"latest_version":"0.9.0"}),
            "invalid_input",
        ),
        (
            "https://user:password@exam.example",
            "0.8.0",
            json!({"latest_version":"0.9.0"}),
            "invalid_input",
        ),
        ("https://exam.example", "0.8.0", json!({}), "invalid_update"),
    ] {
        let (output, answer) = run(
            &json!({"command":"inspect-update", "server":server, "current":current, "response":response}),
        );
        assert!(!output.status.success());
        assert_eq!(answer["error"], error);
    }
}

#[test]
fn exit_process_requires_signed_state_and_treats_busy_as_contact() {
    let input = state_command();
    let signed = json!({"aid":input["aid"], "nonce":input["nonce"], "response":input["response"], "key":input["key"], "received_at_ms":1000});
    let mut command =
        json!({"command":"evaluate-exit", "locked_at_ms":1000, "now_ms":61000, "signed":signed});
    let (output, answer) = run(&command);
    assert!(output.status.success());
    assert_eq!(answer["decision"], "leave_offline");
    command["busy_at_ms"] = json!(60000);
    assert_eq!(run(&command).1["decision"], "refuse");
    command["signed"]["response"]["state"] = json!("submitted");
    let (output, answer) = run(&command);
    assert!(!output.status.success());
    assert_eq!(answer["error"], "invalid_proof");
}

#[test]
fn unsigned_exit_inputs_cannot_supply_an_exam_state() {
    let input = json!({"command":"evaluate-exit", "locked_at_ms":0, "now_ms":60000});
    assert_eq!(run(&input).1["decision"], "leave_offline");
    let mut input = input;
    input["state"] = json!("submitted");
    assert_eq!(run(&input).1["error"], "invalid_json");
    let input = json!({"command":"evaluate-exit", "locked_at_ms":100, "now_ms":99});
    assert_eq!(run(&input).1["error"], "invalid_input");
}

#[test]
fn malformed_unknown_trailing_and_secret_bearing_input_has_fixed_redacted_errors() {
    for raw in [b"".as_slice(), b"[]", b"{", b"{} {}", br#"{"command":"private-secret-in-enum","key":"private-secret"}"#,
        br#"{"command":"sign-connect-request","key":"private-secret","request":{"kind":"private-secret"}}"#] {
        let output = run_raw(raw);
        assert_eq!(output.status.code(), Some(2));
        assert_eq!(output.stdout, b"{\"error\":\"invalid_json\",\"ok\":false}\n");
        assert!(output.stderr.is_empty());
    }
}

#[test]
fn input_is_bounded_before_json_parsing() {
    let output = run_raw(&vec![b' '; 256 * 1024 + 1]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        json!({"ok":false,"error":"input_too_large"})
    );
}

#[test]
fn signing_rejects_delimiters_empty_keys_and_invalid_challenge() {
    for (key, request) in [
        (
            "",
            json!({"kind":"ticket","aid":"attempt_123","device_id":"device_123","ts":1}),
        ),
        (
            "key",
            json!({"kind":"ticket","aid":"attempt_123|injection","device_id":"device_123","ts":1}),
        ),
        (
            "key",
            json!({"kind":"beat","aid":"attempt_123","device_id":"device_123","ts":-1}),
        ),
        (
            "key",
            json!({"kind":"attempt","challenge":"invalid","device_id":"device_123","ts":1}),
        ),
    ] {
        let (output, answer) =
            run(&json!({"command":"sign-connect-request","key":key,"request":request}));
        assert!(!output.status.success());
        assert_eq!(answer["error"], "invalid_input");
    }
}
