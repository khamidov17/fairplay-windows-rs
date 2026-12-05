use fp_core::{
    crypto::native_exit::Verifier,
    native_lock::{Binding, NativeLockState},
    native_lock_json::{MAX_JSON, decode, encode},
};

const NOW: i64 = 1_800_000_000_123;

fn state() -> NativeLockState {
    let mut state = NativeLockState::new("K7QM3XPA".to_owned(), NOW).unwrap();
    state.generation = 3;
    state.verifier = Some(Verifier {
        salt: [0; 16],
        iterations: 1,
        hash: [1; 32],
    });
    state.verifier_created = NOW / 1000;
    state.verifier_signature = Some("signature".to_owned());
    state.device = Some("device-1234".to_owned());
    state.boot = Some("boot-7/session-1".to_owned());
    state.last_attempt_ms = Some(NOW);
    state.until_ms = Some(NOW + 300_000);
    state.wait_boot = Some("boot-7".to_owned());
    state.wait_mono = Some(342.5);
    state.retry_not_before_ms = Some(NOW + 30_000);
    state.binding = Some(Binding {
        session: "session-1".to_owned(),
        device: "device-1234".to_owned(),
        user: "student".to_owned(),
        contest: "exam".to_owned(),
    });
    state
}

#[test]
fn csharp_state_shape_reads_seconds_base64_and_optional_defaults() {
    let json = br#"{"V":1,"Gen":2,"LockId":"K7QM3XPA","Check":{"Salt":"AAAAAAAAAAAAAAAAAAAAAA==","Iterations":600000,"Hash":"AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE="},"Created":1800000000.123,"SavedBinding":{"Session":"s","Device":"d","User":"u","Contest":"c"},"Until":1800000300.123,"Unclean":true}"#;
    let decoded = decode(json).unwrap();
    assert_eq!(decoded.created_ms, NOW);
    assert_eq!(decoded.until_ms, Some(NOW + 300_000));
    assert_eq!(decoded.verifier.as_ref().unwrap().salt, [0; 16]);
    assert_eq!(decoded.verifier.as_ref().unwrap().hash, [1; 32]);
    assert_eq!(decoded.binding.as_ref().unwrap().user, "u");
    assert_eq!(decoded.attempts, 0);
    assert_eq!(decode(&encode(&decoded).unwrap()).unwrap(), decoded);
    let encoded: serde_json::Value = serde_json::from_slice(&encode(&state()).unwrap()).unwrap();
    assert_eq!(encoded["V"], 1);
    assert_eq!(encoded["Gen"], 3);
    assert_eq!(encoded["Created"], 1800000000.123);
    assert!(encoded.get("generation").is_none());
}

#[test]
fn malformed_oversize_or_future_state_is_never_absence() {
    let original: serde_json::Value = serde_json::from_slice(&encode(&state()).unwrap()).unwrap();
    for (field, bad) in [
        ("V", serde_json::json!(2)),
        ("Gen", serde_json::json!(-1)),
        ("LockId", serde_json::json!("123")),
        ("Created", serde_json::json!(1e99)),
        ("WaitMono", serde_json::json!(-1)),
        ("VpnUsed", serde_json::json!(-1)),
        ("GuessLog", serde_json::json!("x".repeat(4097))),
        ("Wrong", serde_json::json!(-1)),
    ] {
        let mut mutated = original.clone();
        mutated[field] = bad;
        assert!(decode(&serde_json::to_vec(&mutated).unwrap()).is_err());
    }
    assert!(decode(&vec![b' '; MAX_JSON + 1]).is_err());
    assert!(decode(b"{}").is_err());
    let mut bad = original;
    bad["Check"]["Salt"] = serde_json::json!("AA==");
    assert!(decode(&serde_json::to_vec(&bad).unwrap()).is_err());
}
