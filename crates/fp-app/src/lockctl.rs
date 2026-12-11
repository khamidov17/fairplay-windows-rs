//! Lock ownership. One place decides when the machine is locked and when it is released.
//!
//! * Lockdown effects begin only after the trusted helper reported ready ([`App::begin_lock`]).
//! * [`App::release_lock`] is the only code that calls `LockHost::unlock`, and it is reached only from
//!   an authorised release: a signed hand-in permit, a Connect release, a verified native exit code or
//!   signed receipt, an invigilator's verified exit, a pre-exam lock that ended, or a lock that never
//!   completed. Each caller names its reason.
//! * Component cleanup ([`App::shutdown`]) never unlocks. A crash or a normal process exit while locked
//!   leaves the lock evidence and the helper in place; the watchdog restores and relaunches, and the
//!   relaunched app lets the lock end only through an authorised release again.

use crate::app::{App, TimerId};
use crate::ports::ReleaseAuthority;
use fp_lockdown::lockdown::{LockError, LockOptions};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockOwner {
    /// The pre-exam lock of the server page (and the first stage of the native lock).
    PreLock,
    /// A managed (v1) server exam.
    Managed,
    /// The DKU OJ native exam.
    Native,
    /// A Connect v2 device exam.
    Connect,
    /// A generic external website exam.
    Generic,
    /// A Canvas exam.
    Canvas,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockRefusal {
    /// Something already holds the lock.
    Busy,
    /// The pinned helper is missing or not ready: nothing was changed.
    HelperNotReady,
    /// The lockdown refused for another reason: nothing was changed.
    Refused,
    /// Windows refused the keyboard hook. The hook is mandatory (Mac: no keyboard tap, no lock): nothing was
    /// changed.
    KeyboardHook,
    /// The separate exam screen is not available here. There is no lock on the normal desktop (Mac: a lock
    /// that cannot be confirmed is not kept): nothing was changed.
    NoExamScreen,
}

/// What the student reads when a refusal ends an exam start. The words follow the Mac app
/// (`ExamLock.strictFailedText`, `ExamLock.message(for: .exitNotReachable)`).
pub const KEYBOARD_LOCK_TEXT: &str =
    "FairPlay could not start its keyboard lock, so it did not lock. Your PC is not locked.";
pub const EXAM_SCREEN_TEXT: &str =
    "FairPlay could not open its secure exam screen, so it did not lock. Your PC is not locked.";

impl LockRefusal {
    /// The Mac-worded sentence for the refusals that follow a Mac rule (no keyboard lock, no confirmed
    /// lock screen); the others keep the sentence of the flow that asked.
    pub fn student_text(self) -> Option<&'static str> {
        match self {
            Self::KeyboardHook => Some(KEYBOARD_LOCK_TEXT),
            Self::NoExamScreen => Some(EXAM_SCREEN_TEXT),
            Self::Busy | Self::HelperNotReady | Self::Refused => None,
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct LockCtl {
    owner: Option<LockOwner>,
    generation: u64,
    restore_timer: Option<TimerId>,
}

impl App {
    pub(crate) fn lock_owner(&self) -> Option<LockOwner> {
        self.lockctl.owner
    }

    pub(crate) fn lock_generation(&self) -> u64 {
        self.lockctl.generation
    }

    /// True while any flow holds the lock (the updater and Quit refuse to act meanwhile).
    pub(crate) fn lock_held(&self) -> bool {
        self.lockctl.owner.is_some() || self.p.lock.is_locked()
    }

    /// Start the lock for `owner`. The helper is started first and must answer ready; only then do the
    /// lockdown effects begin. On any refusal nothing was changed and the helper this call started is
    /// released again (there is no lock for it to guard).
    pub(crate) fn begin_lock(
        &mut self,
        owner: LockOwner,
        options: LockOptions,
    ) -> Result<(), LockRefusal> {
        if self.terminal()
            || self.generic_aborting()
            || self.lockctl.owner.is_some()
            || self.lockctl.restore_timer.is_some()
            || self.p.lock.is_locked()
            || self.p.lock.status().restore_pending
        {
            return Err(LockRefusal::Busy);
        }
        if !self.p.lock.exam_screen_ready() {
            self.log(
                "lock",
                "the separate exam screen is not available: the exam is refused, nothing is locked",
            );
            return Err(LockRefusal::NoExamScreen);
        }
        let generation = self
            .lockctl
            .generation
            .checked_add(1)
            .ok_or(LockRefusal::Refused)?;
        let started_here = !self.p.helper.is_running();
        if self.p.helper.start(generation).is_err() {
            self.log("lock", "the safety helper did not answer ready: no lock");
            return Err(LockRefusal::HelperNotReady);
        }
        if let Err(error) = self.p.lock.lock_with_generation(options, generation) {
            if self.p.lock.status().restore_pending {
                self.schedule_restore_retry("the lock never started");
            } else if started_here {
                let _ = self
                    .p
                    .helper
                    .release(&ReleaseAuthority::new("the lock never started"));
            }
            return Err(if error == LockError::KeyboardHookRefused {
                self.log(
                    "lock",
                    "the keyboard hook was refused: nothing is locked (the hook is mandatory)",
                );
                LockRefusal::KeyboardHook
            } else {
                LockRefusal::Refused
            });
        }
        self.lockctl.generation = generation;
        self.lockctl.owner = Some(owner);
        self.arm_exam_restart();
        Ok(())
    }

    /// The pre-exam lock becomes the exam lock of `owner` without unlocking.
    pub(crate) fn promote_lock(&mut self, owner: LockOwner) {
        if self.lockctl.owner.is_some() {
            self.lockctl.owner = Some(owner);
            self.arm_exam_restart();
        }
    }

    pub(crate) fn arm_exam_restart(&mut self) {
        if self
            .lockctl
            .owner
            .is_some_and(|owner| owner != LockOwner::PreLock)
            && self
                .p
                .helper
                .arm_restart(match self.lockctl.owner {
                    Some(LockOwner::Native) => fp_core::watchdog::RestartMode::Native,
                    Some(LockOwner::Managed) => fp_core::watchdog::RestartMode::Managed,
                    _ => fp_core::watchdog::RestartMode::Site,
                })
                .is_err()
        {
            self.log(
                "lock",
                "the safety helper could not arm exam crash restart; the lock remains held",
            );
        }
    }

    /// The only unlock. `reason` names the authority and is written to the log and the teacher's events.
    pub(crate) fn release_lock(&mut self, reason: &'static str) {
        if self.lockctl.owner.is_none() && !self.p.lock.is_locked() {
            return;
        }
        self.log("lock", format!("release: {reason}"));
        self.p.lock.unlock(ReleaseAuthority::new(reason));
        if self.p.lock.is_locked() {
            self.log("lock", "release failed: still locked");
            return;
        }
        if self.p.helper.disarm_restart().is_err() {
            self.log(
                "lock",
                "the safety helper could not clear crash restart after authorized release",
            );
            return;
        }
        if !self.p.lock.status().restore_pending {
            let released = self.p.helper.release(&ReleaseAuthority::new(reason));
            self.log(
                "lock",
                format!("safety helper release: ok={}", released.is_ok()),
            );
        }
        self.lockctl.owner = None;
        if self.p.lock.status().restore_pending {
            self.schedule_restore_retry(reason);
        }
    }

    fn schedule_restore_retry(&mut self, reason: &'static str) {
        if self.lockctl.restore_timer.is_some() {
            return;
        }
        let generation = self.lock_generation();
        self.lockctl.restore_timer = Some(self.after(Duration::from_secs(1), move |app| {
            app.lockctl.restore_timer = None;
            if app.lock_generation() != generation || app.lock_owner().is_some() {
                return;
            }
            app.p.lock.unlock(ReleaseAuthority::new(reason));
            if app.p.lock.is_locked() || app.p.lock.status().restore_pending {
                app.schedule_restore_retry(reason);
            } else if app.p.helper.disarm_restart().is_err() {
                app.log(
                    "lock",
                    "restoration completed but helper disarm failed; retrying",
                );
                app.schedule_restore_retry(reason);
            } else {
                let _ = app.p.helper.release(&ReleaseAuthority::new(reason));
            }
        }));
    }

    /// The process is going away: drop timers and pending work only. The lock, the helper and the lock
    /// evidence stay exactly as they are.
    pub fn shutdown(&mut self) {
        self.shutdown_work();
    }
}
