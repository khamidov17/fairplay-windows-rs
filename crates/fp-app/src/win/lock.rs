//! `LockHost` over `fp_lockdown::Lockdown`.
//!
//! `Lockdown` unlocks in its `Drop` (right for a process that is going away on its own, wrong for an app whose
//! window is closed or whose panic unwinds). It is therefore held in `ManuallyDrop` and never dropped: the
//! only way off is [`LockHost::unlock`], which needs a [`ReleaseAuthority`] only the app can build. If the
//! process dies, the watchdog and the next launch's `recover_on_start` restore the PC.

use super::glue::{WinProbe, WinProcessHost, WinProcessRules};
use crate::api::{Event, ToolbarAction};
use crate::config::AppConfig;
use crate::host::Poster;
use crate::ports::{LockHost, RecoverReport, ReleaseAuthority};
use fp_core::process_consent::{ClosePolicy, PreLockChoice};
use fp_lockdown::events::LogSink;
use fp_lockdown::lockdown::{
    Callbacks, LockError, LockOptions, LockStatus, Lockdown, LockdownConfig,
};
use fp_lockdown::polite::AppInWay;
use fp_lockdown::ports::LockSurface;
use fp_lockdown::win::ports::{External, WindowsSetup, windows_ports};
use fp_windows::lock_marker::{OperationGuard, UpdateLockMarker};
use fp_windows::runtime::ApplicationLease;
use fp_windows::watchdog::JOURNAL_FILE;
use std::mem::ManuallyDrop;
#[cfg(test)]
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Development builds only: extra program names that stay open, separated by commas.
const DEV_KEEP_VARIABLE: &str = "FAIRPLAY_DEV_KEEP";

pub struct WinLock {
    inner: ManuallyDrop<Lockdown>,
    generation: Arc<AtomicU64>,
    transition: Mutex<()>,
    marker: UpdateLockMarker,
    vpn: super::vpn::VpnHost,
    operation: ManuallyDrop<Mutex<Option<OperationGuard>>>,
    /// An exam needs the separate exam desktop (always in release; in development unless it is turned off).
    exam_screen_required: bool,
}

fn release_idle_operation(
    operation: &mut Option<OperationGuard>,
    status: LockStatus,
    marker_pending: bool,
) {
    if !status.locked && !status.previewing && !status.restore_pending && !marker_pending {
        *operation = None;
    }
}

impl WinLock {
    /// Build the lock. Call on the thread that runs the exam window's message loop (the desktop is detected
    /// and the input desktop identity is captured there).
    pub fn new(
        config: &AppConfig,
        surface: Arc<dyn LockSurface>,
        poster: Poster,
        lease: &'static ApplicationLease,
    ) -> Result<Self, String> {
        let state_dir = lease.directory().to_path_buf();
        let file_log = Arc::new(
            fp_windows::diagnostic_log::DiagnosticLog::start(
                state_dir.join("logs"),
                config.is_dev(),
            )
            .map_err(|_| "the diagnostic worker could not start".to_owned())?,
        );
        let log: LogSink = {
            let file_log = file_log.clone();
            Arc::new(move |category: &str, message: &str| file_log.write(category, message))
        };
        let ports = windows_ports(
            External {
                surface,
                procs: Arc::new(WinProcessHost),
                rules: Arc::new(WinProcessRules),
                probe: Arc::new(WinProbe::new()),
            },
            WindowsSetup {
                state_dir: state_dir.clone(),
                policy_journal: state_dir.join(JOURNAL_FILE),
                lease: lease.identity(),
                log: log.clone(),
            },
        )
        .map_err(|error| format!("{error:?}"))?;
        let extra_keep = if config.is_dev() {
            std::env::var(DEV_KEEP_VARIABLE)
                .map(|list| {
                    list.split(',')
                        .map(|name| name.trim().to_owned())
                        .filter(|name| !name.is_empty())
                        .take(64)
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let exam_screen_required = config.require_separate_desktop()
            || fp_lockdown::exam_desktop::separate_desktop_enabled(
                config.is_dev(),
                if config.is_dev() {
                    std::env::var("FAIRPLAY_SEPARATE_DESKTOP").ok()
                } else {
                    None
                }
                .as_deref(),
            );
        let cfg = LockdownConfig {
            state_dir,
            allow_vm_for_dev: config.is_dev(),
            require_separate_desktop: config.require_separate_desktop(),
            extra_keep,
        };
        let generation = Arc::new(AtomicU64::new(0));
        let callbacks = Callbacks {
            on_event: {
                let poster = poster.clone();
                let generation = generation.clone();
                let event_log = log.clone();
                Arc::new(move |kind: &str, detail: &str| {
                    event_log("event", &format!("{kind}: {detail}"));
                    poster.send(Event::NativeGuardEvent {
                        generation: generation.load(Ordering::SeqCst),
                        kind: kind.to_owned(),
                        detail: detail.to_owned(),
                    })
                })
            },
            on_emergency_exit: {
                let poster = poster.clone();
                Arc::new(move || poster.send(Event::EmergencyExit))
            },
            on_reload: {
                let poster = poster.clone();
                Arc::new(move |_reload| poster.send(Event::Toolbar(ToolbarAction::Reload)))
            },
            log,
        };
        Ok(Self {
            inner: ManuallyDrop::new(Lockdown::new(ports, cfg, callbacks)),
            generation,
            transition: Mutex::new(()),
            marker: UpdateLockMarker::new(lease.identity()),
            vpn: super::vpn::VpnHost::default(),
            operation: ManuallyDrop::new(Mutex::new(None)),
            exam_screen_required,
        })
    }
}

impl LockHost for WinLock {
    fn ensure_restore_run_once(&self) -> bool {
        fp_windows::run_once::RunOnce::default()
            .arm_current()
            .is_ok()
    }
    fn recover_on_start(&self) -> RecoverReport {
        let operation = match OperationGuard::acquire(self.marker.directory()) {
            Ok(operation) => operation,
            Err(_) => {
                return RecoverReport {
                    restored_something: false,
                    clean: false,
                };
            }
        };
        if fp_windows::run_once::ensure_no_live_legacy_owner(self.marker.directory()).is_err() {
            return RecoverReport {
                restored_something: false,
                clean: false,
            };
        }
        let recovery = self.inner.recover_on_start();
        let mut clean = recovery.outcome.is_none_or(|outcome| outcome.clean())
            && !self.inner.status().restore_pending;
        if clean && self.marker.is_pending() {
            clean = self.marker.clear_recovered_owner(&operation).is_ok();
        }
        if clean {
            let recovery_entry = fp_windows::run_once::RunOnce::default();
            let _ = recovery_entry.clear();
            let _ = recovery_entry.remove_legacy();
        }
        RecoverReport {
            restored_something: recovery
                .outcome
                .is_some_and(|outcome| outcome.restored_something()),
            clean,
        }
    }

    fn exam_screen_ready(&self) -> bool {
        !self.exam_screen_required
            || fp_lockdown::win::exam_desktop::is_current_process_on_exam_desktop()
    }

    fn lock(&self, options: LockOptions) -> Result<(), LockError> {
        if self.inner.is_locked() {
            return Ok(());
        }
        let generation = self
            .generation
            .load(Ordering::SeqCst)
            .checked_add(1)
            .ok_or(LockError::InvalidGeneration)?;
        self.lock_with_generation(options, generation)
    }

    fn lock_with_generation(&self, options: LockOptions, generation: u64) -> Result<(), LockError> {
        let _transition = self
            .transition
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let prior = self.generation.load(Ordering::SeqCst);
        if self.inner.is_locked() {
            return if generation == prior && generation != 0 {
                Ok(())
            } else {
                Err(LockError::InvalidGeneration)
            };
        }
        if generation <= prior {
            return Err(LockError::InvalidGeneration);
        }
        let mut operation = self
            .operation
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if operation.is_none() {
            *operation = Some(
                OperationGuard::acquire(self.marker.directory())
                    .map_err(|_| LockError::RecoveryMarkerUnavailable)?,
            );
        }
        if !self.ensure_restore_run_once() {
            release_idle_operation(
                &mut operation,
                self.inner.status(),
                self.marker.is_pending(),
            );
            return Err(LockError::RecoveryMarkerUnavailable);
        }
        let previous = match self.marker.begin(generation) {
            Ok(previous) => previous,
            Err(_) => {
                release_idle_operation(
                    &mut operation,
                    self.inner.status(),
                    self.marker.is_pending(),
                );
                return Err(LockError::RecoveryMarkerUnavailable);
            }
        };
        self.generation.store(generation, Ordering::SeqCst);
        let result = self.inner.lock_with_generation(options, generation);
        if result.is_ok() {
            // A watchdog relaunch waits for this: the lock is in force, so it need not restore the PC.
            fp_windows::relock_confirm::signal_from_env();
        }
        if result.is_err() {
            let status = self.inner.status();
            if !status.locked && !status.previewing && !status.restore_pending {
                self.generation.store(prior, Ordering::SeqCst);
                if self.marker.cancel(generation, previous).is_ok() && !self.marker.is_pending() {
                    let _ = fp_windows::run_once::RunOnce::default().clear();
                    *operation = None;
                }
            }
        }
        result
    }

    fn unlock(&self, authority: ReleaseAuthority) {
        let _transition = self
            .transition
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let _reason = authority.reason();
        self.vpn.end(self.inner.vpn_front());
        self.inner.unlock();
        let status = self.inner.status();
        if !status.locked
            && !status.restore_pending
            && self
                .marker
                .release(self.generation.load(Ordering::SeqCst))
                .is_ok()
        {
            let _ = fp_windows::run_once::RunOnce::default().clear();
            *self
                .operation
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = None;
        }
    }

    fn is_locked(&self) -> bool {
        self.inner.is_locked()
    }

    fn status(&self) -> LockStatus {
        self.inner.status()
    }

    fn polite_prepare(&self, choice: PreLockChoice, listed: &[AppInWay]) {
        let polite = self.inner.polite();
        polite.set_policy(ClosePolicy::Polite);
        polite.record(choice, listed);
    }

    fn polite_reset(&self) {
        self.inner.polite().reset();
    }

    fn apps_in_the_way(&self) -> Vec<AppInWay> {
        self.inner.apps_in_the_way()
    }
    fn preflight_apps(&self) -> fp_lockdown::process_guard::PreflightApps {
        self.inner.preflight_apps()
    }

    fn quit_apps(&self, total: Duration) -> Vec<String> {
        self.inner.quit_apps(total)
    }

    fn teacher_allowed(&self, names: Vec<String>, locked: bool) -> bool {
        self.inner.teacher_allowed().update(names, locked)
    }

    fn restart_reporting(&self) {
        self.inner.restart_reporting();
    }

    fn request_check(&self) {
        self.inner.request_check();
    }

    fn check_summary(&self) -> String {
        self.inner.check_summary()
    }

    fn clear_clipboard(&self) {
        self.inner.clear_clipboard();
    }

    fn set_reload_allowed(&self, allowed: bool, options: LockOptions) {
        self.inner.set_reload_allowed(allowed, options);
    }

    fn close_blocked_now(&self) {
        self.inner.close_blocked_now();
    }

    fn start_preview(&self) -> bool {
        use fp_update::apply::ExamActivity;
        let _transition = self
            .transition
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if self.inner.is_locked() || self.inner.is_previewing() {
            return false;
        }
        let mut operation = self
            .operation
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if operation.is_some() {
            return false;
        }
        let Ok(gate) = OperationGuard::acquire(self.marker.directory()) else {
            return false;
        };
        if (fp_update::apply::MarkerActivity {
            data_dir: self.marker.directory().to_owned(),
        })
        .context()
        .locked
        {
            return false;
        }
        if !self.ensure_restore_run_once() {
            return false;
        }
        *operation = Some(gate);
        let started = self.inner.start_preview();
        if !started {
            let status = self.inner.status();
            if !status.locked && !status.previewing && !status.restore_pending {
                let _ = fp_windows::run_once::RunOnce::default().clear();
                *operation = None;
            }
        }
        started
    }

    fn stop_preview(&self) {
        let _transition = self
            .transition
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.inner.stop_preview();
        let status = self.inner.status();
        if !status.locked
            && !status.previewing
            && !status.restore_pending
            && !self.marker.is_pending()
        {
            let _ = fp_windows::run_once::RunOnce::default().clear();
            *self
                .operation
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = None;
        }
    }

    fn vpn_installed(&self) -> Option<String> {
        self.vpn.installed()
    }

    fn vpn_connected(&self) -> bool {
        fp_windows::network::vpn_connected().unwrap_or(false)
    }

    fn vpn_begin(&self, generation: u64, window: u64, duration: Duration) -> bool {
        let _transition = self
            .transition
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.inner.is_locked()
            && generation == self.generation.load(Ordering::SeqCst)
            && self
                .vpn
                .begin(generation, window, duration, self.inner.vpn_front())
    }

    fn vpn_launch(&self, generation: u64, window: u64) -> Result<String, String> {
        self.vpn.launch(generation, window)
    }

    fn vpn_end(&self) {
        self.vpn.end(self.inner.vpn_front());
    }

    fn is_previewing(&self) -> bool {
        self.inner.is_previewing()
    }
}

#[cfg(test)]
mod operation_tests {
    use super::*;
    use rand_core::{OsRng, RngCore};

    struct Fixture(PathBuf);

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn failed_marker_start_cannot_release_preview_or_restore_operation_gate() {
        let path = std::env::temp_dir().join(format!(
            "fairplay-app-preview-gate-{}-{}",
            std::process::id(),
            OsRng.next_u64()
        ));
        std::fs::create_dir(&path).unwrap();
        let fixture = Fixture(path);
        let lease = ApplicationLease::acquire(&fixture.0).unwrap();
        let marker = UpdateLockMarker::new(lease.identity());
        let mut operation = Some(OperationGuard::acquire(&fixture.0).unwrap());
        assert!(marker.begin(0).is_err());
        assert!(!marker.is_pending());
        let status = |locked, previewing, restore_pending| LockStatus {
            locked,
            previewing,
            restore_pending,
            summary: String::new(),
            blocking: None,
            lock_mode: None,
            machine_policy_applied: false,
        };
        for active in [
            status(false, true, false),
            status(false, false, true),
            status(true, false, false),
        ] {
            release_idle_operation(&mut operation, active, marker.is_pending());
            assert!(OperationGuard::acquire(&fixture.0).is_err());
        }
        release_idle_operation(&mut operation, status(false, false, false), true);
        assert!(OperationGuard::acquire(&fixture.0).is_err());
        release_idle_operation(&mut operation, status(false, false, false), false);
        assert!(operation.is_none());
        assert!(OperationGuard::acquire(&fixture.0).is_ok());
    }
}
