use fp_core::{
    config::{DevelopmentConfig, ReleaseConfig},
    crypto::signing,
    managed_session::*,
};
use serde_json::{Value, json};

const KEY: &[u8] = b"fixture-app-key-at-least-thirty-two-bytes";
const ATTEMPT: &str = "attempt-01";
const SESSION: &str = "session-original";
const DEVICE: &str = "device-original";

fn session() -> ManagedSession {
    let config = ReleaseConfig::from_embedded_json(Some(
        &json!({
            "ServerUrl":"https://exam.example", "AppKey":std::str::from_utf8(KEY).unwrap(),
            "Pins":["AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="]
        })
        .to_string(),
    ))
    .unwrap();
    ManagedSession::from_release(&config, DEVICE, "0.9.0").unwrap()
}

fn locked() -> ManagedSession {
    let mut session = session();
    session
        .set_exam(ATTEMPT, "token-original", SESSION, 0)
        .unwrap();
    session.begin_lock().unwrap();
    session
}

fn body(request: &ManagedRequest) -> Value {
    serde_json::from_slice(&request.request.body).unwrap()
}

fn hand_in_body(request: &ManagedRequest, status: &str) -> Value {
    let url = url::Url::parse(&format!("https://example/{}", request.request.endpoint)).unwrap();
    let nonce = url
        .query_pairs()
        .find(|(k, _)| k == "nonce")
        .unwrap()
        .1
        .to_string();
    json!({"status":status, "proofs":[signing::sign(KEY, &signing::hand_in_message(ATTEMPT, SESSION, status, &nonce))]})
}

fn offline_body(request: &ManagedRequest) -> Value {
    let key = "a1".repeat(32);
    json!({"key":key, "proof":signing::sign(KEY, &signing::offline_key_response_message(ATTEMPT, SESSION, &key, body(request)["ts"].as_i64().unwrap()))})
}

#[test]
fn offline_start_adopts_only_first_attempt_and_validation_changes_nothing() {
    let mut s = session();
    s.begin_lock().unwrap();
    assert_eq!(s.locked_attempt(), None);
    assert!(s.accepts_relock(Some(ATTEMPT)));
    for (attempt, token, context) in [
        ("a", "ok", SESSION),
        (ATTEMPT, "bad\rtoken", SESSION),
        (ATTEMPT, "ok", "short"),
    ] {
        assert_eq!(
            s.set_exam(attempt, token, context, 0),
            Err(SessionError::Invalid)
        );
        assert_eq!(s.locked_attempt(), None);
    }
    s.set_exam(ATTEMPT, "token", SESSION, 0).unwrap();
    assert_eq!(s.locked_attempt(), Some(ATTEMPT));
    assert!(!s.accepts_relock(Some("attempt-other")));
    assert!(s.accepts_relock(None));
    assert_eq!(
        s.set_exam("attempt-other", "token", SESSION, 0),
        Err(SessionError::Invalid)
    );
    s.end_lock();
    s.set_exam("attempt-other", "token", SESSION, 0).unwrap();
    s.begin_lock().unwrap();
    assert_eq!(s.locked_attempt(), Some("attempt-other"));
}

#[test]
fn beat_uses_real_state_exact_signature_pending_checks_and_monotonic_timestamp() {
    let mut s = locked();
    let first = s.begin_beat(0, 100, false, "pending=1,blk=1").unwrap();
    let wire = body(&first);
    assert_eq!(
        wire,
        json!({"session":SESSION, "device_id":DEVICE, "ts":100, "locked":false,
        "checks":"pending=1,blk=1", "signature":signing::sign(KEY, &signing::beat_message(ATTEMPT, SESSION, DEVICE, 100, false, "pending=1,blk=1"))})
    );
    assert_eq!(
        first.request.endpoint,
        "api/student/attempts/attempt-01/app-beat"
    );
    assert_eq!(first.request.bearer.as_str(), "token-original");
    assert_eq!(first.request.session.as_str(), SESSION);
    assert!(matches!(
        s.begin_beat(100, 90, true, ""),
        Err(SessionError::NotDue)
    ));
    let received = s
        .complete_beat(first.id, 1, Some(409), &Value::Null)
        .unwrap();
    assert_eq!(received.status.as_deref(), Some("session_gone"));
    assert!(received.should_check_hand_in);
    let next = s.begin_beat(5_000, 80, true, &"x".repeat(300)).unwrap();
    assert_eq!(body(&next)["ts"], 101);
    assert_eq!(body(&next)["checks"].as_str().unwrap().len(), 200);
    let received = s
        .complete_beat(
            next.id,
            5_001,
            Some(200),
            &json!({"status":"submitted", "needs_approval":true}),
        )
        .unwrap();
    assert_eq!(received.approval.as_deref(), Some("pending"));
    assert!(received.should_check_hand_in);
}

#[test]
fn same_attempt_token_refresh_preserves_key_and_one_shot_pending_fetch() {
    let mut s = session();
    s.set_exam(ATTEMPT, "first-token", SESSION, 0).unwrap();
    let request = s.begin_offline_key(0, 10).unwrap();
    s.begin_lock().unwrap();
    s.set_exam(ATTEMPT, "second-token", SESSION, 1).unwrap();
    assert!(matches!(
        s.begin_offline_key(1, 10),
        Err(SessionError::Busy)
    ));
    assert!(
        s.complete_offline_key(request.id, 2, Some(200), &offline_body(&request))
            .unwrap()
    );
    assert_eq!(s.offline_key(), Some(&[0xa1; 32]));
    s.set_exam(ATTEMPT, "third-token", SESSION, 3).unwrap();
    assert!(matches!(
        s.begin_offline_key(3, 10),
        Err(SessionError::NotDue)
    ));
    assert_eq!(s.offline_key(), Some(&[0xa1; 32]));
    s.set_exam(ATTEMPT, "token", "new-session", 4).unwrap();
    assert!(s.offline_key().is_none());
    assert!(s.begin_offline_key(4, 10).is_ok());
}

#[test]
fn signed_offline_key_refuses_mutation_retry_cap_and_definite_denials() {
    let mut s = locked();
    let first = s.begin_offline_key(0, 10).unwrap();
    let mut altered = offline_body(&first);
    altered["key"] = "b2".repeat(32).into();
    assert!(
        !s.complete_offline_key(first.id, 1, Some(200), &altered)
            .unwrap()
    );
    assert!(s.offline_key().is_none());
    assert!(matches!(
        s.begin_offline_key(10_000, 10),
        Err(SessionError::NotDue)
    ));
    for i in 1..30 {
        let now = i * 10_001;
        let request = s.begin_offline_key(now, 10).unwrap();
        assert!(
            !s.complete_offline_key(request.id, now + 1, Some(503), &Value::Null)
                .unwrap()
        );
    }
    assert!(matches!(
        s.begin_offline_key(1_000_000, 10),
        Err(SessionError::NotDue)
    ));
    for status in [403, 404, 409] {
        let mut s = locked();
        let request = s.begin_offline_key(0, 10).unwrap();
        assert!(
            !s.complete_offline_key(request.id, 1, Some(status), &Value::Null)
                .unwrap()
        );
        assert!(matches!(
            s.begin_offline_key(100_000, 10),
            Err(SessionError::NotDue)
        ));
    }
}

#[test]
fn only_matching_signed_terminal_hand_in_issues_live_lock_permit() {
    for state in ["submitted", "gone", "moved"] {
        let mut s = locked();
        let request = s.begin_hand_in(0).unwrap();
        assert!(request.request.body.is_empty());
        assert!(
            request
                .request
                .endpoint
                .ends_with("&device=device-original")
        );
        let HandInResult::Confirmed(permit) = s
            .complete_hand_in(request.id, 1, Some(200), &hand_in_body(&request, state))
            .unwrap()
        else {
            panic!("signed terminal rejected")
        };
        assert!(s.accepts_release(&permit));
        assert!(!locked().accepts_release(&permit));
        assert_eq!(
            s.complete_hand_in(request.id, 2, Some(200), &hand_in_body(&request, state)),
            Err(SessionError::Stale)
        );
        s.end_lock();
        assert!(!s.accepts_release(&permit));
        s.begin_lock().unwrap();
        assert!(!s.accepts_release(&permit));
    }
    let mut s = locked();
    let first = s.begin_hand_in(0).unwrap();
    assert_eq!(
        s.complete_hand_in(
            first.id,
            1,
            Some(200),
            &json!({"status":"submitted", "proofs":[]})
        )
        .unwrap(),
        HandInResult::NotYet
    );
    let next = s.begin_hand_in(2).unwrap();
    assert_eq!(
        s.complete_hand_in(next.id, 3, Some(200), &hand_in_body(&first, "submitted"))
            .unwrap(),
        HandInResult::NotYet
    );
    let next = s.begin_hand_in(4).unwrap();
    assert_eq!(
        s.complete_hand_in(next.id, 5, Some(200), &hand_in_body(&next, "started"))
            .unwrap(),
        HandInResult::NotYet
    );
}

#[test]
fn cleared_replaced_cross_instance_and_expired_callbacks_never_release() {
    let mut s = locked();
    let request = s.begin_hand_in(0).unwrap();
    assert!(matches!(s.begin_hand_in(1), Err(SessionError::Busy)));
    assert_eq!(
        s.complete_hand_in(
            request.id,
            20_000,
            Some(200),
            &hand_in_body(&request, "submitted")
        ),
        Err(SessionError::Stale)
    );
    let request = s.begin_hand_in(20_001).unwrap();
    s.set_exam(ATTEMPT, "new-token", "new-session", 20_002)
        .unwrap();
    assert_eq!(
        s.complete_hand_in(
            request.id,
            20_003,
            Some(200),
            &hand_in_body(&request, "submitted")
        ),
        Err(SessionError::Stale)
    );
    let mut other = locked();
    let foreign = other.begin_hand_in(0).unwrap();
    let mut same = locked();
    let own = same.begin_hand_in(0).unwrap();
    assert_eq!(
        same.complete_hand_in(
            foreign.id,
            1,
            Some(200),
            &hand_in_body(&foreign, "submitted")
        ),
        Err(SessionError::Stale)
    );
    same.clear_exam();
    assert_eq!(
        same.complete_hand_in(own.id, 2, Some(200), &hand_in_body(&own, "submitted")),
        Err(SessionError::Stale)
    );
}

#[test]
fn invigilator_exit_requires_ok_and_nonce_bound_proof_with_source_status_rules() {
    let mut s = locked();
    let request = s.begin_exit_code(0, "123456").unwrap();
    assert_eq!(
        s.complete_exit_code(request.id, 1, Some(200), &json!({"ok":true}), None)
            .unwrap(),
        ExitResult::Wrong
    );
    let request = s.begin_exit_code(2, "123456").unwrap();
    let nonce = body(&request)["nonce"].as_str().unwrap().to_string();
    let proof = signing::sign(
        KEY,
        &signing::exit_verdict_message(ATTEMPT, SESSION, true, &nonce),
    );
    let ExitResult::Accepted(permit) = s
        .complete_exit_code(
            request.id,
            3,
            Some(200),
            &json!({"ok":true,"proof":proof}),
            None,
        )
        .unwrap()
    else {
        panic!("valid code proof refused")
    };
    assert_eq!(permit.reason(), ReleaseReason::Invigilator);
    assert!(s.accepts_release(&permit));
    for (status, expected) in [
        (Some(403), ExitResult::Wrong),
        (Some(429), ExitResult::TooMany(Some(3_600))),
        (None, ExitResult::Unreachable),
        (Some(500), ExitResult::ServerError),
    ] {
        let request = s.begin_exit_code(4, "123456").unwrap();
        assert_eq!(
            s.complete_exit_code(request.id, 5, status, &Value::Null, Some(u32::MAX))
                .unwrap(),
            expected
        );
    }
}

#[test]
fn unsigned_development_exit_policy_never_weakens_hand_in_verification() {
    let config = DevelopmentConfig::from_environment(|_| None).unwrap();
    let mut s = ManagedSession::from_development(&config, DEVICE, "0.9.0").unwrap();
    s.set_exam(ATTEMPT, "token", SESSION, 0).unwrap();
    s.begin_lock().unwrap();
    let request = s.begin_exit_code(0, "123456").unwrap();
    assert!(matches!(
        s.complete_exit_code(request.id, 1, Some(200), &json!({"ok":true}), None),
        Ok(ExitResult::Accepted(_))
    ));
    let request = s.begin_hand_in(2).unwrap();
    assert_eq!(
        s.complete_hand_in(
            request.id,
            3,
            Some(200),
            &json!({"status":"submitted", "proofs":[]})
        )
        .unwrap(),
        HandInResult::NotYet
    );
}

#[test]
fn offline_timeout_and_timestamp_overflow_are_bounded_and_attestation_is_exact() {
    let mut s = locked();
    let request = s.begin_offline_key(0, i64::MAX).unwrap();
    s.expire(20_000);
    assert_eq!(
        s.complete_offline_key(request.id, 20_001, Some(200), &offline_body(&request)),
        Err(SessionError::Stale)
    );
    assert!(matches!(
        s.begin_offline_key(29_999, 10),
        Err(SessionError::NotDue)
    ));
    assert!(matches!(
        s.begin_offline_key(30_000, 10),
        Err(SessionError::Clock)
    ));
    let nonce = "nonce-at-least-eight";
    let body = s.attestation(nonce, "release", None).unwrap();
    assert_eq!(
        body,
        json!({"type":"attestation", "nonce":nonce, "device_id":DEVICE,
        "signature":signing::sign(KEY, &signing::start_message(nonce, DEVICE)),
        "version":"0.9.0", "build":"release", "platform":"windows"})
    );
    assert_eq!(
        s.attestation("x", "release", None),
        Err(SessionError::Invalid)
    );
}

#[test]
fn late_or_time_regressed_offline_callbacks_keep_the_retry_delay() {
    for completion in [99, 20_100] {
        let mut s = locked();
        let request = s.begin_offline_key(100, 1_000).unwrap();
        assert_eq!(
            s.complete_offline_key(request.id, completion, Some(200), &offline_body(&request)),
            Err(SessionError::Stale)
        );
        assert!(matches!(
            s.begin_offline_key(completion + 9_999, 1_001),
            Err(SessionError::NotDue)
        ));
        assert!(s.begin_offline_key(completion + 10_000, 1_001).is_ok());
        assert!(s.offline_key().is_none());
    }
}

#[test]
fn prelock_hand_in_cannot_authorize_a_later_lock_but_key_fetch_survives() {
    let mut s = session();
    s.set_exam(ATTEMPT, "token", SESSION, 0).unwrap();
    let request = s.begin_hand_in(0).unwrap();
    let key = s.begin_offline_key(0, 100).unwrap();
    let beat = s.begin_beat(0, 100, false, "pending=1,blk=1").unwrap();
    s.begin_lock().unwrap();
    assert_eq!(
        s.complete_hand_in(
            request.id,
            1,
            Some(200),
            &hand_in_body(&request, "submitted")
        ),
        Err(SessionError::Stale)
    );
    assert!(
        s.complete_offline_key(key.id, 1, Some(200), &offline_body(&key))
            .unwrap()
    );
    assert!(
        s.complete_beat(
            beat.id,
            1,
            Some(200),
            &json!({"status":"active", "approval":"approved"})
        )
        .is_ok()
    );
    let immediate = s.begin_beat(2, 101, true, "pending=1,blk=1").unwrap();
    assert_eq!(body(&immediate)["locked"], true);
}

#[test]
fn immediate_beat_bypasses_only_schedule_and_preserves_inflight_and_signature_rules() {
    let mut s = locked();
    let first = s.begin_beat(0, 100, true, "first").unwrap();
    assert!(matches!(
        s.begin_beat_now(1, 99, true, "overlap"),
        Err(SessionError::Busy)
    ));
    s.complete_beat(first.id, 1, Some(200), &json!({})).unwrap();
    assert!(matches!(
        s.begin_beat(2, 99, true, "scheduled"),
        Err(SessionError::NotDue)
    ));
    let fresh = s.begin_beat_now(2, 99, true, "fresh").unwrap();
    assert_eq!(
        body(&fresh),
        json!({
            "session": SESSION, "device_id": DEVICE, "ts": 101, "locked": true,
            "checks": "fresh", "signature": signing::sign(KEY, &signing::beat_message(ATTEMPT, SESSION, DEVICE, 101, true, "fresh"))
        })
    );
    assert!(matches!(
        s.begin_beat_now(3, 99, true, "overlap"),
        Err(SessionError::Busy)
    ));
    s.complete_beat(fresh.id, 3, Some(200), &json!({})).unwrap();
    assert!(matches!(
        s.begin_beat(5_001, 100, true, "scheduled"),
        Err(SessionError::NotDue)
    ));
    assert!(s.begin_beat(5_002, 100, true, "scheduled").is_ok());
    s.clear_exam();
    assert!(matches!(
        s.begin_beat_now(5_003, 101, true, "unbound"),
        Err(SessionError::NoSession)
    ));
}
