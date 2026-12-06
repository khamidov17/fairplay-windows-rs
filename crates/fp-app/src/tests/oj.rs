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
    preparation_failure: Mutex<Option<NetFailure>>,
    sites: Mutex<Vec<String>>,
    hold: Mutex<bool>,
    identity_ready: Mutex<bool>,
}

impl OjGateway for Gateway {
    fn prepare(&self) -> Result<OjIdentity, NetFailure> {
        if let Some(error) = *self.preparation_failure.lock().unwrap() {
            return Err(error);
        }
        *self.identity_ready.lock().unwrap() = true;
        self.identity().ok_or(NetFailure::Refused)
    }
    fn cancel(&self) {}
    fn prepare_abort(&self, session: &str) -> Result<(), NetFailure> {
        self.calls.lock().unwrap().push(OjRequest {
            path: format!("api/fairplay/native/session/{session}/abort"),
            post: true,
            body: Some("nonce=test".into()),
        });
        Ok(())
    }
    fn identity(&self) -> Option<OjIdentity> {
        if !*self.identity_ready.lock().unwrap() {
            return None;
        }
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
        let mut payload = json!({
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
        if matches!(response, Response::Active) {
            payload["sites"] = json!(*self.sites.lock().unwrap());
            payload["hold"] = json!(*self.hold.lock().unwrap());
        }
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
        preparation_failure: Mutex::new(None),
        sites: Mutex::new(Vec::new()),
        hold: Mutex::new(false),
        identity_ready: Mutex::new(true),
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

fn vpn_fixture() -> Rig {
    let (mut rig, _) = rig();
    start(&mut rig);
    rig.lock.0.lock().unwrap().vpn_client = Some("Cisco Secure Client".into());
    rig.take();
    rig
}

fn failed_navigation(rig: &mut Rig, tls: bool, cancelled: bool, status: Option<u16>) {
    let main = rig.app.oj.exam.as_ref().unwrap().main;
    rig.send(Event::NavigationFailure {
        view: main,
        nav_id: 1,
        url: "https://oj.dku.edu.cn/".into(),
        connection: !tls,
        cancelled,
        tls,
    });
    rig.send(Event::NavigationCompleted {
        view: main,
        nav_id: 1,
        ok: false,
        url: "https://oj.dku.edu.cn/".into(),
        http_status: status,
    });
}

#[test]
fn vpn_budget_is_saved_before_launch_and_single_window_keeps_exam_locked() {
    let mut rig = vpn_fixture();
    rig.app.oj_vpn_open();
    assert_eq!(
        rig.stores
            .0
            .lock()
            .unwrap()
            .native
            .as_ref()
            .unwrap()
            .vpn_used,
        300.0
    );
    assert_eq!(rig.lock.count("vpn_begin"), 1);
    assert_eq!(rig.lock.count("vpn_launch"), 0);
    rig.app.oj_vpn_open();
    rig.pump();
    assert_eq!(rig.lock.count("vpn_launch"), 1);
    assert!(rig.lock.is_locked());
    assert_eq!(rig.lock.count("unlock"), 0);
    rig.clock.advance(Duration::from_secs(10));
    rig.app.oj_vpn_end(true);
    rig.pump();
    assert_eq!(
        rig.stores
            .0
            .lock()
            .unwrap()
            .native
            .as_ref()
            .unwrap()
            .vpn_used,
        10.0
    );
    assert!(rig.lock.0.lock().unwrap().vpn_active.is_none());
    assert!(rig.saw(|command| matches!(command, UiCommand::Reload { .. })));
    assert!(rig.lock.is_locked());
}

#[test]
fn vpn_write_failure_or_missing_saved_lock_never_grants_foreground_or_launches() {
    for missing in [false, true] {
        let mut rig = vpn_fixture();
        if missing {
            rig.stores.0.lock().unwrap().native = None;
        } else {
            rig.stores.0.lock().unwrap().fail_native_write = true;
        }
        rig.app.oj_vpn_open();
        rig.pump();
        assert_eq!(rig.lock.count("vpn_begin"), 0);
        assert_eq!(rig.lock.count("vpn_launch"), 0);
        assert!(rig.lock.is_locked());
    }
}

#[test]
fn vpn_failed_launch_closes_exception_and_late_launch_cannot_restore_released_authority() {
    let mut rig = vpn_fixture();
    rig.lock.0.lock().unwrap().vpn_fail_launch = true;
    rig.app.oj_vpn_open();
    rig.pump();
    assert!(rig.lock.0.lock().unwrap().vpn_active.is_none());
    assert!(!rig.app.oj.exam.as_ref().unwrap().vpn.active);
    assert!(rig.lock.is_locked());
    rig.lock.0.lock().unwrap().vpn_fail_launch = false;
    rig.app.oj_vpn_open();
    let job = rig.app.take_jobs().pop().unwrap();
    assert!(rig.app.oj_release("test signed release"));
    rig.app.job_done(job.run());
    rig.pump();
    assert!(rig.app.oj.exam.is_none());
    assert!(rig.lock.0.lock().unwrap().vpn_active.is_none());
}

#[test]
fn vpn_shutdown_preserves_committed_budget_and_relaunch_obeys_total_cap() {
    let mut rig = vpn_fixture();
    rig.app.oj_vpn_open();
    rig.pump();
    rig.app.shutdown();
    assert!(rig.lock.is_locked());
    assert!(rig.lock.0.lock().unwrap().vpn_active.is_none());
    assert_eq!(
        rig.stores
            .0
            .lock()
            .unwrap()
            .native
            .as_ref()
            .unwrap()
            .vpn_used,
        300.0
    );
    rig.stores
        .0
        .lock()
        .unwrap()
        .native
        .as_mut()
        .unwrap()
        .vpn_used = 900.0;
    let mut resumed = Rig::with_config(rig.app.cfg.clone(), rig.state.clone(), rig.stores.clone());
    resumed.app.start();
    resumed.pump();
    resumed.ready_views();
    assert!(resumed.lock.is_locked());
    resumed.app.oj_vpn_open();
    resumed.pump();
    assert_eq!(resumed.lock.count("vpn_begin"), 0);
    assert_eq!(resumed.lock.count("vpn_launch"), 0);
}

#[test]
fn vpn_timeout_revokes_front_and_native_reload_is_suppressed_until_return() {
    let mut rig = vpn_fixture();
    rig.app.oj_vpn_open();
    rig.pump();
    rig.take();
    rig.send(Event::Toolbar(ToolbarAction::Reload));
    assert!(!rig.saw(|command| matches!(command, UiCommand::Reload { .. })));
    rig.clock.advance(Duration::from_secs(300));
    rig.send(Event::Tick);
    assert!(rig.lock.0.lock().unwrap().vpn_active.is_none());
    assert_eq!(
        rig.stores
            .0
            .lock()
            .unwrap()
            .native
            .as_ref()
            .unwrap()
            .vpn_used,
        300.0
    );
    assert!(rig.lock.is_locked());
}

#[test]
fn native_retry_distinguishes_http_tls_cancellation_and_network_failures() {
    let mut rig = vpn_fixture();
    failed_navigation(&mut rig, false, false, Some(500));
    assert!(!rig.app.oj.exam.as_ref().unwrap().vpn.failed);
    failed_navigation(&mut rig, false, true, None);
    assert!(!rig.app.oj.exam.as_ref().unwrap().vpn.failed);
    failed_navigation(&mut rig, true, false, None);
    assert!(rig.app.oj.exam.as_ref().unwrap().vpn.failed);
    assert!(rig.dialogs.is_empty());
    assert!(
        !rig.app
            .oj
            .exam
            .as_ref()
            .unwrap()
            .vpn
            .buttons()
            .iter()
            .any(|button| button.id == "vpn")
    );
    rig.take();
    rig.clock.advance(Duration::from_secs(29));
    rig.send(Event::Tick);
    assert!(!rig.saw(|command| matches!(command, UiCommand::Reload { .. })));
    rig.clock.advance(Duration::from_secs(1));
    rig.send(Event::Tick);
    assert!(rig.saw(|command| matches!(command, UiCommand::Reload { .. })));
}

#[test]
fn two_network_failures_offer_verified_vpn_once_and_recent_api_answers_suppress_prompt() {
    for answered in [false, true] {
        let mut rig = vpn_fixture();
        rig.clock.advance(Duration::from_secs(91));
        if answered {
            rig.app.oj_vpn_answered();
        }
        failed_navigation(&mut rig, false, false, None);
        failed_navigation(&mut rig, false, false, None);
        assert_eq!(rig.dialogs.len(), usize::from(!answered));
        if !answered {
            rig.answer("cancel");
            failed_navigation(&mut rig, false, false, None);
            assert!(rig.dialogs.is_empty());
        }
        assert_eq!(rig.lock.count("vpn_launch"), 0);
        assert!(rig.lock.is_locked());
    }
}

#[test]
fn native_network_change_retries_pending_or_failed_main_but_leaves_loaded_page_alone() {
    let mut rig = vpn_fixture();
    let main = rig.app.oj.exam.as_ref().unwrap().main;
    rig.send(Event::NetworkChanged { available: false });
    assert!(rig.saw(|command| matches!(command, UiCommand::Reload { view } if *view == main)));
    rig.send(Event::NavigationCompleted {
        view: main,
        nav_id: 1,
        ok: true,
        url: "https://oj.dku.edu.cn/".into(),
        http_status: Some(200),
    });
    rig.take();
    rig.send(Event::NetworkChanged { available: true });
    assert!(!rig.saw(|command| matches!(command, UiCommand::Reload { .. })));
    failed_navigation(&mut rig, false, false, None);
    rig.take();
    rig.send(Event::NetworkChanged { available: true });
    assert!(rig.saw(|command| matches!(command, UiCommand::Reload { view } if *view == main)));
}

#[test]
fn stale_main_navigation_failure_cannot_prompt_vpn_or_override_new_page() {
    let mut rig = vpn_fixture();
    let main = rig.app.oj.exam.as_ref().unwrap().main;
    rig.app.oj_vpn_navigation_started(main, 2);
    failed_navigation(&mut rig, false, false, None);
    assert!(!rig.app.oj.exam.as_ref().unwrap().vpn.failed);
    assert!(rig.dialogs.is_empty());
    assert_eq!(rig.lock.count("vpn_launch"), 0);
}

#[test]
fn network_adapter_changes_cannot_interrupt_active_vpn_foreground_window() {
    let mut rig = vpn_fixture();
    rig.app.oj_vpn_open();
    rig.pump();
    rig.take();
    for available in [false, true] {
        rig.send(Event::NetworkChanged { available });
        assert!(rig.lock.0.lock().unwrap().vpn_active.is_some());
        assert!(!rig.saw(|command| matches!(command, UiCommand::Reload { .. })));
    }
}

fn draft_page(rig: &mut Rig) -> (ViewId, String) {
    let exam = rig.app.oj.exam.as_ref().unwrap();
    let view = exam.active;
    let source = exam.policy.university().start().to_string();
    rig.send(Event::SourceChanged {
        view,
        url: source.clone(),
    });
    (view, source)
}

fn draft_capture(rig: &mut Rig, view: ViewId, source: &str, answer: &str) -> (u64, String) {
    rig.take();
    rig.clock.advance(Duration::from_secs(1));
    rig.app.draft_tick();
    rig.pump();
    let request = rig
        .take()
        .into_iter()
        .find_map(|c| {
            if let UiCommand::ReadScript { request, .. } = c {
                Some(request)
            } else {
                None
            }
        })
        .unwrap();
    let origin = url::Url::parse(source)
        .unwrap()
        .origin()
        .ascii_serialization();
    let raw=json!({"origin":origin,"user":"alice","context":"exam-1","problem":"1","fields":{"answer":answer}}).to_string();
    rig.send(Event::ScriptResult {
        view,
        request,
        source: source.into(),
        result: Ok(raw.clone()),
    });
    (request, raw)
}

#[test]
fn draft_recovery_preserves_previous_answers_until_explicit_keep_or_successful_restore() {
    let (mut rig, _) = rig();
    start(&mut rig);
    let (view, source) = draft_page(&mut rig);
    let origin = url::Url::parse(&source)
        .unwrap()
        .origin()
        .ascii_serialization();
    let old=fp_core::draft::Draft::capture(&json!({"origin":origin,"user":"alice","context":"exam-1","problem":"1","fields":{"answer":"earlier"}}).to_string(),&source,rig.clock.wall_ms()).unwrap().unwrap();
    let scope = old.scope();
    rig.stores
        .0
        .lock()
        .unwrap()
        .drafts
        .insert(scope.clone(), old.clone());
    draft_capture(&mut rig, view, &source, "current");
    assert!(rig.app.draft_available());
    assert_eq!(rig.stores.0.lock().unwrap().drafts[&scope], old);
    draft_capture(&mut rig, view, &source, "new current");
    assert_eq!(rig.stores.0.lock().unwrap().drafts[&scope], old);
    rig.send(Event::Toolbar(ToolbarAction::Button(
        "recover_draft".into(),
    )));
    rig.answer("cancel");
    assert!(rig.app.draft_available());
    rig.send(Event::Toolbar(ToolbarAction::Button(
        "recover_draft".into(),
    )));
    rig.answer("recover");
    let request = rig
        .take()
        .into_iter()
        .find_map(|c| {
            if let UiCommand::ReadScript {
                request, script, ..
            } = c
            {
                assert!(script.contains("fairplay-restore-draft"));
                Some(request)
            } else {
                None
            }
        })
        .unwrap();
    rig.send(Event::ScriptResult {
        view,
        request,
        source: source.clone(),
        result: Ok("false".into()),
    });
    assert!(rig.app.draft_available());
    rig.send(Event::Toolbar(ToolbarAction::Button(
        "recover_draft".into(),
    )));
    rig.answer("keep");
    assert!(!rig.app.draft_available());
    draft_capture(&mut rig, view, &source, "kept answer");
    assert_eq!(
        rig.stores.0.lock().unwrap().drafts[&scope].fields["answer"],
        "kept answer"
    );
    assert!(rig.lock.is_locked());
}

#[test]
fn queued_draft_restoration_requires_current_source_lock_and_hold_authority() {
    for transition in [
        "hold",
        "release",
        "navigation",
        "expired",
        "closed",
        "terminal",
    ] {
        let (mut rig, _) = rig();
        start(&mut rig);
        let (view, source) = draft_page(&mut rig);
        let origin = url::Url::parse(&source)
            .unwrap()
            .origin()
            .ascii_serialization();
        let old = fp_core::draft::Draft::capture(&json!({"origin":origin,"user":"alice","context":"exam-1","problem":"1","fields":{"answer":"earlier"}}).to_string(), &source, rig.clock.wall_ms()).unwrap().unwrap();
        rig.stores.0.lock().unwrap().drafts.insert(old.scope(), old);
        draft_capture(&mut rig, view, &source, "current");
        rig.send(Event::Toolbar(ToolbarAction::Button(
            "recover_draft".into(),
        )));
        rig.answer("recover");
        let request = rig
            .take()
            .into_iter()
            .find_map(|command| match command {
                UiCommand::ReadScript {
                    request, script, ..
                } if script.contains("fairplay-restore-draft") => Some(request),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            rig.app.draft_script_source(view, request),
            Some(source.as_str())
        );
        assert_eq!(rig.app.draft_script_source(view + 1, request), None);
        assert_eq!(rig.app.draft_script_source(view, request + 1), None);
        match transition {
            "hold" => rig.app.oj.exam.as_mut().unwrap().held_view = true,
            "release" => rig.app.oj.exam.as_mut().unwrap().releasing = true,
            "navigation" => rig.send(Event::SourceChanged {
                view,
                url: format!("{source}?next=1"),
            }),
            "expired" => rig.clock.advance(Duration::from_secs(8)),
            "closed" => rig.app.close_view(view, false),
            "terminal" => rig.app.shutdown(),
            _ => unreachable!(),
        }
        assert_eq!(
            rig.app.draft_script_source(view, request),
            None,
            "{transition}"
        );
    }
}

#[test]
fn draft_callbacks_are_bound_to_view_source_generation_and_deadline() {
    let (mut rig, _) = rig();
    start(&mut rig);
    let (view, source) = draft_page(&mut rig);
    rig.take();
    rig.app.draft_tick();
    rig.pump();
    let request = rig
        .take()
        .into_iter()
        .find_map(|c| {
            if let UiCommand::ReadScript { request, .. } = c {
                Some(request)
            } else {
                None
            }
        })
        .unwrap();
    let raw=json!({"origin":url::Url::parse(&source).unwrap().origin().ascii_serialization(),"user":"a","context":"1","problem":"1","fields":{"answer":"late"}}).to_string();
    rig.send(Event::ContentLoading { view });
    rig.send(Event::ScriptResult {
        view,
        request,
        source: source.clone(),
        result: Ok(raw.clone()),
    });
    assert!(rig.stores.0.lock().unwrap().drafts.is_empty());
    rig.app.draft_tick();
    rig.pump();
    let next = rig
        .take()
        .into_iter()
        .find_map(|c| {
            if let UiCommand::ReadScript { request, .. } = c {
                Some(request)
            } else {
                None
            }
        })
        .unwrap();
    assert_ne!(next, request);
    rig.clock.advance(Duration::from_secs(9));
    rig.send(Event::ScriptResult {
        view,
        request: next,
        source: source.clone(),
        result: Ok(raw.clone()),
    });
    assert!(rig.stores.0.lock().unwrap().drafts.is_empty());
    rig.app.draft_tick();
    rig.pump();
    let next = rig
        .take()
        .into_iter()
        .find_map(|c| {
            if let UiCommand::ReadScript { request, .. } = c {
                Some(request)
            } else {
                None
            }
        })
        .unwrap();
    rig.send(Event::SourceChanged {
        view,
        url: "https://foreign.example/".into(),
    });
    rig.send(Event::ScriptResult {
        view,
        request: next,
        source,
        result: Ok(raw),
    });
    assert!(rig.stores.0.lock().unwrap().drafts.is_empty());
    assert!(rig.lock.is_locked());
}

#[test]
fn draft_storage_failure_never_overwrites_unread_recovery_evidence() {
    let (mut rig, _) = rig();
    start(&mut rig);
    let (view, source) = draft_page(&mut rig);
    rig.stores.0.lock().unwrap().fail_drafts = true;
    draft_capture(&mut rig, view, &source, "answer");
    assert!(rig.stores.0.lock().unwrap().drafts.is_empty());
    assert!(rig.saw(|c| matches!(c,UiCommand::SetToolbar(t) if t.status_is_error)));
    rig.stores.0.lock().unwrap().fail_drafts = false;
    draft_capture(&mut rig, view, &source, "answer");
    assert_eq!(rig.stores.0.lock().unwrap().drafts.len(), 1);
    rig.app.shutdown();
    assert!(rig.lock.is_locked());
}

#[test]
fn accepted_exit_code_captures_abort_before_release_and_never_waits_for_network() {
    let (mut rig, gateway) = rig();
    start(&mut rig);
    rig.app.oj_exit_code_accepted();
    assert!(rig.lock.is_locked());
    rig.pump();
    assert!(!rig.lock.is_locked());
    assert_eq!(rig.lock.count("unlock"), 1);
    assert!(
        gateway
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|request| request.path.ends_with("/abort"))
    );
    rig.advance(Duration::from_secs(2), 2);
    assert_eq!(rig.lock.count("unlock"), 1);
}

#[test]
fn accepted_exit_code_releases_after_two_seconds_if_cookie_capture_is_not_run() {
    let (mut rig, _) = rig();
    start(&mut rig);
    rig.app.oj_exit_code_accepted();
    let jobs = rig.app.take_jobs();
    assert!(!jobs.is_empty());
    rig.clock.advance(Duration::from_secs(2));
    rig.app.handle(Event::Tick);
    assert!(!rig.lock.is_locked());
    assert_eq!(rig.lock.count("unlock"), 1);
    drop(jobs);
}

#[test]
fn draft_storage_flight_survives_navigation_invalidation_without_reordering_writes() {
    let (mut rig, _) = rig();
    start(&mut rig);
    let (view, source) = draft_page(&mut rig);
    rig.take();
    rig.app.draft_tick();
    rig.pump();
    let request = rig
        .take()
        .into_iter()
        .find_map(|c| {
            if let UiCommand::ReadScript { request, .. } = c {
                Some(request)
            } else {
                None
            }
        })
        .unwrap();
    let raw=json!({"origin":url::Url::parse(&source).unwrap().origin().ascii_serialization(),"user":"a","context":"1","problem":"1","fields":{"answer":"old capture"}}).to_string();
    rig.app.handle(Event::ScriptResult {
        view,
        request,
        source: source.clone(),
        result: Ok(raw),
    });
    let jobs = rig.app.take_jobs();
    assert_eq!(jobs.len(), 1);
    rig.app.handle(Event::ContentLoading { view });
    rig.app.take_output();
    rig.clock.advance(Duration::from_secs(1));
    rig.app.draft_tick();
    assert!(
        !rig.app
            .take_output()
            .commands
            .iter()
            .any(|c| matches!(c, UiCommand::ReadScript { .. }))
    );
    rig.app.job_done(jobs.into_iter().next().unwrap().run());
    rig.app.draft_tick();
    assert!(
        rig.app
            .take_output()
            .commands
            .iter()
            .any(|c| matches!(c, UiCommand::ReadScript { .. }))
    );
    assert!(rig.lock.is_locked());
}

#[test]
fn first_native_start_waits_for_identity_preparation_without_locking_or_consent() {
    let (mut rig, gateway) = rig();
    rig.app.oj_start();
    assert!(rig.app.oj.starting);
    assert!(!rig.lock.is_locked());
    assert!(rig.dialogs.is_empty());
    assert!(rig.net.seen_to("api/native-exit/locks").is_empty());
    *gateway.preparation_failure.lock().unwrap() = Some(NetFailure::Timeout);
    rig.pump();
    assert!(!rig.app.oj.starting);
    assert!(!rig.lock.is_locked());
    assert!(rig.dialogs.is_empty());
    *gateway.preparation_failure.lock().unwrap() = None;
    rig.app.oj_start();
    rig.pump();
    assert!(!rig.lock.is_locked());
    assert!(!rig.dialogs.is_empty());
}

#[test]
fn stale_identity_preparation_cannot_create_consent_after_shutdown() {
    let (mut rig, _) = rig();
    rig.app.oj_start();
    let job = rig.app.take_jobs().pop().unwrap();
    rig.app.shutdown();
    rig.app.job_done(job.run());
    rig.pump();
    assert!(!rig.lock.is_locked());
    assert!(rig.dialogs.is_empty());
}

#[test]
fn wrong_exit_code_never_prepares_abort_or_releases_native_lock() {
    let (mut rig, gateway) = rig();
    start(&mut rig);
    rig.app.oj_leave_dialog(None);
    rig.pump();
    rig.answer_with("leave", Some("000000"), &[]);
    assert!(rig.lock.is_locked());
    assert_eq!(rig.lock.count("unlock"), 0);
    assert!(
        !gateway
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|request| request.path.ends_with("/abort"))
    );
    assert!(!rig.app.oj.exam.as_ref().unwrap().releasing);
}

fn reference_views(rig: &Rig) -> Vec<(ViewId, String)> {
    let exam = rig.app.oj.exam.as_ref().unwrap();
    exam.tabs
        .iter()
        .filter(|(view, _)| **view != exam.main)
        .map(|(view, tab)| (*view, tab.requested.clone().unwrap_or_default()))
        .collect()
}

#[test]
fn signed_references_autoload_in_order_preserve_exam_selection_and_closed_tabs_stay_closed() {
    let (mut rig, gateway) = rig();
    *gateway.sites.lock().unwrap() = vec![
        "https://reference.example.test/".into(),
        "https://second.example.test/chapter".into(),
        "https://reference.example.test/course".into(),
    ];
    start(&mut rig);
    let refs = reference_views(&rig);
    assert_eq!(
        refs.iter().map(|(_, url)| url.as_str()).collect::<Vec<_>>(),
        [
            "https://second.example.test/chapter",
            "https://reference.example.test/course"
        ]
    );
    let main = rig.app.oj.exam.as_ref().unwrap().main;
    assert_eq!(rig.app.oj.exam.as_ref().unwrap().active, main);
    assert_eq!(rig.lock.count("clear_clipboard"), 0);
    rig.ready_views();
    rig.send(Event::Toolbar(ToolbarAction::Button(format!(
        "tab:{}",
        refs[0].0
    ))));
    assert_eq!(rig.app.oj.exam.as_ref().unwrap().active, refs[0].0);
    assert_eq!(rig.lock.count("clear_clipboard"), 1);
    rig.send(Event::Toolbar(ToolbarAction::Button(
        "close_reference".into(),
    )));
    assert_eq!(rig.app.oj.exam.as_ref().unwrap().active, main);
    rig.advance(Duration::from_secs(30), 1);
    assert_eq!(reference_views(&rig).len(), 1);
    rig.send(Event::ViewCloseRequested { view: main });
    assert!(rig.app.oj.exam.as_ref().unwrap().tabs.contains_key(&main));
    assert!(rig.lock.is_locked());
}

#[test]
fn failed_reference_creation_retries_on_next_signed_renewal_without_taking_exam_focus() {
    let (mut rig, gateway) = rig();
    *gateway.sites.lock().unwrap() = vec!["https://reference.example.test/course".into()];
    start(&mut rig);
    let failed = reference_views(&rig)[0].0;
    rig.send(Event::ViewFailed {
        view: failed,
        reason: "fixture creation failure".into(),
    });
    assert!(reference_views(&rig).is_empty());
    rig.advance(Duration::from_secs(30), 1);
    let reopened = reference_views(&rig);
    assert_eq!(reopened.len(), 1);
    assert_ne!(reopened[0].0, failed);
    assert_eq!(
        rig.app.oj.exam.as_ref().unwrap().active,
        rig.app.oj.exam.as_ref().unwrap().main
    );
}

#[test]
fn reference_picker_revalidates_policy_and_reopens_explicitly_closed_pages_only() {
    let (mut rig, gateway) = rig();
    *gateway.sites.lock().unwrap() = vec!["https://reference.example.test/course".into()];
    start(&mut rig);
    rig.ready_views();
    let view = reference_views(&rig)[0].0;
    rig.send(Event::ViewCloseRequested { view });
    rig.take();
    rig.send(Event::Toolbar(ToolbarAction::Button("references".into())));
    let id = rig
        .commands
        .iter()
        .find_map(|command| match command {
            UiCommand::ShowMenu { id, items, .. } => {
                assert_eq!(items.len(), 1);
                Some(*id)
            }
            _ => None,
        })
        .unwrap();
    rig.send(Event::DialogResult {
        id,
        result: DialogResult {
            button: Some("0".into()),
            text: None,
            checked: vec![],
        },
    });
    assert_eq!(reference_views(&rig).len(), 1);
    assert_ne!(
        rig.app.oj.exam.as_ref().unwrap().active,
        rig.app.oj.exam.as_ref().unwrap().main
    );
    rig.take();
    rig.send(Event::Toolbar(ToolbarAction::Button("references".into())));
    let id = rig
        .commands
        .iter()
        .find_map(|command| match command {
            UiCommand::ShowMenu { id, .. } => Some(*id),
            _ => None,
        })
        .unwrap();
    gateway.sites.lock().unwrap().clear();
    rig.advance(Duration::from_secs(30), 1);
    rig.send(Event::DialogResult {
        id,
        result: DialogResult {
            button: Some("0".into()),
            text: None,
            checked: vec![],
        },
    });
    assert!(reference_views(&rig).is_empty());
    assert!(rig.lock.is_locked());
}

#[test]
fn reference_tab_cap_and_signed_hold_keep_the_exam_view_and_remove_reference_authority() {
    let (mut rig, gateway) = rig();
    *gateway.sites.lock().unwrap() = (0..12)
        .map(|n| format!("https://reference{n}.example.test/course"))
        .collect();
    start(&mut rig);
    assert_eq!(rig.app.oj.exam.as_ref().unwrap().tabs.len(), 8);
    rig.ready_views();
    let view = reference_views(&rig)[0].0;
    rig.send(Event::ViewCloseRequested { view });
    rig.advance(Duration::from_secs(30), 1);
    assert_eq!(rig.app.oj.exam.as_ref().unwrap().tabs.len(), 7);
    *gateway.hold.lock().unwrap() = true;
    rig.advance(Duration::from_secs(30), 1);
    assert_eq!(rig.app.oj.exam.as_ref().unwrap().tabs.len(), 1);
    assert!(
        rig.app
            .oj
            .exam
            .as_ref()
            .unwrap()
            .policy
            .open_book_menu()
            .is_empty()
    );
    assert!(rig.lock.is_locked());
}

#[test]
fn signed_hold_destroys_documents_blocks_actions_and_only_signed_resume_reloads_main() {
    let (mut rig, gateway) = rig();
    start(&mut rig);
    let previous = rig.app.oj.exam.as_ref().unwrap().main;
    rig.take();
    *gateway.hold.lock().unwrap() = true;
    rig.advance(Duration::from_secs(30), 1);
    let held = rig.app.oj.exam.as_ref().unwrap().main;
    assert_ne!(held, previous);
    assert!(rig.saw(
        |command| matches!(command, UiCommand::CloseView { view, wipe: false } if *view == previous)
    ));
    rig.ready_views();
    assert!(rig.saw(|command| matches!(command, UiCommand::CoverView { view, text: Some(text) } if *view == held && text.contains("Session on hold"))));
    assert!(
        !rig.saw(|command| matches!(command, UiCommand::Navigate { view, .. } if *view == held))
    );
    let answer = rig.app.query(
        held,
        &Query::Resource {
            url: "https://10.200.31.64:8443/api/exam".into(),
            source: "https://10.200.31.64:8443/".into(),
            kind: ResourceKind::Subresource,
            method: None,
        },
    );
    assert!(matches!(answer, Answer::Allow(false)));
    rig.take();
    rig.send(Event::Toolbar(ToolbarAction::Reload));
    rig.send(Event::Toolbar(ToolbarAction::Home));
    assert!(!rig.saw(|command| matches!(
        command,
        UiCommand::Navigate { .. } | UiCommand::Reload { .. }
    )));
    assert!(rig.lock.is_locked());
    *gateway.hold.lock().unwrap() = false;
    rig.advance(Duration::from_secs(30), 1);
    assert!(!rig.app.oj.exam.as_ref().unwrap().held_view);
    assert!(rig.saw(
        |command| matches!(command, UiCommand::CoverView { view, text: None } if *view == held)
    ));
    assert!(
        rig.saw(|command| matches!(command, UiCommand::Navigate { view, .. } if *view == held))
    );
    assert!(rig.lock.is_locked());
}

#[test]
fn synchronous_reference_navigation_failure_retries_even_after_controller_ready() {
    let (mut rig, gateway) = rig();
    *gateway.sites.lock().unwrap() = vec!["https://reference.example.test/course".into()];
    start(&mut rig);
    let failed = reference_views(&rig)[0].0;
    rig.ready_views();
    rig.send(Event::ViewFailed {
        view: failed,
        reason: "Navigate refused".into(),
    });
    assert!(reference_views(&rig).is_empty());
    rig.advance(Duration::from_secs(30), 1);
    assert_eq!(reference_views(&rig).len(), 1);
}

#[test]
fn recreated_exam_tab_still_clears_clipboard_when_switching_to_reference() {
    let (mut rig, gateway) = rig();
    *gateway.sites.lock().unwrap() = vec!["https://reference.example.test/course".into()];
    start(&mut rig);
    rig.ready_views();
    let old = rig.app.oj.exam.as_ref().unwrap().main;
    let reference = reference_views(&rig)[0].0;
    rig.send(Event::ViewFailed {
        view: old,
        reason: "fixture main replacement".into(),
    });
    rig.ready_views();
    assert!(rig.app.oj.exam.as_ref().unwrap().main > reference);
    let before = rig.lock.count("clear_clipboard");
    rig.send(Event::Toolbar(ToolbarAction::Button(format!(
        "tab:{reference}"
    ))));
    assert_eq!(rig.lock.count("clear_clipboard"), before + 1);
}

#[test]
fn saved_native_lock_prepares_missing_identity_without_releasing_or_replacing_lock() {
    let (mut rig, gateway) = rig();
    start(&mut rig);
    let lock_id = rig.app.oj.exam.as_ref().unwrap().lock_id.clone();
    rig.app.shutdown();
    *gateway.identity_ready.lock().unwrap() = false;
    *gateway.preparation_failure.lock().unwrap() = Some(NetFailure::Timeout);
    let mut resumed = Rig::with_config(rig.app.cfg.clone(), rig.state.clone(), rig.stores.clone());
    resumed.app.set_oj_gateway(gateway.clone());
    resumed.app.start();
    resumed.pump();
    assert!(resumed.lock.is_locked());
    assert!(resumed.app.oj.exam.as_ref().unwrap().identity.is_none());
    *gateway.preparation_failure.lock().unwrap() = None;
    resumed.advance(Duration::from_secs(30), 1);
    assert!(resumed.app.oj.exam.as_ref().unwrap().identity.is_some());
    assert_eq!(resumed.app.oj.exam.as_ref().unwrap().lock_id, lock_id);
    assert!(resumed.lock.is_locked());
    assert_eq!(resumed.lock.count("unlock"), 0);
}
