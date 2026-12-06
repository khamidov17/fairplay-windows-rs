use crate::{
    protected_file::{self, FileGate, wide},
    runtime::{ApplicationLease, LeaseIdentity, ProcessWatch},
};
use fp_core::recovery::{
    self, ApplyReport, Journal, MAX_VALUE_BYTES, Owner, OwnerState, Policy, RecoveryBackend,
    RecoveryError, RegistryValue, RestoreReport,
};
use std::{
    ffi::OsStr,
    path::PathBuf,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_INVALID_PARAMETER, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
    },
    System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE,
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegFlushKey, RegOpenKeyExW,
        RegQueryValueExW, RegSetValueExW,
    },
};
use zeroize::Zeroizing;

const ENTROPY: &[u8] = b"fairplay-policy-recovery|v1";

pub struct WindowsPolicyJournal {
    path: PathBuf,
    coordination: PathBuf,
    lease: LeaseIdentity,
    #[cfg(test)]
    test_root: Option<String>,
}

impl WindowsPolicyJournal {
    #[cfg(test)]
    pub(crate) fn set_test_root(&mut self, root: String) {
        self.test_root = Some(root);
    }

    pub fn open(path: PathBuf, lease: &ApplicationLease) -> Result<Self, RecoveryError> {
        Self::open_with_identity(path, lease.identity())
    }

    /// Like [`Self::open`] with the lease identity taken earlier (it may come from another thread).
    pub fn open_with_identity(path: PathBuf, lease: LeaseIdentity) -> Result<Self, RecoveryError> {
        let coordination =
            protected_file::prepare(&path).map_err(|_| RecoveryError::Unavailable)?;
        Ok(Self {
            path,
            coordination,
            lease,
            #[cfg(test)]
            test_root: None,
        })
    }

    fn transaction(&self) -> Result<Transaction<'_>, RecoveryError> {
        let gate = FileGate::acquire(&self.coordination).map_err(|_| RecoveryError::Unavailable)?;
        Ok(Transaction {
            store: self,
            _gate: gate,
        })
    }

    pub fn pending(&self) -> Result<Option<Journal>, RecoveryError> {
        self.transaction()?.load()
    }

    pub fn apply(
        &self,
        generation: u64,
        policies: &[Policy],
    ) -> Result<(Owner, ApplyReport), RecoveryError> {
        let identity = self.lease.owner();
        let owner = Owner {
            pid: identity.pid(),
            creation_filetime: identity.creation_filetime(),
            generation,
        };
        let report = recovery::apply(&mut self.transaction()?, owner, policies)?;
        Ok((owner, report))
    }

    pub fn restore(&self, expected: Owner) -> Result<RestoreReport, RecoveryError> {
        recovery::restore(&mut self.transaction()?, expected)
    }

    pub fn legacy_pending(&self) -> bool {
        let Some(directory) = self.path.parent() else {
            return true;
        };
        !matches!(
            crate::state_files::StateFiles::new(directory.to_path_buf())
                .read("policy-journal.json"),
            Ok(None)
        )
    }

    pub fn restore_legacy(&self) -> Result<(), RecoveryError> {
        let mut transaction = self.transaction()?;
        if let Some(journal) = transaction.load()?
            && journal.pending_count() != 0
        {
            return Err(RecoveryError::PendingRecovery);
        }
        let directory = self.path.parent().ok_or(RecoveryError::Unavailable)?;
        let files = crate::state_files::StateFiles::new(directory.to_path_buf());
        let _parents = files
            .directories()
            .map_err(|_| RecoveryError::Unavailable)?;
        let _legacy_gate = crate::protected_file::SharedFileGate::acquire(
            &files
                .path("legacy-policy.gate")
                .map_err(|_| RecoveryError::Unavailable)?,
        )
        .map_err(|_| RecoveryError::Unavailable)?;
        let Some((bytes, identity)) = files
            .read_identified("policy-journal.json", fp_core::recovery::MAX_JOURNAL_BYTES)
            .map_err(|_| RecoveryError::Unavailable)?
        else {
            return Ok(());
        };
        let entries = fp_core::legacy_policy::decode(&bytes)?;
        let mut failed = false;
        for (policy, value) in entries {
            if transaction.write_value(policy, value.as_ref()).is_err()
                || transaction.read_value(policy).ok().as_ref() != Some(&value)
            {
                failed = true;
            }
        }
        if failed {
            return Err(RecoveryError::Unavailable);
        }
        files
            .remove_identified("policy-journal.json", &identity, &bytes)
            .map_err(|_| RecoveryError::NotDurable)
    }

    fn location(&self, policy: Policy) -> Result<(Vec<u16>, Vec<u16>), RecoveryError> {
        let (subkey, name) = policy.location();
        #[cfg(test)]
        let expanded = self
            .test_root
            .as_ref()
            .map(|prefix| format!("{prefix}\\{subkey}"));
        #[cfg(test)]
        let subkey = expanded.as_deref().unwrap_or(subkey);
        Ok((
            wide(OsStr::new(subkey)).map_err(|_| RecoveryError::Unavailable)?,
            wide(OsStr::new(name)).map_err(|_| RecoveryError::Unavailable)?,
        ))
    }
}

struct Transaction<'a> {
    store: &'a WindowsPolicyJournal,
    _gate: FileGate,
}

impl RecoveryBackend for Transaction<'_> {
    fn load(&mut self) -> Result<Option<Journal>, RecoveryError> {
        protected_file::read(&self.store.path, ENTROPY)
            .map_err(|_| RecoveryError::Unavailable)?
            .map(|bytes| Journal::decode(&bytes))
            .transpose()
    }

    fn save(&mut self, journal: &Journal) -> Result<(), RecoveryError> {
        let bytes = Zeroizing::new(journal.encode()?);
        protected_file::write(&self.store.path, ENTROPY, &bytes)
            .map_err(|_| RecoveryError::NotDurable)
    }

    fn owner_state(&mut self, owner: Owner) -> OwnerState {
        let current = self.store.lease.owner();
        if owner.pid == current.pid() && owner.creation_filetime == current.creation_filetime() {
            return OwnerState::CurrentProcess;
        }
        match ProcessWatch::open(owner.pid) {
            Ok(process) if process.identity().creation_filetime() != owner.creation_filetime => {
                OwnerState::Dead
            }
            Ok(process) => match process.has_exited() {
                Ok(true) => OwnerState::Dead,
                Ok(false) => OwnerState::OtherLiveProcess,
                Err(_) => OwnerState::Unknown,
            },
            Err(error)
                if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32)
                    || error.kind() == std::io::ErrorKind::NotFound =>
            {
                OwnerState::Dead
            }
            Err(_) => OwnerState::Unknown,
        }
    }

    fn read_value(&mut self, policy: Policy) -> Result<Option<RegistryValue>, RecoveryError> {
        let (subkey, name) = self.store.location(policy)?;
        let Some(key) = open_key(&subkey, false, false)? else {
            return Ok(None);
        };
        let mut kind = 0;
        let mut length = 0;
        let status = unsafe {
            RegQueryValueExW(
                key.0,
                name.as_ptr(),
                null(),
                &mut kind,
                null_mut(),
                &mut length,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if status != ERROR_SUCCESS || length as usize > MAX_VALUE_BYTES {
            return Err(RecoveryError::Unavailable);
        }
        let mut bytes = vec![0; length as usize];
        let initial_kind = kind;
        let status = unsafe {
            RegQueryValueExW(
                key.0,
                name.as_ptr(),
                null(),
                &mut kind,
                bytes.as_mut_ptr(),
                &mut length,
            )
        };
        if status != ERROR_SUCCESS || length as usize > bytes.len() || kind != initial_kind {
            return Err(RecoveryError::Unavailable);
        }
        bytes.truncate(length as usize);
        Ok(Some(RegistryValue::new(kind, bytes)?))
    }

    fn write_value(
        &mut self,
        policy: Policy,
        value: Option<&RegistryValue>,
    ) -> Result<(), RecoveryError> {
        let (subkey, name) = self.store.location(policy)?;
        let Some(key) = open_key(&subkey, value.is_some(), true)? else {
            return Ok(());
        };
        let status = unsafe {
            match value {
                Some(value) => RegSetValueExW(
                    key.0,
                    name.as_ptr(),
                    0,
                    value.kind(),
                    value.bytes().as_ptr(),
                    value.bytes().len() as u32,
                ),
                None => RegDeleteValueW(key.0, name.as_ptr()),
            }
        };
        if (status != ERROR_SUCCESS && !(value.is_none() && status == ERROR_FILE_NOT_FOUND))
            || unsafe { RegFlushKey(key.0) } != ERROR_SUCCESS
        {
            return Err(RecoveryError::Unavailable);
        }
        Ok(())
    }
}

struct RegistryKey(HKEY);

impl Drop for RegistryKey {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

fn open_key(
    subkey: &[u16],
    create: bool,
    write: bool,
) -> Result<Option<RegistryKey>, RecoveryError> {
    let mut key = null_mut();
    let access = KEY_QUERY_VALUE | if write { KEY_SET_VALUE } else { 0 };
    let status = unsafe {
        if create {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                null(),
                REG_OPTION_NON_VOLATILE,
                access,
                null(),
                &mut key,
                null_mut(),
            )
        } else {
            RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, access, &mut key)
        }
    };
    match status {
        ERROR_SUCCESS => Ok(Some(RegistryKey(key))),
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND if !create => Ok(None),
        _ => Err(RecoveryError::Unavailable),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand_core::{OsRng, RngCore};
    use windows_sys::Win32::System::Registry::RegDeleteTreeW;

    struct ChildGuard(std::process::Child);

    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    struct Fixture {
        directory: PathBuf,
        registry: String,
    }

    impl Fixture {
        fn new() -> Self {
            let mut bytes = [0; 16];
            OsRng.try_fill_bytes(&mut bytes).unwrap();
            let id = bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
            let directory = std::env::temp_dir().join(format!("fairplay-recovery-{id}"));
            std::fs::create_dir(&directory).unwrap();
            Self {
                directory,
                registry: format!("Software\\FairPlayRustTests\\Recovery\\{id}"),
            }
        }
        fn store(&self, lease: &ApplicationLease) -> WindowsPolicyJournal {
            let mut store =
                WindowsPolicyJournal::open(self.directory.join("journal.dat"), lease).unwrap();
            store.test_root = Some(self.registry.clone());
            store
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            if let Ok(key) = wide(OsStr::new(&self.registry)) {
                unsafe {
                    RegDeleteTreeW(HKEY_CURRENT_USER, key.as_ptr());
                }
            }
            let _ = std::fs::remove_dir_all(&self.directory);
        }
    }

    #[test]
    fn windows_registry_roundtrip_restores_exact_types_and_absence_after_reopen() {
        let fixture = Fixture::new();
        let lease = ApplicationLease::acquire(&fixture.directory).unwrap();
        let store = fixture.store(&lease);
        let original = RegistryValue::new(7, vec![65, 0, 0, 0, 66, 0, 0, 0, 0, 0]).unwrap();
        store
            .transaction()
            .unwrap()
            .write_value(Policy::DisableTaskManager, Some(&original))
            .unwrap();
        let (owner, report) = store.apply(1, &Policy::ALL).unwrap();
        assert_eq!(
            report,
            ApplyReport {
                applied: 15,
                failed: 0
            }
        );
        assert_eq!(store.pending().unwrap().unwrap().pending_count(), 15);
        drop(store);
        let reopened = fixture.store(&lease);
        assert_eq!(
            reopened.restore(owner).unwrap(),
            RestoreReport {
                restored: 15,
                remaining: 0
            }
        );
        let mut tx = reopened.transaction().unwrap();
        assert_eq!(
            tx.read_value(Policy::DisableTaskManager).unwrap(),
            Some(original)
        );
        assert_eq!(tx.read_value(Policy::DisableLockWorkstation).unwrap(), None);
        assert_eq!(tx.load().unwrap().unwrap().pending_count(), 0);
    }

    #[test]
    fn gate_covers_entire_transaction_and_stale_generation_cannot_restore() {
        let fixture = Fixture::new();
        let lease = ApplicationLease::acquire(&fixture.directory).unwrap();
        let store = fixture.store(&lease);
        let tx = store.transaction().unwrap();
        assert!(store.pending().is_err());
        assert!(store.apply(1, &Policy::ALL).is_err());
        drop(tx);
        let (owner, _) = store.apply(7, &[Policy::DisableTaskManager]).unwrap();
        assert_eq!(
            store.restore(Owner {
                generation: 8,
                ..owner
            }),
            Err(RecoveryError::OwnerMismatch)
        );
        assert_eq!(
            store.apply(8, &Policy::ALL),
            Err(RecoveryError::PendingRecovery)
        );
        store.restore(owner).unwrap();
    }

    #[test]
    fn corrupt_or_wrong_domain_journal_never_changes_registry() {
        let fixture = Fixture::new();
        let lease = ApplicationLease::acquire(&fixture.directory).unwrap();
        let store = fixture.store(&lease);
        for bytes in [b"{}".as_slice(), b"not-dpapi".as_slice()] {
            std::fs::write(&store.path, bytes).unwrap();
            assert!(store.apply(1, &Policy::ALL).is_err());
            assert!(
                store
                    .transaction()
                    .unwrap()
                    .read_value(Policy::DisableTaskManager)
                    .unwrap()
                    .is_none()
            );
        }
        protected_file::write(&store.path, b"another-domain", b"{}").unwrap();
        assert!(store.pending().is_err());
        protected_file::write(&store.path, ENTROPY, b"{}").unwrap();
        assert_eq!(store.pending(), Err(RecoveryError::InvalidJournal));
    }

    #[test]
    fn real_process_identity_and_pid_reuse_are_checked() {
        let fixture = Fixture::new();
        let lease = ApplicationLease::acquire(&fixture.directory).unwrap();
        let store = fixture.store(&lease);
        let current = lease.owner();
        let owner = Owner {
            pid: current.pid(),
            creation_filetime: current.creation_filetime(),
            generation: 1,
        };
        let mut tx = store.transaction().unwrap();
        assert_eq!(tx.owner_state(owner), OwnerState::CurrentProcess);
        assert_eq!(
            tx.owner_state(Owner {
                creation_filetime: owner.creation_filetime + 1,
                ..owner
            }),
            OwnerState::Dead
        );
        let mut child = ChildGuard(
            std::process::Command::new("powershell.exe")
                .args([
                    "-NoLogo",
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "Start-Sleep -Seconds 30",
                ])
                .spawn()
                .unwrap(),
        );
        let watch = ProcessWatch::open(child.0.id()).unwrap();
        let child_owner = Owner {
            pid: child.0.id(),
            creation_filetime: watch.identity().creation_filetime(),
            generation: 1,
        };
        let live = tx.owner_state(child_owner);
        child.0.kill().unwrap();
        child.0.wait().unwrap();
        assert_eq!(live, OwnerState::OtherLiveProcess);
        assert_eq!(tx.owner_state(child_owner), OwnerState::Dead);
    }
    #[test]
    fn legacy_csharp_policy_values_restore_before_new_policy_capture() {
        let fixture = Fixture::new();
        let lease = ApplicationLease::acquire(&fixture.directory).unwrap();
        let store = fixture.store(&lease);
        let (key, name) = Policy::DisableTaskManager.location();
        let raw=serde_json::to_vec(&serde_json::json!([{"SubKey":key,"Name":name,"Existed":true,"PriorKind":2,"PriorValue":"%ORIGINAL%"}])).unwrap();
        std::fs::write(fixture.directory.join("policy-journal.json"), &raw).unwrap();
        assert!(store.legacy_pending());
        store.restore_legacy().unwrap();
        assert!(!store.legacy_pending());
        let value = store
            .transaction()
            .unwrap()
            .read_value(Policy::DisableTaskManager)
            .unwrap()
            .unwrap();
        assert_eq!(value.kind(), 2);
        let expected: Vec<u8> = "%ORIGINAL%"
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(value.bytes(), expected);
        let (owner, _) = store.apply(1, &[Policy::DisableTaskManager]).unwrap();
        store.restore(owner).unwrap();
        assert_eq!(
            store
                .transaction()
                .unwrap()
                .read_value(Policy::DisableTaskManager)
                .unwrap(),
            Some(value)
        );
    }

    #[test]
    fn corrupt_legacy_journal_retains_evidence_without_guessing_original_values() {
        let fixture = Fixture::new();
        let lease = ApplicationLease::acquire(&fixture.directory).unwrap();
        let store = fixture.store(&lease);
        store
            .transaction()
            .unwrap()
            .write_value(
                Policy::DisableTaskManager,
                Some(&Policy::DisableTaskManager.applied_value()),
            )
            .unwrap();
        let raw = b"corrupt source journal";
        std::fs::write(fixture.directory.join("policy-journal.json"), raw).unwrap();
        assert!(store.restore_legacy().is_err());
        assert_eq!(
            std::fs::read(fixture.directory.join("policy-journal.json")).unwrap(),
            raw
        );
        assert_eq!(
            store
                .transaction()
                .unwrap()
                .read_value(Policy::DisableTaskManager)
                .unwrap(),
            Some(Policy::DisableTaskManager.applied_value())
        );
        assert!(store.legacy_pending());
    }

    #[test]
    fn active_modern_policy_and_redirected_legacy_file_preserve_legacy_evidence() {
        let fixture = Fixture::new();
        let lease = ApplicationLease::acquire(&fixture.directory).unwrap();
        let store = fixture.store(&lease);
        let path = fixture.directory.join("policy-journal.json");
        std::fs::write(&path, b"[]").unwrap();
        let (owner, _) = store.apply(1, &[Policy::DisableTaskManager]).unwrap();
        assert_eq!(store.restore_legacy(), Err(RecoveryError::PendingRecovery));
        assert_eq!(std::fs::read(&path).unwrap(), b"[]");
        store.restore(owner).unwrap();
        let target = fixture.directory.join("source-original");
        std::fs::rename(&path, &target).unwrap();
        std::fs::hard_link(&target, &path).unwrap();
        assert!(store.restore_legacy().is_err());
        assert_eq!(std::fs::read(target).unwrap(), b"[]");
    }
}
