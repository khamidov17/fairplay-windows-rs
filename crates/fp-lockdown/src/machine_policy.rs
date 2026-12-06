//! Optional machine-wide setting applied ONLY while an exam is locked AND FairPlay runs elevated
//! (C# `MachinePolicy`, Windows plan W6, like Bluebook's "temporary administrative rights"). A
//! normal student install never runs elevated and this then does nothing.
//!
//! Applied: `HKLM\...\Policies\System\HideFastUserSwitching = 1` (no "Switch user" on the
//! Ctrl+Alt+Del screen / Start). The prior value is journaled to a file BEFORE the change and put
//! back on unlock, by the (equally elevated) watchdog, or at the next elevated launch.

use crate::events::LogSink;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;

pub const FILE_NAME: &str = "machine-policy-journal.json";

/// What the value was before we touched it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PriorValue {
    /// The value existed (of any type).
    pub existed: bool,
    /// Its content when it was a DWORD.
    pub dword: Option<u32>,
}

/// `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System\HideFastUserSwitching`.
pub trait MachineBackend: Send + Sync {
    fn is_elevated(&self) -> bool;
    fn read(&self) -> Result<PriorValue, String>;
    fn write(&self, value: u32) -> Result<(), String>;
    fn delete(&self) -> Result<(), String>;
}

#[derive(Serialize, Deserialize)]
struct Journal {
    #[serde(rename = "Existed")]
    existed: bool,
    #[serde(rename = "Prior")]
    #[serde(deserialize_with = "prior_dword")]
    prior: Option<i32>,
}

fn prior_dword<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<i32>, D::Error> {
    let value = Option::<i64>::deserialize(deserializer)?;
    value
        .map(|value| {
            if (i64::from(i32::MIN)..=i64::from(u32::MAX)).contains(&value) {
                Ok(value as u32 as i32)
            } else {
                Err(serde::de::Error::custom("invalid prior DWORD"))
            }
        })
        .transpose()
}

pub struct MachinePolicy {
    dir: PathBuf,
    backend: Arc<dyn MachineBackend>,
    log: LogSink,
}

impl MachinePolicy {
    pub fn new(dir: PathBuf, backend: Arc<dyn MachineBackend>, log: LogSink) -> Self {
        Self { dir, backend, log }
    }

    fn path(&self) -> PathBuf {
        self.dir.join(FILE_NAME)
    }

    pub fn is_elevated(&self) -> bool {
        self.backend.is_elevated()
    }

    /// A journal left by a run that could not restore (e.g. the next launch was not elevated).
    pub fn has_leftover(&self) -> bool {
        !matches!(crate::journal::read(&self.path(), 4096), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
    }

    /// Apply while locked. Returns true when the machine policy is in force.
    pub fn apply(&self) -> bool {
        if !self.backend.is_elevated() {
            return false;
        }
        let path = self.path();
        let existing = match crate::journal::read(&path, 4096) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return false,
        };
        if let Some(bytes) = existing {
            if serde_json::from_slice::<Journal>(&bytes).is_err() {
                return false;
            }
        } else {
            // Keep the TRUE original if a previous run left a journal.
            let Ok(prior) = self.backend.read() else {
                return false;
            };
            let journal = Journal {
                existed: prior.existed,
                prior: prior.dword.map(|value| value as i32),
            };
            let written = serde_json::to_vec(&journal)
                .is_ok_and(|json| crate::journal::write(&path, &json).is_ok());
            if !written {
                // Never change the machine without a journal to undo it.
                return false;
            }
        }
        if self.backend.write(1).is_err()
            || self.backend.read()
                != Ok(PriorValue {
                    existed: true,
                    dword: Some(1),
                })
        {
            return false;
        }
        (self.log)("lock", "machine policy applied (HideFastUserSwitching=1)");
        true
    }

    /// Put the prior value back. Needs elevation; returns false (journal kept) without it.
    pub fn restore(&self) -> bool {
        let path = self.path();
        let bytes = match crate::journal::read(&path, 4096) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return true,
            Err(_) => return false,
        };
        if !self.backend.is_elevated() {
            return false;
        }
        let Ok(journal) = serde_json::from_slice::<Journal>(&bytes) else {
            return false;
        };
        let done = match (journal.existed, journal.prior) {
            (true, Some(prior)) => self.backend.write(prior as u32),
            _ => self.backend.delete(),
        };
        let expected = match (journal.existed, journal.prior) {
            (true, Some(prior)) => PriorValue {
                existed: true,
                dword: Some(prior as u32),
            },
            _ => PriorValue {
                existed: false,
                dword: None,
            },
        };
        if done.is_err()
            || self.backend.read() != Ok(expected)
            || crate::journal::remove_matching(&path, &bytes).is_err()
        {
            return false;
        }
        (self.log)("lock", "machine policy restored");
        true
    }
}

/// True when this process runs as the user signed in to this Windows session (not another
/// account whose credentials were typed at the UAC prompt). True when it cannot tell.
pub fn runs_as_session_user(session_user: Option<&str>, current_user: &str) -> bool {
    match session_user {
        None | Some("") => true,
        Some(name) => name.eq_ignore_ascii_case(current_user),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::temp_dir;
    use std::sync::Mutex;

    struct Fake {
        elevated: Mutex<bool>,
        value: Mutex<PriorValue>,
        current: Mutex<Option<u32>>,
        fail_write: Mutex<bool>,
        ignore_write: Mutex<bool>,
    }
    impl Fake {
        fn new(existed: bool, dword: Option<u32>) -> Arc<Self> {
            Arc::new(Self {
                elevated: Mutex::new(true),
                value: Mutex::new(PriorValue { existed, dword }),
                current: Mutex::new(dword),
                fail_write: Mutex::new(false),
                ignore_write: Mutex::new(false),
            })
        }
    }
    impl MachineBackend for Fake {
        fn is_elevated(&self) -> bool {
            *self.elevated.lock().unwrap()
        }
        fn read(&self) -> Result<PriorValue, String> {
            Ok(*self.value.lock().unwrap())
        }
        fn write(&self, value: u32) -> Result<(), String> {
            if *self.fail_write.lock().unwrap() {
                return Err("denied".into());
            }
            if *self.ignore_write.lock().unwrap() {
                return Ok(());
            }
            *self.current.lock().unwrap() = Some(value);
            *self.value.lock().unwrap() = PriorValue {
                existed: true,
                dword: Some(value),
            };
            Ok(())
        }
        fn delete(&self) -> Result<(), String> {
            if *self.ignore_write.lock().unwrap() {
                return Ok(());
            }
            *self.current.lock().unwrap() = None;
            *self.value.lock().unwrap() = PriorValue {
                existed: false,
                dword: None,
            };
            Ok(())
        }
    }

    fn policy(fake: &Arc<Fake>) -> (MachinePolicy, PathBuf) {
        let dir = temp_dir("machine");
        (
            MachinePolicy::new(dir.clone(), fake.clone(), crate::events::null_log()),
            dir,
        )
    }

    #[cfg(windows)]
    #[test]
    fn dangling_journal_redirect_remains_pending_without_machine_effects() {
        let fake = Fake::new(true, Some(9));
        let (policy, directory) = policy(&fake);
        let target = directory.join("redirect-target");
        std::fs::create_dir(&target).unwrap();
        let path = directory.join(FILE_NAME);
        let status = std::process::Command::new("cmd.exe")
            .args(["/D", "/C", "mklink", "/J"])
            .arg(&path)
            .arg(&target)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        std::fs::remove_dir(&target).unwrap();
        assert!(!path.exists());
        assert!(policy.has_leftover());
        assert!(!policy.restore());
        assert!(!policy.apply());
        assert_eq!(*fake.current.lock().unwrap(), Some(9));
        assert!(std::fs::symlink_metadata(&path).is_ok());
        std::fs::remove_dir(path).unwrap();
    }

    #[test]
    fn unreadable_journal_is_pending_and_does_not_apply_or_report_restoration() {
        let fake = Fake::new(true, Some(9));
        let (policy, directory) = policy(&fake);
        std::fs::create_dir(directory.join(FILE_NAME)).unwrap();
        assert!(policy.has_leftover());
        assert!(!policy.restore());
        assert!(!policy.apply());
        assert_eq!(*fake.current.lock().unwrap(), Some(9));
    }

    #[test]
    fn corrupt_existing_journal_refuses_a_new_machine_policy_effect() {
        let fake = Fake::new(true, Some(9));
        let (policy, directory) = policy(&fake);
        std::fs::write(directory.join(FILE_NAME), b"broken").unwrap();
        assert!(!policy.apply());
        assert_eq!(*fake.current.lock().unwrap(), Some(9));
        assert_eq!(std::fs::read(directory.join(FILE_NAME)).unwrap(), b"broken");
    }

    #[test]
    fn source_signed_and_prior_rust_unsigned_dwords_restore_identical_bits() {
        for prior in ["-1", "4294967295", "-2147483648", "2147483648"] {
            let fake = Fake::new(true, Some(1));
            let (policy, directory) = policy(&fake);
            let bytes = format!("{{\"Existed\":true,\"Prior\":{prior}}}");
            std::fs::write(directory.join(FILE_NAME), bytes).unwrap();
            assert!(policy.restore());
            assert_eq!(
                *fake.current.lock().unwrap(),
                Some(prior.parse::<i64>().unwrap() as u32)
            );
        }
        let fake = Fake::new(true, Some(u32::MAX));
        let (policy, directory) = policy(&fake);
        assert!(policy.apply());
        let value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(directory.join(FILE_NAME)).unwrap()).unwrap();
        assert_eq!(value["Prior"], -1);
        assert!(policy.restore());
        assert_eq!(*fake.current.lock().unwrap(), Some(u32::MAX));
    }

    #[test]
    fn invalid_prior_dword_retains_the_record_without_registry_changes() {
        for prior in ["-2147483649", "4294967296"] {
            let fake = Fake::new(true, Some(1));
            let (policy, directory) = policy(&fake);
            let bytes = format!("{{\"Existed\":true,\"Prior\":{prior}}}");
            std::fs::write(directory.join(FILE_NAME), &bytes).unwrap();
            assert!(!policy.restore());
            assert!(!policy.apply());
            assert_eq!(*fake.current.lock().unwrap(), Some(1));
            assert_eq!(
                std::fs::read(directory.join(FILE_NAME)).unwrap(),
                bytes.as_bytes()
            );
        }
    }

    #[test]
    fn successful_api_without_observed_effect_never_discards_recovery() {
        for original in [None, Some(9)] {
            let fake = Fake::new(original.is_some(), original);
            let (policy, directory) = policy(&fake);
            *fake.ignore_write.lock().unwrap() = true;
            assert!(!policy.apply());
            assert!(directory.join(FILE_NAME).exists());
            *fake.ignore_write.lock().unwrap() = false;
            assert!(policy.apply());
            *fake.ignore_write.lock().unwrap() = true;
            assert!(!policy.restore());
            assert!(directory.join(FILE_NAME).exists());
            *fake.ignore_write.lock().unwrap() = false;
            assert!(policy.restore());
            assert_eq!(*fake.current.lock().unwrap(), original);
        }
    }

    #[test]
    fn not_elevated_does_nothing() {
        let fake = Fake::new(false, None);
        *fake.elevated.lock().unwrap() = false;
        let (p, dir) = policy(&fake);
        assert!(!p.apply());
        assert!(!dir.join(FILE_NAME).exists() && fake.current.lock().unwrap().is_none());
        assert!(p.restore(), "nothing journaled: nothing to restore");
    }

    #[test]
    fn apply_journals_first_and_restore_deletes_a_value_that_did_not_exist() {
        let fake = Fake::new(false, None);
        let (p, dir) = policy(&fake);
        assert!(p.apply());
        assert_eq!(*fake.current.lock().unwrap(), Some(1));
        assert!(dir.join(FILE_NAME).exists() && p.has_leftover());
        assert!(p.restore());
        assert_eq!(*fake.current.lock().unwrap(), None);
        assert!(!dir.join(FILE_NAME).exists());
    }

    #[test]
    fn restore_puts_the_prior_dword_back() {
        let fake = Fake::new(true, Some(0));
        let (p, _) = policy(&fake);
        assert!(p.apply());
        assert!(p.restore());
        assert_eq!(*fake.current.lock().unwrap(), Some(0));
    }

    #[test]
    fn a_relock_keeps_the_true_original_from_the_journal() {
        let fake = Fake::new(true, Some(0));
        let (p, _) = policy(&fake);
        assert!(p.apply());
        assert!(p.apply()); // the registry now holds 1; the journal still says 0
        assert!(p.restore());
        assert_eq!(*fake.current.lock().unwrap(), Some(0));
    }

    #[test]
    fn a_non_dword_prior_is_removed_like_the_c_sharp_app_does() {
        let fake = Fake::new(true, None);
        let (p, _) = policy(&fake);
        assert!(p.apply());
        assert!(p.restore());
        assert_eq!(*fake.current.lock().unwrap(), None);
    }

    #[test]
    fn restore_without_elevation_keeps_the_journal_for_later() {
        let fake = Fake::new(true, Some(0));
        let (p, dir) = policy(&fake);
        assert!(p.apply());
        *fake.elevated.lock().unwrap() = false;
        assert!(!p.restore());
        assert!(dir.join(FILE_NAME).exists());
        *fake.elevated.lock().unwrap() = true;
        assert!(p.restore());
    }

    #[test]
    fn a_failed_write_is_not_reported_as_in_force() {
        let fake = Fake::new(false, None);
        *fake.fail_write.lock().unwrap() = true;
        let (p, _) = policy(&fake);
        assert!(!p.apply());
    }

    #[test]
    fn a_corrupt_journal_is_kept_and_not_applied() {
        let fake = Fake::new(false, None);
        let (p, dir) = policy(&fake);
        std::fs::write(dir.join(FILE_NAME), "garbage").unwrap();
        assert!(!p.restore());
        assert!(dir.join(FILE_NAME).exists());
    }

    #[test]
    fn the_session_user_check() {
        assert!(runs_as_session_user(None, "bob"));
        assert!(runs_as_session_user(Some(""), "bob"));
        assert!(runs_as_session_user(Some("BOB"), "bob"));
        assert!(!runs_as_session_user(Some("admin"), "bob"));
    }
}
