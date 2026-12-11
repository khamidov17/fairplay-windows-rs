use super::*;
use crate::application::{ApplicationBrain, CommandQueue, command_sink};
use fp_app::config::AppConfig;
use fp_app::host::Host;
use fp_app::ports::*;
use fp_core::connect::session::{PendingLeaveStore, StoreError};
use fp_core::connect::wire::PendingLeave;
use fp_core::crypto::device::DeviceKey;
use fp_core::http::{ApiRequest, ApiResponse};
use fp_core::native_lock::{NativeLockState, NativeLockStore, StoreError as NativeError};
use fp_core::outbox;
use fp_core::process_consent::PreLockChoice;
use fp_lockdown::lockdown::{LockError, LockOptions, LockStatus};
use fp_lockdown::polite::AppInWay;
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Instant, SystemTime};

#[derive(Default)]
struct Data {
    files: BTreeMap<String, Vec<u8>>,
    pending: Vec<PendingLeave>,
    outbox: outbox::Snapshot,
    native: Option<NativeLockState>,
}

#[derive(Clone)]
struct IsolatedPorts {
    data: Arc<Mutex<Data>>,
    started: Instant,
}

impl IsolatedPorts {
    fn new() -> Self {
        Self {
            data: Arc::new(Mutex::new(Data::default())),
            started: Instant::now(),
        }
    }
    fn ports(&self) -> Ports {
        let isolated = Arc::new(self.clone());
        Ports {
            transport: isolated.clone(),
            clock: isolated.clone(),
            lock: isolated.clone(),
            helper: isolated.clone(),
            identity: isolated.clone(),
            state: isolated.clone(),
            system: isolated.clone(),
            stores: isolated,
            update: None,
        }
    }
}

impl ApiTransport for IsolatedPorts {
    fn cancel_all(&self) {}
    fn execute(&self, _: ApiRequest) -> std::result::Result<ApiResponse, NetFailure> {
        Err(NetFailure::Refused)
    }
}

impl Clock for IsolatedPorts {
    fn mono(&self) -> Duration {
        self.started.elapsed()
    }
    fn wall_ms(&self) -> i64 {
        1_800_000_000_000 + self.started.elapsed().as_millis() as i64
    }
    fn server_ms(&self) -> i64 {
        self.wall_ms()
    }
    fn observe_server(&self, _: SystemTime, _: SystemTime, _: Instant) {}
    fn skew_seconds(&self) -> Option<i64> {
        None
    }
}

impl DeviceIdentity for IsolatedPorts {
    fn device_id(&self) -> String {
        "shell-smoke-isolated-device".into()
    }
    fn key(&self) -> Option<&dyn DeviceKey> {
        None
    }
}

impl StateStore for IsolatedPorts {
    fn read(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        Ok(self.data.lock().unwrap().files.get(name).cloned())
    }
    fn write(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        self.data
            .lock()
            .unwrap()
            .files
            .insert(name.into(), bytes.into());
        Ok(())
    }
    fn remove(&self, name: &str) -> io::Result<()> {
        self.data.lock().unwrap().files.remove(name);
        Ok(())
    }
    fn path(&self, _: &str) -> PathBuf {
        panic!("the browser smoke must not request a real state path")
    }
}

impl SystemHost for IsolatedPorts {
    fn local_day(&self) -> Option<String> {
        Some("2026-12-06".into())
    }
    fn network_snapshot(&self) -> std::result::Result<fp_core::network::NetworkSnapshot, String> {
        fp_core::network::NetworkSnapshot::from_adapters(&[])
            .map_err(|_| "Invalid test snapshot".into())
    }

    fn cancel_diagnostics(&self) {}
    fn diagnostics(&self) -> DeviceDiagnostics {
        panic!("the browser smoke must not perform device diagnostics")
    }
    fn exam_screen_test(&self) -> Option<(bool, String)> {
        None
    }
    fn process_identity(&self) -> Option<fp_app::ports::SystemProcessIdentity> {
        None
    }
    fn webview2_present(&self) -> bool {
        true
    }
    fn battery_reading(&self) -> Option<fp_core::battery::Reading> {
        None
    }
    fn displays(&self) -> DisplayFacts {
        DisplayFacts {
            count: 1,
            console: true,
            ..Default::default()
        }
    }
    fn downloads_folder(&self) -> PathBuf {
        panic!("the browser smoke must not request a download folder")
    }
    fn is_junction(&self, _: &Path) -> bool {
        true
    }
    fn boot_session(&self) -> Option<String> {
        Some("smoke-only".into())
    }
}

impl HelperHost for IsolatedPorts {
    fn disarm_restart(&self) -> std::result::Result<(), HelperError> {
        Err(HelperError::NotReady)
    }
    fn arm_restart(
        &self,
        _: fp_core::watchdog::RestartMode,
    ) -> std::result::Result<(), HelperError> {
        Err(HelperError::NotReady)
    }
    fn start(&self, _: u64) -> std::result::Result<(), HelperError> {
        Err(HelperError::NotReady)
    }
    fn is_running(&self) -> bool {
        false
    }
    fn release(&self, _: &ReleaseAuthority) -> std::result::Result<(), HelperError> {
        Err(HelperError::Release)
    }
}

impl LockHost for IsolatedPorts {
    fn ensure_restore_run_once(&self) -> bool {
        true
    }
    fn vpn_installed(&self) -> Option<String> {
        None
    }
    fn vpn_connected(&self) -> bool {
        false
    }
    fn vpn_begin(&self, _: u64, _: u64, _: Duration) -> bool {
        false
    }
    fn vpn_launch(&self, _: u64, _: u64) -> std::result::Result<String, String> {
        Err("VPN unavailable in isolated browser test".into())
    }
    fn vpn_end(&self) {}

    fn preflight_apps(&self) -> fp_lockdown::process_guard::PreflightApps {
        Default::default()
    }
    fn recover_on_start(&self) -> RecoverReport {
        RecoverReport {
            restored_something: false,
            clean: true,
        }
    }
    fn lock(&self, _: LockOptions) -> std::result::Result<(), LockError> {
        Err(LockError::KeyboardHookRefused)
    }
    fn unlock(&self, _: ReleaseAuthority) {
        panic!("the browser smoke must not unlock")
    }
    fn is_locked(&self) -> bool {
        false
    }
    fn status(&self) -> LockStatus {
        LockStatus {
            locked: false,
            previewing: false,
            summary: "smoke-only".into(),
            blocking: None,
            lock_mode: None,
            machine_policy_applied: false,
            restore_pending: false,
        }
    }
    fn polite_prepare(&self, _: PreLockChoice, _: &[AppInWay]) {}
    fn polite_reset(&self) {}
    fn apps_in_the_way(&self) -> Vec<AppInWay> {
        Vec::new()
    }
    fn quit_apps(&self, _: Duration) -> Vec<String> {
        Vec::new()
    }
    fn teacher_allowed(&self, _: Vec<String>, _: bool) -> bool {
        false
    }
    fn restart_reporting(&self) {}
    fn request_check(&self) {}
    fn check_summary(&self) -> String {
        "smoke-only".into()
    }
    fn clear_clipboard(&self) {}
    fn set_reload_allowed(&self, _: bool, _: LockOptions) {}
    fn close_blocked_now(&self) {}
    fn start_preview(&self) -> bool {
        false
    }
    fn stop_preview(&self) {}
    fn is_previewing(&self) -> bool {
        false
    }
}

impl PendingLeaveStore for IsolatedPorts {
    fn load(&mut self) -> std::result::Result<Vec<PendingLeave>, StoreError> {
        Ok(self.data.lock().unwrap().pending.clone())
    }
    fn compare_and_store(
        &mut self,
        expected: &[PendingLeave],
        replacement: &[PendingLeave],
    ) -> std::result::Result<(), StoreError> {
        let mut data = self.data.lock().unwrap();
        if data.pending != expected {
            return Err(StoreError::Conflict);
        }
        data.pending = replacement.into();
        Ok(())
    }
}

impl outbox::Store for IsolatedPorts {
    fn load(&mut self) -> std::result::Result<outbox::Snapshot, outbox::Error> {
        Ok(self.data.lock().unwrap().outbox.clone())
    }
    fn compare_and_store(
        &mut self,
        expected: &outbox::Snapshot,
        replacement: &outbox::Snapshot,
    ) -> std::result::Result<(), outbox::Error> {
        let mut data = self.data.lock().unwrap();
        if &data.outbox != expected {
            return Err(outbox::Error::Conflict);
        }
        data.outbox = replacement.clone();
        Ok(())
    }
}

impl NativeLockStore for IsolatedPorts {
    fn load(&mut self) -> std::result::Result<Option<NativeLockState>, NativeError> {
        Ok(self.data.lock().unwrap().native.clone())
    }
    fn save(&mut self, state: NativeLockState) -> std::result::Result<(), NativeError> {
        self.data.lock().unwrap().native = Some(state);
        Ok(())
    }
}

impl Stores for IsolatedPorts {
    fn drafts(&self) -> io::Result<Box<dyn fp_core::draft::Store>> {
        Err(io::Error::other("draft storage not used by browser smoke"))
    }
    fn pending_leaves(&self) -> io::Result<Box<dyn PendingLeaveStore + Send>> {
        Ok(Box::new(self.clone()))
    }
    fn outbox(&self) -> io::Result<Box<dyn outbox::Store + Send>> {
        Ok(Box::new(self.clone()))
    }
    fn native_lock(&self) -> io::Result<Box<dyn NativeLockStore + Send>> {
        Ok(Box::new(self.clone()))
    }
    fn clear_native_lock(&self) -> io::Result<()> {
        self.data.lock().unwrap().native = None;
        Ok(())
    }
}

#[test]
fn real_host_drives_webview_start_navigation_home_and_parked_reuse() {
    // Starts a full WebView2 browser: never alongside another native browser test.
    let _browser = crate::native_test_lock::acquire();
    let mut version = PWSTR::null();
    let available =
        unsafe { GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version) };
    let _version = CoTaskMemPWSTR::from(version);
    if available.is_err() && std::env::var_os("FAIRPLAY_REQUIRE_WEBVIEW2").is_none() {
        return;
    }
    available.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let server_stop = stop.clone();
    let server = std::thread::spawn(move || {
        while !server_stop.load(Ordering::Acquire) {
            if let Ok((mut stream, _)) = listener.accept() {
                stream.set_nonblocking(false).unwrap();
                let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
                let _ = stream.read(&mut [0; 4096]);
                let page =
                    "<!doctype html><title>FairPlay smoke page</title><p>Host integration</p>";
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    page.len(),
                    page
                );
            } else {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    });
    let raw = serde_json::json!({
        "ServerUrl": "https://exam.invalid",
        "AppKey": "shell-smoke-key-0123456789-0123456789",
        "Pins": ["lrzsBiZJdvN0YHeazyjFp8/oo8Cq4RqP/O4FwL3fCMY="],
        "RequireSignedVerdicts": true,
        "NativeExitPublicKey": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        "NativeLockSigningPublicKey": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        "WatchdogSha256": "0".repeat(64)
    })
    .to_string();
    let config = Arc::new(AppConfig::release(Some(&raw)).unwrap());
    let isolated = IsolatedPorts::new();
    let queue = CommandQueue::default();
    let host = Arc::new(Host::start(
        isolated.ports(),
        config,
        command_sink(queue.clone()),
    ));
    let brain = Box::new(ApplicationBrain::new(
        host,
        queue,
        "https://exam.invalid".into(),
    ));
    let thread = unsafe { windows::Win32::System::Threading::GetCurrentThreadId() };
    let (cancel, expired) = std::sync::mpsc::channel();
    let timeout = std::thread::spawn(move || {
        if expired.recv_timeout(Duration::from_secs(60)).is_err() {
            unsafe {
                let _ = PostThreadMessageW(
                    thread,
                    WM_QUIT,
                    windows::Win32::Foundation::WPARAM(1),
                    windows::Win32::Foundation::LPARAM(0),
                );
            }
        }
    });
    let outcome = execute_with_brain(
        Some(format!("http://127.0.0.1:{port}/")),
        None,
        None,
        false,
        brain,
    );
    let _ = cancel.send(());
    let _ = timeout.join();
    stop.store(true, Ordering::Release);
    let _ = server.join();
    assert_eq!(outcome.unwrap(), 0);
    assert!(isolated.data.lock().unwrap().native.is_none());
}

#[test]
fn message_pump_failure_requests_window_shutdown_and_returns_to_cleanup() {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
    let _apartment = Apartment;
    let shell = Shell::native_owner(make_brain()).unwrap();
    let requested = std::cell::Cell::new(0);
    run_message_loop(&shell, |_| {
        requested.set(requested.get() + 1);
        Err(Error::from(E_FAIL))
    });
    assert_eq!(requested.get(), 1);
    assert_ne!(shell.result(), 0);
    shell.close_everything();
    assert!(shell.lifecycle_settled());
    let mut message = MSG::default();
    unsafe {
        assert!(!IsWindow(Some(shell.hwnd)).as_bool());
        while PeekMessageW(&mut message, None, WM_QUIT, WM_QUIT, PM_REMOVE).as_bool() {}
    }
    assert_ne!(shell.result(), 0);
}

#[test]
fn startup_failure_without_browser_work_closes_window_and_preserves_failure() {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
    let _apartment = Apartment;
    let shell = Shell::native_owner(make_brain()).unwrap();
    shell.fail(Error::from(E_FAIL));
    let deadline = Instant::now() + Duration::from_secs(5);
    let timed_out = std::cell::Cell::new(false);
    run_message_loop(&shell, |message| {
        loop {
            if Instant::now() >= deadline {
                timed_out.set(true);
                return Err(Error::from(E_FAIL));
            }
            if unsafe { PeekMessageW(message, None, 0, 0, PM_REMOVE).as_bool() } {
                return Ok(message.message != WM_QUIT);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    });
    assert!(!timed_out.get(), "startup failure did not close its window");
    assert_ne!(shell.result(), 0);
    assert!(shell.lifecycle_settled());
    unsafe {
        assert!(!IsWindow(Some(shell.hwnd)).as_bool());
    }
}
