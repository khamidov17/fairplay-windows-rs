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
use std::io::Write;
use std::mem::ManuallyDrop;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const LOG_FILE: &str = "lockdown.log";
/// The log is cut to a fresh file when it passes this size (the old one is kept once as `.old`).
const LOG_LIMIT: u64 = 256 * 1024;
/// Development builds only: extra program names that stay open, separated by commas.
const DEV_KEEP_VARIABLE: &str = "FAIRPLAY_DEV_KEEP";

pub struct WinLock {
    inner: ManuallyDrop<Lockdown>,
    generation: Arc<AtomicU64>,
    transition: Mutex<()>,
    marker: UpdateLockMarker,
    operation: ManuallyDrop<Mutex<Option<OperationGuard>>>,
}

struct FileLog {
    path: PathBuf,
    gate: Mutex<()>,
}

impl FileLog {
    fn line(&self, category: &str, message: &str) {
        let _gate = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        if std::fs::metadata(&self.path).is_ok_and(|meta| meta.len() > LOG_LIMIT) {
            let _ = std::fs::rename(&self.path, self.path.with_extension("log.old"));
        }
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            let clean: String = message
                .chars()
                .map(|ch| if ch.is_control() { ' ' } else { ch })
                .take(400)
                .collect();
            let _ = writeln!(file, "{category}: {clean}");
        }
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
        let file_log = Arc::new(FileLog {
            path: state_dir.join(LOG_FILE),
            gate: Mutex::new(()),
        });
        let log: LogSink = {
            let file_log = file_log.clone();
            Arc::new(move |category: &str, message: &str| file_log.line(category, message))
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
                Arc::new(move |kind: &str, detail: &str| {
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
            operation: ManuallyDrop::new(Mutex::new(None)),
        })
    }
}

impl LockHost for WinLock {
    fn recover_on_start(&self) -> RecoverReport {
        let operation = if self.marker.is_pending() {
            match OperationGuard::acquire(self.marker.directory()) {
                Ok(operation) => Some(operation),
                Err(_) => {
                    return RecoverReport {
                        restored_something: false,
                        clean: false,
                    };
                }
            }
        } else {
            None
        };
        let recovery = self.inner.recover_on_start();
        let mut clean = recovery.outcome.is_none_or(|outcome| outcome.clean())
            && !self.inner.status().restore_pending;
        if clean && let Some(operation) = operation.as_ref() {
            clean = self.marker.clear_recovered_owner(operation).is_ok();
        }
        RecoverReport {
            restored_something: recovery
                .outcome
                .is_some_and(|outcome| outcome.restored_something()),
            clean,
        }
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
        let previous = match self.marker.begin(generation) {
            Ok(previous) => previous,
            Err(_) => {
                if !self.marker.is_pending() {
                    *operation = None;
                }
                return Err(LockError::RecoveryMarkerUnavailable);
            }
        };
        self.generation.store(generation, Ordering::SeqCst);
        let result = self.inner.lock_with_generation(options, generation);
        if result.is_err() {
            let status = self.inner.status();
            if !status.locked && !status.restore_pending {
                self.generation.store(prior, Ordering::SeqCst);
                if self.marker.cancel(generation, previous).is_ok() && !self.marker.is_pending() {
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
        self.inner.unlock();
        let status = self.inner.status();
        if !status.locked
            && !status.restore_pending
            && self
                .marker
                .release(self.generation.load(Ordering::SeqCst))
                .is_ok()
        {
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
        self.inner.start_preview()
    }

    fn stop_preview(&self) {
        self.inner.stop_preview();
    }

    fn is_previewing(&self) -> bool {
        self.inner.is_previewing()
    }
}
