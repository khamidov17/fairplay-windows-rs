//! What the platform supplies. The app never touches Win32, the network or the disk except through these
//! traits; `win.rs` implements them over `fp-windows`/`fp-lockdown`, `testkit.rs` fakes them.

use fp_core::connect::session::PendingLeaveStore;
use fp_core::crypto::device::DeviceKey;
use fp_core::http::{ApiRequest, ApiResponse};
use fp_core::native_lock::NativeLockStore;
use fp_core::outbox;
use fp_core::process_consent::PreLockChoice;
use fp_lockdown::lockdown::{LockError, LockOptions, LockStatus};
use fp_lockdown::polite::AppInWay;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

/// Why a request produced no HTTP answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetFailure {
    Timeout,
    Unreachable,
    /// TLS identity, trust or pin refused: never retried as plain text.
    Tls,
    Cancelled,
    /// The request itself was refused (bad target, too large).
    Refused,
}

/// HTTPS to the FairPlay server, pinned, with the system proxy. Plain HTTP only for loopback in a
/// development build. One call blocks until the answer, the timeout or a failure; the `Host` runs it on a
/// worker thread, never on the UI thread.
pub trait ApiTransport: Send + Sync {
    fn execute(&self, request: ApiRequest) -> Result<ApiResponse, NetFailure>;
    fn cancel_all(&self);
}

/// Time. `mono` counts sleep and never goes back; `wall_ms` is the PC's clock; `server_ms` is the PC clock
/// corrected by the `Date` headers the server answered with (used to sign requests).
pub trait Clock: Send + Sync {
    fn mono(&self) -> Duration;
    fn wall_ms(&self) -> i64;
    fn server_ms(&self) -> i64;
    fn observe_server(&self, date: SystemTime, local: SystemTime, tick: Instant);
    /// True when the PC clock is far from the server's (a `client_clock_skew` event is raised).
    fn skew_seconds(&self) -> Option<i64>;
}

/// The result of `recover_on_start`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecoverReport {
    pub restored_something: bool,
    pub clean: bool,
}

/// Why a release was authorised. Only the app can build one (private field); `LockHost::unlock` needs it, so
/// no component can unlock the PC by cleanup or by accident.
#[derive(Debug)]
pub struct ReleaseAuthority {
    reason: &'static str,
}

impl ReleaseAuthority {
    pub(crate) fn new(reason: &'static str) -> Self {
        Self { reason }
    }

    pub fn reason(&self) -> &'static str {
        self.reason
    }
}

/// The exam lockdown (`fp_lockdown::Lockdown` on Windows).
pub trait LockHost: Send + Sync {
    /// At every launch before anything locks.
    fn recover_on_start(&self) -> RecoverReport;
    fn ensure_restore_run_once(&self) -> bool;
    fn lock(&self, options: LockOptions) -> Result<(), LockError>;
    fn lock_with_generation(
        &self,
        options: LockOptions,
        _generation: u64,
    ) -> Result<(), LockError> {
        self.lock(options)
    }
    /// True when this process can show the exam on the screen the lock needs (the separate exam desktop), or
    /// when no separate screen is required. Asked before anything is closed, asked or locked; when it is false
    /// the exam is refused at once (Mac: a lock that cannot be confirmed is not kept).
    fn exam_screen_ready(&self) -> bool {
        true
    }
    /// Take the lock off. Only an authorised release; the real adapter never unlocks from `Drop`.
    fn unlock(&self, authority: ReleaseAuthority);
    fn is_locked(&self) -> bool;
    fn status(&self) -> LockStatus;
    /// `ClosePolicy::Polite` plus the student's answer, before `lock`.
    fn polite_prepare(&self, choice: PreLockChoice, listed: &[AppInWay]);
    fn polite_reset(&self);
    fn apps_in_the_way(&self) -> Vec<AppInWay>;
    fn preflight_apps(&self) -> fp_lockdown::process_guard::PreflightApps;
    fn quit_apps(&self, total: Duration) -> Vec<String>;
    fn teacher_allowed(&self, names: Vec<String>, locked: bool) -> bool;
    fn restart_reporting(&self);
    fn request_check(&self);
    fn check_summary(&self) -> String;
    fn clear_clipboard(&self);
    fn set_reload_allowed(&self, allowed: bool, options: LockOptions);
    fn close_blocked_now(&self);
    fn start_preview(&self) -> bool;
    fn stop_preview(&self);
    fn is_previewing(&self) -> bool;
    fn vpn_installed(&self) -> Option<String>;
    fn vpn_connected(&self) -> bool;
    fn vpn_begin(&self, generation: u64, window: u64, duration: Duration) -> bool;
    fn vpn_launch(&self, generation: u64, window: u64) -> Result<String, String>;
    fn vpn_end(&self);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelperError {
    /// The pinned helper is missing, changed, or did not answer ready in time.
    NotReady,
    Release,
}

/// The trusted helper (the watchdog). `start` returns only after the helper reported ready bound to this
/// process; lockdown effects begin after that and never before.
pub trait HelperHost: Send + Sync {
    fn start(&self, lock_generation: u64) -> Result<(), HelperError>;
    fn is_running(&self) -> bool;
    fn arm_restart(&self, mode: fp_core::watchdog::RestartMode) -> Result<(), HelperError>;
    fn disarm_restart(&self) -> Result<(), HelperError>;
    /// The authorised clean release: the helper exits without restoring or relaunching.
    fn release(&self, authority: &ReleaseAuthority) -> Result<(), HelperError>;
}

/// This PC's identity.
pub trait DeviceIdentity: Send + Sync {
    fn device_id(&self) -> String;
    /// The hardware-bound signing key, when the PC has one.
    fn key(&self) -> Option<&dyn DeviceKey>;
}

/// Small named files in the FairPlay data folder (markers, the leave marker, the top-sites list). Written
/// by write-then-rename on Windows.
pub trait StateStore: Send + Sync {
    fn read(&self, name: &str) -> io::Result<Option<Vec<u8>>>;
    fn write(&self, name: &str, bytes: &[u8]) -> io::Result<()>;
    fn remove(&self, name: &str) -> io::Result<()>;
    fn path(&self, name: &str) -> PathBuf;
}

/// Facts about this PC the app needs outside the lock.
pub trait SystemHost: Send + Sync {
    fn local_day(&self) -> Option<String>;
    fn network_snapshot(&self) -> Result<fp_core::network::NetworkSnapshot, String>;
    fn diagnostics(&self) -> DeviceDiagnostics;
    fn exam_screen_test(&self) -> Option<(bool, String)>;
    fn cancel_diagnostics(&self);
    fn webview2_present(&self) -> bool;
    fn battery_reading(&self) -> Option<fp_core::battery::Reading>;
    fn battery_percent(&self) -> Option<u8> {
        self.battery_reading().map(|reading| reading.percent)
    }
    /// Number of displays, mirrored, remote session, on the console session.
    fn displays(&self) -> DisplayFacts;
    fn downloads_folder(&self) -> PathBuf;
    /// The folder is on a junction or reparse point (the download folder check).
    fn is_junction(&self, path: &std::path::Path) -> bool;
    /// The process id of this app and an unpredictable machine fingerprint for the native-browser identity.
    fn boot_session(&self) -> Option<String>;
    fn process_identity(&self) -> Option<SystemProcessIdentity>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceDiagnostics {
    pub windows: Option<(u32, u32)>,
    pub vm: Result<Option<String>, String>,
    pub ime: Option<String>,
    pub vpn: Option<String>,
    pub free_bytes: Option<u64>,
    pub plugged: bool,
    pub machine_policy: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemProcessIdentity {
    pub pid: u32,
    pub creation_ticks: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DisplayFacts {
    pub count: usize,
    pub mirrored: bool,
    pub remote: bool,
    pub console: bool,
}

/// What the stores need to be: durable, owner-only, compare-and-store (see `docs/native-store.md`,
/// `docs/pending-store.md`, `docs/outbox-round-6.md`).
pub trait Stores: Send + Sync {
    fn drafts(&self) -> io::Result<Box<dyn fp_core::draft::Store>>;
    fn pending_leaves(&self) -> Result<Box<dyn PendingLeaveStore + Send>, io::Error>;
    fn outbox(&self) -> Result<Box<dyn outbox::Store + Send>, io::Error>;
    fn native_lock(&self) -> Result<Box<dyn NativeLockStore + Send>, io::Error>;
    /// Delete the saved native lock record (both copies, then verify it is gone). Called only after an
    /// authorised native release, or for a lock that never began; never while the PC is locked.
    fn clear_native_lock(&self) -> Result<(), io::Error>;
}

/// The updater (`fp_update`). Blocking calls run on a worker thread. The Windows implementation is
/// `win::WindowsUpdater`; tests fake it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateCheck {
    /// Nothing to install; the text says why (up to date, refused, no answer ...) for the diagnostic log.
    NoUpdate(String),
    Available(fp_update::check::Found),
    Manual {
        version: String,
        url: String,
        sha256: Option<String>,
    },
}

pub trait UpdateHost: Send + Sync {
    fn layout(&self) -> fp_update::paths::Layout;
    fn refresh_registration(&self) -> Result<(), String>;
    fn check(
        &self,
        context: fp_core::update::UpdateContext,
        keep_going: &(dyn Fn() -> bool + Sync),
    ) -> Result<UpdateCheck, String>;
    fn stage(
        &self,
        found: &fp_update::check::Found,
        context: fp_core::update::UpdateContext,
        keep_going: &(dyn Fn() -> bool + Sync),
        progress: &(dyn Fn(u64, u64) + Sync),
    ) -> Result<String, String>;
    /// Journal the intent and start the helper; the caller quits right after `Ok`.
    fn begin_apply(
        &self,
        version: &str,
        context: fp_core::update::UpdateContext,
    ) -> Result<(), String>;
    fn begin_rollback(&self) -> Result<(), String>;
    fn begin_recovery(&self) -> Result<(), String>;
}

/// Everything the app is given at start.
#[derive(Clone)]
pub struct Ports {
    pub transport: Arc<dyn ApiTransport>,
    pub clock: Arc<dyn Clock>,
    pub lock: Arc<dyn LockHost>,
    pub helper: Arc<dyn HelperHost>,
    pub identity: Arc<dyn DeviceIdentity>,
    pub state: Arc<dyn StateStore>,
    pub system: Arc<dyn SystemHost>,
    pub stores: Arc<dyn Stores>,
    /// The updater of an installed copy; `None` for a portable copy (nothing is checked or applied).
    pub update: Option<Arc<dyn UpdateHost>>,
}

pub(crate) struct BoxedPending(pub Box<dyn PendingLeaveStore + Send>);

impl PendingLeaveStore for BoxedPending {
    fn load(
        &mut self,
    ) -> Result<Vec<fp_core::connect::wire::PendingLeave>, fp_core::connect::session::StoreError>
    {
        self.0.load()
    }
    fn compare_and_store(
        &mut self,
        expected: &[fp_core::connect::wire::PendingLeave],
        replacement: &[fp_core::connect::wire::PendingLeave],
    ) -> Result<(), fp_core::connect::session::StoreError> {
        self.0.compare_and_store(expected, replacement)
    }
}

pub(crate) struct BoxedOutbox(pub Box<dyn outbox::Store + Send>);

impl outbox::Store for BoxedOutbox {
    fn load(&mut self) -> Result<outbox::Snapshot, outbox::Error> {
        self.0.load()
    }
    fn compare_and_store(
        &mut self,
        expected: &outbox::Snapshot,
        replacement: &outbox::Snapshot,
    ) -> Result<(), outbox::Error> {
        self.0.compare_and_store(expected, replacement)
    }
}

pub(crate) struct BoxedNative(pub Box<dyn NativeLockStore + Send>);

impl NativeLockStore for BoxedNative {
    fn load(
        &mut self,
    ) -> Result<Option<fp_core::native_lock::NativeLockState>, fp_core::native_lock::StoreError>
    {
        self.0.load()
    }
    fn save(
        &mut self,
        state: fp_core::native_lock::NativeLockState,
    ) -> Result<(), fp_core::native_lock::StoreError> {
        self.0.save(state)
    }
}
