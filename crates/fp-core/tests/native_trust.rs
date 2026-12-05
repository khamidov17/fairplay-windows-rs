use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signer, SigningKey};
use fp_core::{
    crypto::native_exit::{self, SignedVerifierReply, Verifier},
    native_lock::{Binding, NativeLockState},
    native_trust::{
        ContextError, ContextState, NativeSession, Request, SessionAction, SessionError,
        VerifierTrust, verify_live, verify_stored,
    },
};
use serde_json::{Value, json};

const NOW: i64 = 1_790_000_000;
const DEVICE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const APP_DEVICE: &str = "app-device-123456";
const LOCK: &str = "ABCD2345";
const SESSION: &str = "45410b9a-d2b3-41f0-b807-55a91ae2c817";

fn key() -> SigningKey {
    SigningKey::from_bytes(&[42; 32])
}

fn binding() -> Binding {
    Binding {
        session: SESSION.into(),
        device: DEVICE.into(),
        user: "student".into(),
        contest: "exam".into(),
    }
}

fn payload(nonce: &str, state: &str, now: i64) -> Value {
    json!({
        "v": 2, "nonce": nonce, "expires": now + 30, "session": SESSION,
        "device": DEVICE, "user": "student", "contest": "exam", "participation": "1",
        "state": state, "lease_until": now, "lock": LOCK
    })
}

fn envelope(value: &Value) -> String {
    let bytes = serde_json::to_vec(value).unwrap();
    json!({"payload": STANDARD.encode(&bytes), "signature": STANDARD.encode(key().sign(&bytes).to_bytes())}).to_string()
}

fn verify(
    request: &Request,
    value: &Value,
    expected_binding: Option<&Binding>,
    now: i64,
) -> Result<fp_core::native_trust::LiveContext, ContextError> {
    verify_live(
        &envelope(value),
        &key().verifying_key().to_bytes(),
        request,
        DEVICE,
        expected_binding,
        now,
    )
}

fn session() -> NativeSession {
    let mut session = NativeSession::new(Some(LOCK)).unwrap();
    session.begin_claim("exam").unwrap();
    session
}

fn accepted_active(session: &mut NativeSession) {
    let request = session.request().unwrap();
    let context = verify(
        &request,
        &payload(request.nonce(), "active", NOW),
        None,
        NOW,
    )
    .unwrap();
    assert_eq!(session.accept(context, NOW), Ok(SessionAction::RetainLock));
}

fn signed_lock() -> NativeLockState {
    let mut state = NativeLockState::new(LOCK.into(), NOW * 1000).unwrap();
    let mut reply = SignedVerifierReply {
        created: NOW,
        verifier: Verifier {
            salt: [11; 16],
            hash: [22; 32],
            iterations: native_exit::SERVER_ITERATIONS,
        },
        signature: [0; 64],
    };
    reply.signature = key()
        .sign(reply.message(LOCK, APP_DEVICE).as_bytes())
        .to_bytes();
    state.verifier = Some(reply.verifier);
    state.verifier_signature = Some(STANDARD.encode(reply.signature));
    state.verifier_created = reply.created;
    state.device = Some(APP_DEVICE.into());
    state
}

fn trusted(state: &NativeLockState, now: i64) -> bool {
    VerifierTrust {
        signing_key: &key().verifying_key().to_bytes(),
        device_id: APP_DEVICE,
        policy_key: Some(&key().verifying_key().to_bytes()),
        fingerprint: Some(DEVICE),
        now_seconds: now,
        session: None,
    }
    .trusts(state)
}

#[test]
fn unchanged_oj_envelopes_verify_byte_for_byte() {
    let vectors: Value =
        serde_json::from_str(include_str!("../../../fixtures/native-oj-vectors.json")).unwrap();
    let public: [u8; 32] = STANDARD
        .decode(vectors["OjPublicKey"].as_str().unwrap())
        .unwrap()
        .try_into()
        .unwrap();
    let now = vectors["OjNow"].as_i64().unwrap();
    for (name, state) in [
        ("OjActive", ContextState::Active),
        ("OjReleased", ContextState::Released),
    ] {
        let verified =
            verify_stored(vectors[name].as_str().unwrap(), &public, DEVICE, now, 3600).unwrap();
        assert_eq!(verified.context().state(), state);
        assert_eq!(verified.context().lock_id(), Some(LOCK));
        assert_eq!(verified.context().binding().contest, "fpexam");
    }
}

#[test]
fn native_request_nonce_is_fresh_uuid_v4_and_generations_are_unique() {
    let mut s = session();
    let a = s.request().unwrap();
    let b = s.request().unwrap();
    assert_ne!(a.nonce(), b.nonce());
    assert_eq!(a.nonce().len(), 36);
    assert_eq!(&a.nonce()[14..15], "4");
    assert!(matches!(
        a.nonce().as_bytes()[19],
        b'8' | b'9' | b'a' | b'b'
    ));
}

#[test]
fn signature_nonce_device_and_clock_bind_every_context() {
    let mut s = session();
    let request = s.request().unwrap();
    let value = payload(request.nonce(), "active", NOW);
    assert!(verify(&request, &value, None, NOW).is_ok());
    assert_eq!(
        verify(&request, &payload("other", "active", NOW), None, NOW).unwrap_err(),
        ContextError::WrongNonce
    );
    let env = envelope(&value);
    assert_eq!(
        verify_live(&env, &[9; 32], &request, DEVICE, None, NOW).unwrap_err(),
        ContextError::InvalidSignature
    );
    assert_eq!(
        verify_live(
            &env,
            &key().verifying_key().to_bytes(),
            &request,
            &"b".repeat(64),
            None,
            NOW
        )
        .unwrap_err(),
        ContextError::WrongDevice
    );
    assert_eq!(
        verify(&request, &value, None, NOW + 150).unwrap_err(),
        ContextError::ClockWindow
    );
    assert!(verify(&request, &value, None, NOW + 149).is_ok());
    assert!(verify(&request, &value, None, NOW - 150).is_ok());
    assert_eq!(
        verify(&request, &value, None, NOW - 151).unwrap_err(),
        ContextError::ClockWindow
    );
}

#[test]
fn terminal_clock_fallback_requires_matching_binding_and_fresh_nonce() {
    let request = session().request().unwrap();
    for state in ["completed", "released"] {
        let p = payload(request.nonce(), state, NOW);
        assert!(verify(&request, &p, Some(&binding()), NOW + 3600).is_ok());
        assert!(verify(&request, &p, Some(&binding()), NOW - 3600).is_ok());
        assert_eq!(
            verify(&request, &p, None, NOW + 3600).unwrap_err(),
            ContextError::ClockWindow
        );
        let mut wrong = binding();
        wrong.session = "other".into();
        assert!(verify(&request, &p, Some(&wrong), NOW + 3600).is_err());
        assert!(
            verify(
                &request,
                &payload("other", state, NOW),
                Some(&binding()),
                NOW + 3600
            )
            .is_err()
        );
        assert!(verify(&request, &p, Some(&binding()), NOW + 366 * 86_400).is_err());
    }
    for state in ["active", "finishing", "rejected"] {
        assert!(
            verify(
                &request,
                &payload(request.nonce(), state, NOW),
                Some(&binding()),
                NOW + 3600
            )
            .is_err()
        );
    }
}

#[test]
fn bounded_parsing_rejects_oversize_duplicate_and_malformed_envelopes() {
    let request = session().request().unwrap();
    let public = key().verifying_key().to_bytes();
    for body in [
        "{".to_owned(),
        " ".repeat(24_001),
        "{\"payload\":\"\",\"payload\":\"\",\"signature\":\"\"}".into(),
    ] {
        assert!(verify_live(&body, &public, &request, DEVICE, None, NOW).is_err());
    }
    let mut value = payload(request.nonce(), "active", NOW);
    value["unknown"] = "x".repeat(17_000).into();
    assert!(verify(&request, &value, None, NOW).is_err());
    value["unknown"] = Value::Null;
    let raw = serde_json::to_string(&value).unwrap();
    let duplicate = raw.replacen('{', "{\"state\":\"released\",", 1);
    let body = json!({"payload": STANDARD.encode(&duplicate), "signature": STANDARD.encode(key().sign(duplicate.as_bytes()).to_bytes())}).to_string();
    assert_eq!(
        verify_live(&body, &public, &request, DEVICE, None, NOW).unwrap_err(),
        ContextError::InvalidFields
    );
}

#[test]
fn signed_fields_enforce_structure_limits_and_deadline_bounds() {
    let request = session().request().unwrap();
    let base = payload(request.nonce(), "active", NOW);
    for (field, bad) in [
        ("v", json!(3)),
        ("session", json!("invalid")),
        ("user", json!("")),
        ("contest", json!("x".repeat(129))),
        ("participation", Value::Null),
        ("state", json!("unlock")),
        ("lease_until", json!(-1)),
        ("lease_until", json!(NOW + 31)),
        ("lock", json!("INVALID1")),
        ("deadline", json!(-1)),
        ("deadline", json!(NOW + 31 + 3_153_600_000)),
        ("hold", json!("true")),
        ("sites", json!([null])),
    ] {
        let mut value = base.clone();
        value[field] = bad;
        assert_eq!(
            verify(&request, &value, None, NOW).unwrap_err(),
            ContextError::InvalidFields,
            "{field}"
        );
    }
    for (field, count) in [("sites", 32), ("resources", 64), ("assets", 64)] {
        let mut value = base.clone();
        value[field] = json!(vec!["https://example.com"; count]);
        assert!(verify(&request, &value, None, NOW).is_ok());
        value[field] = json!(vec!["https://example.com"; count + 1]);
        assert!(verify(&request, &value, None, NOW).is_err());
        value[field] = json!(["a".repeat(2049)]);
        assert!(verify(&request, &value, None, NOW).is_err());
    }
}

#[test]
fn csharp_guid_forms_are_accepted_without_normalizing_signed_binding() {
    let request = session().request().unwrap();
    for guid in [
        SESSION.to_owned(),
        SESSION.replace('-', ""),
        format!("{{{SESSION}}}"),
        format!("({SESSION})"),
        "{0x45410b9a,0xd2b3,0x41f0,{0xb8,0x07,0x55,0xa9,0x1a,0xe2,0xc8,0x17}}".into(),
    ] {
        let mut p = payload(request.nonce(), "active", NOW);
        p["session"] = guid.clone().into();
        assert_eq!(
            verify(&request, &p, None, NOW)
                .unwrap()
                .context()
                .binding()
                .session,
            guid
        );
    }
}

#[test]
fn stored_context_has_no_nonce_window_but_cannot_outlive_hard_max() {
    let value = payload("old-nonce", "active", NOW);
    let public = key().verifying_key().to_bytes();
    let body = envelope(&value);
    assert!(verify_stored(&body, &public, DEVICE, NOW + 3600, 3600).is_ok());
    assert!(verify_stored(&body, &public, DEVICE, NOW + 3631, 3600).is_err());
    assert!(verify_stored(&body, &public, DEVICE, NOW - 151, 3600).is_err());
    assert!(verify_stored(&body, &public, DEVICE, NOW, -1).is_err());
    assert!(
        verify_stored(
            &body,
            &public,
            DEVICE,
            NOW,
            native_exit::VERIFIER_HARD_MAX_SECONDS + 1
        )
        .is_err()
    );
}

#[test]
fn matching_active_then_terminal_receipt_releases_once() {
    for terminal in ["completed", "released"] {
        let mut s = session();
        accepted_active(&mut s);
        let request = s.request().unwrap();
        let context = verify(
            &request,
            &payload(request.nonce(), terminal, NOW),
            s.binding(),
            NOW,
        )
        .unwrap();
        assert_eq!(
            s.accept(context.clone(), NOW),
            Ok(SessionAction::ReleaseToFirstScreen)
        );
        assert_eq!(s.accept(context, NOW), Err(SessionError::StaleRequest));
    }
}

#[test]
fn terminal_without_saved_binding_never_releases() {
    for state in ["completed", "released", "rejected"] {
        let mut s = session();
        let request = s.request().unwrap();
        let context = verify(&request, &payload(request.nonce(), state, NOW), None, NOW).unwrap();
        assert_eq!(
            s.accept(context, NOW),
            Err(SessionError::TerminalWithoutBinding)
        );
        assert!(s.binding().is_none());
    }
}

#[test]
fn restored_binding_accepts_matching_terminal_but_rejects_foreign_and_rejected() {
    let mut s = NativeSession::restore(Some("exam"), Some(binding()), Some(LOCK)).unwrap();
    for (field, value, expected) in [
        (
            "session",
            json!("45410b9a-d2b3-41f0-b807-55a91ae2c818"),
            SessionError::BindingMismatch,
        ),
        ("user", json!("other"), SessionError::BindingMismatch),
        ("contest", json!("other"), SessionError::ContestMismatch),
        ("lock", json!("ZZZZ2345"), SessionError::LockMismatch),
        ("state", json!("rejected"), SessionError::Rejected),
    ] {
        let request = s.request().unwrap();
        let mut p = payload(request.nonce(), "released", NOW);
        p[field] = value;
        let context = verify(&request, &p, s.binding(), NOW).unwrap();
        assert_eq!(s.accept(context, NOW), Err(expected));
        assert_eq!(s.binding(), Some(&binding()));
    }
    let request = s.request().unwrap();
    let context = verify(
        &request,
        &payload(request.nonce(), "released", NOW),
        s.binding(),
        NOW,
    )
    .unwrap();
    assert_eq!(
        s.accept(context, NOW),
        Ok(SessionAction::ReleaseToFirstScreen)
    );
}

#[test]
fn replaced_request_and_another_session_cannot_deliver_valid_receipts() {
    let mut s = session();
    accepted_active(&mut s);
    let old = s.request().unwrap();
    let old_context = verify(
        &old,
        &payload(old.nonce(), "released", NOW),
        s.binding(),
        NOW,
    )
    .unwrap();
    let current = s.request().unwrap();
    assert_eq!(s.accept(old_context, NOW), Err(SessionError::StaleRequest));
    let mut other = session();
    accepted_active(&mut other);
    let context = verify(
        &current,
        &payload(current.nonce(), "released", NOW),
        s.binding(),
        NOW,
    )
    .unwrap();
    assert_eq!(
        other.accept(context.clone(), NOW),
        Err(SessionError::StaleRequest)
    );
    assert_eq!(
        s.accept(context, NOW),
        Ok(SessionAction::ReleaseToFirstScreen)
    );
}

#[test]
fn claim_failure_clears_only_unbound_claim_and_never_accepts_stale_failure() {
    let mut s = session();
    assert!(s.begin_claim("another").is_err());
    let old = s.request().unwrap();
    let current = s.request().unwrap();
    assert_eq!(s.reject_claim(&old), Err(SessionError::StaleRequest));
    s.reject_claim(&current).unwrap();
    s.begin_claim("another").unwrap();
    let mut bound = session();
    accepted_active(&mut bound);
    let request = bound.request().unwrap();
    bound.reject_claim(&request).unwrap();
    assert_eq!(bound.binding(), Some(&binding()));
    assert!(bound.begin_claim("another").is_err());
}

#[test]
fn signed_hold_keeps_lock_until_matching_terminal() {
    let mut s = session();
    let request = s.request().unwrap();
    let mut p = payload(request.nonce(), "active", NOW);
    p["hold"] = true.into();
    assert_eq!(
        s.accept(verify(&request, &p, None, NOW).unwrap(), NOW),
        Ok(SessionAction::RetainLock)
    );
    assert!(s.on_hold());
    let request = s.request().unwrap();
    let mut p = payload(request.nonce(), "completed", NOW);
    p["hold"] = true.into();
    assert_eq!(
        s.accept(verify(&request, &p, s.binding(), NOW).unwrap(), NOW),
        Ok(SessionAction::ReleaseToFirstScreen)
    );
    assert!(!s.on_hold());
}

#[test]
fn signed_verifier_is_device_bound_and_expires_after_72_hours() {
    let s = signed_lock();
    assert!(trusted(&s, NOW));
    assert!(trusted(&s, NOW - 660));
    assert!(trusted(&s, NOW + 72 * 3600));
    assert!(!trusted(&s, NOW + 72 * 3600 + 1));
    let mut bad = s.clone();
    bad.device = Some("other-device".into());
    assert!(!trusted(&bad, NOW));
    let mut bad = s.clone();
    bad.verifier_signature = Some(STANDARD.encode([0; 64]));
    assert!(!trusted(&bad, NOW));
    let mut bad = s.clone();
    bad.verifier_created += 1;
    assert!(!trusted(&bad, NOW));
    let mut bad = s.clone();
    bad.lock_id = "ZZZZ2345".into();
    assert!(!trusted(&bad, NOW));
    let mut bad = s.clone();
    bad.verifier.as_mut().unwrap().iterations = 1;
    assert!(!trusted(&bad, NOW));
    let mut bad = s.clone();
    bad.device = None;
    assert!(!trusted(&bad, NOW));
}

#[test]
fn recent_signed_context_renews_age_but_foreign_context_cannot() {
    let mut s = signed_lock();
    let p = payload("stored", "active", NOW + 60 * 3600);
    s.last_context = Some(envelope(&p));
    assert!(trusted(&s, NOW + 80 * 3600));
    assert!(!trusted(&s, NOW + 134 * 3600));
    for (field, value) in [
        ("device", json!("b".repeat(64))),
        ("lock", json!("ZZZZ2345")),
    ] {
        let mut bad = p.clone();
        bad[field] = value;
        s.last_context = Some(envelope(&bad));
        assert!(!trusted(&s, NOW + 80 * 3600));
    }
    s.last_context = Some("garbage".into());
    assert!(trusted(&s, NOW + 1));
    assert!(!trusted(&s, NOW + 80 * 3600));
}

#[test]
fn signed_deadline_extends_only_same_lock_and_never_beyond_14_days() {
    let mut s = signed_lock();
    let mut p = payload("stored", "active", NOW + 60 * 3600);
    p["deadline"] = (NOW + 200 * 3600).into();
    s.last_context = Some(envelope(&p));
    assert!(trusted(&s, NOW + 150 * 3600));
    assert!(trusted(&s, NOW + 212 * 3600));
    assert!(!trusted(&s, NOW + 212 * 3600 + 1));
    p["lock"] = Value::Null;
    s.last_context = Some(envelope(&p));
    assert!(!trusted(&s, NOW + 150 * 3600));
    p["lock"] = LOCK.into();
    p["deadline"] = (NOW + 60 * 86_400).into();
    s.last_context = Some(envelope(&p));
    assert!(trusted(&s, NOW + 60 * 3600 + 30 + 14 * 86_400));
    assert!(!trusted(&s, NOW + 60 * 3600 + 31 + 14 * 86_400));
}

#[test]
fn accepted_live_lock_takes_precedence_over_stored_lock() {
    let mut s = signed_lock();
    let mut p = payload("stored", "active", NOW);
    p["lock"] = "ZZZZ2345".into();
    s.last_context = Some(envelope(&p));
    assert!(!trusted(&s, NOW));
    let mut live = session();
    accepted_active(&mut live);
    assert!(
        VerifierTrust {
            signing_key: &key().verifying_key().to_bytes(),
            device_id: APP_DEVICE,
            policy_key: Some(&key().verifying_key().to_bytes()),
            fingerprint: Some(DEVICE),
            now_seconds: NOW,
            session: Some(&live),
        }
        .trusts(&s)
    );
}

#[test]
fn timestamp_extremes_fail_without_overflow() {
    let request = session().request().unwrap();
    let p = payload(request.nonce(), "active", NOW);
    for now in [i64::MIN, i64::MAX] {
        assert!(verify(&request, &p, Some(&binding()), now).is_err());
        assert!(!trusted(&signed_lock(), now));
    }
    let mut p = p;
    p["expires"] = i64::MAX.into();
    p["lease_until"] = i64::MAX.into();
    assert!(verify(&request, &p, None, NOW).is_err());
}

#[test]
fn context_delayed_after_verification_rechecks_clock_before_binding() {
    let mut s = session();
    let request = s.request().unwrap();
    let context = verify(
        &request,
        &payload(request.nonce(), "active", NOW),
        None,
        NOW,
    )
    .unwrap();
    assert_eq!(
        s.accept(context.clone(), NOW + 150),
        Err(SessionError::ClockWindow)
    );
    assert!(s.binding().is_none());
    assert_eq!(s.accept(context, NOW), Err(SessionError::StaleRequest));
}
