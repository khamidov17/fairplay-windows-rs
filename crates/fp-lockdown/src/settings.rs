//! Accessibility hotkeys while locked (C# `AccessibilityKeys`) and the combined
//! [`Settings`] the lock restores.
//!
//! Turns off the Sticky Keys / Filter Keys / Toggle Keys HOTKEYS while locked (Shift x5, holding
//! right Shift 8 s, holding NumLock 5 s). Their pop-up dialogs link to the Settings app, which
//! is a way out of the exam: Safe Exam Browser disables them for the same reason. Only the
//! hotkey bit is cleared: a student who already has Sticky Keys switched ON keeps it on.
//!
//! Changes are made without `SPIF_UPDATEINIFILE`, so they never outlive the sign-in session; the
//! original flags are also journaled to a file BEFORE the change and put back on unlock or by
//! the restore sequence (watchdog / next launch / `--restore-only`).

use crate::events::LogSink;
use crate::machine_policy::MachinePolicy;
use crate::ports::SystemSettings;
use fp_core::accessibility::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// The journaled hotkey state of one application directory. The decisions (what is the true
/// original, what is restored, owner binding, per-feature progress) are
/// `fp_core::accessibility`; the real one is `fp_windows::accessibility::WindowsAccessibility`.
pub trait HotkeyJournal: Send + Sync {
    /// Journal the original state, then clear the three hotkeys.
    fn disable(&self, generation: u64) -> Result<(), Error>;
    /// Put back the hotkeys of a journal left by an earlier run. The application lease is held,
    /// so that run is gone.
    fn recover_stale(&self) -> Result<(), Error>;
    /// Restore and delete a journal of the C# app (`accessibility-keys.json`).
    fn restore_legacy(&self) -> Result<bool, Error>;
    /// A journal is still on disk (or unreadable).
    fn has_pending(&self) -> bool;
}

/// Turns off the Sticky Keys / Filter Keys / Toggle Keys hotkeys while locked and puts them back.
pub struct AccessibilityKeys {
    journal: Arc<dyn HotkeyJournal>,
    /// The generation the shell told the watchdog about (shared with the registry policy); the
    /// journal is bound to it so the watchdog can restore after a crash.
    generation: Arc<AtomicU64>,
    log: LogSink,
}

impl AccessibilityKeys {
    pub fn new(journal: Arc<dyn HotkeyJournal>, generation: Arc<AtomicU64>, log: LogSink) -> Self {
        Self {
            journal,
            generation,
            log,
        }
    }

    /// Clear the three hotkeys. Returns false if Windows refused or the journal could not be
    /// written (without a journal the change could not be undone after a crash).
    pub fn disable_hotkeys(&self) -> bool {
        // A C# leftover holds the true original: put it back first so it is what gets journaled.
        if let Err(error) = self.journal.restore_legacy() {
            (self.log)("lock", &format!("accessibility legacy journal: {error:?}"));
            return false;
        }
        let generation = self.generation.load(Ordering::SeqCst).max(1);
        let mut result = self.journal.disable(generation);
        if result == Err(Error::Conflict) {
            // A journal of an earlier generation of THIS run (or of a dead run) that could not
            // be restored then: restore it with its own binding, then lock again.
            result = self
                .journal
                .recover_stale()
                .and_then(|()| self.journal.disable(generation));
        }
        let ok = result.is_ok();
        (self.log)("lock", &format!("accessibility hotkeys disabled ok={ok}"));
        ok
    }

    /// Put the journaled hotkeys back. Safe to call any time. A journal that could not be
    /// applied stays for the next attempt.
    pub fn restore(&self) -> bool {
        let legacy_clean = match self.journal.restore_legacy() {
            Ok(_) => true,
            Err(error) => {
                (self.log)("lock", &format!("accessibility legacy journal: {error:?}"));
                false
            }
        };
        let had = self.journal.has_pending();
        let clean = match self.journal.recover_stale() {
            Ok(()) => {
                if had {
                    (self.log)("lock", "accessibility hotkeys restored");
                }
                !self.journal.has_pending()
            }
            Err(error) => {
                (self.log)(
                    "lock",
                    &format!("accessibility hotkeys not restored yet: {error:?}"),
                );
                false
            }
        };
        legacy_clean && clean
    }

    pub fn has_leftover(&self) -> bool {
        self.journal.has_pending()
    }
}

/// The accessibility hotkeys plus the elevated machine policy, as one [`SystemSettings`].
pub struct Settings {
    pub keys: AccessibilityKeys,
    pub machine: MachinePolicy,
}

impl SystemSettings for Settings {
    fn disable_accessibility_hotkeys(&self) -> bool {
        self.keys.disable_hotkeys()
    }
    fn restore_accessibility_hotkeys(&self) -> bool {
        self.keys.restore()
    }
    fn apply_machine_policy(&self) -> bool {
        self.machine.apply()
    }
    fn restore_machine_policy(&self) -> bool {
        self.machine.restore()
    }
    fn is_elevated(&self) -> bool {
        self.machine.is_elevated()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fp_core::accessibility::{self, Binding, Feature, Hotkeys, Snapshot, Store};
    use std::sync::Mutex;

    /// The real decision core (`fp_core::accessibility`) over in-memory effects.
    struct Fake {
        snapshot: Mutex<Option<Snapshot>>,
        keys: Mutex<[bool; 3]>,
        refuse_set: Mutex<bool>,
        legacy: Mutex<Option<[bool; 3]>>,
        /// The process identity the journal is bound to (pid, creation time).
        owner: (u32, u64),
    }

    struct Journal<'a>(&'a Fake);
    struct Keys<'a>(&'a Fake);

    impl Store for Journal<'_> {
        fn load(&mut self) -> Result<Option<Snapshot>, Error> {
            Ok(self.0.snapshot.lock().unwrap().clone())
        }
        fn compare_and_store(
            &mut self,
            expected: Option<&Snapshot>,
            replacement: Option<&Snapshot>,
        ) -> Result<(), Error> {
            let mut snapshot = self.0.snapshot.lock().unwrap();
            if snapshot.as_ref() != expected {
                return Err(Error::Conflict);
            }
            *snapshot = replacement.cloned();
            Ok(())
        }
    }

    impl Hotkeys for Keys<'_> {
        fn read(&mut self, feature: Feature) -> Result<bool, Error> {
            Ok(self.0.keys.lock().unwrap()[feature as usize])
        }
        fn set(&mut self, feature: Feature, active: bool) -> Result<(), Error> {
            if *self.0.refuse_set.lock().unwrap() {
                return Err(Error::Effect);
            }
            self.0.keys.lock().unwrap()[feature as usize] = active;
            Ok(())
        }
    }

    impl Fake {
        fn with(keys: [bool; 3]) -> Arc<Self> {
            Arc::new(Self {
                snapshot: Mutex::new(None),
                keys: Mutex::new(keys),
                refuse_set: Mutex::new(false),
                legacy: Mutex::new(None),
                owner: (10, 20),
            })
        }
        fn keys(&self) -> [bool; 3] {
            *self.keys.lock().unwrap()
        }
    }

    impl HotkeyJournal for Fake {
        fn disable(&self, generation: u64) -> Result<(), Error> {
            let binding = Binding::new(self.owner.0, self.owner.1, generation)?;
            accessibility::disable(&mut Journal(self), &mut Keys(self), binding)
        }
        fn recover_stale(&self) -> Result<(), Error> {
            let record = self.snapshot.lock().unwrap().clone();
            match record {
                None => Ok(()),
                Some(record) => {
                    accessibility::restore(&mut Journal(self), &mut Keys(self), record.binding())
                }
            }
        }
        fn restore_legacy(&self) -> Result<bool, Error> {
            let Some(saved) = self.legacy.lock().unwrap().take() else {
                return Ok(false);
            };
            for feature in Feature::ALL {
                Keys(self).set(feature, saved[feature as usize])?;
            }
            Ok(true)
        }
        fn has_pending(&self) -> bool {
            self.snapshot.lock().unwrap().is_some()
        }
    }

    fn rig(keys: [bool; 3]) -> (Arc<Fake>, AccessibilityKeys, Arc<AtomicU64>) {
        let fake = Fake::with(keys);
        let generation = Arc::new(AtomicU64::new(1));
        let access =
            AccessibilityKeys::new(fake.clone(), generation.clone(), crate::events::null_log());
        (fake, access, generation)
    }

    #[test]
    fn the_hotkeys_are_cleared_and_put_back_exactly() {
        let (fake, keys, _) = rig([true, false, true]);
        assert!(keys.disable_hotkeys());
        assert_eq!(fake.keys(), [false; 3]);
        assert!(keys.has_leftover(), "journaled before the change");
        keys.restore();
        assert_eq!(fake.keys(), [true, false, true]);
        assert!(!keys.has_leftover());
    }

    #[test]
    fn a_relock_keeps_the_true_original() {
        let (fake, keys, _) = rig([true, true, true]);
        assert!(keys.disable_hotkeys());
        assert!(keys.disable_hotkeys()); // the second lock sees the disabled flags
        keys.restore();
        assert_eq!(fake.keys(), [true; 3]);
    }

    #[test]
    fn a_failed_set_is_reported_and_a_failed_restore_is_retried() {
        let (fake, keys, _) = rig([true; 3]);
        *fake.refuse_set.lock().unwrap() = true;
        assert!(!keys.disable_hotkeys());
        assert!(keys.has_leftover(), "journaled before the attempt");
        assert!(!keys.restore());
        assert!(keys.has_leftover(), "could not set: kept for the next try");
        *fake.refuse_set.lock().unwrap() = false;
        assert!(keys.restore());
        assert!(!keys.has_leftover());
        assert_eq!(fake.keys(), [true; 3]);
    }

    #[test]
    fn a_journal_of_an_earlier_generation_is_restored_before_the_next_lock() {
        let (fake, keys, generation) = rig([true, false, true]);
        assert!(keys.disable_hotkeys());
        // the unlock never ran; the next lock has a new generation
        generation.store(2, Ordering::SeqCst);
        assert!(keys.disable_hotkeys());
        assert_eq!(fake.keys(), [false; 3]);
        keys.restore();
        assert_eq!(
            fake.keys(),
            [true, false, true],
            "the TRUE original survived"
        );
    }

    #[test]
    fn failed_legacy_restoration_refuses_new_effects_and_new_journal() {
        let (fake, keys, _) = rig([false; 3]);
        *fake.legacy.lock().unwrap() = Some([true; 3]);
        *fake.refuse_set.lock().unwrap() = true;
        assert!(!keys.disable_hotkeys());
        assert!(fake.snapshot.lock().unwrap().is_none());
        assert_eq!(fake.keys(), [false; 3]);
    }

    #[test]
    fn a_csharp_leftover_is_restored_before_the_lock_journals_the_original() {
        let (fake, keys, _) = rig([false; 3]);
        *fake.legacy.lock().unwrap() = Some([true, true, false]);
        assert!(keys.disable_hotkeys());
        keys.restore();
        assert_eq!(fake.keys(), [true, true, false]);
    }
}
