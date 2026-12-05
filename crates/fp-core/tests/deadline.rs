use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signer, SigningKey};
use fp_core::{
    deadline::{DeadlineFailsafe, Error, HARD_BOUND_MILLIS, Step},
    native_trust::{NativeSession, SessionError, verify_live},
};
use serde_json::{Value, json};

const ISSUED: i64 = 1_800_000_000;
const DEVICE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const LOCK: &str = "ABCD2345";

fn session() -> NativeSession {
    let mut session = NativeSession::new(Some(LOCK)).unwrap();
    session.begin_claim("exam").unwrap();
    session
}

fn envelope(value: &Value) -> String {
    let bytes = serde_json::to_vec(value).unwrap();
    let key = SigningKey::from_bytes(&[42; 32]);
    json!({
        "payload": STANDARD.encode(&bytes),
        "signature": STANDARD.encode(key.sign(&bytes).to_bytes())
    })
    .to_string()
}

fn accept(
    session: &mut NativeSession,
    issued: i64,
    deadline: Option<i64>,
    state: &str,
    held: bool,
) {
    let request = session.request().unwrap();
    let payload = json!({
        "v": 2, "nonce": request.nonce(), "expires": issued + 30,
        "session": "45410b9a-d2b3-41f0-b807-55a91ae2c817", "device": DEVICE,
        "user": "student", "contest": "exam", "participation": "1",
        "state": state, "lease_until": issued, "lock": LOCK,
        "deadline": deadline, "hold": held
    });
    let context = verify_live(
        &envelope(&payload),
        &SigningKey::from_bytes(&[42; 32]).verifying_key().to_bytes(),
        &request,
        DEVICE,
        session.binding(),
        issued,
    )
    .unwrap();
    session.accept(context, issued).unwrap();
}

fn armed() -> (NativeSession, DeadlineFailsafe) {
    let mut session = session();
    let mut failsafe = DeadlineFailsafe::new(&session);
    accept(&mut session, ISSUED, Some(ISSUED + 3600), "active", false);
    failsafe.observe(&session, 0).unwrap();
    (session, failsafe)
}

#[test]
fn signed_deadline_uses_conservative_issue_time_and_twenty_minute_grace() {
    let (session, mut failsafe) = armed();
    assert!(failsafe.armed());
    assert_eq!(failsafe.remaining_millis(&session, 0), Ok(Some(4_830_000)));
    assert_eq!(failsafe.next(&session, 4_829_999), Ok(Step::Wait));
    assert_eq!(failsafe.next(&session, 4_830_000), Ok(Step::Probe));
    assert_eq!(failsafe.next(&session, 4_830_001), Ok(Step::Wait));
    assert_eq!(failsafe.next(&session, 4_889_999), Ok(Step::Wait));
    assert_eq!(failsafe.next(&session, 4_890_000), Ok(Step::Probe));
}

#[test]
fn offline_probes_never_release_before_two_hour_hard_bound() {
    let (session, mut failsafe) = armed();
    let due = 4_830_000;
    let hard = due + HARD_BOUND_MILLIS as u64;
    for now in (due..hard).step_by(60_000) {
        assert_eq!(failsafe.next(&session, now), Ok(Step::Probe));
    }
    assert_eq!(failsafe.next(&session, hard - 1), Ok(Step::Wait));
    assert_eq!(failsafe.next(&session, hard), Ok(Step::Release));
}

#[test]
fn fresh_accepted_no_extension_or_shorter_deadline_releases_after_due() {
    for change in [0, -100] {
        let (mut session, mut failsafe) = armed();
        assert_eq!(failsafe.next(&session, 4_830_000), Ok(Step::Probe));
        accept(
            &mut session,
            ISSUED + 4830,
            Some(ISSUED + 3600 + change),
            "active",
            false,
        );
        assert_eq!(failsafe.next(&session, 4_830_000), Ok(Step::Release));
    }
}

#[test]
fn extension_during_probe_postpones_release_and_restarts_probe_period() {
    let (mut session, mut failsafe) = armed();
    assert_eq!(failsafe.next(&session, 4_830_000), Ok(Step::Probe));
    accept(
        &mut session,
        ISSUED + 4830,
        Some(ISSUED + 7200),
        "active",
        false,
    );
    assert_eq!(failsafe.next(&session, 4_830_000), Ok(Step::Wait));
    assert_eq!(
        failsafe.remaining_millis(&session, 4_830_000),
        Ok(Some(3_600_000))
    );
    assert_eq!(failsafe.next(&session, 8_429_999), Ok(Step::Wait));
    assert_eq!(failsafe.next(&session, 8_430_000), Ok(Step::Probe));
}

#[test]
fn hold_or_missing_active_deadline_or_terminal_disarms() {
    for (state, held, deadline) in [
        ("active", true, Some(ISSUED + 3600)),
        ("finishing", true, None),
        ("active", false, None),
        ("completed", false, Some(ISSUED + 3600)),
        ("released", false, Some(ISSUED + 3600)),
    ] {
        let (mut session, mut failsafe) = armed();
        accept(&mut session, ISSUED, deadline, state, held);
        assert_eq!(failsafe.next(&session, 0), Ok(Step::Wait));
        assert!(!failsafe.armed());
        assert_eq!(failsafe.next(&session, u64::MAX), Ok(Step::Wait));
    }
}

#[test]
fn finishing_without_deadline_retains_last_probe_and_hard_bound() {
    let (mut session, mut failsafe) = armed();
    assert_eq!(failsafe.next(&session, 4_830_000), Ok(Step::Probe));
    accept(&mut session, ISSUED + 4830, None, "finishing", false);
    assert_eq!(failsafe.next(&session, 4_830_000), Ok(Step::Wait));
    assert_eq!(failsafe.next(&session, 4_890_000), Ok(Step::Probe));
    assert_eq!(failsafe.next(&session, 12_030_000), Ok(Step::Release));
}

#[test]
fn finishing_with_deadline_gets_same_verified_probe_rules() {
    let (mut session, mut failsafe) = armed();
    assert_eq!(failsafe.next(&session, 4_830_000), Ok(Step::Probe));
    accept(
        &mut session,
        ISSUED + 4830,
        Some(ISSUED + 3600),
        "finishing",
        false,
    );
    assert_eq!(failsafe.next(&session, 4_830_000), Ok(Step::Release));
}

#[test]
fn same_accepted_context_cannot_shift_deadline_or_answer_probe_twice() {
    let (session, mut failsafe) = armed();
    assert_eq!(failsafe.next(&session, 4_830_000), Ok(Step::Probe));
    for now in 4_830_001..4_830_100 {
        assert_eq!(failsafe.next(&session, now), Ok(Step::Wait));
    }
    assert_eq!(
        failsafe.remaining_millis(&session, 4_830_100),
        Ok(Some(-100))
    );
    failsafe.reset();
    assert_eq!(failsafe.next(&session, 4_830_101), Ok(Step::Wait));
    assert!(!failsafe.armed());
}

#[test]
fn different_runtime_session_cannot_arm_or_release_the_original_failsafe() {
    let (session, mut failsafe) = armed();
    let (foreign, _) = armed();
    assert_eq!(
        failsafe.next(&foreign, u64::MAX),
        Err(Error::ForeignSession)
    );
    assert_eq!(failsafe.remaining_millis(&session, 0), Ok(Some(4_830_000)));
}

#[test]
fn reversed_clock_disarms_until_fresh_context_and_monotonic_recovery() {
    let (mut session, mut failsafe) = armed();
    assert_eq!(failsafe.next(&session, 1000), Ok(Step::Wait));
    assert_eq!(failsafe.next(&session, 999), Err(Error::ClockReversed));
    assert!(!failsafe.armed());
    assert_eq!(failsafe.next(&session, 1000), Ok(Step::Wait));
    assert!(!failsafe.armed());
    accept(&mut session, ISSUED, Some(ISSUED + 3600), "active", false);
    assert_eq!(failsafe.next(&session, 1001), Ok(Step::Wait));
    assert!(failsafe.armed());
}

#[test]
fn pending_unverified_or_wrong_lock_context_cannot_arm() {
    let mut session = session();
    let mut failsafe = DeadlineFailsafe::new(&session);
    let request = session.request().unwrap();
    let payload = json!({
        "v": 2, "nonce": request.nonce(), "expires": ISSUED + 30,
        "session": "45410b9a-d2b3-41f0-b807-55a91ae2c817", "device": DEVICE,
        "user": "student", "contest": "exam", "participation": "1",
        "state": "active", "lease_until": ISSUED, "lock": "ABCD2346",
        "deadline": ISSUED + 3600
    });
    let context = verify_live(
        &envelope(&payload),
        &SigningKey::from_bytes(&[42; 32]).verifying_key().to_bytes(),
        &request,
        DEVICE,
        None,
        ISSUED,
    )
    .unwrap();
    assert_eq!(failsafe.next(&session, 0), Ok(Step::Wait));
    assert_eq!(
        session.accept(context, ISSUED),
        Err(SessionError::LockMismatch)
    );
    assert_eq!(failsafe.next(&session, 10_000_000), Ok(Step::Wait));
    assert!(!failsafe.armed());
}

#[test]
fn full_u64_monotonic_ticks_do_not_overflow_or_release_early() {
    let mut session = session();
    let mut failsafe = DeadlineFailsafe::new(&session);
    accept(&mut session, ISSUED, Some(ISSUED + 3600), "active", false);
    assert_eq!(failsafe.next(&session, u64::MAX), Ok(Step::Wait));
    assert_eq!(
        failsafe.remaining_millis(&session, u64::MAX),
        Ok(Some(4_830_000))
    );
}

#[test]
fn fresh_failsafe_has_no_authority_from_restored_binding_alone() {
    let (old, _) = armed();
    let restored =
        NativeSession::restore(Some("exam"), old.binding().cloned(), Some(LOCK)).unwrap();
    let mut failsafe = DeadlineFailsafe::new(&restored);
    assert_eq!(failsafe.next(&restored, u64::MAX), Ok(Step::Wait));
    assert!(!failsafe.armed());
}
