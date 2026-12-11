//! The one API the shell calls: [`Lockdown::lock`] and [`Lockdown::unlock`], plus status, events
//! and recovery on start (C# `Lockdown`). Defences, in the order they are taken:
//!
//! 1. A session-wide keyboard hook swallows escape shortcuts. `lock` refuses to start without it.
//! 2. The exam desktop host is told the exam is locked (it pulls the screen back if anything
//!    switches it to another desktop).
//! 3. HKCU policy journal (Task Manager, Win keys, lock, Game Bar, clipboard, toasts), the
//!    accessibility hotkeys and, when elevated, the machine policy: journaled before every
//!    change, restored on unlock, by the watchdog and at the next launch.
//! 4. Full-screen topmost window covering every monitor + capture exclusion, kept in front every
//!    300 ms by the foreground guard.
//! 5. The shell guard (taskbar, overlays, virtual desktops, foreign windows).
//! 6. At lock and every 3 s: VM, extra/mirrored displays, remote session, hook health, input
//!    method, input desktop and blocked processes. The pure decision is `fp_core::checks::evaluate`.
//!
//! Threads: the keyboard pump (20 ms), the clipboard poll (200 ms) and the check loop (3 s, or
//! sooner when a closing app exits) run only while locked. Every callback the lock calls
//! ([`Callbacks`], [`LockSurface`]) must be cheap and non-blocking; the shell posts to its UI
//! thread inside them.

use crate::clipboard::ClipboardGuard;
use crate::events::{self, EventSink, LogSink};
use crate::foreground::{ForegroundCore, ForegroundGuard, VpnFront};
use crate::hider::HiddenApps;
use crate::polite::PoliteLock;
use crate::ports::*;
use crate::process_guard::ProcessGuard;
use crate::restore::{RestoreOutcome, Restorer};
use crate::shell_guard::{ShellGuard, ShellGuardMode, ShellGuardParts};
use fp_core::checks::{self, CheckFacts};
use fp_core::input::{AccessibilityTool, Modifiers, Reload};
use fp_core::input_session::{HookPolicy, KeyboardEvent};
use std::collections::HashSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// The summary reported until the first check cycle finishes (counts as blocking).
pub const PENDING_SUMMARY: &str = "pending=1,blk=1";
/// Regular period of the check loop.
pub const CHECK_PERIOD_MS: u64 = 3000;
const PUMP_PERIOD: Duration = Duration::from_millis(20);
const CLIPBOARD_PERIOD: Duration = Duration::from_millis(200);
/// How often the keyboard hook is probed while locked. An unhealthy probe covers the screen at once.
pub const HOOK_WATCH_PERIOD: Duration = Duration::from_secs(1);
/// What the cover says while the keyboard protection is being restored.
pub const HOOK_COVER_TEXT: &str = "Keyboard protection is being restored. Please wait.";

/// What the shell decides per lock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LockOptions {
    /// The exam allows in-app copy/paste (the clipboard is then left alone).
    pub allow_copy_paste: bool,
    /// The native lock (keyboard policy for reload shortcuts).
    pub native_lock: bool,
    pub reload_allowed: bool,
}

/// Fixed for the life of the process.
#[derive(Clone, Debug)]
pub struct LockdownConfig {
    /// `%LOCALAPPDATA%\FairPlay`: where the journals live (shared with the watchdog).
    pub state_dir: PathBuf,
    /// DEV builds only: a VM does not block.
    pub allow_vm_for_dev: bool,
    /// The exam must run on the separate exam desktop.
    pub require_separate_desktop: bool,
    /// Extra always-kept process names (DEV builds keep the developer's own tools).
    pub extra_keep: Vec<String>,
}

/// Why `lock` did not lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockError {
    /// Windows refused the keyboard hook (`tap_unavailable` was raised). Nothing was changed.
    KeyboardHookRefused,
    InvalidGeneration,
    RecoveryMarkerUnavailable,
    PreviousWorkersRunning,
    RestorationIncomplete,
}

/// Which lock mode is in force.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockMode {
    SeparateDesktop,
    NormalDesktop,
}

/// The state the shell shows and sends in signed beats.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockStatus {
    pub locked: bool,
    pub previewing: bool,
    /// e.g. `vm=0,disp=1,mir=0,console=1,tap=1,inp=1,proc=0,...`; [`PENDING_SUMMARY`] before the
    /// first cycle finishes.
    pub summary: String,
    /// The blocking screen's text, when one is up.
    pub blocking: Option<String>,
    pub lock_mode: Option<LockMode>,
    pub machine_policy_applied: bool,
    /// The last unlock could not restore everything; the rest stays journaled and is retried by
    /// [`Lockdown::recover_on_start`] and the watchdog.
    pub restore_pending: bool,
}

/// What the shell hands the lock.
#[derive(Clone)]
pub struct Callbacks {
    /// `(type, detail)` integrity events (see [`crate::events`]).
    pub on_event: EventSink,
    /// The invigilator's emergency exit (Ctrl+Alt+E).
    pub on_emergency_exit: Arc<dyn Fn() + Send + Sync>,
    /// The native lock's reload shortcut was pressed (only when `native_lock` and `reload_allowed`).
    pub on_reload: Arc<dyn Fn(Reload) + Send + Sync>,
    /// Diagnostic log lines.
    pub log: LogSink,
}

/// Every OS dependency of the lock (see [`crate::ports`]).
#[derive(Clone)]
pub struct Ports {
    pub surface: Arc<dyn LockSurface>,
    pub desktop: Arc<dyn DesktopHost>,
    pub procs: Arc<dyn ProcessHost>,
    pub rules: Arc<dyn ProcessRules>,
    pub clock: Arc<dyn Clock>,
    pub probe: Arc<dyn SystemProbe>,
    pub keyboard: Arc<dyn KeyboardFactory>,
    pub mouse: Arc<dyn MouseFactory>,
    pub clipboard: Arc<dyn ClipboardHost>,
    pub capture: Arc<dyn CaptureHost>,
    pub input_language: Arc<dyn InputLanguageHost>,
    pub accessibility: Arc<dyn AccessibilityLauncherHost>,
    pub registry: Arc<dyn RegistryPolicy>,
    pub settings: Arc<dyn SystemSettings>,
    pub exam_desktop: Arc<dyn ExamDesktopLink>,
}

/// The apps the teacher allowed for this exam (the lock never closes them). Belongs to one exam:
/// cleared on unlock. Names are the normalized process names `ProcessRules` expects.
#[derive(Debug, Default)]
pub struct TeacherAllowed {
    names: Mutex<Vec<String>>,
}

impl TeacherAllowed {
    pub fn current(&self) -> Vec<String> {
        self.names.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Replace the list. While locked, a non-empty list cannot be replaced (the teacher's choice
    /// for this exam is fixed once the lock holds). Returns whether the list was accepted.
    pub fn update(&self, names: Vec<String>, locked: bool) -> bool {
        let mut current = self.names.lock().unwrap_or_else(|e| e.into_inner());
        if locked && !current.is_empty() {
            return false;
        }
        *current = names;
        true
    }

    pub fn clear(&self) {
        self.names.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// A wake-up for a worker thread.
#[derive(Default)]
struct Signal {
    pending: Mutex<bool>,
    cv: Condvar,
}

impl Signal {
    fn notify(&self) {
        *self.pending.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.cv.notify_all();
    }

    /// Wait for a notification or the timeout. True when notified.
    fn wait(&self, timeout: Duration) -> bool {
        let guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let (mut guard, _) = self
            .cv
            .wait_timeout_while(guard, timeout, |pending| !*pending)
            .unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *guard)
    }
}

struct Worker {
    stop: Arc<AtomicBool>,
    signal: Arc<Signal>,
    done: Receiver<()>,
    handle: Option<JoinHandle<()>>,
}

impl Worker {
    fn spawn(
        name: &str,
        workers: &crate::workers::Workers,
        body: impl FnOnce(&AtomicBool, &Signal) + Send + 'static,
    ) -> Option<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let signal = Arc::new(Signal::default());
        let (tx, done) = mpsc::channel();
        let (s, g) = (stop.clone(), signal.clone());
        let running = workers.begin();
        let handle = thread::Builder::new()
            .name(format!("FairPlay {name}"))
            .spawn(move || {
                let _running = running;
                let _ = catch_unwind(AssertUnwindSafe(|| body(&s, &g)));
                let _ = tx.send(());
            })
            .ok()?;
        Some(Self {
            stop,
            signal,
            done,
            handle: Some(handle),
        })
    }

    /// Ask the thread to end and wait up to `wait` for it. A thread stuck in a Win32 call is
    /// detached rather than waited for.
    fn stop(mut self, wait: Duration) {
        self.stop.store(true, Ordering::SeqCst);
        self.signal.notify();
        // Called from the worker's own thread (a callback that unlocks): never wait for itself.
        let own_thread = self
            .handle
            .as_ref()
            .is_some_and(|h| h.thread().id() == thread::current().id());
        if !own_thread
            && self.done.recv_timeout(wait).is_ok()
            && let Some(handle) = self.handle.take()
        {
            let _ = handle.join();
        }
    }
}

#[derive(Default)]
struct CheckState {
    /// Events already raised in this lock (each is raised once per lock).
    reported: HashSet<String>,
    summary: String,
    blocking: Option<String>,
    last_synthetic: u64,
    /// Development builds only: what the process guard last classified as not kept (see `run_checks`).
    last_candidates: String,
}

/// State the worker threads share.
struct Shared {
    ports: Ports,
    cfg: LockdownConfig,
    cb: Callbacks,
    polite: Arc<PoliteLock>,
    teacher: Arc<TeacherAllowed>,
    vpn: Arc<VpnFront>,
    hidden_apps: Arc<HiddenApps>,
    locked: AtomicBool,
    allow_copy_paste: AtomicBool,
    machine_policy: AtomicBool,
    on_separate_desktop: AtomicBool,
    restore_pending: AtomicBool,
    keyboard: Mutex<Option<Box<dyn KeyboardPort>>>,
    mouse: Mutex<Option<Box<dyn MousePort>>>,
    processes: Mutex<Option<Arc<ProcessGuard>>>,
    checks: Mutex<CheckState>,
    // 0 = idle, 1 = a check cycle is running. Flipped atomically so a timer tick and a UI call
    // (close_blocked_now) can never both run a cycle at once.
    check_running: AtomicU32,
    // 1 = a check was requested while one was running: run once more when it ends.
    check_again: AtomicU32,
    // Emitted once per lock (touched only inside a check cycle, which is serialised).
    tap_reinstall_reported: AtomicBool,
    // 1 = restart_reporting asked the cycle to forget the tap report.
    reset_tap_report: AtomicU32,
    next_wake_ms: AtomicU64,
    // The hook watch covered the screen after an unhealthy probe and has not seen a healthy one since.
    hook_cover: AtomicBool,
    // The first watch tick of a lock only sends a probe (a new hook has seen none yet).
    hook_primed: AtomicBool,
    check_signal: Mutex<Option<Arc<Signal>>>,
    workers: crate::workers::Workers,
}

/// Parts that only the controlling thread touches.
#[derive(Default)]
struct Control {
    generation: u64,
    foreground: Option<ForegroundGuard>,
    shell: Option<ShellGuard>,
    pump: Option<Worker>,
    hook_watch: Option<Worker>,
    clipboard: Option<Worker>,
    checker: Option<Worker>,
    preview: Option<Preview>,
    retired_keyboard: Option<Box<dyn KeyboardPort>>,
    retired_mouse: Option<Box<dyn MousePort>>,
}

struct Preview {
    foreground: ForegroundGuard,
    shell: ShellGuard,
    pump: Option<Worker>,
}

pub struct Lockdown {
    shared: Arc<Shared>,
    control: Mutex<Control>,
}

impl Lockdown {
    pub fn new(ports: Ports, cfg: LockdownConfig, cb: Callbacks) -> Self {
        let shared = Arc::new(Shared {
            ports,
            cfg,
            cb,
            polite: Arc::new(PoliteLock::new()),
            teacher: Arc::new(TeacherAllowed::default()),
            vpn: Arc::new(VpnFront::new()),
            hidden_apps: Arc::new(HiddenApps::new()),
            locked: AtomicBool::new(false),
            allow_copy_paste: AtomicBool::new(false),
            machine_policy: AtomicBool::new(false),
            on_separate_desktop: AtomicBool::new(false),
            restore_pending: AtomicBool::new(false),
            keyboard: Mutex::new(None),
            mouse: Mutex::new(None),
            processes: Mutex::new(None),
            checks: Mutex::new(CheckState::default()),
            check_running: AtomicU32::new(0),
            check_again: AtomicU32::new(0),
            tap_reinstall_reported: AtomicBool::new(false),
            reset_tap_report: AtomicU32::new(0),
            next_wake_ms: AtomicU64::new(0),
            hook_cover: AtomicBool::new(false),
            hook_primed: AtomicBool::new(false),
            check_signal: Mutex::new(None),
            workers: crate::workers::Workers::default(),
        });
        Self {
            shared,
            control: Mutex::new(Control::default()),
        }
    }

    fn control(&self) -> MutexGuard<'_, Control> {
        self.control.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The close policy and the student's consent. Default DKU: the lock behaves exactly as
    /// before; a connected exam sets Polite and records the answer before [`Lockdown::lock`].
    pub fn polite(&self) -> &Arc<PoliteLock> {
        &self.shared.polite
    }

    /// The apps the teacher allowed for this exam.
    pub fn teacher_allowed(&self) -> &Arc<TeacherAllowed> {
        &self.shared.teacher
    }

    /// The one exception to "nothing else in front": the VPN client while the native lock's VPN
    /// window is open.
    pub fn vpn_front(&self) -> &Arc<VpnFront> {
        &self.shared.vpn
    }

    pub fn is_locked(&self) -> bool {
        self.shared.locked.load(Ordering::SeqCst)
    }

    pub fn is_previewing(&self) -> bool {
        self.control().preview.is_some()
    }

    /// Short summary for signed beats.
    pub fn check_summary(&self) -> String {
        self.shared.state().summary.clone()
    }

    pub fn status(&self) -> LockStatus {
        let control = self.control();
        let locked = self.is_locked();
        let state = self.shared.state();
        LockStatus {
            locked,
            previewing: control.preview.is_some(),
            summary: state.summary.clone(),
            blocking: state.blocking.clone(),
            lock_mode: locked.then(|| {
                if self.shared.on_separate_desktop.load(Ordering::SeqCst) {
                    LockMode::SeparateDesktop
                } else {
                    LockMode::NormalDesktop
                }
            }),
            machine_policy_applied: self.shared.machine_policy.load(Ordering::SeqCst),
            restore_pending: self.shared.restore_pending.load(Ordering::SeqCst),
        }
    }

    /// Empties the clipboard once, at once (native browser: leaving the exam tab for a reference
    /// tab).
    pub fn clear_clipboard(&self) {
        if self.is_locked() {
            let mut guard = ClipboardGuard::new(
                self.shared.ports.clipboard.clone(),
                self.shared.ports.clock.clone(),
                self.shared.cb.on_event.clone(),
            );
            guard.clear_now();
        }
    }

    /// Change the keyboard policy of a running lock (the native lock's reload permission).
    pub fn set_reload_allowed(&self, allowed: bool, options: LockOptions) {
        if let Some(keyboard) = self.shared.keyboard_lock().as_ref() {
            keyboard.set_policy(hook_policy(LockOptions {
                reload_allowed: allowed,
                ..options
            }));
        }
    }

    /// Take the lock. Everything is journaled before it changes and restored by
    /// [`Lockdown::unlock`]. A running device-test preview is replaced.
    pub fn lock(&self, options: LockOptions) -> Result<(), LockError> {
        self.lock_inner(options, None)
    }

    pub fn lock_with_generation(
        &self,
        options: LockOptions,
        generation: u64,
    ) -> Result<(), LockError> {
        self.lock_inner(options, Some(generation))
    }

    fn lock_inner(&self, options: LockOptions, generation: Option<u64>) -> Result<(), LockError> {
        let mut control = self.control();
        if self.is_locked() {
            return if generation.is_none_or(|value| value == control.generation) {
                Ok(())
            } else {
                Err(LockError::InvalidGeneration)
            };
        }
        let generation = generation
            .or_else(|| control.generation.checked_add(1))
            .filter(|value| *value > control.generation)
            .ok_or(LockError::InvalidGeneration)?;
        self.stop_preview_held(&mut control);
        let s = &self.shared;
        self.ensure_workers_stopped(&mut control)?;

        let keyboard = match s.ports.keyboard.start(hook_policy(options)) {
            Ok(keyboard) => keyboard,
            Err(_) => {
                s.event(events::TAP_UNAVAILABLE, "keyboard hook refused by Windows");
                return Err(LockError::KeyboardHookRefused);
            }
        };
        *s.keyboard_lock() = Some(keyboard);
        control.generation = generation;

        s.locked.store(true, Ordering::SeqCst);
        s.ports.exam_desktop.set_locked(true); // the desktop host pulls the screen back while set
        s.allow_copy_paste
            .store(options.allow_copy_paste, Ordering::SeqCst);
        s.tap_reinstall_reported.store(false, Ordering::SeqCst);
        s.hook_cover.store(false, Ordering::SeqCst);
        s.hook_primed.store(false, Ordering::SeqCst);
        s.next_wake_ms.store(0, Ordering::SeqCst);
        // Until the first check cycle finishes (it runs on its own thread) the beat must not
        // carry an empty or previous-lock summary: say "pending" and count it as blocking.
        *s.state() = CheckState {
            summary: PENDING_SUMMARY.into(),
            ..CheckState::default()
        };

        // Injected-mouse detection (remote-control tools / scripts). Advisory: unlike the
        // keyboard hook, a missing mouse hook does not fail the lock.
        *s.mouse_lock() = s.ports.mouse.start();

        s.event(events::LOCK_STARTED, "");
        if let Err(error) = s.ports.registry.apply_generation(generation) {
            s.log("lock", &format!("policy apply failed: {error}"));
        }
        s.ports.settings.disable_accessibility_hotkeys(); // restored by restore_all
        let elevated = s.ports.settings.apply_machine_policy(); // only when elevated; restored too
        s.machine_policy.store(elevated, Ordering::SeqCst);

        // One-off integrity facts at lock (SEB-inspired).
        s.report_lock_facts();
        s.log("lock", "step: lock facts reported");

        let teacher = s.teacher.clone();
        let guard = Arc::new(ProcessGuard::new(
            s.ports.procs.clone(),
            s.ports.desktop.clone(),
            s.ports.rules.clone(),
            s.polite.clone(),
            s.ports.clock.clone(),
            s.cb.on_event.clone(),
            s.hidden_apps.clone(),
            s.cfg.extra_keep.clone(),
            Arc::new(move || teacher.current()),
        ));
        *s.processes_lock() = Some(guard);
        s.log("lock", "step: process guard created");

        let hwnd = s.ports.surface.window_handle();
        s.log("lock", "step: window handle read");
        let sweep_soon = Arc::new(AtomicBool::new(false));
        let foreground = {
            let ev = s.cb.on_event.clone();
            let flag = sweep_soon.clone();
            ForegroundGuard::new(ForegroundCore::new(
                s.ports.desktop.clone(),
                s.ports.clock.clone(),
                s.vpn.clone(),
                hwnd,
                s.ports.procs.my_pid(),
                Box::new(move |detail| ev(events::OTHER_APP_FOREGROUND, detail)),
                Some(Box::new(move || flag.store(true, Ordering::Release))),
            ))
            .with_workers(s.workers.clone())
        };
        s.ports.surface.enter_locked_mode();
        s.log("lock", "step: window in locked mode");
        s.ports.capture.exclude(hwnd);
        s.log("lock", "step: window excluded from capture");
        foreground.bring_to_front();
        s.log("lock", "step: window brought to front");
        control.foreground = Some(foreground);
        if let Some(foreground) = control.foreground.as_mut() {
            foreground.start();
        }

        // On the separate exam desktop there is no Explorer; otherwise hide the taskbar, close
        // shell overlays, and follow virtual-desktop switches. Both refit the window to the
        // whole screen.
        let separate = s.ports.exam_desktop.is_current_process_on_exam_desktop();
        s.on_separate_desktop.store(separate, Ordering::SeqCst);
        s.event(events::CLIENT_LOCK_MODE, lock_mode_text(separate));
        let mut shell = ShellGuard::new(ShellGuardParts {
            desktop: s.ports.desktop.clone(),
            procs: s.ports.procs.clone(),
            clock: s.ports.clock.clone(),
            polite: s.polite.clone(),
            vpn: s.vpn.clone(),
            hidden_apps: s.hidden_apps.clone(),
            event: s.cb.on_event.clone(),
            log: s.cb.log.clone(),
            dir: s.cfg.state_dir.clone(),
            hwnd,
            mode: ShellGuardMode {
                explorer_present: !separate,
                passive: false,
            },
            sweep_soon,
        })
        .with_workers(s.workers.clone());
        shell.start();
        control.shell = Some(shell);

        // Unconditional wipe at lock (clears anything pre-loaded); thereafter only when the
        // clipboard actually changed, respecting allow_copy_paste.
        let mut clipboard = ClipboardGuard::new(
            s.ports.clipboard.clone(),
            s.ports.clock.clone(),
            s.cb.on_event.clone(),
        );
        clipboard.clear_now();
        let shared = self.shared.clone();
        control.clipboard = Worker::spawn("clipboard", &s.workers, move |stop, signal| {
            while !stop.load(Ordering::SeqCst) {
                if signal.wait(CLIPBOARD_PERIOD) || stop.load(Ordering::SeqCst) {
                    break;
                }
                clipboard.clear_if_changed(shared.allow_copy_paste.load(Ordering::SeqCst));
            }
        });

        let shared = self.shared.clone();
        control.pump = Worker::spawn("keyboard pump", &s.workers, move |stop, signal| {
            while !stop.load(Ordering::SeqCst) {
                shared.pump_keyboard(false);
                if signal.wait(PUMP_PERIOD) {
                    break;
                }
            }
        });

        // The keyboard hook is probed every second (the check cycle only every 3 s): an unhealthy
        // probe covers the screen at once, reinstalls the hook and reports; the cover goes only after
        // a healthy probe.
        let shared = self.shared.clone();
        control.hook_watch = Worker::spawn("keyboard watch", &s.workers, move |stop, signal| {
            while !stop.load(Ordering::SeqCst) {
                if signal.wait(HOOK_WATCH_PERIOD) || stop.load(Ordering::SeqCst) {
                    break;
                }
                shared.watch_hook();
            }
        });

        // The check loop: the first cycle at once, then every 3 s or sooner when a closing app
        // exits. A cycle reads every running exe's identity, which can take a second or two, so
        // it never runs on the caller's (UI) thread.
        let shared = self.shared.clone();
        control.checker = Worker::spawn("checks", &s.workers, move |stop, signal| {
            shared.run_checks(false);
            while !stop.load(Ordering::SeqCst) {
                let wake = shared.next_wake_ms.load(Ordering::SeqCst);
                let period = if wake == 0 {
                    CHECK_PERIOD_MS
                } else {
                    wake.clamp(50, CHECK_PERIOD_MS)
                };
                signal.wait(Duration::from_millis(period));
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                shared.run_checks(false);
            }
        });
        if let Some(worker) = control.checker.as_ref() {
            *s.check_signal_lock() = Some(worker.signal.clone());
        }
        Ok(())
    }

    /// The pre-exam lock (no attempt, its events were not sent anywhere) becomes the exam lock
    /// without unlocking: report from scratch, as if the lock had just been taken, so nothing
    /// seen during the pre-exam lock is lost to the once-per-lock de-duplication. The lock itself
    /// (hooks, window, desktop, policies, guards) is untouched.
    pub fn restart_reporting(&self) {
        if !self.is_locked() {
            return;
        }
        let s = &self.shared;
        s.state().reported.clear();
        s.reset_tap_report.store(1, Ordering::SeqCst);
        s.event(events::LOCK_STARTED, "");
        s.report_lock_facts();
        s.event(
            events::CLIENT_LOCK_MODE,
            lock_mode_text(s.on_separate_desktop.load(Ordering::SeqCst)),
        );
        self.request_check();
    }

    /// Run a check cycle soon (an app being closed exited, or its grace ended).
    pub fn request_check(&self) {
        if !self.is_locked() {
            return;
        }
        match self.shared.check_signal_lock().clone() {
            Some(signal) => signal.notify(),
            None => {
                self.shared.next_wake_ms.store(50, Ordering::SeqCst);
            }
        }
    }

    /// The student pressed "Close these apps now".
    pub fn close_blocked_now(&self) {
        if !self.is_locked() {
            return;
        }
        let guard = self.shared.processes_lock().clone();
        if let Some(guard) = guard {
            guard.sweep(true, false);
        }
        self.shared.run_checks(true);
    }

    /// The question before a polite lock: the apps the lock would close (windowed, in this
    /// session, not allowed). Works before [`Lockdown::lock`].
    pub fn apps_in_the_way(&self) -> Vec<crate::polite::AppInWay> {
        self.shared
            .process_guard()
            .apps_in_the_way(&self.shared.teacher.current())
    }

    pub fn preflight_apps(&self) -> crate::process_guard::PreflightApps {
        crate::process_guard::preflight_apps(
            &self
                .shared
                .process_guard()
                .scan(&self.shared.teacher.current()),
        )
    }

    /// The page's "quitApps" before the lock: close what the lock would close, politely, then
    /// (DKU only) by force; returns the friendly names still alive after `total`.
    pub fn quit_apps(&self, total: Duration) -> Vec<String> {
        let ms = u64::try_from(total.as_millis()).unwrap_or(u64::MAX);
        self.shared
            .process_guard()
            .quit_apps(&self.shared.teacher.current(), ms)
    }

    /// The device-test preview: the exam screen and keyboard blocking, nothing else. No
    /// policies, no machine settings, no checks, no events, no clipboard wipe, and no other app
    /// is closed or hidden. A keyboard hook Windows refuses is not an error here.
    pub fn start_preview(&self) -> bool {
        let mut control = self.control();
        let s = &self.shared;
        if self.is_locked()
            || control.preview.is_some()
            || self.ensure_workers_stopped(&mut control).is_err()
        {
            return false;
        }
        // Refused by Windows: not an error here, the preview simply has no keyboard blocking.
        *s.keyboard_lock() = s.ports.keyboard.start(HookPolicy::default()).ok();
        let hwnd = s.ports.surface.window_handle();
        let mut foreground = ForegroundGuard::new(ForegroundCore::new(
            s.ports.desktop.clone(),
            s.ports.clock.clone(),
            s.vpn.clone(),
            hwnd,
            s.ports.procs.my_pid(),
            Box::new(|_| {}),
            None,
        ))
        .with_workers(s.workers.clone());
        s.ports.surface.enter_locked_mode();
        foreground.bring_to_front();
        foreground.start();
        let mut shell = ShellGuard::new(ShellGuardParts {
            desktop: s.ports.desktop.clone(),
            procs: s.ports.procs.clone(),
            clock: s.ports.clock.clone(),
            polite: s.polite.clone(),
            vpn: s.vpn.clone(),
            hidden_apps: Arc::new(HiddenApps::new()),
            event: events::silent_sink(),
            log: s.cb.log.clone(),
            dir: s.cfg.state_dir.clone(),
            hwnd,
            mode: ShellGuardMode {
                explorer_present: !s.ports.exam_desktop.is_current_process_on_exam_desktop(),
                passive: true,
            },
            sweep_soon: Arc::new(AtomicBool::new(false)),
        })
        .with_workers(s.workers.clone());
        shell.start();
        // The preview's keyboard is drained by its own pump: only the emergency exit matters.
        let shared = self.shared.clone();
        let pump = Worker::spawn("preview keyboard", &s.workers, move |stop, signal| {
            while !stop.load(Ordering::SeqCst) {
                shared.pump_keyboard(true);
                if signal.wait(PUMP_PERIOD) {
                    break;
                }
            }
        });
        control.preview = Some(Preview {
            foreground,
            shell,
            pump,
        });
        true
    }

    /// The process is dying during a preview: put the taskbar back. Any thread; no-op when no
    /// preview runs.
    pub fn restore_taskbar_after_crash(&self) {
        if let Some(preview) = self.control().preview.as_ref() {
            preview.shell.stop_and_restore_now();
        }
    }

    /// Undo [`Lockdown::start_preview`] completely. Safe when no preview runs.
    pub fn stop_preview(&self) {
        self.stop_preview_held(&mut self.control());
    }

    fn stop_preview_held(&self, control: &mut Control) {
        let Some(mut preview) = control.preview.take() else {
            return;
        };
        preview.foreground.stop();
        preview.shell.dispose();
        if let Some(pump) = preview.pump.take() {
            pump.stop(Duration::from_secs(3));
        }
        if let Some(mut keyboard) = self.shared.keyboard_lock().take()
            && !self
                .shared
                .restore_step("preview keyboard", || keyboard.stop_confirmed())
        {
            control.retired_keyboard = Some(keyboard);
        }
        self.shared.ports.surface.exit_locked_mode();
        if self.shared.workers.active() || control.retired_keyboard.is_some() {
            self.shared.restore_pending.store(true, Ordering::SeqCst);
        }
    }

    fn ensure_hooks_stopped(&self, control: &mut Control) -> Result<(), LockError> {
        if self.shared.workers.active() {
            return Err(LockError::PreviousWorkersRunning);
        }
        if let Some(mut keyboard) = control.retired_keyboard.take()
            && !self
                .shared
                .restore_step("retired keyboard", || keyboard.stop_confirmed())
        {
            control.retired_keyboard = Some(keyboard);
        }
        if let Some(mut mouse) = control.retired_mouse.take()
            && !self
                .shared
                .restore_step("retired mouse", || mouse.stop_confirmed())
        {
            control.retired_mouse = Some(mouse);
        }
        if control.retired_keyboard.is_some() || control.retired_mouse.is_some() {
            return Err(LockError::PreviousWorkersRunning);
        }
        Ok(())
    }

    fn ensure_workers_stopped(&self, control: &mut Control) -> Result<(), LockError> {
        self.ensure_hooks_stopped(control)?;
        if self.shared.restore_pending.load(Ordering::SeqCst) {
            let s = &self.shared;
            let mut clean = s.restorer().restore_all().clean();
            clean &= s.restore_step("desktop lock", || {
                s.ports.exam_desktop.set_locked(false);
                true
            });
            clean &= s.restore_step("capture", || {
                s.ports.capture.release(s.ports.surface.window_handle())
            });
            clean &= s.restore_step("blocking screen", || {
                s.ports.surface.hide_blocking();
                true
            });
            clean &= s.restore_step("window", || {
                s.ports.surface.exit_locked_mode();
                true
            });
            s.restore_pending.store(!clean, Ordering::SeqCst);
            if !clean {
                return Err(LockError::RestorationIncomplete);
            }
        }
        Ok(())
    }

    /// Release the lock and restore everything exactly, in order. Safe when not locked.
    pub fn unlock(&self) {
        let mut control = self.control();
        if !self.is_locked() {
            if self.shared.restore_pending.load(Ordering::SeqCst) {
                let _ = self.ensure_workers_stopped(&mut control);
            }
            return;
        }
        let s = &self.shared;
        s.locked.store(false, Ordering::SeqCst);
        let mut clean = s.restore_step("desktop lock", || {
            s.ports.exam_desktop.set_locked(false);
            true
        });

        // Let an in-flight check cycle finish before we tear down the hook/guards it is using,
        // so a cycle cannot call into a half-disposed hook.
        for _ in 0..50 {
            if s.check_running.load(Ordering::SeqCst) == 0 {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }

        if let Some(worker) = control.checker.take() {
            worker.stop(Duration::from_secs(3));
        }
        if let Some(worker) = control.hook_watch.take() {
            worker.stop(Duration::from_secs(2));
        }
        s.hook_cover.store(false, Ordering::SeqCst);
        *s.check_signal_lock() = None;
        if let Some(worker) = control.clipboard.take() {
            worker.stop(Duration::from_secs(2));
        }
        if let Some(mut foreground) = control.foreground.take() {
            clean &= foreground.stop();
        }
        if let Some(mut shell) = control.shell.take() {
            clean &= s.restore_step("shell", || shell.dispose());
        }
        if let Some(worker) = control.pump.take() {
            worker.stop(Duration::from_secs(2));
        }
        if let Some(mut keyboard) = s.keyboard_lock().take()
            && !s.restore_step("keyboard", || keyboard.stop_confirmed())
        {
            control.retired_keyboard = Some(keyboard);
            clean = false;
        }
        if let Some(mut mouse) = s.mouse_lock().take()
            && !s.restore_step("mouse", || mouse.stop_confirmed())
        {
            control.retired_mouse = Some(mouse);
            clean = false;
        }
        if let Some(guard) = s.processes_lock().take() {
            guard.dispose();
        }
        s.polite.reset(); // the answer and the policy belong to this lock only
        s.teacher.clear(); // the allowed apps belong to this exam only

        let outcome = s.restorer().restore_all();
        clean &= outcome.clean();
        s.machine_policy.store(false, Ordering::SeqCst);

        clean &= s.restore_step("capture", || {
            s.ports.capture.release(s.ports.surface.window_handle())
        });
        clean &= s.restore_step("blocking screen", || {
            s.ports.surface.hide_blocking();
            true
        });
        clean &= s.restore_step("window", || {
            s.ports.surface.exit_locked_mode();
            true
        });
        clean &= !s.workers.active();
        s.restore_pending.store(!clean, Ordering::SeqCst);
        *s.state() = CheckState::default();
        s.event(events::LOCK_ENDED, "");
    }

    /// At every start (before anything is locked): put back whatever a previous run left behind
    /// (it was killed, crashed or lost power while locked): taskbar, hidden windows,
    /// accessibility hotkeys, machine policy and the registry policies, exactly. When something
    /// was restored the `win_policy_restored` event is raised. Never touches a running lock.
    pub fn recover_on_start(&self) -> Recovery {
        let mut control = self.control();
        let s = &self.shared;
        if self.is_locked() || s.workers.active() {
            return Recovery::default();
        }
        if self.ensure_hooks_stopped(&mut control).is_err() {
            s.restore_pending.store(true, Ordering::SeqCst);
            return Recovery::default();
        }
        let screen_returned = !s.ports.exam_desktop.host_running();
        if screen_returned {
            // A crashed host or child must never leave the user on an empty exam desktop.
            s.ports.exam_desktop.switch_back_to_default();
        }
        let outcome = s.restorer().restore_all();
        let clean = outcome.clean() && self.ensure_workers_stopped(&mut control).is_ok();
        s.restore_pending.store(!clean, Ordering::SeqCst);
        if outcome.restored_something() {
            s.event(
                events::POLICY_RESTORED,
                "restored the changes of a previous locked run",
            );
        }
        Recovery {
            outcome: Some(outcome),
            screen_returned,
        }
    }

    /// The restore sequence alone (watchdog, `--restore-only`).
    pub fn restorer(&self) -> Restorer {
        self.shared.restorer()
    }
}

/// What [`Lockdown::recover_on_start`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Recovery {
    pub outcome: Option<RestoreOutcome>,
    /// The screen was put back on the normal desktop (no desktop host was running).
    pub screen_returned: bool,
}

impl Drop for Lockdown {
    fn drop(&mut self) {
        // The process is going away: never leave the lock or the preview behind.
        self.unlock();
        self.stop_preview();
    }
}

fn lock_mode_text(separate: bool) -> &'static str {
    if separate {
        events::LOCK_MODE_SEPARATE_DESKTOP
    } else {
        events::LOCK_MODE_NORMAL_DESKTOP
    }
}

fn hook_policy(options: LockOptions) -> HookPolicy {
    HookPolicy {
        allow_copy_paste: options.allow_copy_paste,
        native_lock: options.native_lock,
        reload_allowed: options.reload_allowed,
        locked: true,
    }
}

/// `Ctrl+Alt+Shift+Win+0xNN` (C# `Describe`).
pub fn describe_shortcut(virtual_key: u8, mods: Modifiers) -> String {
    let mut parts = Vec::with_capacity(5);
    if mods.ctrl {
        parts.push("Ctrl".to_owned());
    }
    if mods.alt {
        parts.push("Alt".to_owned());
    }
    if mods.shift {
        parts.push("Shift".to_owned());
    }
    if mods.win {
        parts.push("Win".to_owned());
    }
    parts.push(format!("0x{virtual_key:02X}"));
    parts.join("+")
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, CheckState> {
        self.checks.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn keyboard_lock(&self) -> MutexGuard<'_, Option<Box<dyn KeyboardPort>>> {
        self.keyboard.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn mouse_lock(&self) -> MutexGuard<'_, Option<Box<dyn MousePort>>> {
        self.mouse.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn processes_lock(&self) -> MutexGuard<'_, Option<Arc<ProcessGuard>>> {
        self.processes.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn check_signal_lock(&self) -> MutexGuard<'_, Option<Arc<Signal>>> {
        self.check_signal.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Guards against an exception in the event callback taking down a worker thread.
    fn event(&self, kind: &str, detail: &str) {
        let _ = catch_unwind(AssertUnwindSafe(|| (self.cb.on_event)(kind, detail)));
    }

    fn log(&self, category: &str, message: &str) {
        let _ = catch_unwind(AssertUnwindSafe(|| (self.cb.log)(category, message)));
    }

    fn restore_step(&self, name: &str, action: impl FnOnce() -> bool) -> bool {
        let ok = catch_unwind(AssertUnwindSafe(action)).unwrap_or(false);
        if !ok {
            self.log("restore", &format!("{name} restoration incomplete"));
        }
        ok
    }

    fn restorer(&self) -> Restorer {
        Restorer {
            dir: self.cfg.state_dir.clone(),
            desktop: self.ports.desktop.clone(),
            settings: self.ports.settings.clone(),
            registry: self.ports.registry.clone(),
            log: self.cb.log.clone(),
        }
    }

    /// The process guard of this lock, or a standalone one (before the lock: the question and
    /// "quit apps" run with the same decisions the lock will use).
    fn process_guard(&self) -> Arc<ProcessGuard> {
        if let Some(guard) = self.processes_lock().clone() {
            return guard;
        }
        let teacher = self.teacher.clone();
        Arc::new(ProcessGuard::new(
            self.ports.procs.clone(),
            self.ports.desktop.clone(),
            self.ports.rules.clone(),
            self.polite.clone(),
            self.ports.clock.clone(),
            self.cb.on_event.clone(),
            self.hidden_apps.clone(),
            self.cfg.extra_keep.clone(),
            Arc::new(move || teacher.current()),
        ))
    }

    /// An IFEO "debugger" on a lock-screen accessibility tool (the classic Utilman/sethc swap
    /// that opens a SYSTEM shell from the sign-in screen), custom cursor files (a cursor can
    /// carry a cheat sheet), and whether IT applied the optional machine policy.
    fn report_lock_facts(&self) {
        if let Some(hijack) = self.ports.probe.accessibility_hijack() {
            self.event(events::CLIENT_ACCESSIBILITY_HIJACK, &hijack);
        }
        if let Some(cursors) = self.ports.probe.custom_cursors() {
            self.event(events::CLIENT_CUSTOM_CURSOR, &cursors);
        }
        self.event(
            events::CLIENT_MACHINE_POLICY,
            &self.ports.probe.machine_policy_summary(),
        );
    }

    /// Drain the keyboard hook's queue. `preview`: only the emergency exit matters.
    fn pump_keyboard(&self, preview: bool) {
        loop {
            let event = {
                let mut keyboard = self.keyboard_lock();
                match keyboard.as_mut() {
                    Some(keyboard) => keyboard.next_event(),
                    None => return,
                }
            };
            let Some(event) = event else { return };
            if preview && event != KeyboardEvent::EmergencyExit {
                continue;
            }
            self.handle_key_event(event);
        }
    }

    /// One probe tick of the keyboard hook (every [`HOOK_WATCH_PERIOD`] while locked). The probe sent by
    /// the previous tick must have come through the hook by now; if it did not, the hook is dead or
    /// stuck: cover the screen first (nothing typed can reach an app unseen), then reinstall, then
    /// report. The cover is lifted only by a tick that finds a healthy hook.
    fn watch_hook(&self) {
        if !self.locked.load(Ordering::SeqCst) {
            return;
        }
        let mut guard = self.keyboard_lock();
        let Some(keyboard) = guard.as_mut() else {
            return;
        };
        if !self.hook_primed.swap(true, Ordering::SeqCst) {
            keyboard.pulse_probe();
            return;
        }
        let healthy = keyboard.is_healthy();
        if healthy {
            keyboard.pulse_probe();
            drop(guard);
            if self.hook_cover.swap(false, Ordering::SeqCst) {
                self.log("lock", "keyboard hook healthy again; cover lifted");
                if self.locked.load(Ordering::SeqCst) {
                    // What the check cycle wants shown (a real problem), else nothing.
                    let text = self.state().blocking.clone();
                    match text {
                        None => self.ports.surface.hide_blocking(),
                        Some(text) => self.ports.surface.show_blocking(&text, false),
                    }
                }
            }
            return;
        }
        if !self.hook_cover.swap(true, Ordering::SeqCst) {
            self.ports.surface.show_blocking(HOOK_COVER_TEXT, false);
            self.event(
                events::CLIENT_KEYBOARD_HOOK_FAILED,
                "probe not answered; screen covered, hook reinstalled",
            );
        }
        let reinstalled = keyboard.reinstall();
        self.log(
            "lock",
            if reinstalled {
                "keyboard hook unhealthy; reinstalled"
            } else {
                "keyboard hook unhealthy; reinstall failed"
            },
        );
        // The new hook answers the first probe it sees; the next tick judges it.
        keyboard.pulse_probe();
    }

    fn handle_key_event(&self, event: KeyboardEvent) {
        match event {
            KeyboardEvent::EmergencyExit => {
                let _ = catch_unwind(AssertUnwindSafe(|| (self.cb.on_emergency_exit)()));
            }
            KeyboardEvent::InputLanguage { forward } => {
                // Win+Space / Win+Shift+Space. Not an integrity event: switching the typing
                // language is normal.
                let text = self.ports.input_language.switch(forward);
                self.log("input", &format!("Win+Space: {text}"));
            }
            KeyboardEvent::Accessibility(tool) => self.start_accessibility_tool(tool),
            KeyboardEvent::Reload(reload) => {
                let _ = catch_unwind(AssertUnwindSafe(|| (self.cb.on_reload)(reload)));
            }
            KeyboardEvent::Blocked {
                virtual_key,
                modifiers,
            } => self.event(
                events::BLOCKED_SHORTCUT,
                &describe_shortcut(virtual_key, modifiers),
            ),
        }
    }

    /// Starting a tool can take a moment (the shell's app service): never on the pump thread.
    fn start_accessibility_tool(&self, tool: AccessibilityTool) {
        let launcher = self.ports.accessibility.clone();
        let sink = self.cb.on_event.clone();
        let name = tool.executable_name();
        let running = self.workers.begin();
        let _ = thread::Builder::new()
            .name("FairPlay accessibility".into())
            .spawn(move || {
                let _running = running;
                let kind = if launcher.start(name) {
                    events::CLIENT_ACCESSIBILITY_TOOL
                } else {
                    events::CLIENT_ACCESSIBILITY_TOOL_FAILED
                };
                let _ = catch_unwind(AssertUnwindSafe(|| sink(kind, name)));
            });
    }

    /// One check cycle: gather facts (OS calls), decide (pure), report once per lock, show or
    /// hide the blocking screen. Serialised: a second caller either gives up or (with
    /// `rerun_if_busy`) asks the running cycle to run once more when it ends.
    fn run_checks(&self, rerun_if_busy: bool) {
        if !self.locked.load(Ordering::SeqCst) {
            return;
        }
        if self
            .check_running
            .compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            if rerun_if_busy {
                self.check_again.store(1, Ordering::SeqCst);
            }
            return;
        }
        let result = catch_unwind(AssertUnwindSafe(|| self.cycle()));
        if result.is_err() {
            // A transient failure on a worker thread must never crash the process (which would
            // turn into a relaunch mid-exam). Report and try again next cycle.
            self.event(events::WIN_CHECK_ERROR, "panic");
        }
        self.check_running.store(0, Ordering::SeqCst);
        if self.check_again.swap(0, Ordering::SeqCst) == 1
            && self.locked.load(Ordering::SeqCst)
            && let Some(signal) = self.check_signal_lock().clone()
        {
            signal.notify();
        }
    }

    fn cycle(&self) {
        if self.reset_tap_report.swap(0, Ordering::SeqCst) == 1 {
            self.tap_reinstall_reported.store(false, Ordering::SeqCst);
        }

        // Gather facts (OS calls).
        let (mut vm, vm_detail) = self.ports.probe.virtual_machine();
        if self.cfg.allow_vm_for_dev {
            vm = false;
        }
        let displays = self.ports.probe.displays();
        let on_console = self.ports.probe.on_console_session() && !displays.remote;

        // Inject the liveness sentinel; a healthy hook swallows it and stays healthy, a
        // silently dropped hook stops seeing it and goes stale within a few cycles. The beat
        // reports the REAL observed health, not the reinstall's return value: we still attempt
        // recovery, but a reinstalled hook that never sees a probe keeps tap=0 until it
        // genuinely recovers.
        let (hook_ok, keyboard_synthetic) = {
            let mut keyboard = self.keyboard_lock();
            match keyboard.as_mut() {
                Some(keyboard) => {
                    keyboard.pulse_probe();
                    let healthy = keyboard.is_healthy();
                    if !healthy && self.locked.load(Ordering::SeqCst) {
                        if !self.tap_reinstall_reported.swap(true, Ordering::SeqCst) {
                            self.log("lock", "keyboard hook unhealthy; reinstalling");
                        }
                        keyboard.reinstall();
                    }
                    (healthy, keyboard.synthetic_count())
                }
                None => (false, 0),
            }
        };

        // The IME fact is the reliable process-based signal alone: no third-party IME broker.
        let ime = self.ports.probe.third_party_ime();
        let input_ok = ime.is_none();
        // A student can SwitchDesktop to a fresh desktop where our hooks don't run: carried in
        // the signed beat (desk=) and it blocks.
        let input_desktop_ours = self.ports.probe.input_desktop_is_ours();

        let guard = self.processes_lock().clone();
        let finding = guard
            .as_ref()
            .map(|g| g.sweep(false, false))
            .unwrap_or_default();
        if self.cfg.allow_vm_for_dev
            && let Some(g) = guard.as_ref()
        {
            // Development builds only: say in the diagnostic log what the guard sees, so an app it does not act
            // on is explained (name, policy action, whether it is in this session).
            let mut seen: Vec<String> = g
                .scan(&self.teacher.current())
                .iter()
                .filter(|e| {
                    !fp_core::process_policy::SYSTEM_KEEP
                        .contains(&e.name.trim_end_matches(".exe").to_lowercase().as_str())
                })
                .map(|e| {
                    format!(
                        "{}#{}:{:?}:own={}",
                        e.name, e.pid, e.action, e.own_session as u8
                    )
                })
                .collect();
            seen.sort();
            seen.dedup();
            let facts = format!(
                "windowed_pids={:?} {}",
                self.ports.desktop.app_window_pids(),
                self.ports.desktop.diagnose()
            );
            let text = format!("{} | {facts}", seen.join(", "));
            let mut state = self.state();
            if state.last_candidates != text {
                self.log("lock", &format!("desktop host: {facts}"));
                self.log(
                    "lock",
                    &format!("guard sees {} processes: [{text}]", seen.len()),
                );
                state.last_candidates = text;
            }
        }
        self.next_wake_ms
            .store(finding.next_wake_ms.unwrap_or(0), Ordering::SeqCst);

        let ime_detail = ime.unwrap_or_default();
        let facts = CheckFacts {
            vm,
            vm_detail: &vm_detail,
            display_count: displays.count,
            mirrored: displays.mirrored,
            on_console,
            hook_healthy: hook_ok && !self.hook_cover.load(Ordering::SeqCst),
            input_ok,
            input_detail: &ime_detail,
            blocked_processes: &finding.still_running,
            pending_processes: &finding.pending,
            input_desktop_ours,
            separate_desktop: self.on_separate_desktop.load(Ordering::SeqCst),
            separate_desktop_required: self.cfg.require_separate_desktop,
            elevated: self.machine_policy.load(Ordering::SeqCst),
        };
        let outcome = checks::evaluate(&facts);
        let blocking_text = outcome.blocking_text();

        // Report once per lock (de-duplicated under the lock), plus new synthetic-input events:
        // keyboard and injected-mouse counts folded into one signal. Keys the shell guard sent
        // itself are ours and never count.
        {
            let mut state = self.state();
            for report in &outcome.reports {
                if state.reported.insert(report.key.clone()) {
                    self.event(report.event_type, &report.detail);
                }
            }
            let mouse = self
                .mouse_lock()
                .as_ref()
                .map_or(0, |m| m.synthetic_count());
            let synthetic = keyboard_synthetic.saturating_add(mouse);
            if synthetic > state.last_synthetic {
                state.last_synthetic = synthetic;
                self.event(
                    events::SYNTHETIC_INPUT,
                    &format!("injected input events: {synthetic}"),
                );
            }
            if state.summary != outcome.summary {
                self.log(
                    "lock",
                    &format!(
                        "check: {} blocked=[{}] pending=[{}]",
                        outcome.summary,
                        finding.still_running.join(", "),
                        finding.pending.join(", ")
                    ),
                );
            }
            state.summary = outcome.summary.clone();
            state.blocking = blocking_text.clone();
        }

        if !self.locked.load(Ordering::SeqCst) {
            return;
        }
        match &blocking_text {
            None => self.ports.surface.hide_blocking(),
            // Polite never offers "close these apps" (nothing is ever forced); the blocking
            // screen itself only appears for a real problem the engine reports.
            Some(text) => self
                .ports
                .surface
                .show_blocking(text, outcome.can_close() && !self.polite.is_polite()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{
        Events, FakeClipboard, FakeClock, FakeDesktop, FakeProcesses, FakeRules, entry, temp_dir,
    };
    use fp_core::process_consent::{ClosePolicy, PreLockChoice, ProcessId};
    use std::collections::VecDeque;

    type Log = Arc<Mutex<Vec<String>>>;

    fn note(log: &Log, text: &str) {
        log.lock().unwrap().push(text.to_owned());
    }

    struct Surface(Log);
    impl LockSurface for Surface {
        fn window_handle(&self) -> Hwnd {
            10
        }
        fn enter_locked_mode(&self) {
            note(&self.0, "surface.enter");
        }
        fn exit_locked_mode(&self) {
            note(&self.0, "surface.exit");
        }
        fn show_blocking(&self, reason: &str, can_close: bool) {
            note(
                &self.0,
                &format!("surface.show can_close={can_close} {reason}"),
            );
        }
        fn hide_blocking(&self) {
            note(&self.0, "surface.hide");
        }
    }

    #[derive(Default)]
    struct KbState {
        queue: VecDeque<KeyboardEvent>,
        healthy: bool,
        synthetic: u64,
        reinstalls: u32,
        probes: u32,
        policy: Option<HookPolicy>,
        stopped: bool,
        refuse_stop: bool,
    }
    struct Kb(Arc<Mutex<KbState>>, Log);
    impl KeyboardPort for Kb {
        fn pulse_probe(&self) {
            self.0.lock().unwrap().probes += 1;
        }
        fn is_healthy(&self) -> bool {
            self.0.lock().unwrap().healthy
        }
        fn reinstall(&mut self) -> bool {
            self.0.lock().unwrap().reinstalls += 1;
            true
        }
        fn set_policy(&self, policy: HookPolicy) {
            self.0.lock().unwrap().policy = Some(policy);
        }
        fn synthetic_count(&self) -> u64 {
            self.0.lock().unwrap().synthetic
        }
        fn next_event(&mut self) -> Option<KeyboardEvent> {
            self.0.lock().unwrap().queue.pop_front()
        }
        fn stop(&mut self) {
            self.0.lock().unwrap().stopped = true;
            note(&self.1, "kbd.stop");
        }
        fn stop_confirmed(&mut self) -> bool {
            self.stop();
            !self.0.lock().unwrap().refuse_stop
        }
    }
    struct KbFactory(Arc<Mutex<KbState>>, Log, Arc<AtomicBool>);
    impl KeyboardFactory for KbFactory {
        fn start(&self, policy: HookPolicy) -> Result<Box<dyn KeyboardPort>, String> {
            if self.2.load(Ordering::SeqCst) {
                return Err("refused".into());
            }
            note(&self.1, "kbd.start");
            let mut state = self.0.lock().unwrap();
            state.policy = Some(policy);
            state.stopped = false;
            drop(state);
            Ok(Box::new(Kb(self.0.clone(), self.1.clone())))
        }
    }

    struct Mouse(Arc<AtomicU64>, Log);
    impl MousePort for Mouse {
        fn synthetic_count(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
        fn stop(&mut self) {
            note(&self.1, "mouse.stop");
        }
    }
    struct MouseF(Arc<AtomicU64>, Log);
    impl MouseFactory for MouseF {
        fn start(&self) -> Option<Box<dyn MousePort>> {
            note(&self.1, "mouse.start");
            Some(Box::new(Mouse(self.0.clone(), self.1.clone())))
        }
    }

    #[derive(Clone)]
    struct Facts {
        vm: bool,
        displays: u32,
        remote: bool,
        console: bool,
        ime: Option<String>,
        desk_ours: bool,
        hijack: Option<String>,
    }
    struct Probe(Arc<Mutex<Facts>>);
    impl SystemProbe for Probe {
        fn virtual_machine(&self) -> (bool, String) {
            (self.0.lock().unwrap().vm, "vmware".into())
        }
        fn displays(&self) -> DisplayFacts {
            let f = self.0.lock().unwrap();
            DisplayFacts {
                count: f.displays,
                mirrored: false,
                remote: f.remote,
            }
        }
        fn on_console_session(&self) -> bool {
            self.0.lock().unwrap().console
        }
        fn third_party_ime(&self) -> Option<String> {
            self.0.lock().unwrap().ime.clone()
        }
        fn input_desktop_is_ours(&self) -> bool {
            self.0.lock().unwrap().desk_ours
        }
        fn accessibility_hijack(&self) -> Option<String> {
            self.0.lock().unwrap().hijack.clone()
        }
        fn custom_cursors(&self) -> Option<String> {
            None
        }
        fn machine_policy_summary(&self) -> String {
            "applied=0".into()
        }
    }

    struct Capture(Log);
    impl CaptureHost for Capture {
        fn exclude(&self, _: Hwnd) -> bool {
            note(&self.0, "capture.exclude");
            true
        }
        fn release(&self, _: Hwnd) -> bool {
            note(&self.0, "capture.release");
            true
        }
    }
    struct Lang(Log);
    impl InputLanguageHost for Lang {
        fn switch(&self, forward: bool) -> String {
            note(&self.0, &format!("lang.switch {forward}"));
            "en -> uz".into()
        }
    }
    struct A11y(Log, bool);
    impl AccessibilityLauncherHost for A11y {
        fn start(&self, tool: &str) -> bool {
            note(&self.0, &format!("a11y.start {tool}"));
            self.1
        }
    }
    struct Reg {
        log: Log,
        pending: Arc<AtomicBool>,
        restore_ok: Arc<AtomicBool>,
        /// Windows refuses to write the protected Policies values (a standard account).
        refuse_apply: Arc<AtomicBool>,
    }
    impl RegistryPolicy for Reg {
        fn apply_default(&self) -> Result<(), String> {
            note(&self.log, "registry.apply");
            self.pending.store(true, Ordering::SeqCst);
            Ok(())
        }
        fn apply_generation(&self, generation: u64) -> Result<(), String> {
            note(&self.log, &format!("registry.generation {generation}"));
            if self.refuse_apply.load(Ordering::SeqCst) {
                return Err("6 policies could not be applied".into());
            }
            self.apply_default()
        }
        fn restore(&self) -> bool {
            note(&self.log, "restore.registry");
            if self.restore_ok.load(Ordering::SeqCst) {
                self.pending.store(false, Ordering::SeqCst);
                true
            } else {
                false
            }
        }
        fn has_pending(&self) -> bool {
            self.pending.load(Ordering::SeqCst)
        }
    }
    struct Settings(Log, bool);
    impl SystemSettings for Settings {
        fn disable_accessibility_hotkeys(&self) -> bool {
            note(&self.0, "a11y.disable");
            true
        }
        fn restore_accessibility_hotkeys(&self) -> bool {
            note(&self.0, "restore.a11y");
            true
        }
        fn apply_machine_policy(&self) -> bool {
            note(&self.0, "machine.apply");
            self.1
        }
        fn restore_machine_policy(&self) -> bool {
            note(&self.0, "restore.machine");
            true
        }
        fn is_elevated(&self) -> bool {
            self.1
        }
    }
    struct Link {
        log: Log,
        on_exam: bool,
        host_running: Arc<AtomicBool>,
    }
    impl ExamDesktopLink for Link {
        fn is_current_process_on_exam_desktop(&self) -> bool {
            self.on_exam
        }
        fn set_locked(&self, locked: bool) {
            note(&self.log, &format!("link.locked {locked}"));
        }
        fn host_running(&self) -> bool {
            self.host_running.load(Ordering::SeqCst)
        }
        fn switch_back_to_default(&self) {
            note(&self.log, "link.switch_back");
        }
    }

    struct Rig {
        lock: Lockdown,
        log: Log,
        events: Arc<Events>,
        kb: Arc<Mutex<KbState>>,
        kb_refuse: Arc<AtomicBool>,
        mouse: Arc<AtomicU64>,
        facts: Arc<Mutex<Facts>>,
        desktop: Arc<FakeDesktop>,
        procs: Arc<FakeProcesses>,
        clock: Arc<FakeClock>,
        pending: Arc<AtomicBool>,
        restore_ok: Arc<AtomicBool>,
        reg_refuse: Arc<AtomicBool>,
        host_running: Arc<AtomicBool>,
        dir: PathBuf,
        emergency: Arc<AtomicU32>,
        reloads: Arc<AtomicU32>,
    }

    fn rig(on_exam_desktop: bool, elevated: bool) -> Rig {
        rig_with(on_exam_desktop, elevated, None)
    }

    fn rig_with(
        on_exam_desktop: bool,
        elevated: bool,
        on_emergency: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Rig {
        let log: Log = Arc::default();
        let events = Arc::new(Events::default());
        let kb = Arc::new(Mutex::new(KbState {
            healthy: true,
            ..KbState::default()
        }));
        let kb_refuse = Arc::new(AtomicBool::new(false));
        let mouse = Arc::new(AtomicU64::new(0));
        let facts = Arc::new(Mutex::new(Facts {
            vm: false,
            displays: 1,
            remote: false,
            console: true,
            ime: None,
            desk_ours: true,
            hijack: None,
        }));
        let desktop = Arc::new(FakeDesktop::new());
        desktop.with(|s| {
            s.cover = crate::testkit::rect(0, 0, 1920, 1080);
            s.own_rect = Some(crate::testkit::rect(0, 0, 1920, 1080));
            s.taskbars = vec![(500, true)];
        });
        let clock = Arc::new(FakeClock::default());
        let procs = Arc::new(FakeProcesses::default());
        procs.add(entry(1, 0, "fairplay.exe", 10));
        let pending = Arc::new(AtomicBool::new(false));
        let restore_ok = Arc::new(AtomicBool::new(true));
        let reg_refuse = Arc::new(AtomicBool::new(false));
        let host_running = Arc::new(AtomicBool::new(true));
        let dir = temp_dir("lockdown");
        let emergency = Arc::new(AtomicU32::new(0));
        let reloads = Arc::new(AtomicU32::new(0));
        let ports = Ports {
            surface: Arc::new(Surface(log.clone())),
            desktop: desktop.clone(),
            procs: procs.clone(),
            rules: Arc::new(FakeRules),
            clock: clock.clone(),
            probe: Arc::new(Probe(facts.clone())),
            keyboard: Arc::new(KbFactory(kb.clone(), log.clone(), kb_refuse.clone())),
            mouse: Arc::new(MouseF(mouse.clone(), log.clone())),
            clipboard: Arc::new(FakeClipboard::new()),
            capture: Arc::new(Capture(log.clone())),
            input_language: Arc::new(Lang(log.clone())),
            accessibility: Arc::new(A11y(log.clone(), true)),
            registry: Arc::new(Reg {
                log: log.clone(),
                pending: pending.clone(),
                restore_ok: restore_ok.clone(),
                refuse_apply: reg_refuse.clone(),
            }),
            settings: Arc::new(Settings(log.clone(), elevated)),
            exam_desktop: Arc::new(Link {
                log: log.clone(),
                on_exam: on_exam_desktop,
                host_running: host_running.clone(),
            }),
        };
        let (e, r) = (emergency.clone(), reloads.clone());
        let lock = Lockdown::new(
            ports,
            LockdownConfig {
                state_dir: dir.clone(),
                allow_vm_for_dev: false,
                require_separate_desktop: false,
                extra_keep: vec![],
            },
            Callbacks {
                on_event: events.sink(),
                on_emergency_exit: Arc::new(move || {
                    e.fetch_add(1, Ordering::SeqCst);
                    if let Some(hook) = &on_emergency {
                        hook();
                    }
                }),
                on_reload: Arc::new(move |_| {
                    r.fetch_add(1, Ordering::SeqCst);
                }),
                log: crate::events::null_log(),
            },
        );
        Rig {
            lock,
            log,
            events,
            kb,
            kb_refuse,
            mouse,
            facts,
            desktop,
            procs,
            clock,
            pending,
            restore_ok,
            reg_refuse,
            host_running,
            dir,
            emergency,
            reloads,
        }
    }

    fn wait_for(what: &str, cond: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !cond() {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn after_first_check(r: &Rig) {
        wait_for("the first check", || {
            r.lock.check_summary() != PENDING_SUMMARY
        });
    }

    fn log_of(r: &Rig) -> Vec<String> {
        r.log.lock().unwrap().clone()
    }

    fn index(log: &[String], item: &str) -> usize {
        log.iter()
            .position(|l| l.starts_with(item))
            .unwrap_or_else(|| panic!("{item} not in {log:?}"))
    }

    const OPTS: LockOptions = LockOptions {
        allow_copy_paste: false,
        native_lock: false,
        reload_allowed: false,
    };

    #[test]
    fn generation_is_bound_to_policy_and_cannot_be_reused_or_changed_while_locked() {
        let r = rig(false, false);
        assert_eq!(
            r.lock.lock_with_generation(OPTS, 0),
            Err(LockError::InvalidGeneration)
        );
        assert!(log_of(&r).is_empty());
        r.lock.lock_with_generation(OPTS, 5).unwrap();
        assert!(
            log_of(&r)
                .iter()
                .any(|line| line == "registry.generation 5")
        );
        assert_eq!(
            r.lock.lock_with_generation(OPTS, 6),
            Err(LockError::InvalidGeneration)
        );
        r.lock.lock_with_generation(OPTS, 5).unwrap();
        assert_eq!(
            log_of(&r)
                .iter()
                .filter(|line| *line == "kbd.start")
                .count(),
            1
        );
        r.lock.unlock();
        assert_eq!(
            r.lock.lock_with_generation(OPTS, 5),
            Err(LockError::InvalidGeneration)
        );
        r.lock.lock_with_generation(OPTS, 6).unwrap();
        assert!(
            log_of(&r)
                .iter()
                .any(|line| line == "registry.generation 6")
        );
        r.lock.unlock();
    }

    #[test]
    fn waiting_preview_rechecks_lock_ownership_before_installing_a_hook() {
        let r = rig(false, false);
        thread::scope(|scope| {
            let control = r.lock.control();
            let (tx, rx) = mpsc::channel();
            let lock = &r.lock;
            let worker = scope.spawn(move || {
                tx.send(()).unwrap();
                lock.start_preview()
            });
            rx.recv().unwrap();
            thread::sleep(Duration::from_millis(50));
            r.lock.shared.locked.store(true, Ordering::SeqCst);
            drop(control);
            assert!(!worker.join().unwrap());
            r.lock.shared.locked.store(false, Ordering::SeqCst);
        });
        assert!(log_of(&r).is_empty());
    }

    #[test]
    fn status_waiting_for_control_does_not_hold_the_checks_mutex() {
        let r = rig(false, false);
        thread::scope(|scope| {
            let control = r.lock.control();
            let (tx, rx) = mpsc::channel();
            let lock = &r.lock;
            let worker = scope.spawn(move || {
                tx.send(()).unwrap();
                lock.status()
            });
            rx.recv().unwrap();
            thread::sleep(Duration::from_millis(50));
            let available = r.lock.shared.checks.try_lock().is_ok();
            drop(control);
            let _ = worker.join().unwrap();
            assert!(available);
        });
    }

    #[test]
    fn a_panicking_release_step_does_not_skip_remaining_restoration() {
        struct PanickingSurface(Surface);
        impl LockSurface for PanickingSurface {
            fn window_handle(&self) -> Hwnd {
                self.0.window_handle()
            }
            fn enter_locked_mode(&self) {
                self.0.enter_locked_mode();
            }
            fn exit_locked_mode(&self) {
                self.0.exit_locked_mode();
            }
            fn show_blocking(&self, reason: &str, can_close: bool) {
                self.0.show_blocking(reason, can_close);
            }
            fn hide_blocking(&self) {
                panic!("injected surface failure");
            }
        }
        let mut r = rig(false, false);
        Arc::get_mut(&mut r.lock.shared).unwrap().ports.surface =
            Arc::new(PanickingSurface(Surface(r.log.clone())));
        r.lock.lock(OPTS).unwrap();
        r.lock.unlock();
        assert!(r.kb.lock().unwrap().stopped);
        assert!(!r.pending.load(Ordering::SeqCst));
        assert!(log_of(&r).iter().any(|line| line == "surface.exit"));
        assert!(!r.lock.is_locked());
        assert!(r.lock.status().restore_pending);
    }

    #[test]
    fn a_refused_keyboard_hook_refuses_the_lock_and_changes_nothing() {
        let r = rig(false, false);
        r.kb_refuse.store(true, Ordering::SeqCst);
        assert_eq!(r.lock.lock(OPTS), Err(LockError::KeyboardHookRefused));
        assert!(!r.lock.is_locked());
        assert_eq!(
            r.events.of(events::TAP_UNAVAILABLE),
            vec!["keyboard hook refused by Windows"]
        );
        assert!(r.events.of(events::LOCK_STARTED).is_empty());
        assert!(
            log_of(&r).is_empty(),
            "no policy, no surface, no link was touched"
        );
        assert!(!r.pending.load(Ordering::SeqCst));
    }

    /// Mac: presentation options the system refuses are dropped one by one and the lock goes on (a note in the local
    /// log only); the keyboard tap is what a lock cannot do without. The six per-user policy values a standard
    /// account cannot write are the same kind of best-effort effect: the lock is taken, nothing is reported to the
    /// teacher, and the keyboard hook (which already swallows the Win keys and Ctrl+Shift+Esc) carries the rest.
    #[test]
    fn policy_values_windows_refuses_never_refuse_the_lock_nor_reach_the_teacher() {
        let r = rig(false, false);
        r.reg_refuse.store(true, Ordering::SeqCst);
        r.lock.lock(OPTS).unwrap();
        assert!(r.lock.is_locked());
        {
            let hook = r.kb.lock().unwrap();
            assert!(
                hook.policy.is_some() && !hook.stopped,
                "the keyboard hook is running"
            );
        }
        assert_eq!(r.events.of(events::LOCK_STARTED).len(), 1);
        assert!(r.events.of(events::TAP_UNAVAILABLE).is_empty());
        // The teacher is told only what an ordinary lock tells (the check cycle runs on its own thread, so
        // which of these kinds has arrived by now varies): nothing about the refused values.
        let known = [
            "lock_started",
            "client_lock_mode",
            "client_machine_policy",
            "client_lock_fallback",
        ];
        for (kind, detail) in r.events.all() {
            assert!(
                known.contains(&kind.as_str()),
                "unexpected teacher event {kind}: {detail}"
            );
        }
        r.lock.unlock();
        assert!(!r.lock.is_locked());
    }

    #[test]
    fn lock_takes_the_defences_in_order_and_unlock_restores_them_in_order() {
        let r = rig(false, true);
        r.lock.lock(OPTS).unwrap();
        assert!(r.lock.is_locked());
        assert!(!r.lock.check_summary().is_empty());
        after_first_check(&r);
        let log = log_of(&r);
        let order = [
            "kbd.start",
            "link.locked true",
            "mouse.start",
            "registry.apply",
            "a11y.disable",
            "machine.apply",
            "surface.enter",
            "capture.exclude",
        ];
        let mut last = 0;
        for item in order {
            let at = index(&log, item);
            assert!(at >= last, "{item} out of order in {log:?}");
            last = at;
        }
        let kinds: Vec<String> = r.events.all().into_iter().map(|(t, _)| t).collect();
        assert_eq!(kinds[0], events::LOCK_STARTED);
        assert!(r.events.of(events::CLIENT_LOCK_MODE) == vec![events::LOCK_MODE_NORMAL_DESKTOP]);
        assert_eq!(
            r.events.of(events::CLIENT_MACHINE_POLICY),
            vec!["applied=0"]
        );
        assert!(r.lock.status().machine_policy_applied);
        assert_eq!(r.lock.status().lock_mode, Some(LockMode::NormalDesktop));
        wait_for("taskbar hidden", || {
            r.desktop.with(|s| s.taskbars.iter().all(|t| !t.1))
        });

        r.log.lock().unwrap().clear();
        r.lock.unlock();
        assert!(!r.lock.is_locked());
        let log = log_of(&r);
        let order = [
            "link.locked false",
            "kbd.stop",
            "mouse.stop",
            "restore.a11y",
            "restore.machine",
            "restore.registry",
            "capture.release",
            "surface.hide",
            "surface.exit",
        ];
        let mut last = 0;
        for item in order {
            let at = index(&log, item);
            assert!(at >= last, "{item} out of order in {log:?}");
            last = at;
        }
        assert_eq!(r.events.of(events::LOCK_ENDED).len(), 1);
        assert!(
            r.desktop.with(|s| s.taskbars.iter().all(|t| t.1)),
            "taskbar shown again"
        );
        assert!(!r.pending.load(Ordering::SeqCst));
        assert!(r.kb.lock().unwrap().stopped);
        assert!(!r.lock.status().restore_pending && r.lock.status().lock_mode.is_none());
        // unlock when not locked is a no-op
        r.lock.unlock();
        assert_eq!(r.events.of(events::LOCK_ENDED).len(), 1);
    }

    #[test]
    fn on_the_separate_desktop_the_mode_is_reported_and_the_taskbar_is_not_touched() {
        let r = rig(true, false);
        r.lock.lock(OPTS).unwrap();
        after_first_check(&r);
        assert_eq!(
            r.events.of(events::CLIENT_LOCK_MODE),
            vec![events::LOCK_MODE_SEPARATE_DESKTOP]
        );
        assert_eq!(r.lock.status().lock_mode, Some(LockMode::SeparateDesktop));
        assert!(r.desktop.with(|s| s.taskbars.iter().all(|t| t.1)));
        assert!(!r.lock.status().machine_policy_applied);
        r.lock.unlock();
    }

    #[test]
    fn the_first_beat_is_pending_then_the_real_summary() {
        let r = rig(false, false);
        r.lock.lock(OPTS).unwrap();
        // Before the first cycle completes the summary is the blocking placeholder.
        let early = r.lock.check_summary();
        assert!(early == PENDING_SUMMARY || early.starts_with("vm=0"));
        after_first_check(&r);
        let summary = r.lock.check_summary();
        for fact in ["vm=0", "tap=1", "proc=0", "blk=0"] {
            assert!(summary.split(',').any(|entry| entry == fact), "{summary}");
        }
        r.lock.unlock();
        assert_eq!(r.lock.check_summary(), "");
    }

    #[test]
    fn a_vm_blocks_reports_once_and_clears_when_it_goes_away() {
        let r = rig(false, false);
        r.facts.lock().unwrap().vm = true;
        r.lock.lock(OPTS).unwrap();
        wait_for("blocking screen", || {
            log_of(&r).iter().any(|l| l.starts_with("surface.show"))
        });
        assert_eq!(r.events.of("vm_detected"), vec!["vmware"]);
        r.lock.request_check();
        r.lock.request_check();
        thread::sleep(Duration::from_millis(200));
        assert_eq!(r.events.of("vm_detected").len(), 1, "once per lock");
        assert!(r.lock.status().blocking.is_some());
        r.facts.lock().unwrap().vm = false;
        r.lock.request_check();
        wait_for("the screen to clear", || r.lock.status().blocking.is_none());
        r.lock.unlock();
    }

    #[test]
    fn dev_builds_do_not_block_on_a_vm() {
        let log: Log = Arc::default();
        let _ = log;
        let r = rig(false, false);
        // rebuild with allow_vm_for_dev: use a second Lockdown over the same ports
        let ports = {
            // The rig's ports are private to the Lockdown; build the flag through a new rig.
            r.lock.shared.ports.clone()
        };
        let lock = Lockdown::new(
            ports,
            LockdownConfig {
                state_dir: r.dir.clone(),
                allow_vm_for_dev: true,
                require_separate_desktop: false,
                extra_keep: vec![],
            },
            r.lock.shared.cb.clone(),
        );
        r.facts.lock().unwrap().vm = true;
        lock.lock(OPTS).unwrap();
        wait_for("check", || lock.check_summary() != PENDING_SUMMARY);
        assert!(lock.check_summary().starts_with("vm=0"));
        lock.unlock();
    }

    #[test]
    fn an_unhealthy_hook_is_reported_once_and_reinstalled_but_the_beat_stays_honest() {
        let r = rig(false, false);
        r.lock.lock(OPTS).unwrap();
        after_first_check(&r);
        r.kb.lock().unwrap().healthy = false;
        r.lock.request_check();
        wait_for("tap_lost", || !r.events.of(events::TAP_LOST).is_empty());
        r.lock.request_check();
        wait_for("second reinstall", || r.kb.lock().unwrap().reinstalls >= 2);
        assert_eq!(r.events.of(events::TAP_LOST).len(), 1);
        assert!(
            r.lock.check_summary().contains("tap=0"),
            "the real health, not the reinstall result"
        );
        r.lock.unlock();
    }

    #[test]
    fn an_unhealthy_probe_covers_the_screen_reinstalls_reports_and_uncovers_only_after_a_healthy_probe()
     {
        let r = rig(false, false);
        r.lock.lock(OPTS).unwrap();
        after_first_check(&r);
        let covers = |r: &Rig| {
            log_of(r)
                .iter()
                .filter(|l| l.contains(HOOK_COVER_TEXT))
                .count()
        };
        assert_eq!(covers(&r), 0);
        let probes_before = r.kb.lock().unwrap().probes;
        r.kb.lock().unwrap().healthy = false;
        // within a few watch ticks (1 s each), not the 3 s check period
        wait_for("the cover", || covers(&r) == 1);
        wait_for("the reinstall", || r.kb.lock().unwrap().reinstalls >= 1);
        assert_eq!(
            r.events.of(events::CLIENT_KEYBOARD_HOOK_FAILED),
            vec!["probe not answered; screen covered, hook reinstalled"]
        );
        assert!(r.kb.lock().unwrap().probes > probes_before);
        // still unhealthy: the cover stays, it is not shown again and never hidden
        thread::sleep(Duration::from_millis(2_300));
        assert_eq!(covers(&r), 1);
        let log = log_of(&r);
        let shown = index(&log, "surface.show can_close=false Keyboard protection");
        assert!(
            !log[shown..].iter().any(|l| l == "surface.hide"),
            "the cover must not be lifted while the hook is unhealthy: {log:?}"
        );
        assert_eq!(r.events.of(events::CLIENT_KEYBOARD_HOOK_FAILED).len(), 1);
        // a healthy probe lifts it
        r.kb.lock().unwrap().healthy = true;
        wait_for("the cover to lift", || {
            let log = log_of(&r);
            log.iter()
                .skip(index(
                    &log,
                    "surface.show can_close=false Keyboard protection",
                ))
                .any(|l| l == "surface.hide")
        });
        r.lock.unlock();
    }

    #[test]
    fn injected_input_is_reported_and_our_own_keys_do_not_count() {
        let r = rig(false, false);
        r.lock.lock(OPTS).unwrap();
        after_first_check(&r);
        r.kb.lock().unwrap().synthetic = 0;
        r.lock.request_check();
        thread::sleep(Duration::from_millis(300));
        assert!(r.events.of(events::SYNTHETIC_INPUT).is_empty());
        r.kb.lock().unwrap().synthetic = 2;
        r.mouse.store(2, Ordering::SeqCst);
        r.lock.request_check();
        wait_for("synthetic event", || {
            !r.events.of(events::SYNTHETIC_INPUT).is_empty()
        });
        assert_eq!(
            r.events.of(events::SYNTHETIC_INPUT),
            vec!["injected input events: 4"]
        );
        r.lock.unlock();
    }

    #[test]
    fn keyboard_events_are_routed() {
        use fp_core::input::{AccessibilityTool, Reload};
        let r = rig(false, false);
        r.lock.lock(OPTS).unwrap();
        {
            let mut kb = r.kb.lock().unwrap();
            kb.queue.push_back(KeyboardEvent::Blocked {
                virtual_key: 0x09,
                modifiers: Modifiers {
                    alt: true,
                    ..Modifiers::default()
                },
            });
            kb.queue
                .push_back(KeyboardEvent::InputLanguage { forward: false });
            kb.queue
                .push_back(KeyboardEvent::Accessibility(AccessibilityTool::Magnifier));
            kb.queue.push_back(KeyboardEvent::Reload(Reload::Soft));
            kb.queue.push_back(KeyboardEvent::EmergencyExit);
        }
        wait_for("all keyboard events", || {
            r.emergency.load(Ordering::SeqCst) == 1
                && r.reloads.load(Ordering::SeqCst) == 1
                && !r.events.of(events::CLIENT_ACCESSIBILITY_TOOL).is_empty()
        });
        assert_eq!(r.events.of(events::BLOCKED_SHORTCUT), vec!["Alt+0x09"]);
        let log = log_of(&r);
        assert!(log.contains(&"lang.switch false".to_owned()));
        assert!(log.contains(&"a11y.start Magnify".to_owned()));
        assert_eq!(
            r.events.of(events::CLIENT_ACCESSIBILITY_TOOL),
            vec!["Magnify"]
        );
        r.lock.unlock();
    }

    #[test]
    fn describing_a_shortcut_matches_the_c_sharp_format() {
        let all = Modifiers {
            ctrl: true,
            alt: true,
            shift: true,
            win: true,
        };
        assert_eq!(describe_shortcut(0x1B, all), "Ctrl+Alt+Shift+Win+0x1B");
        assert_eq!(describe_shortcut(0x5B, Modifiers::default()), "0x5B");
    }

    #[test]
    fn a_blocked_app_shows_the_close_button_under_dku_but_polite_never_does() {
        let r = rig(false, false);
        r.procs.add(entry(100, 4, "stubborn.exe", 1000));
        r.desktop.add_window(100, 100, "App", true);
        r.procs.unkillable.lock().unwrap().insert(100);
        r.lock.lock(OPTS).unwrap();
        // the fake clock never advances: the app stays "pending"; force it with the button
        after_first_check(&r);
        r.clock.advance(60_000);
        r.lock.close_blocked_now();
        wait_for("the blocking screen with a button", || {
            log_of(&r)
                .iter()
                .any(|l| l.starts_with("surface.show can_close=true"))
        });
        assert!(
            r.events
                .of(events::PROCESS_BLOCKED)
                .contains(&"could not close: stubborn".to_owned())
        );
        r.lock.unlock();
    }

    fn asked_set(r: &Rig) -> std::collections::BTreeSet<u32> {
        r.procs.asked().into_iter().collect()
    }

    #[test]
    fn polite_asks_listed_and_later_apps_to_quit_never_forces_and_never_blocks() {
        let r = rig(false, false);
        r.procs.add(entry(100, 4, "notepad.exe", 1000));
        r.procs.add(entry(101, 4, "calc.exe", 1001));
        r.desktop.add_window(100, 100, "App", true);
        r.desktop.add_window(101, 101, "App", true);
        r.lock.polite().set_policy(ClosePolicy::Polite);
        let listed = r.lock.apps_in_the_way();
        assert_eq!(listed.len(), 2);
        assert_eq!(
            listed[0].id,
            ProcessId {
                pid: 101,
                started_ticks: 1001
            }
        );
        r.lock.polite().record(PreLockChoice::CloseListed, &listed);
        r.lock.lock(OPTS).unwrap();
        after_first_check(&r);
        wait_for("both listed apps asked", || {
            asked_set(&r) == [100, 101].into()
        });
        // an app that starts while the lock is on is asked to quit too
        r.procs.add(entry(102, 4, "paint.exe", 1002));
        r.desktop.add_window(102, 102, "App", true);
        wait_for("the app opened during the lock asked", || {
            asked_set(&r).contains(&102)
        });
        assert!(r.procs.killed().is_empty(), "polite never forces");
        assert!(
            r.lock.status().blocking.is_none(),
            "polite has no red screen"
        );
        r.lock.unlock();
        assert!(
            !r.lock.polite().is_polite(),
            "the policy belongs to one lock"
        );
        assert!(!r.lock.polite().consent());
    }

    #[test]
    fn polite_with_no_app_in_the_way_still_asks_an_app_opened_during_the_lock() {
        let r = rig(false, false);
        r.lock.polite().set_policy(ClosePolicy::Polite);
        assert!(r.lock.apps_in_the_way().is_empty());
        r.lock.polite().record(PreLockChoice::NothingInTheWay, &[]);
        r.lock.lock(OPTS).unwrap();
        after_first_check(&r);
        assert!(r.procs.asked().is_empty());
        r.procs.add(entry(102, 4, "paint.exe", 1002));
        r.desktop.add_window(102, 102, "App", true);
        wait_for("the app opened during the lock asked", || {
            asked_set(&r) == [102].into()
        });
        assert!(r.procs.killed().is_empty());
        r.lock.unlock();
    }

    #[test]
    fn polite_without_an_answer_leaves_every_app_alone() {
        let r = rig(false, false);
        r.procs.add(entry(100, 4, "notepad.exe", 1000));
        r.desktop.add_window(100, 100, "App", true);
        r.lock.polite().set_policy(ClosePolicy::Polite);
        r.lock.lock(OPTS).unwrap();
        after_first_check(&r);
        wait_for("the app reported", || {
            r.events
                .of(events::PROCESS_BLOCKED)
                .contains(&"kept open by the student: notepad".to_owned())
        });
        thread::sleep(Duration::from_millis(300));
        assert!(r.procs.asked().is_empty() && r.procs.killed().is_empty());
        assert!(
            r.desktop.visible(100),
            "no window is hidden without an answer"
        );
        r.lock.unlock();
    }

    #[test]
    fn the_teacher_list_is_fixed_while_locked_and_belongs_to_one_exam() {
        let r = rig(false, false);
        let t = r.lock.teacher_allowed();
        assert!(t.update(vec!["calc".into()], false));
        r.lock.lock(OPTS).unwrap();
        assert!(!t.update(vec!["notepad".into()], true));
        assert_eq!(t.current(), vec!["calc"]);
        r.lock.unlock();
        assert!(t.current().is_empty());
        assert!(
            t.update(vec!["a".into()], true),
            "an empty list may be set while locked"
        );
    }

    #[test]
    fn restart_reporting_reports_again_without_unlocking() {
        let r = rig(false, false);
        r.facts.lock().unwrap().vm = true;
        r.lock.lock(OPTS).unwrap();
        wait_for("vm event", || !r.events.of("vm_detected").is_empty());
        r.lock.restart_reporting();
        wait_for("second lock_started", || {
            r.events.of(events::LOCK_STARTED).len() == 2
        });
        wait_for("vm reported again", || {
            r.events.of("vm_detected").len() == 2
        });
        assert_eq!(r.events.of(events::CLIENT_LOCK_MODE).len(), 2);
        assert!(r.lock.is_locked());
        r.lock.unlock();
    }

    #[test]
    fn locking_twice_is_a_no_op() {
        let r = rig(false, false);
        r.lock.lock(OPTS).unwrap();
        r.lock.lock(OPTS).unwrap();
        assert_eq!(r.events.of(events::LOCK_STARTED).len(), 1);
        assert_eq!(log_of(&r).iter().filter(|l| *l == "kbd.start").count(), 1);
        r.lock.unlock();
    }

    #[test]
    fn dropping_a_locked_lockdown_unlocks_it() {
        let r = rig(false, false);
        r.lock.lock(OPTS).unwrap();
        let Rig {
            lock,
            desktop,
            log,
            pending,
            ..
        } = r;
        drop(lock);
        assert!(desktop.with(|s| s.taskbars.iter().all(|t| t.1)));
        assert!(log.lock().unwrap().iter().any(|l| l == "restore.registry"));
        assert!(!pending.load(Ordering::SeqCst));
    }

    #[test]
    fn a_failed_registry_restore_is_kept_pending_and_retried_on_the_next_start() {
        let r = rig(false, false);
        r.restore_ok.store(false, Ordering::SeqCst);
        r.lock.lock(OPTS).unwrap();
        r.lock.unlock();
        assert!(r.lock.status().restore_pending);
        assert!(r.pending.load(Ordering::SeqCst));
        r.restore_ok.store(true, Ordering::SeqCst);
        let recovery = r.lock.recover_on_start();
        assert!(
            recovery
                .outcome
                .is_some_and(|o| o.clean() && o.registry_was_pending)
        );
        assert!(!r.lock.status().restore_pending);
        assert_eq!(r.events.of(events::POLICY_RESTORED).len(), 1);
    }

    #[test]
    fn recovery_on_start_restores_a_crashed_run_exactly_and_returns_the_screen() {
        let r = rig(false, false);
        // a previous run died with the taskbar hidden, a window hidden and the policies applied
        std::fs::write(r.dir.join(crate::shell_guard::FLAG_FILE), "x").unwrap();
        r.desktop.with(|s| s.taskbars[0].1 = false);
        r.desktop.add_window(50, 100, "App", true);
        r.desktop.with(|s| s.windows[0].entry.visible = false);
        std::fs::write(
            r.dir.join(crate::hider::FILE_NAME),
            r#"[{"hwnd":50,"pid":100,"class":"App"}]"#,
        )
        .unwrap();
        r.pending.store(true, Ordering::SeqCst);
        r.host_running.store(false, Ordering::SeqCst);
        let rec = r.lock.recover_on_start();
        assert!(rec.screen_returned);
        let out = rec.outcome.unwrap();
        assert!(out.clean() && out.windows_shown == 1);
        assert!(r.desktop.with(|s| s.taskbars[0].1) && r.desktop.visible(50));
        assert!(!r.pending.load(Ordering::SeqCst));
        assert!(log_of(&r).contains(&"link.switch_back".to_owned()));
        assert_eq!(r.events.of(events::POLICY_RESTORED).len(), 1);
        // a clean start raises nothing
        let rec = r.lock.recover_on_start();
        assert_eq!(r.events.of(events::POLICY_RESTORED).len(), 1);
        assert!(rec.outcome.is_some_and(|o| !o.restored_something()));
    }

    #[test]
    fn recovery_does_not_move_the_screen_while_a_host_runs_or_touch_a_running_lock() {
        let r = rig(false, false);
        r.host_running.store(true, Ordering::SeqCst);
        let rec = r.lock.recover_on_start();
        assert!(!rec.screen_returned);
        assert!(!log_of(&r).contains(&"link.switch_back".to_owned()));
        r.lock.lock(OPTS).unwrap();
        r.log.lock().unwrap().clear();
        assert_eq!(r.lock.recover_on_start(), Recovery::default());
        assert!(!log_of(&r).iter().any(|l| l.starts_with("restore.")));
        r.lock.unlock();
    }

    #[test]
    fn the_preview_is_only_the_screen_and_the_keyboard() {
        let r = rig(false, false);
        r.desktop.add_window(50, 100, "App", true);
        assert!(r.lock.start_preview());
        assert!(r.lock.is_previewing() && !r.lock.is_locked());
        assert!(!r.lock.start_preview(), "one preview at a time");
        thread::sleep(Duration::from_millis(400));
        let log = log_of(&r);
        assert!(log.contains(&"kbd.start".to_owned()) && log.contains(&"surface.enter".to_owned()));
        assert!(!log.iter().any(|l| l.starts_with("registry")
            || l.starts_with("a11y.disable")
            || l.starts_with("capture")));
        assert!(r.events.all().is_empty(), "no events");
        assert!(r.desktop.visible(50), "no other app is hidden");
        assert!(
            r.desktop.with(|s| s.taskbars.iter().all(|t| !t.1)),
            "the taskbar is hidden"
        );
        // only the emergency exit is acted on
        r.kb.lock()
            .unwrap()
            .queue
            .push_back(KeyboardEvent::InputLanguage { forward: true });
        r.kb.lock()
            .unwrap()
            .queue
            .push_back(KeyboardEvent::EmergencyExit);
        wait_for("preview exit", || r.emergency.load(Ordering::SeqCst) == 1);
        assert!(!log_of(&r).contains(&"lang.switch true".to_owned()));
        r.lock.restore_taskbar_after_crash();
        assert!(r.desktop.with(|s| s.taskbars.iter().all(|t| t.1)));
        r.lock.stop_preview();
        assert!(!r.lock.is_previewing());
        assert!(r.kb.lock().unwrap().stopped);
        assert!(log_of(&r).contains(&"surface.exit".to_owned()));
        r.lock.stop_preview(); // safe when none runs
    }

    #[test]
    fn a_preview_survives_a_refused_hook_and_is_replaced_by_the_lock() {
        let r = rig(false, false);
        r.kb_refuse.store(true, Ordering::SeqCst);
        assert!(
            r.lock.start_preview(),
            "a refused hook is not an error in the preview"
        );
        r.kb_refuse.store(false, Ordering::SeqCst);
        r.lock.lock(OPTS).unwrap();
        assert!(!r.lock.is_previewing() && r.lock.is_locked());
        r.lock.unlock();
        assert!(r.lock.start_preview());
        r.lock.stop_preview();
    }

    #[test]
    fn the_exam_window_is_kept_in_front_during_the_lock() {
        let r = rig(false, false);
        r.desktop.with(|s| {
            s.force_ok = false;
            s.foreground = Some(crate::ports::ForegroundInfo {
                hwnd: 77,
                pid: 5,
                class: "X".into(),
            });
        });
        r.lock.lock(OPTS).unwrap();
        wait_for("the other app event", || {
            !r.events.of(events::OTHER_APP_FOREGROUND).is_empty()
        });
        assert_eq!(r.events.of(events::OTHER_APP_FOREGROUND)[0], "pid=5");
        r.lock.unlock();
    }

    #[test]
    fn an_emergency_callback_may_unlock_on_the_pump_thread_without_hanging() {
        let slot: Arc<Mutex<Option<Arc<Lockdown>>>> = Arc::default();
        let hook_slot = slot.clone();
        let r = rig_with(
            false,
            false,
            Some(Arc::new(move || {
                let lock = hook_slot.lock().unwrap().clone();
                if let Some(lock) = lock {
                    lock.unlock();
                }
            })),
        );
        let Rig {
            lock,
            kb,
            emergency,
            ..
        } = r;
        let lock = Arc::new(lock);
        *slot.lock().unwrap() = Some(lock.clone());
        lock.lock(OPTS).unwrap();
        kb.lock()
            .unwrap()
            .queue
            .push_back(KeyboardEvent::EmergencyExit);
        wait_for("the unlock", || !lock.is_locked());
        assert_eq!(emergency.load(Ordering::SeqCst), 1);
        slot.lock().unwrap().take();
    }

    #[test]
    fn timed_out_worker_blocks_new_generations_until_exit_and_restoration() {
        let r = rig(false, false);
        r.lock.lock_with_generation(OPTS, 1).unwrap();
        let prior = r.lock.control().checker.take().unwrap();
        prior.stop(Duration::from_secs(2));
        let (started, ready) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let worker = Worker::spawn("blocked test", &r.lock.shared.workers, move |_, _| {
            started.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(15)).unwrap();
        })
        .unwrap();
        r.lock.control().checker = Some(worker);
        ready.recv_timeout(Duration::from_secs(2)).unwrap();
        let began = std::time::Instant::now();
        r.lock.unlock();
        assert!(began.elapsed() < Duration::from_secs(8));
        assert!(!r.lock.is_locked());
        assert!(r.lock.status().restore_pending);
        assert_eq!(
            r.lock.lock_with_generation(OPTS, 2),
            Err(LockError::PreviousWorkersRunning)
        );
        assert!(!r.lock.start_preview());
        release.send(()).unwrap();
        wait_for("old worker completed", || !r.lock.shared.workers.active());
        r.restore_ok.store(false, Ordering::SeqCst);
        assert_eq!(
            r.lock.lock_with_generation(OPTS, 2),
            Err(LockError::RestorationIncomplete)
        );
        r.restore_ok.store(true, Ordering::SeqCst);
        r.lock.lock_with_generation(OPTS, 2).unwrap();
        assert!(!r.lock.status().restore_pending);
        r.lock.unlock();
    }

    #[test]
    fn worker_panic_releases_completion_fence() {
        let workers = crate::workers::Workers::default();
        let worker = Worker::spawn("panic test", &workers, |_, _| {
            panic!("injected worker panic")
        })
        .unwrap();
        worker.stop(Duration::from_secs(2));
        assert!(!workers.active());
    }

    #[test]
    fn unconfirmed_native_hooks_are_retained_and_refuse_lock_and_preview_until_stopped() {
        struct PendingMouse(Arc<AtomicBool>);
        impl MousePort for PendingMouse {
            fn synthetic_count(&self) -> u64 {
                0
            }
            fn stop(&mut self) {}
            fn stop_confirmed(&mut self) -> bool {
                self.0.load(Ordering::SeqCst)
            }
        }
        let r = rig(false, false);
        r.lock.lock_with_generation(OPTS, 1).unwrap();
        r.kb.lock().unwrap().refuse_stop = true;
        let mouse_done = Arc::new(AtomicBool::new(false));
        *r.lock.shared.mouse_lock() = Some(Box::new(PendingMouse(mouse_done.clone())));
        r.lock.unlock();
        assert!(r.lock.status().restore_pending);
        assert_eq!(
            r.lock.lock_with_generation(OPTS, 2),
            Err(LockError::PreviousWorkersRunning)
        );
        assert!(!r.lock.start_preview());
        assert!(r.lock.control().retired_keyboard.is_some());
        assert!(r.lock.control().retired_mouse.is_some());
        r.kb.lock().unwrap().refuse_stop = false;
        assert_eq!(
            r.lock.lock_with_generation(OPTS, 2),
            Err(LockError::PreviousWorkersRunning)
        );
        assert!(r.lock.control().retired_keyboard.is_none());
        assert!(r.lock.control().retired_mouse.is_some());
        mouse_done.store(true, Ordering::SeqCst);
        r.lock.lock_with_generation(OPTS, 2).unwrap();
        assert!(r.lock.control().retired_mouse.is_none());
        assert!(!r.lock.status().restore_pending);
        r.lock.unlock();
    }

    #[test]
    fn authorized_unlock_retry_waits_for_hooks_and_retries_capture_before_clearing_pending() {
        struct RetryingCapture(Arc<AtomicBool>);
        impl CaptureHost for RetryingCapture {
            fn exclude(&self, _: Hwnd) -> bool {
                true
            }
            fn release(&self, _: Hwnd) -> bool {
                self.0.load(Ordering::SeqCst)
            }
        }
        let mut r = rig(false, false);
        let capture_ok = Arc::new(AtomicBool::new(false));
        Arc::get_mut(&mut r.lock.shared).unwrap().ports.capture =
            Arc::new(RetryingCapture(capture_ok.clone()));
        r.lock.lock_with_generation(OPTS, 1).unwrap();
        r.kb.lock().unwrap().refuse_stop = true;
        r.lock.unlock();
        assert!(r.lock.status().restore_pending);
        assert!(r.lock.recover_on_start().outcome.is_none());
        assert!(r.lock.status().restore_pending);
        r.kb.lock().unwrap().refuse_stop = false;
        r.lock.unlock();
        assert!(r.lock.status().restore_pending);
        assert_eq!(
            r.lock.lock_with_generation(OPTS, 2),
            Err(LockError::RestorationIncomplete)
        );
        capture_ok.store(true, Ordering::SeqCst);
        r.lock.unlock();
        assert!(!r.lock.status().restore_pending);
        r.lock.lock_with_generation(OPTS, 2).unwrap();
        r.lock.unlock();
    }
}
