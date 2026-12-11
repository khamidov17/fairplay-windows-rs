//! Fakes for the platform ports and a rig that drives an `App` end to end. Test builds only.
//! The fakes replace the transport and Win32; every decision under test is the real `fp-core`,
//! `fp-session`, `fp-modes` and `fp-lockdown` logic.

use crate::api::*;
use crate::app::{App, Job};
use crate::config::AppConfig;
use crate::ports::*;
use fp_core::connect::session::{PendingLeaveStore, StoreError};
use fp_core::connect::wire::PendingLeave;
use fp_core::crypto::device::DeviceKey;
use fp_core::http::{ApiRequest, ApiResponse};
use fp_core::native_lock::{NativeLockState, NativeLockStore, StoreError as NativeStoreError};
use fp_core::outbox;
use fp_core::process_consent::PreLockChoice;
use fp_lockdown::lockdown::{LockError, LockOptions, LockStatus};
use fp_lockdown::polite::AppInWay;
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use zeroize::Zeroizing;

pub const TEST_KEY: &str = "test-app-key-0123456789-0123456789-abcdef";
pub const SERVER: &str = "https://exam.test";

pub fn config() -> Arc<AppConfig> {
    let json = serde_json::json!({
        "ServerUrl": SERVER, "AppKey": TEST_KEY,
        "Pins": ["lrzsBiZJdvN0YHeazyjFp8/oo8Cq4RqP/O4FwL3fCMY="],
        "RequireSignedVerdicts": true,
        "NativeExitPublicKey": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        "NativeLockSigningPublicKey": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        "WatchdogSha256": "0".repeat(64),
    })
    .to_string();
    Arc::new(AppConfig::release(Some(&json)).expect("test config"))
}

// ---- clock ----

pub struct ManualClock {
    mono: Mutex<Duration>,
    wall: Mutex<i64>,
}

impl ManualClock {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            mono: Mutex::new(Duration::from_secs(1)),
            wall: Mutex::new(1_800_000_000_000),
        })
    }
    #[cfg(feature = "headless-e2e")]
    pub fn set_wall_ms(&self, now: i64) {
        *self.wall.lock().unwrap() = now;
    }
    pub fn advance(&self, by: Duration) {
        *self.mono.lock().unwrap() += by;
        *self.wall.lock().unwrap() += by.as_millis() as i64;
    }
}

impl Clock for ManualClock {
    fn mono(&self) -> Duration {
        *self.mono.lock().unwrap()
    }
    fn wall_ms(&self) -> i64 {
        *self.wall.lock().unwrap()
    }
    fn server_ms(&self) -> i64 {
        self.wall_ms()
    }
    fn observe_server(&self, _: SystemTime, _: SystemTime, _: Instant) {}
    fn skew_seconds(&self) -> Option<i64> {
        None
    }
}

// ---- transport ----

pub type Responder = Box<dyn FnMut(&ApiRequest) -> Option<Result<ApiResponse, NetFailure>> + Send>;

#[derive(Clone, Debug)]
pub struct Seen {
    pub method: fp_core::http::Method,
    pub endpoint: String,
    pub body: Vec<u8>,
    pub bearer: String,
    pub headers: Vec<(String, String)>,
}

impl Seen {
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).unwrap_or(serde_json::Value::Null)
    }
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

#[derive(Default)]
struct Net {
    log: Vec<Seen>,
    rules: Vec<Responder>,
    offline: bool,
}

#[derive(Clone, Default)]
pub struct FakeTransport(Arc<Mutex<Net>>);

pub fn reply(status: u16, body: serde_json::Value) -> Result<ApiResponse, NetFailure> {
    Ok(ApiResponse {
        status,
        body: Zeroizing::new(body.to_string().into_bytes()),
        date: None,
        received_tick: Instant::now(),
        received_local_time: SystemTime::now(),
        retry_after: None,
        etag: None,
    })
}

impl FakeTransport {
    /// Answers the first request a rule returns `Some` for; later rules are older.
    pub fn on(
        &self,
        rule: impl FnMut(&ApiRequest) -> Option<Result<ApiResponse, NetFailure>> + Send + 'static,
    ) {
        self.0.lock().unwrap().rules.insert(0, Box::new(rule));
    }
    /// Answer every request whose endpoint contains `part`.
    pub fn when(
        &self,
        part: &'static str,
        answer: impl Fn(&ApiRequest) -> Result<ApiResponse, NetFailure> + Send + 'static,
    ) {
        self.on(move |request| request.endpoint.contains(part).then(|| answer(request)));
    }
    pub fn set_offline(&self, offline: bool) {
        self.0.lock().unwrap().offline = offline;
    }
    pub fn seen(&self) -> Vec<Seen> {
        self.0.lock().unwrap().log.clone()
    }
    pub fn seen_to(&self, part: &str) -> Vec<Seen> {
        self.seen()
            .into_iter()
            .filter(|s| s.endpoint.contains(part))
            .collect()
    }
    pub fn clear_log(&self) {
        self.0.lock().unwrap().log.clear();
    }
}

impl ApiTransport for FakeTransport {
    fn cancel_all(&self) {}

    fn execute(&self, request: ApiRequest) -> Result<ApiResponse, NetFailure> {
        let mut net = self.0.lock().unwrap();
        net.log.push(Seen {
            method: request.method,
            endpoint: request.endpoint.clone(),
            body: request.body.to_vec(),
            bearer: request.bearer.to_string(),
            headers: request
                .extra_headers
                .iter()
                .map(|(n, v)| (n.clone(), v.to_string()))
                .collect(),
        });
        if net.offline {
            return Err(NetFailure::Unreachable);
        }
        for rule in net.rules.iter_mut() {
            if let Some(answer) = rule(&request) {
                return answer;
            }
        }
        Err(NetFailure::Unreachable)
    }
}

// ---- lockdown ----

#[derive(Default)]
pub struct LockLog {
    pub vpn_client: Option<String>,
    pub vpn_connected: bool,
    pub vpn_active: Option<(u64, u64)>,
    pub vpn_fail_launch: bool,
    pub calls: Vec<String>,
    pub locked: bool,
    pub previewing: bool,
    pub fail_lock: bool,
    pub fail_lock_pending: bool,
    /// The process is not on the separate exam screen (the exam must be refused before anything changes).
    pub no_exam_screen: bool,
    pub restore_pending: bool,
    pub apps: Vec<AppInWay>,
    pub preflight: fp_lockdown::process_guard::PreflightApps,
    pub teacher: Vec<String>,
}

#[derive(Clone, Default)]
pub struct FakeLock(pub Arc<Mutex<LockLog>>);

impl FakeLock {
    pub fn calls(&self) -> Vec<String> {
        self.0.lock().unwrap().calls.clone()
    }
    pub fn count(&self, name: &str) -> usize {
        self.calls().iter().filter(|c| c.starts_with(name)).count()
    }
}

impl LockHost for FakeLock {
    fn ensure_restore_run_once(&self) -> bool {
        self.0.lock().unwrap().calls.push("restore_run_once".into());
        true
    }
    fn recover_on_start(&self) -> RecoverReport {
        let mut state = self.0.lock().unwrap();
        state.calls.push("recover_on_start".into());
        RecoverReport {
            restored_something: false,
            clean: !state.restore_pending,
        }
    }
    fn lock(&self, options: LockOptions) -> Result<(), LockError> {
        let mut log = self.0.lock().unwrap();
        log.calls
            .push(format!("lock native={}", options.native_lock));
        if log.fail_lock {
            log.restore_pending |= log.fail_lock_pending;
            return Err(LockError::KeyboardHookRefused);
        }
        log.locked = true;
        Ok(())
    }
    fn exam_screen_ready(&self) -> bool {
        !self.0.lock().unwrap().no_exam_screen
    }
    fn unlock(&self, authority: ReleaseAuthority) {
        let mut log = self.0.lock().unwrap();
        log.calls.push(format!("unlock {}", authority.reason()));
        log.locked = false;
    }
    fn is_locked(&self) -> bool {
        self.0.lock().unwrap().locked
    }
    fn status(&self) -> LockStatus {
        LockStatus {
            locked: self.is_locked(),
            previewing: self.is_previewing(),
            summary: "vm=0,disp=1".into(),
            blocking: None,
            lock_mode: None,
            machine_policy_applied: false,
            restore_pending: self.0.lock().unwrap().restore_pending,
        }
    }
    fn polite_prepare(&self, choice: PreLockChoice, _: &[AppInWay]) {
        self.0
            .lock()
            .unwrap()
            .calls
            .push(format!("polite_prepare {choice:?}"));
    }
    fn polite_reset(&self) {
        self.0.lock().unwrap().calls.push("polite_reset".into());
    }
    fn apps_in_the_way(&self) -> Vec<AppInWay> {
        self.0.lock().unwrap().apps.clone()
    }
    fn preflight_apps(&self) -> fp_lockdown::process_guard::PreflightApps {
        let log = self.0.lock().unwrap();
        let mut result = log.preflight.clone();
        result
            .close
            .extend(log.apps.iter().map(|app| app.name.clone()));
        result
    }
    fn quit_apps(&self, _: Duration) -> Vec<String> {
        self.0.lock().unwrap().calls.push("quit_apps".into());
        Vec::new()
    }
    fn teacher_allowed(&self, names: Vec<String>, locked: bool) -> bool {
        let mut log = self.0.lock().unwrap();
        log.calls
            .push(format!("teacher_allowed {} locked={locked}", names.len()));
        log.teacher = names;
        true
    }
    fn restart_reporting(&self) {
        self.0
            .lock()
            .unwrap()
            .calls
            .push("restart_reporting".into());
    }
    fn request_check(&self) {}
    fn check_summary(&self) -> String {
        "vm=0".into()
    }
    fn clear_clipboard(&self) {
        self.0.lock().unwrap().calls.push("clear_clipboard".into());
    }
    fn set_reload_allowed(&self, _: bool, _: LockOptions) {}
    fn close_blocked_now(&self) {}
    fn start_preview(&self) -> bool {
        let mut log = self.0.lock().unwrap();
        if log.locked || log.previewing {
            return false;
        }
        log.previewing = true;
        log.calls.push("start_preview".into());
        true
    }
    fn stop_preview(&self) {
        let mut log = self.0.lock().unwrap();
        log.previewing = false;
        log.calls.push("stop_preview".into());
    }
    fn vpn_installed(&self) -> Option<String> {
        self.0.lock().unwrap().vpn_client.clone()
    }
    fn vpn_connected(&self) -> bool {
        self.0.lock().unwrap().vpn_connected
    }
    fn vpn_begin(&self, generation: u64, window: u64, _: Duration) -> bool {
        let mut state = self.0.lock().unwrap();
        if !state.locked || state.vpn_active.is_some() {
            return false;
        }
        state.vpn_active = Some((generation, window));
        state.calls.push("vpn_begin".into());
        true
    }
    fn vpn_launch(&self, generation: u64, window: u64) -> Result<String, String> {
        let mut state = self.0.lock().unwrap();
        state.calls.push("vpn_launch".into());
        if state.vpn_fail_launch || state.vpn_active != Some((generation, window)) {
            return Err("test launch refused".into());
        }
        state.vpn_client.clone().ok_or("test client absent".into())
    }
    fn vpn_end(&self) {
        let mut state = self.0.lock().unwrap();
        state.vpn_active = None;
        state.calls.push("vpn_end".into());
    }

    fn is_previewing(&self) -> bool {
        self.0.lock().unwrap().previewing
    }
}

// ---- helper ----

#[derive(Default)]
pub struct HelperLog {
    pub started: usize,
    pub released: usize,
    pub running: bool,
    pub fail_start: bool,
    pub armed: usize,
    pub native_armed: usize,
    pub disarmed: usize,
    pub restart_native: Option<bool>,
    pub restart_mode: Option<fp_core::watchdog::RestartMode>,
    pub fail_arm: bool,
    pub fail_disarm: bool,
}

#[derive(Clone, Default)]
pub struct FakeHelper(pub Arc<Mutex<HelperLog>>);

impl HelperHost for FakeHelper {
    fn start(&self, _: u64) -> Result<(), HelperError> {
        let mut log = self.0.lock().unwrap();
        if log.fail_start {
            return Err(HelperError::NotReady);
        }
        log.started += 1;
        log.running = true;
        Ok(())
    }
    fn is_running(&self) -> bool {
        self.0.lock().unwrap().running
    }
    fn arm_restart(&self, mode: fp_core::watchdog::RestartMode) -> Result<(), HelperError> {
        let native = mode == fp_core::watchdog::RestartMode::Native;
        let mut log = self.0.lock().unwrap();
        if !log.running || log.fail_arm {
            return Err(HelperError::NotReady);
        }
        log.restart_mode = Some(mode);
        log.restart_native = Some(native);
        log.armed += 1;
        log.native_armed += usize::from(native);
        Ok(())
    }
    fn disarm_restart(&self) -> Result<(), HelperError> {
        let mut log = self.0.lock().unwrap();
        if log.fail_disarm {
            return Err(HelperError::Release);
        }
        log.disarmed += 1;
        log.restart_mode = None;
        log.restart_native = None;
        Ok(())
    }
    fn release(&self, _: &ReleaseAuthority) -> Result<(), HelperError> {
        let mut log = self.0.lock().unwrap();
        log.restart_mode = None;
        log.restart_native = None;
        log.released += 1;
        log.running = false;
        Ok(())
    }
}

// ---- identity, state, system ----

pub struct TestKey(p256::ecdsa::SigningKey);

impl TestKey {
    pub fn new() -> Self {
        Self(p256::ecdsa::SigningKey::random(&mut rand_core::OsRng))
    }
}

impl DeviceKey for TestKey {
    fn public_key_der(&self) -> Result<Vec<u8>, fp_core::crypto::CryptoError> {
        use p256::pkcs8::EncodePublicKey;
        Ok(self
            .0
            .verifying_key()
            .to_public_key_der()
            .unwrap()
            .as_bytes()
            .to_vec())
    }
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, fp_core::crypto::CryptoError> {
        use p256::ecdsa::signature::Signer;
        let signature: p256::ecdsa::Signature = self.0.sign(message);
        Ok(signature.to_der().as_bytes().to_vec())
    }
}

pub struct FakeIdentity {
    pub id: String,
    pub key: TestKey,
}

impl DeviceIdentity for FakeIdentity {
    fn device_id(&self) -> String {
        self.id.clone()
    }
    fn key(&self) -> Option<&dyn DeviceKey> {
        Some(&self.key)
    }
}

#[derive(Clone, Default)]
pub struct MemState(pub Arc<Mutex<BTreeMap<String, Vec<u8>>>>);

impl StateStore for MemState {
    fn read(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        Ok(self.0.lock().unwrap().get(name).cloned())
    }
    fn write(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        self.0.lock().unwrap().insert(name.into(), bytes.to_vec());
        Ok(())
    }
    fn remove(&self, name: &str) -> io::Result<()> {
        self.0.lock().unwrap().remove(name);
        Ok(())
    }
    fn path(&self, name: &str) -> PathBuf {
        Path::new("C:\\FairPlay").join(name)
    }
}

pub struct FakeSystem {
    pub battery: Mutex<Option<fp_core::battery::Reading>>,
    pub network: Mutex<Result<fp_core::network::NetworkSnapshot, String>>,
    pub diagnostics: Mutex<DeviceDiagnostics>,
    pub desktop_tests: std::sync::atomic::AtomicUsize,
    pub displays: Mutex<DisplayFacts>,
    pub process: Mutex<Option<SystemProcessIdentity>>,
}

impl Default for FakeSystem {
    fn default() -> Self {
        Self {
            battery: Mutex::new(Some(fp_core::battery::Reading {
                percent: 80,
                charging: true,
            })),
            network: Mutex::new(Ok(
                fp_core::network::NetworkSnapshot::from_adapters(&[]).unwrap()
            )),
            diagnostics: Mutex::new(DeviceDiagnostics {
                windows: Some((10, 22631)),
                vm: Ok(None),
                ime: None,
                vpn: None,
                free_bytes: Some(1024 * 1024 * 1024),
                plugged: true,
                machine_policy: "test policy".into(),
            }),
            desktop_tests: std::sync::atomic::AtomicUsize::new(0),
            process: Mutex::new(Some(SystemProcessIdentity {
                pid: 4242,
                creation_ticks: 639006000000000000,
            })),
            displays: Mutex::new(DisplayFacts {
                count: 1,
                mirrored: false,
                remote: false,
                console: true,
            }),
        }
    }
}

impl SystemHost for FakeSystem {
    fn local_day(&self) -> Option<String> {
        Some("2026-12-06".into())
    }
    fn network_snapshot(&self) -> Result<fp_core::network::NetworkSnapshot, String> {
        self.network.lock().unwrap().clone()
    }

    fn cancel_diagnostics(&self) {}

    fn diagnostics(&self) -> DeviceDiagnostics {
        self.diagnostics.lock().unwrap().clone()
    }
    fn exam_screen_test(&self) -> Option<(bool, String)> {
        self.desktop_tests
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Some((true, String::new()))
    }
    fn webview2_present(&self) -> bool {
        true
    }
    fn battery_reading(&self) -> Option<fp_core::battery::Reading> {
        *self.battery.lock().unwrap()
    }
    fn displays(&self) -> DisplayFacts {
        *self.displays.lock().unwrap()
    }
    fn downloads_folder(&self) -> PathBuf {
        PathBuf::from("C:\\Users\\student\\Downloads")
    }
    fn is_junction(&self, _: &Path) -> bool {
        false
    }
    fn boot_session(&self) -> Option<String> {
        Some("boot-1".into())
    }
    fn process_identity(&self) -> Option<SystemProcessIdentity> {
        *self.process.lock().unwrap()
    }
}

// ---- stores (survive a simulated restart) ----

#[derive(Default)]
pub struct StoreData {
    pub drafts: BTreeMap<String, fp_core::draft::Draft>,
    pub fail_drafts: bool,
    pub pending: Vec<PendingLeave>,
    pub outbox: outbox::Snapshot,
    pub native: Option<NativeLockState>,
    pub fail_pending_write: bool,
    pub fail_native_read: bool,
    pub fail_native_write: bool,
    pub fail_outbox_write: bool,
    pub fail_outbox_read: bool,
    pub replace_outbox_on_next_store: Option<outbox::Snapshot>,
}

#[derive(Clone, Default)]
pub struct MemStores(pub Arc<Mutex<StoreData>>);

struct PendingHandle(Arc<Mutex<StoreData>>);
struct OutboxHandle(Arc<Mutex<StoreData>>);
struct NativeHandle(Arc<Mutex<StoreData>>);

impl PendingLeaveStore for PendingHandle {
    fn load(&mut self) -> Result<Vec<PendingLeave>, StoreError> {
        Ok(self.0.lock().unwrap().pending.clone())
    }
    fn compare_and_store(
        &mut self,
        expected: &[PendingLeave],
        replacement: &[PendingLeave],
    ) -> Result<(), StoreError> {
        let mut data = self.0.lock().unwrap();
        if data.fail_pending_write {
            return Err(StoreError::Unavailable);
        }
        if data.pending != expected {
            return Err(StoreError::Conflict);
        }
        data.pending = replacement.to_vec();
        Ok(())
    }
}

impl outbox::Store for OutboxHandle {
    fn load(&mut self) -> Result<outbox::Snapshot, outbox::Error> {
        let data = self.0.lock().unwrap();
        if data.fail_outbox_read {
            Err(outbox::Error::Unavailable)
        } else {
            Ok(data.outbox.clone())
        }
    }
    fn compare_and_store(
        &mut self,
        expected: &outbox::Snapshot,
        replacement: &outbox::Snapshot,
    ) -> Result<(), outbox::Error> {
        let mut data = self.0.lock().unwrap();
        if data.fail_outbox_write {
            return Err(outbox::Error::NotDurable);
        }
        if let Some(snapshot) = data.replace_outbox_on_next_store.take() {
            data.outbox = snapshot;
        }
        if &data.outbox != expected {
            return Err(outbox::Error::Conflict);
        }
        data.outbox = replacement.clone();
        Ok(())
    }
}

impl NativeLockStore for NativeHandle {
    fn load(&mut self) -> Result<Option<NativeLockState>, NativeStoreError> {
        let data = self.0.lock().unwrap();
        if data.fail_native_read {
            Err(NativeStoreError)
        } else {
            Ok(data.native.clone())
        }
    }
    fn save(&mut self, state: NativeLockState) -> Result<(), NativeStoreError> {
        let mut data = self.0.lock().unwrap();
        if data.fail_native_write {
            return Err(NativeStoreError);
        }
        data.native = Some(state);
        Ok(())
    }
}

impl fp_core::draft::Store for MemStores {
    fn load(&mut self, scope: &str, now_ms: i64) -> io::Result<Option<fp_core::draft::Draft>> {
        let data = self.0.lock().unwrap();
        if data.fail_drafts {
            return Err(io::Error::other("draft failure"));
        }
        Ok(data
            .drafts
            .get(scope)
            .filter(|d| d.valid_at(scope, now_ms))
            .cloned())
    }
    fn save(&mut self, draft: &fp_core::draft::Draft) -> io::Result<()> {
        let mut data = self.0.lock().unwrap();
        if data.fail_drafts {
            return Err(io::Error::other("draft failure"));
        }
        data.drafts.insert(draft.scope(), draft.clone());
        Ok(())
    }
}

impl Stores for MemStores {
    fn drafts(&self) -> io::Result<Box<dyn fp_core::draft::Store>> {
        Ok(Box::new(self.clone()))
    }
    fn pending_leaves(&self) -> Result<Box<dyn PendingLeaveStore + Send>, io::Error> {
        Ok(Box::new(PendingHandle(self.0.clone())))
    }
    fn outbox(&self) -> Result<Box<dyn outbox::Store + Send>, io::Error> {
        Ok(Box::new(OutboxHandle(self.0.clone())))
    }
    fn native_lock(&self) -> Result<Box<dyn NativeLockStore + Send>, io::Error> {
        Ok(Box::new(NativeHandle(self.0.clone())))
    }
    fn clear_native_lock(&self) -> Result<(), io::Error> {
        self.0.lock().unwrap().native = None;
        Ok(())
    }
}

// ---- the rig ----

pub struct Rig {
    pub app: App,
    pub clock: Arc<ManualClock>,
    pub net: FakeTransport,
    pub lock: FakeLock,
    pub helper: FakeHelper,
    pub state: MemState,
    pub stores: MemStores,
    pub commands: Vec<UiCommand>,
    pub dialogs: VecDeque<(DialogId, DialogSpec)>,
}

impl Rig {
    pub fn new() -> Self {
        Self::with(MemState::default(), MemStores::default())
    }

    /// A fresh process on the same disk (state files and stores).
    pub fn with(state: MemState, stores: MemStores) -> Self {
        Self::with_config(config(), state, stores)
    }

    /// Like [`Rig::with`] with another build configuration (flows that need their own trust keys).
    pub fn with_config(cfg: Arc<AppConfig>, state: MemState, stores: MemStores) -> Self {
        let clock = ManualClock::new();
        let net = FakeTransport::default();
        let lock = FakeLock::default();
        let helper = FakeHelper::default();
        let ports = Ports {
            transport: Arc::new(net.clone()),
            clock: clock.clone(),
            lock: Arc::new(lock.clone()),
            helper: Arc::new(helper.clone()),
            identity: Arc::new(FakeIdentity {
                id: "0123456789abcdef0123456789abcdef01234567".into(),
                key: TestKey::new(),
            }),
            state: Arc::new(state.clone()),
            system: Arc::new(FakeSystem::default()),
            stores: Arc::new(stores.clone()),
            update: None,
        };
        Self {
            app: App::new(cfg, ports),
            clock,
            net,
            lock,
            helper,
            state,
            stores,
            commands: Vec::new(),
            dialogs: VecDeque::new(),
        }
    }

    /// Run every background job (and the jobs they cause) and collect the commands.
    pub fn pump(&mut self) {
        loop {
            self.collect();
            let jobs: Vec<Job> = self.app.take_jobs();
            if jobs.is_empty() {
                break;
            }
            for job in jobs {
                let done = job.run();
                self.app.job_done(done);
            }
        }
    }

    fn collect(&mut self) {
        for command in self.app.take_output().commands {
            if let UiCommand::ShowDialog { id, spec } = &command {
                self.dialogs.push_back((*id, spec.clone()));
            }
            if let UiCommand::CloseDialog { id } = &command {
                self.dialogs.retain(|(open, _)| open != id);
            }
            self.commands.push(command);
        }
    }

    pub fn send(&mut self, event: Event) {
        self.app.handle(event);
        self.pump();
    }

    /// Advance the clock and tick, `times` rounds of `step`.
    pub fn advance(&mut self, step: Duration, times: u32) {
        for _ in 0..times {
            self.clock.advance(step);
            self.send(Event::Tick);
        }
    }

    pub fn take(&mut self) -> Vec<UiCommand> {
        std::mem::take(&mut self.commands)
    }

    pub fn saw(&self, predicate: impl Fn(&UiCommand) -> bool) -> bool {
        self.commands.iter().any(predicate)
    }

    /// Answer the oldest open dialog with this button.
    pub fn answer(&mut self, button: &str) {
        self.answer_with(button, None, &[]);
    }

    pub fn answer_with(&mut self, button: &str, text: Option<&str>, checked: &[&str]) {
        let (id, _) = self.dialogs.pop_front().expect("a dialog is open");
        self.send(Event::DialogResult {
            id,
            result: DialogResult {
                button: Some(button.into()),
                text: text.map(Into::into),
                checked: checked.iter().map(|c| c.to_string()).collect(),
            },
        });
    }

    pub fn view_of(&self, kind: ViewKind) -> Option<ViewId> {
        self.commands.iter().rev().find_map(|c| match c {
            UiCommand::OpenView { view, kind: k, .. } if *k == kind => Some(*view),
            _ => None,
        })
    }

    /// The shell answers `ViewReady` for every view the app opened and no answer was sent for.
    pub fn ready_views(&mut self) {
        let views: Vec<ViewId> = self
            .commands
            .iter()
            .filter_map(|c| match c {
                UiCommand::OpenView { view, .. } => Some(*view),
                _ => None,
            })
            .collect();
        for view in views {
            if self.app.views.get(&view).is_some_and(|info| !info.ready) {
                self.send(Event::ViewReady { view });
            }
        }
    }
}
