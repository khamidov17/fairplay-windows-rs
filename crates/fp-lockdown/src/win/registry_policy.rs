//! The per-user (HKCU) policy set applied while locked (C# `PolicyJournal.Apply` / `Restore`),
//! over fp-windows' protected, owner-checked [`WindowsPolicyJournal`].
//!
//! The journal records the TRUE prior state before anything is written. The journal's owner is the
//! application lease of the process that applied it, so a crashed run's journal is restored by the
//! next run (its owner is dead) and a live run's journal is never touched by another process.
//!
//! C# corrupt-journal rule: when the pending journal cannot be read, the known default policy values
//! are deleted (absence means Task Manager, Win keys and the rest work again) and the journal is
//! dropped. Better to under-restrict than to leave the student locked out for good. An UNAVAILABLE
//! journal (a transient read or lock failure) is NOT treated as corrupt: nothing is deleted and the
//! journal stays for the next attempt.

use crate::ports::RegistryPolicy;
use fp_core::recovery::{Policy, RecoveryError};
use fp_windows::{recovery::WindowsPolicyJournal, runtime::LeaseIdentity};
use std::{
    path::PathBuf,
    ptr::null_mut,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS},
    System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, RegCloseKey, RegDeleteValueW, RegFlushKey,
        RegOpenKeyExW,
    },
};

pub struct WindowsRegistryPolicy {
    lease: LeaseIdentity,
    journal_path: PathBuf,
    /// Shared with the accessibility journal: both are bound to the generation the watchdog
    /// was told about.
    generation: Arc<AtomicU64>,
    /// Serialises apply / restore / has_pending inside this process.
    gate: Mutex<()>,
    /// Test hook: a registry prefix inserted before every sub key.
    #[cfg(test)]
    root: Option<String>,
}

impl WindowsRegistryPolicy {
    /// `lease` is the identity of the application's single-instance lease (held by the shell for
    /// the whole life of the process); `journal_path` is the policy journal file in the state
    /// folder; `generation` counts the locks of this run.
    pub fn new(lease: LeaseIdentity, journal_path: PathBuf, generation: Arc<AtomicU64>) -> Self {
        Self {
            lease,
            journal_path,
            generation,
            gate: Mutex::new(()),
            #[cfg(test)]
            root: None,
        }
    }

    fn open(&self) -> Result<WindowsPolicyJournal, RecoveryError> {
        WindowsPolicyJournal::open_with_identity(self.journal_path.clone(), self.lease.clone())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ()> {
        self.gate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Delete the known default policy values and the journal file (the corrupt-journal fallback).
    fn restore_defaults(&self) -> bool {
        #[cfg(test)]
        let root = self.root.as_deref();
        #[cfg(not(test))]
        let root = None;
        if !delete_default_values(root) {
            return false;
        }
        match std::fs::remove_file(&self.journal_path) {
            Ok(()) => true,
            Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        }
    }

    /// Restore a pending journal. True when nothing is left to restore.
    fn restore_pending(&self) -> bool {
        let journal = match self.open() {
            Ok(j) => j,
            Err(_) => return false,
        };
        let restored = match journal.pending() {
            Ok(None) => true,
            Ok(Some(j)) => match journal.restore(j.owner()) {
                Ok(report) => report.remaining == 0,
                Err(RecoveryError::InvalidJournal) => self.restore_defaults(),
                Err(_) => false,
            },
            Err(RecoveryError::InvalidJournal) => self.restore_defaults(),
            Err(_) => false,
        };
        restored && journal.restore_legacy().is_ok()
    }
}

impl WindowsRegistryPolicy {
    fn apply_bound(&self, requested: Option<u64>) -> Result<(), String> {
        let _held = self.lock();
        let journal = self.open().map_err(|e| format!("policy journal: {e:?}"))?;
        // A journal on disk means policies may already be applied (a run that died, or an earlier
        // lock whose restore failed). Restore first so the journal records the genuine prior state,
        // never the already-disabled values.
        let mut generation = self.generation.load(Ordering::SeqCst);
        if let Some(requested) = requested {
            if requested <= generation {
                return Err("lock generation is not increasing".into());
            }
            self.generation.store(requested, Ordering::SeqCst);
        }
        match journal.pending() {
            Ok(None) => {}
            Ok(Some(old)) => {
                if requested.is_none() {
                    generation = generation.max(old.owner().generation);
                }
                let restored = matches!(journal.restore(old.owner()), Ok(r) if r.remaining == 0);
                if !restored {
                    return Err("an earlier policy journal could not be restored".to_owned());
                }
            }
            Err(RecoveryError::InvalidJournal) => {
                if !self.restore_defaults() {
                    return Err("a corrupt policy journal could not be cleared".to_owned());
                }
            }
            Err(e) => return Err(format!("policy journal unreadable: {e:?}")),
        }
        journal
            .restore_legacy()
            .map_err(|_| "legacy policy restoration is still pending".to_owned())?;
        let next = requested
            .or_else(|| generation.checked_add(1))
            .ok_or_else(|| "lock generation exhausted".to_owned())?;
        self.generation.store(next, Ordering::SeqCst);
        // A fresh handle: the file was rewritten by the restore above.
        let journal = self.open().map_err(|e| format!("policy journal: {e:?}"))?;
        match journal.apply(next, &Policy::ALL) {
            Ok((_, report)) if report.failed == 0 => Ok(()),
            Ok((_, report)) => Err(format!("{} policies could not be applied", report.failed)),
            Err(e) => Err(format!("policy apply: {e:?}")),
        }
    }
}

impl RegistryPolicy for WindowsRegistryPolicy {
    fn apply_default(&self) -> Result<(), String> {
        self.apply_bound(None)
    }

    fn apply_generation(&self, generation: u64) -> Result<(), String> {
        self.apply_bound(Some(generation))
    }

    fn restore(&self) -> bool {
        let _held = self.lock();
        self.restore_pending()
    }

    fn has_pending(&self) -> bool {
        let _held = self.lock();
        match self.open() {
            Err(_) => self.journal_path.exists(),
            Ok(journal) if journal.legacy_pending() => true,
            Ok(journal) => match journal.pending() {
                Ok(None) => false,
                Ok(Some(j)) => j.pending_count() != 0,
                Err(_) => true,
            },
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

/// Delete every value of the default set. A missing key or value counts as done.
fn delete_default_values(root: Option<&str>) -> bool {
    let mut all = true;
    for policy in Policy::ALL {
        let (subkey, name) = policy.location();
        let subkey = match root {
            Some(prefix) => format!("{prefix}\\{subkey}"),
            None => subkey.to_owned(),
        };
        let (subkey, name) = (wide(&subkey), wide(name));
        let mut key = null_mut();
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                KEY_SET_VALUE,
                &mut key,
            )
        };
        match status {
            ERROR_SUCCESS => {}
            ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => continue,
            _ => {
                all = false;
                continue;
            }
        }
        let key = Key(key);
        let status = unsafe { RegDeleteValueW(key.0, name.as_ptr()) };
        if status != ERROR_SUCCESS && status != ERROR_FILE_NOT_FOUND {
            all = false;
        }
        if unsafe { RegFlushKey(key.0) } != ERROR_SUCCESS {
            all = false;
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use fp_windows::runtime::ApplicationLease;
    use std::{path::Path, ptr::null};
    use windows_sys::Win32::System::Registry::{
        KEY_QUERY_VALUE, REG_DWORD, REG_OPTION_NON_VOLATILE, RegCreateKeyExW, RegDeleteTreeW,
        RegQueryValueExW, RegSetValueExW,
    };

    struct Fixture {
        dir: PathBuf,
        root: String,
    }

    impl Fixture {
        fn new(tag: &str) -> Self {
            let unique = format!(
                "{}-{}-{}",
                tag,
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            );
            let dir = std::env::temp_dir().join(format!("fp-lockdown-reg-{unique}"));
            std::fs::create_dir_all(&dir).unwrap();
            Self {
                dir,
                root: format!("Software\\FairPlayLockdownTest\\{unique}"),
            }
        }
        fn set_dword(&self, policy: Policy, value: u32) {
            let (subkey, name) = policy.location();
            let subkey = wide(&format!("{}\\{subkey}", self.root));
            let name = wide(name);
            let mut key = null_mut();
            let status = unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    subkey.as_ptr(),
                    0,
                    null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_SET_VALUE,
                    null(),
                    &mut key,
                    null_mut(),
                )
            };
            assert_eq!(status, ERROR_SUCCESS);
            let key = Key(key);
            let bytes = value.to_le_bytes();
            let status =
                unsafe { RegSetValueExW(key.0, name.as_ptr(), 0, REG_DWORD, bytes.as_ptr(), 4) };
            assert_eq!(status, ERROR_SUCCESS);
        }
        fn get_dword(&self, policy: Policy) -> Option<u32> {
            let (subkey, name) = policy.location();
            let subkey = wide(&format!("{}\\{subkey}", self.root));
            let name = wide(name);
            let mut key = null_mut();
            let status = unsafe {
                RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    subkey.as_ptr(),
                    0,
                    KEY_QUERY_VALUE,
                    &mut key,
                )
            };
            if status != ERROR_SUCCESS {
                return None;
            }
            let key = Key(key);
            let mut bytes = [0u8; 4];
            let mut len = 4u32;
            let mut kind = 0u32;
            let status = unsafe {
                RegQueryValueExW(
                    key.0,
                    name.as_ptr(),
                    null(),
                    &mut kind,
                    bytes.as_mut_ptr(),
                    &mut len,
                )
            };
            (status == ERROR_SUCCESS && kind == REG_DWORD).then(|| u32::from_le_bytes(bytes))
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let root = wide(&self.root);
            unsafe {
                RegDeleteTreeW(HKEY_CURRENT_USER, root.as_ptr());
            }
            let _ = std::fs::remove_dir_all(Path::new(&self.dir));
        }
    }

    #[test]
    fn corrupt_journal_fallback_deletes_the_default_values_and_the_journal() {
        let fx = Fixture::new("corrupt");
        for policy in Policy::ALL {
            fx.set_dword(policy, 1);
        }
        let journal = fx.dir.join("policy.journal");
        std::fs::write(&journal, b"not a journal").unwrap();
        let lease = ApplicationLease::acquire(&fx.dir).unwrap();
        let mut reg = WindowsRegistryPolicy::new(lease.identity(), journal.clone(), Arc::default());
        reg.root = Some(fx.root.clone());
        assert!(reg.restore_defaults());
        for policy in Policy::ALL {
            assert_eq!(fx.get_dword(policy), None, "{policy:?}");
        }
        assert!(!journal.exists());
    }

    #[test]
    fn deleting_defaults_with_nothing_there_is_a_success() {
        let fx = Fixture::new("empty");
        assert!(delete_default_values(Some(&fx.root)));
    }

    #[test]
    fn reused_zero_and_exhausted_generations_refuse_before_any_policy_changes() {
        let fx = Fixture::new("generation");
        let lease = ApplicationLease::acquire(&fx.dir).unwrap();
        let generation = Arc::new(AtomicU64::new(5));
        let path = fx.dir.join("policy.journal");
        let reg = WindowsRegistryPolicy::new(lease.identity(), path.clone(), generation.clone());
        for value in [0, 4, 5] {
            assert!(reg.apply_generation(value).is_err());
            assert_eq!(generation.load(Ordering::SeqCst), 5);
            assert!(!path.exists());
        }
        generation.store(u64::MAX, Ordering::SeqCst);
        assert!(reg.apply_default().is_err());
        assert!(!path.exists());
    }

    #[test]
    fn no_journal_means_nothing_pending_and_restore_succeeds() {
        let fx = Fixture::new("none");
        let lease = ApplicationLease::acquire(&fx.dir).unwrap();
        let reg = WindowsRegistryPolicy::new(
            lease.identity(),
            fx.dir.join("policy.journal"),
            Arc::default(),
        );
        assert!(!reg.has_pending());
        assert!(reg.restore());
    }
}
