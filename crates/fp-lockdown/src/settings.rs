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
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;

/// `SKF_/FKF_/TKF_HOTKEYACTIVE`.
pub const HOTKEY_ACTIVE: u32 = 0x0000_0004;
pub const FILE_NAME: &str = "accessibility-keys.json";

/// The flag words of the three features (`dwFlags` of STICKYKEYS / FILTERKEYS / TOGGLEKEYS).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeyFlags {
    #[serde(rename = "Sticky")]
    pub sticky: u32,
    #[serde(rename = "Filter")]
    pub filter: u32,
    #[serde(rename = "Toggle")]
    pub toggle: u32,
}

impl HotkeyFlags {
    /// The same flags with the hotkey bit cleared.
    pub fn without_hotkeys(self) -> Self {
        Self {
            sticky: self.sticky & !HOTKEY_ACTIVE,
            filter: self.filter & !HOTKEY_ACTIVE,
            toggle: self.toggle & !HOTKEY_ACTIVE,
        }
    }

    /// Put the saved hotkey bits back on top of the current flags: only the hotkey bit is
    /// restored; anything the user changed meanwhile is left alone.
    pub fn with_hotkeys_from(self, saved: Self) -> Self {
        let merge = |now: u32, was: u32| (now & !HOTKEY_ACTIVE) | (was & HOTKEY_ACTIVE);
        Self {
            sticky: merge(self.sticky, saved.sticky),
            filter: merge(self.filter, saved.filter),
            toggle: merge(self.toggle, saved.toggle),
        }
    }
}

/// `SystemParametersInfo` for the three features.
pub trait HotkeyBackend: Send + Sync {
    fn get(&self) -> Option<HotkeyFlags>;
    /// Set all three (session only). False if Windows refused any of them.
    fn set(&self, flags: HotkeyFlags) -> bool;
}

pub struct AccessibilityKeys {
    dir: PathBuf,
    backend: Arc<dyn HotkeyBackend>,
    log: LogSink,
}

impl AccessibilityKeys {
    pub fn new(dir: PathBuf, backend: Arc<dyn HotkeyBackend>, log: LogSink) -> Self {
        Self { dir, backend, log }
    }

    fn path(&self) -> PathBuf {
        self.dir.join(FILE_NAME)
    }

    /// Clear the three hotkeys. Returns false if Windows refused.
    pub fn disable_hotkeys(&self) -> bool {
        let Some(current) = self.backend.get() else {
            return false;
        };
        let path = self.path();
        if !path.exists() {
            // Keep the TRUE original across re-locks: a journal that exists holds it.
            let _ = std::fs::create_dir_all(&self.dir);
            let written =
                serde_json::to_vec(&current).is_ok_and(|json| std::fs::write(&path, json).is_ok());
            if !written {
                // Without a journal the change could not be undone after a crash.
                return false;
            }
        }
        let ok = self.backend.set(current.without_hotkeys());
        (self.log)("lock", &format!("accessibility hotkeys disabled ok={ok}"));
        ok
    }

    /// Put the journaled flags back. Safe to call any time, from any process. A journal that
    /// could not be applied stays for the next attempt; an unreadable one is dropped.
    pub fn restore(&self) {
        let path = self.path();
        let Ok(bytes) = std::fs::read(&path) else {
            return;
        };
        if let Ok(saved) = serde_json::from_slice::<HotkeyFlags>(&bytes) {
            let Some(current) = self.backend.get() else {
                return;
            };
            if !self.backend.set(current.with_hotkeys_from(saved)) {
                return;
            }
        }
        if std::fs::remove_file(&path).is_ok() {
            (self.log)("lock", "accessibility hotkeys restored");
        }
    }

    pub fn has_leftover(&self) -> bool {
        self.path().exists()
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
    fn restore_accessibility_hotkeys(&self) {
        self.keys.restore();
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
    use crate::testkit::temp_dir;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Fake {
        flags: Mutex<Option<HotkeyFlags>>,
        refuse_set: Mutex<bool>,
    }
    impl HotkeyBackend for Fake {
        fn get(&self) -> Option<HotkeyFlags> {
            *self.flags.lock().unwrap()
        }
        fn set(&self, flags: HotkeyFlags) -> bool {
            if *self.refuse_set.lock().unwrap() {
                return false;
            }
            *self.flags.lock().unwrap() = Some(flags);
            true
        }
    }

    fn rig(sticky: u32, filter: u32, toggle: u32) -> (Arc<Fake>, AccessibilityKeys, PathBuf) {
        let fake = Arc::new(Fake::default());
        *fake.flags.lock().unwrap() = Some(HotkeyFlags {
            sticky,
            filter,
            toggle,
        });
        let dir = temp_dir("a11y");
        let keys = AccessibilityKeys::new(dir.clone(), fake.clone(), crate::events::null_log());
        (fake, keys, dir)
    }

    #[test]
    fn only_the_hotkey_bit_is_cleared_and_put_back() {
        // Sticky Keys is ON (bit 1) with the hotkey (bit 4); the other two have the hotkey only.
        let (fake, keys, dir) = rig(0x1 | 0x4, 0x4, 0x4 | 0x2);
        assert!(keys.disable_hotkeys());
        assert_eq!(
            fake.get(),
            Some(HotkeyFlags {
                sticky: 0x1,
                filter: 0,
                toggle: 0x2
            })
        );
        assert!(dir.join(FILE_NAME).exists());
        keys.restore();
        assert_eq!(
            fake.get(),
            Some(HotkeyFlags {
                sticky: 0x5,
                filter: 0x4,
                toggle: 0x6
            })
        );
        assert!(!dir.join(FILE_NAME).exists());
    }

    #[test]
    fn restore_leaves_what_the_user_changed_meanwhile() {
        let (fake, keys, _) = rig(0x4, 0x4, 0x4);
        assert!(keys.disable_hotkeys());
        // the user switched Sticky Keys on during the exam (bit 1)
        let mut now = fake.get().unwrap();
        now.sticky |= 0x1;
        fake.set(now);
        keys.restore();
        assert_eq!(fake.get().unwrap().sticky, 0x1 | 0x4);
    }

    #[test]
    fn a_relock_keeps_the_true_original() {
        let (fake, keys, _) = rig(0x4, 0x4, 0x4);
        assert!(keys.disable_hotkeys());
        assert!(keys.disable_hotkeys()); // the second lock sees the disabled flags
        keys.restore();
        assert_eq!(
            fake.get(),
            Some(HotkeyFlags {
                sticky: 4,
                filter: 4,
                toggle: 4
            })
        );
    }

    #[test]
    fn a_failed_read_or_set_is_reported_and_a_failed_restore_is_retried() {
        let fake = Arc::new(Fake::default());
        let dir = temp_dir("a11y-fail");
        let keys = AccessibilityKeys::new(dir.clone(), fake.clone(), crate::events::null_log());
        assert!(!keys.disable_hotkeys(), "Windows would not tell the flags");
        assert!(!dir.join(FILE_NAME).exists());
        *fake.flags.lock().unwrap() = Some(HotkeyFlags {
            sticky: 4,
            filter: 4,
            toggle: 4,
        });
        *fake.refuse_set.lock().unwrap() = true;
        assert!(!keys.disable_hotkeys());
        assert!(keys.has_leftover(), "journaled before the attempt");
        keys.restore();
        assert!(keys.has_leftover(), "could not set: kept for the next try");
        *fake.refuse_set.lock().unwrap() = false;
        keys.restore();
        assert!(!keys.has_leftover());
        assert_eq!(fake.get().unwrap().sticky, 4);
    }

    #[test]
    fn the_journal_uses_the_c_sharp_field_names_and_an_unreadable_one_is_dropped() {
        let (fake, keys, dir) = rig(1, 2, 3);
        assert!(keys.disable_hotkeys());
        let text = std::fs::read_to_string(dir.join(FILE_NAME)).unwrap();
        assert!(
            text.contains("\"Sticky\"")
                && text.contains("\"Filter\"")
                && text.contains("\"Toggle\"")
        );
        std::fs::write(dir.join(FILE_NAME), "{ nope").unwrap();
        keys.restore();
        assert!(!keys.has_leftover());
        let _ = fake;
    }
}
