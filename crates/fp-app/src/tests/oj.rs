use crate::api::*;
use crate::config::AppConfig;
use crate::lockctl::LockOwner;
use crate::oj_gateway::{OjGateway, OjIdentity, OjReply, OjRequest};
use crate::ports::{Clock, LockHost, NetFailure};
use crate::testkit::{ManualClock, MemState, MemStores, Rig, SERVER, TEST_KEY, reply};
use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signer, SigningKey};
use fp_core::crypto::native_exit::{SERVER_ITERATIONS, SignedVerifierReply, Verifier};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Copy)]
enum Response {
    Active,
    Released,
    WrongNonce,
    WrongLock,
    WrongSignature,
}

struct Gateway {
    signer: SigningKey,
    clock: Arc<ManualClock>,
    response: Mutex<Response>,
    lock: Mutex<Option<String>>,
    calls: Mutex<Vec<OjRequest>>,
}

impl OjGateway for Gateway {
    fn identity(&self) -> Option<OjIdentity> {
        Some(OjIdentity {
            policy_key: self.signer.verifying_key().to_bytes(),
            fingerprint: "a".repeat(64),
        })
    }

    fn send(&self, request: OjRequest) -> Result<OjReply, NetFailure> {
        self.calls.lock().unwrap().push(request.clone());
        let body = request
            .body
            .as_deref()
            .unwrap_or_else(|| request.path.split_once('?').map_or("", |(_, query)| query));
        let fields: BTreeMap<_, _> = url::form_urlencoded::parse(body.as_bytes())
            .into_owned()
            .collect();
        if let Some(lock) = fields.get("lock") {
            *self.lock.lock().unwrap() = Some(lock.clone());
        }
        let lock = self
            .lock
            .lock()
            .unwrap()
            .clone()
            .expect("claim binds a lock first");
        let response = *self.response.lock().unwrap();
        let now = self.clock.server_ms() / 1000;
        let payload = json!({
            "v":2,
            "nonce":if matches!(response, Response::WrongNonce) { "wrong-nonce" } else { &fields["nonce"] },
            "expires":now+60,
            "session":"00000000-0000-4000-8000-000000000001",
            "device":"a".repeat(64),
            "user":"alice", "contest":"exam-1", "participation":"p-alice",
            "state":if matches!(response, Response::Active) { "active" } else { "released" },
            "lease_until":now+45,
            "lock":if matches!(response, Response::WrongLock) { "ABCD2345" } else { &lock }
        });
        let payload = serde_json::to_vec(&payload).unwrap();
        let signer = if matches!(response, Response::WrongSignature) {
            SigningKey::from_bytes(&[91; 32])
        } else {
            self.signer.clone()
        };
        Ok(OjReply { status:200, body:json!({"payload":STANDARD.encode(&payload), "signature":STANDARD.encode(signer.sign(&payload).to_bytes())}).to_string(), retry_after:None })
    }
}

fn rig() -> (Rig, Arc<Gateway>) {
    let signer = SigningKey::from_bytes(&[31; 32]);
    let cfg = json!({
        "ServerUrl":SERVER, "AppKey":TEST_KEY,
        "Pins":[STANDARD.encode([1;32])],
        "RequireSignedVerdicts":true,
        "NativeExitPublicKey":STANDARD.encode([2;32]),
        "NativeLockSigningPublicKey":STANDARD.encode(signer.verifying_key().to_bytes()),
        "WatchdogSha256":"00".repeat(32)
    });
    let cfg = Arc::new(AppConfig::release(Some(&cfg.to_string())).unwrap());
    let mut rig = Rig::with_config(cfg, MemState::default(), MemStores::default());
    let clock = rig.clock.clone();
    rig.net.when("api/native-exit/locks", move |request| {
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        let mut verifier = SignedVerifierReply { created:clock.wall_ms()/1000, verifier:Verifier {salt:[7;16], iterations:SERVER_ITERATIONS, hash:[9;32]}, signature:[0;64] };
        verifier.signature = signer.sign(verifier.message(body["lock_id"].as_str().unwrap(), body["device"].as_str().unwrap()).as_bytes()).to_bytes();
        reply(201,json!({"ok":true, "verifier_created":verifier.created, "verifier_salt":STANDARD.encode(verifier.verifier.salt), "verifier_iterations":SERVER_ITERATIONS, "verifier_hash":STANDARD.encode(verifier.verifier.hash), "verifier_signature":STANDARD.encode(verifier.signature)}))
    });
    let gateway = Arc::new(Gateway {
        signer: SigningKey::from_bytes(&[61; 32]),
        clock: rig.clock.clone(),
        response: Mutex::new(Response::Active),
        lock: Mutex::new(None),
        calls: Mutex::new(Vec::new()),
    });
    rig.app.set_oj_gateway(gateway.clone());
    (rig, gateway)
}

fn start(rig: &mut Rig) {
    rig.app.oj_start();
    rig.pump();
    assert!(!rig.lock.is_locked());
    rig.answer("lock");
    assert!(rig.lock.is_locked());
    assert_eq!(rig.app.lock_owner(), Some(LockOwner::Native));
    assert!(rig.stores.0.lock().unwrap().native.is_some());
    rig.ready_views();
    rig.app.oj_begin_claim("exam-1".into());
    rig.pump();
    assert!(
        rig.app
            .oj
            .exam
            .as_ref()
            .unwrap()
            .session
            .binding()
            .is_some()
    );
}

#[test]
fn missing_gateway_and_cancelled_consent_never_start_effects() {
    let mut absent = Rig::new();
    absent.app.oj_start();
    absent.pump();
    assert_eq!(absent.lock.count("lock"), 0);
    assert!(absent.dialogs.is_empty());
    assert!(absent.saw(|command| matches!(command, UiCommand::Notice { error: true, .. })));
    let (mut rig, _) = rig();
    rig.app.oj_start();
    rig.pump();
    rig.answer("cancel");
    assert!(!rig.app.oj_active());
    assert_eq!(rig.lock.count("lock"), 0);
    assert!(rig.net.seen_to("api/native-exit/locks").is_empty());
}

#[test]
fn unsigned_escrow_is_refused_before_storage_helper_and_native_effects() {
    let (mut rig, _) = rig();
    rig.net
        .when("api/native-exit/locks", |_| reply(201, json!({"ok":true})));
    rig.app.oj_start();
    rig.pump();
    rig.answer("lock");
    assert!(!rig.lock.is_locked());
    assert_eq!(rig.helper.0.lock().unwrap().started, 0);
    assert!(rig.stores.0.lock().unwrap().native.is_none());
    assert!(!rig.app.oj_active());
}

#[test]
fn helper_refusal_clears_only_the_unstarted_native_lock() {
    let (mut rig, _) = rig();
    rig.helper.0.lock().unwrap().fail_start = true;
    rig.app.oj_start();
    rig.pump();
    rig.answer("lock");
    assert!(!rig.lock.is_locked());
    assert!(rig.stores.0.lock().unwrap().native.is_none());
    assert_eq!(rig.lock.count("lock"), 0);
}

#[test]
fn signed_matching_receipt_releases_views_helper_and_durable_record_once() {
    let (mut rig, gateway) = rig();
    start(&mut rig);
    assert_eq!(rig.helper.0.lock().unwrap().started, 1);
    *gateway.response.lock().unwrap() = Response::Released;
    rig.advance(Duration::from_secs(30), 1);
    assert!(!rig.lock.is_locked());
    assert_eq!(rig.lock.count("unlock"), 1);
    assert_eq!(rig.helper.0.lock().unwrap().released, 1);
    assert!(rig.stores.0.lock().unwrap().native.is_none());
    assert!(rig.app.oj.exam.is_none());
    assert!(rig.saw(|command| matches!(command, UiCommand::CloseView { .. })));
    rig.advance(Duration::from_secs(30), 2);
    assert_eq!(rig.lock.count("unlock"), 1);
}

#[test]
fn bad_receipts_never_release_even_when_they_claim_a_terminal_state() {
    let (mut rig, gateway) = rig();
    start(&mut rig);
    for response in [
        Response::WrongNonce,
        Response::WrongLock,
        Response::WrongSignature,
    ] {
        *gateway.response.lock().unwrap() = response;
        rig.advance(Duration::from_secs(30), 1);
        assert!(rig.lock.is_locked());
        assert_eq!(rig.lock.count("unlock"), 0);
        assert!(rig.stores.0.lock().unwrap().native.is_some());
    }
    assert!(gateway.calls.lock().unwrap().len() >= 4);
}

#[test]
fn same_boot_restart_relocks_and_recovers_the_signed_binding() {
    let (mut rig, gateway) = rig();
    start(&mut rig);
    let lock_id = rig
        .stores
        .0
        .lock()
        .unwrap()
        .native
        .as_ref()
        .unwrap()
        .lock_id
        .clone();
    rig.app.shutdown();
    assert!(rig.lock.is_locked());
    assert!(rig.helper.0.lock().unwrap().running);
    let mut resumed = Rig::with_config(rig.app.cfg.clone(), rig.state.clone(), rig.stores.clone());
    resumed.app.set_oj_gateway(gateway.clone());
    resumed.app.start();
    resumed.pump();
    resumed.ready_views();
    assert!(resumed.lock.is_locked());
    assert_eq!(resumed.app.lock_owner(), Some(LockOwner::Native));
    assert_eq!(
        resumed
            .stores
            .0
            .lock()
            .unwrap()
            .native
            .as_ref()
            .unwrap()
            .lock_id,
        lock_id
    );
    assert_eq!(
        resumed
            .app
            .oj
            .exam
            .as_ref()
            .unwrap()
            .session
            .binding()
            .unwrap()
            .contest,
        "exam-1"
    );
    assert_eq!(resumed.lock.count("unlock"), 0);
    assert!(
        resumed
            .stores
            .0
            .lock()
            .unwrap()
            .native
            .as_ref()
            .unwrap()
            .unclean
    );
}

#[test]
fn explicit_native_watchdog_relock_recreates_deleted_state_without_an_exit_verifier() {
    let (mut rig, _) = rig();
    assert!(rig.stores.0.lock().unwrap().native.is_none());
    rig.net.set_offline(true);
    rig.app.request_native_relock();
    rig.app.start();
    rig.pump();
    assert!(rig.lock.is_locked());
    assert_eq!(rig.app.lock_owner(), Some(LockOwner::Native));
    assert_eq!(rig.helper.0.lock().unwrap().native_armed, 1);
    let state = rig.stores.0.lock().unwrap().native.clone().unwrap();
    assert!(state.unclean);
    assert!(state.verifier.is_none());
    assert!(state.binding.is_none());
    assert_eq!(rig.lock.count("unlock"), 0);
}

#[test]
fn ordinary_start_without_saved_native_state_never_invents_a_native_lock() {
    let (mut rig, _) = rig();
    rig.app.start();
    rig.pump();
    assert!(!rig.lock.is_locked());
    assert_eq!(rig.app.lock_owner(), None);
    assert!(rig.stores.0.lock().unwrap().native.is_none());
    rig.net.set_offline(true);
    rig.app.request_native_relock();
    assert!(!rig.app.oj.relock_requested);
}

#[test]
fn authorized_native_release_with_pending_restore_cannot_resurrect_the_exam() {
    let (mut rig, _) = rig();
    start(&mut rig);
    assert_eq!(rig.helper.0.lock().unwrap().restart_native, Some(true));
    rig.lock.0.lock().unwrap().restore_pending = true;
    rig.app.release_lock("test signed native release");
    assert!(!rig.lock.is_locked());
    assert!(rig.helper.0.lock().unwrap().running);
    assert_eq!(rig.helper.0.lock().unwrap().released, 0);
    assert_eq!(rig.helper.0.lock().unwrap().disarmed, 1);
    assert_eq!(rig.helper.0.lock().unwrap().restart_native, None);
}

#[test]
fn failed_helper_disarm_retains_native_state_until_authorized_release_retry_succeeds() {
    for restore_pending in [false, true] {
        let (mut rig, _) = rig();
        start(&mut rig);
        rig.lock.0.lock().unwrap().restore_pending = restore_pending;
        rig.helper.0.lock().unwrap().fail_disarm = true;
        assert!(!rig.app.oj_release("test signed native release"));
        assert_eq!(rig.app.lock_owner(), Some(LockOwner::Native));
        assert!(rig.stores.0.lock().unwrap().native.is_some());
        assert_eq!(rig.helper.0.lock().unwrap().restart_native, Some(true));
        rig.helper.0.lock().unwrap().fail_disarm = false;
        rig.advance(Duration::from_secs(1), 1);
        assert_eq!(rig.app.lock_owner(), None);
        assert!(rig.stores.0.lock().unwrap().native.is_none());
        assert_eq!(rig.helper.0.lock().unwrap().restart_native, None);
        assert_eq!(rig.helper.0.lock().unwrap().running, restore_pending);
    }
}
