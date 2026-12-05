use fp_core::{connect::wire::*, crypto::sign};
use serde_json::{Value, json};

fn vectors() -> Value {
    serde_json::from_str(include_str!("../../../fixtures/connect-v2-vectors.json")).unwrap()
}
fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap()
}
fn strings(v: &Value) -> Vec<String> {
    serde_json::from_value(v.clone()).unwrap()
}

#[test]
fn request_messages_and_signatures_match_server_vectors() {
    let v = vectors();
    for field in ["attempt_request", "ticket_request", "leave_request", "beat"] {
        let r = &v[field];
        let ts = r["ts"].as_i64().unwrap();
        let message = match field {
            "attempt_request" => attempt_message(s(r, "challenge"), s(r, "device_id"), ts),
            "ticket_request" => ticket_message(s(r, "attempt_id"), s(r, "device_id"), ts),
            "leave_request" => leave_message(
                s(r, "attempt_id"),
                s(r, "device_id"),
                ts,
                LeaveReason::Offline,
            ),
            _ => beat_message(s(r, "attempt_id"), s(r, "device_id"), ts),
        };
        assert_eq!(message, s(r, "message"));
        if field == "beat" {
            assert_eq!(
                beat_header(
                    s(r, "app_key").as_bytes(),
                    s(r, "attempt_id"),
                    s(r, "device_id"),
                    ts
                ),
                s(r, "header_value")
            );
        } else {
            assert_eq!(
                sign(s(r, "app_key").as_bytes(), &message),
                s(r, "signature_value")
            );
        }
    }
}

#[test]
fn sorted_lowercase_deduplicated_allowed_hash_matches_server() {
    let v = vectors();
    let mut allowed = strings(&v["allowed"]["example"]);
    assert_eq!(allowed_hash(&allowed), s(&v["allowed"], "sha256_hex"));
    allowed.reverse();
    allowed.push("CALC.EXAMPLE.ORG".into());
    assert_eq!(allowed_hash(&allowed), s(&v["allowed"], "sha256_hex"));
    assert_eq!(allowed_hash(&[]), s(&v["allowed"], "empty_sha256_hex"));
}

#[test]
fn state_proofs_bind_every_security_field_and_request_nonce() {
    let v = vectors();
    let group = &v["state_answer"];
    let aid = s(group, "attempt_id");
    let key = s(group, "app_key").as_bytes();
    for case in group["cases"].as_array().unwrap() {
        let nonce = s(case, "nonce");
        let mut answer = case.clone();
        answer["proofs"] = json!([s(case, "proof_value")]);
        assert!(verified_status(&answer, aid, nonce, key).is_some());
        assert!(verified_status(&answer, "da_other_attempt_12345678", nonce, key).is_none());
        assert!(verified_status(&answer, aid, "different-nonce", key).is_none());
        assert!(verified_status(&answer, aid, nonce, b"other key").is_none());
        for (field, value) in [
            ("state", json!("submitted")),
            ("reason", json!("left_offline")),
            ("deadline", json!(1)),
            ("server_time", json!(1)),
            ("allowed", json!(["evil.example"])),
        ] {
            let mut altered = answer.clone();
            altered[field] = value;
            assert!(
                verified_status(&altered, aid, nonce, key).is_none(),
                "{field}"
            );
        }
        answer["proofs"] = json!([]);
        assert!(verified_status(&answer, aid, nonce, key).is_none());
    }
}

#[test]
fn creation_answer_uses_request_timestamp_as_nonce() {
    let v = vectors();
    let r = &v["attempt_answer"];
    let mut answer = r["answer"].clone();
    answer["proofs"] = json!([s(r, "proof_value")]);
    let aid = s(r, "attempt_id");
    let ts = r["request_ts"].as_i64().unwrap();
    let key = s(r, "app_key").as_bytes();
    assert!(verified_attempt_status(&answer, aid, ts, key).is_some());
    assert!(verified_attempt_status(&answer, aid, ts + 1, key).is_none());
    answer["nonce"] = json!("different-nonce");
    assert!(verified_attempt_status(&answer, aid, ts, key).is_none());
}

#[test]
fn malformed_numeric_allowed_and_state_fields_cannot_be_verified() {
    let v = vectors();
    let r = &v["attempt_answer"];
    let mut answer = r["answer"].clone();
    answer["proofs"] = json!([s(r, "proof_value")]);
    for (field, value) in [
        ("deadline", json!(true)),
        ("deadline", json!(1.5)),
        ("server_time", json!(-1)),
        ("allowed", json!("example.org")),
        ("allowed", json!([1])),
        ("allowed", json!(vec!["example.org"; 33])),
        ("state", json!("unknown")),
        ("reason", json!(false)),
    ] {
        let mut invalid = answer.clone();
        invalid[field] = value;
        assert!(
            verified_status(
                &invalid,
                s(r, "attempt_id"),
                s(&answer, "nonce"),
                s(r, "app_key").as_bytes()
            )
            .is_none(),
            "{field}"
        );
    }
}

#[test]
fn pending_leave_is_signed_at_delivery_and_only_acknowledged_on_200_or_409() {
    let pending = PendingLeave {
        attempt_id: "da_0123456789abcdef01234567".into(),
        attempt_token: "token_0123456789abcdef".into(),
        reason: LeaveReason::Offline,
        at: 123,
    };
    let body = pending
        .signed_body("device_0123456789", "nonce_0123456789", 900_000, b"key")
        .unwrap();
    assert_eq!(body["ts"], 900_000);
    assert_eq!(
        body["signature"],
        sign(
            b"key",
            &leave_message(
                &pending.attempt_id,
                "device_0123456789",
                900_000,
                LeaveReason::Offline
            )
        )
    );
    for status in [None, Some(201), Some(401), Some(429), Some(500)] {
        assert!(!PendingLeave::acknowledged(status));
    }
    assert!(PendingLeave::acknowledged(Some(200)) && PendingLeave::acknowledged(Some(409)));
    let mut invalid = pending;
    invalid.attempt_id = "../escape".into();
    assert!(!invalid.is_valid());
    assert!(
        invalid
            .signed_body("device_0123456789", "nonce_0123456789", 900_000, b"key")
            .is_none()
    );
}

#[test]
fn each_request_has_a_new_timestamp_even_when_wall_clock_rewinds() {
    let mut clock = RequestClock::default();
    assert_eq!(clock.next_timestamp(123), Some(123));
    assert_eq!(clock.next_timestamp(123), Some(124));
    assert_eq!(clock.next_timestamp(1), Some(125));
    assert_eq!(clock.next_timestamp(i64::MAX), Some(i64::MAX));
    assert_eq!(clock.next_timestamp(i64::MAX), None);
}
