use crate::cng::CngDeviceKey;
use crate::protected_file::{self, FileGate};
use crate::runtime::{ApplicationLease, LeaseIdentity};
use fp_core::crypto::device::DeviceKey;
use fp_core::device_identity::{self, IdentityError, IdentityRecord, LegacyStore, Origin};
use rand_core::{OsRng, RngCore};
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{ERROR_SUCCESS, GENERIC_WRITE};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, MOVEFILE_REPLACE_EXISTING,
    MOVEFILE_WRITE_THROUGH, MoveFileExW, WRITE_DAC,
};
use windows_sys::Win32::System::Registry::{
    HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY, RegGetValueW,
};
use windows_sys::Win32::System::WindowsProgramming::GetComputerNameW;
use windows_sys::core::w;
use zeroize::Zeroizing;

const SECRET_ENTROPY: &[u8] = b"FairPlay.deviceKey.v1";
const RECORD_ENTROPY: &[u8] = b"fairplay-device-identity|v1";
const RECORD_FILE: &str = "device-identity-state";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyFailure {
    ProviderUnavailable,
    EstablishedKeyMissing,
}

pub struct DeviceAssertion {
    pub device_id: String,
    pub key: Option<CngDeviceKey>,
    pub key_failure: Option<KeyFailure>,
    pub legacy_fallback: bool,
}

impl std::fmt::Debug for DeviceAssertion {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DeviceAssertion")
            .field("has_key", &self.key.is_some())
            .field("key_failure", &self.key_failure)
            .field("legacy_fallback", &self.legacy_fallback)
            .finish_non_exhaustive()
    }
}

pub struct WindowsDeviceIdentity {
    folder: PathBuf,
    gate: PathBuf,
    _lease: LeaseIdentity,
}

impl WindowsDeviceIdentity {
    pub fn open(folder: PathBuf, lease: &ApplicationLease) -> Result<Self, IdentityError> {
        Self::open_with_identity(folder, lease.identity())
    }

    pub fn open_with_identity(
        folder: PathBuf,
        lease: LeaseIdentity,
    ) -> Result<Self, IdentityError> {
        let folder = std::fs::canonicalize(folder).map_err(|_| IdentityError::Unavailable)?;
        if folder != lease.directory() {
            return Err(IdentityError::Mismatch);
        }
        let gate = protected_file::prepare(&folder.join(RECORD_FILE))
            .map_err(|_| IdentityError::Unavailable)?;
        Ok(Self {
            folder,
            gate,
            _lease: lease,
        })
    }

    pub fn resolve(&self, now_unix: i64) -> Result<DeviceAssertion, IdentityError> {
        self.resolve_with(now_unix, machine_id, |may_create| {
            let result = if may_create {
                CngDeviceKey::load_or_create(&self.folder)
            } else {
                CngDeviceKey::load(&self.folder)
            };
            result.map_err(|_| KeyFailure::ProviderUnavailable)
        })
    }

    fn resolve_with(
        &self,
        now_unix: i64,
        machine: impl FnOnce() -> Result<String, IdentityError>,
        key_factory: impl FnOnce(bool) -> Result<CngDeviceKey, KeyFailure>,
    ) -> Result<DeviceAssertion, IdentityError> {
        let mut machine = Some(machine);
        let _gate = FileGate::acquire(&self.gate).map_err(|_| IdentityError::Unavailable)?;
        let record_path = self.folder.join(RECORD_FILE);
        let existing = protected_file::read(&record_path, RECORD_ENTROPY)
            .map_err(|_| IdentityError::Corrupt)?
            .map(|bytes| IdentityRecord::decode(&bytes))
            .transpose()?;
        let mut legacy = LegacyFiles {
            folder: &self.folder,
        };
        let legacy_id = legacy.read_id()?;
        let stamped = legacy.has_bound_stamp()?;
        if let Some(record) = &existing {
            match record.origin() {
                Origin::PublicKey if legacy_id.is_some() || stamped => {
                    return Err(IdentityError::Mismatch);
                }
                Origin::MachineBound if legacy_id.as_deref() != Some(record.id()) => {
                    return Err(IdentityError::Mismatch);
                }
                Origin::Legacy => return Err(IdentityError::Corrupt),
                _ => {}
            }
        }
        let mut derived_machine = None;
        if legacy_id.is_some() || stamped {
            let machine_id = machine.take().ok_or(IdentityError::Unavailable)?()?;
            let secret = load_secret(&self.folder, existing.is_none() && !stamped)?;
            let derived = device_identity::derive_v2(&secret, &machine_id)?;
            if let Some(record) = &existing
                && record.origin() == Origin::MachineBound
                && derived != record.id()
            {
                return Err(IdentityError::Mismatch);
            }
            derived_machine = Some(derived);
        }
        let key_record = read_raw(&self.folder.join("device-key-name"), 1024)?.is_some();
        let established_key = existing.as_ref().and_then(IdentityRecord::key_id).is_some();
        let result = if established_key && !key_record {
            Err(KeyFailure::EstablishedKeyMissing)
        } else {
            key_factory(!established_key)
        };
        let (key, failure) = match result {
            Ok(key) => (Some(key), None),
            Err(error) => (None, Some(error)),
        };
        if existing.is_none() && legacy_id.is_none() && key_record && key.is_none() {
            return Err(IdentityError::Unavailable);
        }
        let mut record = if let Some(record) = existing.as_ref() {
            record.clone()
        } else if legacy_id.is_none() && key.is_some() && !stamped {
            let public = key
                .as_ref()
                .ok_or(IdentityError::Unavailable)?
                .public_key_der()
                .map_err(|_| IdentityError::Unavailable)?;
            let id =
                fp_core::crypto::device::derive_id(&public).map_err(|_| IdentityError::Invalid)?;
            IdentityRecord::new(id.clone(), Origin::PublicKey, Some(id))?
        } else {
            let derived = match derived_machine {
                Some(derived) => derived,
                None => {
                    let machine_id = machine.take().ok_or(IdentityError::Unavailable)?()?;
                    let secret = load_secret(&self.folder, !stamped)?;
                    device_identity::derive_v2(&secret, &machine_id)?
                }
            };
            let resolution =
                device_identity::resolve_legacy(&mut legacy, Some(&derived), "", now_unix)?;
            if resolution.legacy_fallback {
                return Ok(DeviceAssertion {
                    device_id: resolution.id,
                    key,
                    key_failure: failure,
                    legacy_fallback: true,
                });
            }
            IdentityRecord::new(resolution.id, resolution.origin, None)?
        };
        if let Some(key) = &key {
            let public = key
                .public_key_der()
                .map_err(|_| IdentityError::Unavailable)?;
            record.bind_public_key(&public)?;
        }
        if existing.as_ref() != Some(&record) {
            let bytes = record.encode()?;
            protected_file::write(&record_path, RECORD_ENTROPY, &bytes)
                .map_err(|_| IdentityError::NotDurable)?;
            let saved = protected_file::read(&record_path, RECORD_ENTROPY)
                .map_err(|_| IdentityError::NotDurable)?
                .ok_or(IdentityError::NotDurable)?;
            if IdentityRecord::decode(&saved)? != record {
                return Err(IdentityError::NotDurable);
            }
        }
        Ok(DeviceAssertion {
            device_id: record.id().into(),
            key,
            key_failure: failure,
            legacy_fallback: false,
        })
    }
}

struct LegacyFiles<'a> {
    folder: &'a Path,
}

impl LegacyStore for LegacyFiles<'_> {
    fn read_id(&mut self) -> Result<Option<String>, IdentityError> {
        read_raw(&self.folder.join("device-id"), 1024)?
            .map(|bytes| device_identity::parse_legacy_id(&bytes))
            .transpose()
    }

    fn has_bound_stamp(&mut self) -> Result<bool, IdentityError> {
        Ok(read_raw(&self.folder.join("device-id.bound"), 16)?.is_some())
    }

    fn persist_id(&mut self, id: &str) -> Result<(), IdentityError> {
        publish_with_retries(&self.folder.join("device-id"), id.as_bytes())
    }

    fn persist_stamp(&mut self) -> Result<(), IdentityError> {
        publish_with_retries(&self.folder.join("device-id.bound"), b"1")
    }
}

fn publish_with_retries(path: &Path, bytes: &[u8]) -> Result<(), IdentityError> {
    for attempt in 0..3 {
        if write_raw(path, bytes, true).is_ok() {
            return Ok(());
        }
        if attempt < 2 {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    Err(IdentityError::NotDurable)
}

fn load_secret(folder: &Path, may_create: bool) -> Result<Zeroizing<Vec<u8>>, IdentityError> {
    let path = folder.join("device-key");
    if let Some(cipher) = read_raw(&path, 32 + 16_384)? {
        let plain = protected_file::dpapi_machine(&cipher, SECRET_ENTROPY, false, 32)
            .map_err(|_| IdentityError::Corrupt)?;
        if plain.len() != 32 {
            return Err(IdentityError::Corrupt);
        }
        return Ok(plain);
    }
    if !may_create {
        return Err(IdentityError::Corrupt);
    }
    let mut plain = Zeroizing::new(vec![0; 32]);
    OsRng
        .try_fill_bytes(&mut plain)
        .map_err(|_| IdentityError::Unavailable)?;
    let cipher = protected_file::dpapi_machine(&plain, SECRET_ENTROPY, true, 32)
        .map_err(|_| IdentityError::Unavailable)?;
    write_raw(&path, &cipher, false)?;
    let saved = load_secret(folder, false)?;
    if saved != plain {
        return Err(IdentityError::NotDurable);
    }
    Ok(saved)
}

fn read_raw(path: &Path, maximum: usize) -> Result<Option<Zeroizing<Vec<u8>>>, IdentityError> {
    let opened = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path);
    let file = match opened {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(IdentityError::Unavailable),
    };
    protected_file::reject_reparse(path).map_err(|_| IdentityError::Corrupt)?;
    let metadata = file.metadata().map_err(|_| IdentityError::Unavailable)?;
    if !metadata.is_file() || metadata.len() > maximum as u64 {
        return Err(IdentityError::Corrupt);
    }
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(maximum as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| IdentityError::Unavailable)?;
    if bytes.len() > maximum {
        return Err(IdentityError::Corrupt);
    }
    Ok(Some(bytes))
}

fn write_raw(path: &Path, bytes: &[u8], replace: bool) -> Result<(), IdentityError> {
    if bytes.len() > 32 + 16_384 {
        return Err(IdentityError::Invalid);
    }
    let parent = path.parent().ok_or(IdentityError::Invalid)?;
    protected_file::reject_reparse(parent).map_err(|_| IdentityError::Unavailable)?;
    let mut random = [0; 16];
    OsRng
        .try_fill_bytes(&mut random)
        .map_err(|_| IdentityError::Unavailable)?;
    let suffix: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let temporary = parent.join(format!(".fairplay-identity-{suffix}.tmp"));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .access_mode(GENERIC_WRITE | WRITE_DAC)
            .create_new(true)
            .share_mode(0)
            .open(&temporary)
            .map_err(|_| IdentityError::NotDurable)?;
        protected_file::private_acl(&file).map_err(|_| IdentityError::NotDurable)?;
        file.write_all(bytes)
            .map_err(|_| IdentityError::NotDurable)?;
        file.sync_all().map_err(|_| IdentityError::NotDurable)?;
        drop(file);
        let source =
            protected_file::wide(temporary.as_os_str()).map_err(|_| IdentityError::Invalid)?;
        let destination =
            protected_file::wide(path.as_os_str()).map_err(|_| IdentityError::Invalid)?;
        let flags = MOVEFILE_WRITE_THROUGH
            | if replace {
                MOVEFILE_REPLACE_EXISTING
            } else {
                0
            };
        if unsafe { MoveFileExW(source.as_ptr(), destination.as_ptr(), flags) } == 0 {
            return Err(IdentityError::NotDurable);
        }
        if read_raw(path, bytes.len())?.as_deref().map(Vec::as_slice) != Some(bytes) {
            return Err(IdentityError::NotDurable);
        }
        Ok(())
    })();
    let _ = std::fs::remove_file(temporary);
    result
}

fn machine_id() -> Result<String, IdentityError> {
    let mut units = [0u16; 256];
    let mut bytes = std::mem::size_of_val(&units) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Microsoft\\Cryptography"),
            w!("MachineGuid"),
            RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
            null_mut(),
            units.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status == ERROR_SUCCESS
        && bytes as usize <= std::mem::size_of_val(&units)
        && bytes.is_multiple_of(2)
    {
        let reported = &units[..bytes as usize / 2];
        if let Some(value) = registry_string(reported) {
            return Ok(value);
        }
    }
    let mut length = units.len() as u32;
    if unsafe { GetComputerNameW(units.as_mut_ptr(), &mut length) } == 0
        || length == 0
        || length as usize >= units.len()
    {
        return Err(IdentityError::Unavailable);
    }
    String::from_utf16(&units[..length as usize]).map_err(|_| IdentityError::Invalid)
}

fn registry_string(units: &[u16]) -> Option<String> {
    let (&terminator, value) = units.split_last()?;
    if terminator != 0 || value.is_empty() || value.contains(&0) {
        return None;
    }
    String::from_utf16(value).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, GetKernelObjectSecurity, GetSecurityDescriptorControl,
        SE_DACL_PROTECTED,
    };

    struct Fixture {
        folder: PathBuf,
        saved_key_record: RefCell<Option<Vec<u8>>>,
    }

    impl Fixture {
        fn new() -> Self {
            let folder = std::env::temp_dir().join(format!(
                "fairplay-identity-{}-{}",
                std::process::id(),
                OsRng.next_u64()
            ));
            std::fs::create_dir(&folder).unwrap();
            Self {
                folder,
                saved_key_record: RefCell::new(None),
            }
        }

        fn software_key(&self) -> Result<CngDeviceKey, KeyFailure> {
            let key = CngDeviceKey::software_for_test(&self.folder)
                .map_err(|_| KeyFailure::ProviderUnavailable)?;
            *self.saved_key_record.borrow_mut() =
                Some(std::fs::read(self.folder.join("device-key-name")).unwrap());
            Ok(key)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            if let Some(bytes) = self.saved_key_record.get_mut().take() {
                let _ = std::fs::write(self.folder.join("device-key-name"), bytes);
            }
            CngDeviceKey::delete_for_test(&self.folder);
            let _ = std::fs::remove_dir_all(&self.folder);
        }
    }

    fn no_key(_: bool) -> Result<CngDeviceKey, KeyFailure> {
        Err(KeyFailure::ProviderUnavailable)
    }
    fn machine() -> Result<String, IdentityError> {
        Ok("machine-1".into())
    }

    #[test]
    fn new_key_id_survives_provider_outage_and_missing_key_record_without_rotation() {
        let fixture = Fixture::new();
        let lease = ApplicationLease::acquire(&fixture.folder).unwrap();
        let store = WindowsDeviceIdentity::open(fixture.folder.clone(), &lease).unwrap();
        let first = store
            .resolve_with(
                0,
                || panic!("new CNG identity must not need machine binding"),
                |may_create| {
                    assert!(may_create);
                    fixture.software_key()
                },
            )
            .unwrap();
        assert_eq!(first.device_id.len(), 40);
        assert!(first.key.is_some());
        assert!(first.key_failure.is_none());
        assert!(!fixture.folder.join("device-id").exists());
        assert!(!fixture.folder.join("device-key").exists());
        let failed = store
            .resolve_with(
                0,
                || panic!("public-key identity must stay stable"),
                |may_create| {
                    assert!(!may_create);
                    no_key(false)
                },
            )
            .unwrap();
        assert_eq!(failed.device_id, first.device_id);
        assert_eq!(failed.key_failure, Some(KeyFailure::ProviderUnavailable));
        std::fs::remove_file(fixture.folder.join("device-key-name")).unwrap();
        let missing = store
            .resolve_with(
                0,
                || panic!(),
                |_| panic!("missing established key must not be recreated"),
            )
            .unwrap();
        assert_eq!(missing.device_id, first.device_id);
        assert_eq!(missing.key_failure, Some(KeyFailure::EstablishedKeyMissing));
        assert!(!fixture.folder.join("device-key-name").exists());
        assert!(!format!("{missing:?}").contains(&first.device_id));
    }

    #[test]
    fn machine_fallback_is_durable_and_later_cng_upgrade_keeps_the_same_id() {
        let fixture = Fixture::new();
        let lease = ApplicationLease::acquire(&fixture.folder).unwrap();
        let store = WindowsDeviceIdentity::open(fixture.folder.clone(), &lease).unwrap();
        let first = store.resolve_with(0, machine, no_key).unwrap();
        assert_eq!(first.device_id.len(), 32);
        assert_eq!(first.key_failure, Some(KeyFailure::ProviderUnavailable));
        let secret = load_secret(&fixture.folder, false).unwrap();
        assert_eq!(
            first.device_id,
            device_identity::derive_v2(&secret, "machine-1").unwrap()
        );
        assert_eq!(
            std::fs::read(fixture.folder.join("device-id.bound")).unwrap(),
            b"1"
        );
        let upgraded = store
            .resolve_with(0, machine, |_| fixture.software_key())
            .unwrap();
        assert_eq!(upgraded.device_id, first.device_id);
        assert!(upgraded.key.is_some());
        assert!(upgraded.key_failure.is_none());
        let cipher = std::fs::read(fixture.folder.join("device-key")).unwrap();
        assert!(
            !cipher
                .windows(secret.len())
                .any(|bytes| bytes == secret.as_slice())
        );
        let file = std::fs::File::open(fixture.folder.join("device-key")).unwrap();
        let mut descriptor = [0u32; 1024];
        let mut needed = 0;
        assert_ne!(
            unsafe {
                GetKernelObjectSecurity(
                    file.as_raw_handle(),
                    DACL_SECURITY_INFORMATION,
                    descriptor.as_mut_ptr().cast(),
                    std::mem::size_of_val(&descriptor) as u32,
                    &mut needed,
                )
            },
            0
        );
        let mut control = 0;
        let mut revision = 0;
        assert_ne!(
            unsafe {
                GetSecurityDescriptorControl(
                    descriptor.as_mut_ptr().cast(),
                    &mut control,
                    &mut revision,
                )
            },
            0
        );
        assert_ne!(control & SE_DACL_PROTECTED, 0);
        assert!(
            store
                .resolve_with(0, || Ok("other-machine".into()), no_key)
                .is_err()
        );
        assert_eq!(
            std::fs::read(fixture.folder.join("device-key")).unwrap(),
            cipher
        );
    }

    #[test]
    fn csharp_machine_secret_and_legacy_id_migrate_with_exact_entropy_and_domain() {
        let fixture = Fixture::new();
        let secret: Vec<u8> = (0..32).collect();
        let cipher = protected_file::dpapi_machine(&secret, SECRET_ENTROPY, true, 32).unwrap();
        std::fs::write(fixture.folder.join("device-key"), &cipher).unwrap();
        std::fs::write(
            fixture.folder.join("device-id"),
            "\u{feff}legacy-device-id-01\r\n",
        )
        .unwrap();
        let lease = ApplicationLease::acquire(&fixture.folder).unwrap();
        let store = WindowsDeviceIdentity::open(fixture.folder.clone(), &lease).unwrap();
        let assertion = store
            .resolve_with(device_identity::LEGACY_UNTIL_UNIX - 1, machine, no_key)
            .unwrap();
        assert_eq!(assertion.device_id, "22e430bc1d511244e889a63e82052fe3");
        assert_eq!(
            std::fs::read(fixture.folder.join("device-key")).unwrap(),
            cipher.as_slice()
        );
        assert_eq!(
            std::fs::read_to_string(fixture.folder.join("device-id")).unwrap(),
            assertion.device_id
        );
        assert!(fixture.folder.join("device-id.bound").exists());
    }

    #[test]
    fn busy_gate_and_corrupted_established_files_never_create_a_new_identity() {
        let fixture = Fixture::new();
        let lease = ApplicationLease::acquire(&fixture.folder).unwrap();
        let store = WindowsDeviceIdentity::open(fixture.folder.clone(), &lease).unwrap();
        let unrelated = Fixture::new();
        assert!(matches!(
            WindowsDeviceIdentity::open(unrelated.folder.clone(), &lease),
            Err(IdentityError::Mismatch)
        ));
        let gate = FileGate::acquire(&store.gate).unwrap();
        assert!(
            store
                .resolve_with(0, machine, |_| panic!(
                    "busy gate must stop before provider"
                ))
                .is_err()
        );
        drop(gate);
        std::fs::write(fixture.folder.join("device-id"), b"bad|id|01").unwrap();
        assert!(
            store
                .resolve_with(0, machine, |_| panic!("bad id must stop before provider"))
                .is_err()
        );
        assert_eq!(
            std::fs::read(fixture.folder.join("device-id")).unwrap(),
            b"bad|id|01"
        );
        std::fs::write(fixture.folder.join("device-id"), b"legacy-device-id-01").unwrap();
        for invalid in [
            b"damaged-cipher".to_vec(),
            protected_file::dpapi_machine(&[1; 31], SECRET_ENTROPY, true, 32)
                .unwrap()
                .to_vec(),
        ] {
            std::fs::write(fixture.folder.join("device-key"), &invalid).unwrap();
            assert!(store.resolve_with(0, machine, no_key).is_err());
            assert_eq!(
                std::fs::read(fixture.folder.join("device-key")).unwrap(),
                invalid
            );
            assert_eq!(
                std::fs::read(fixture.folder.join("device-id")).unwrap(),
                b"legacy-device-id-01"
            );
        }
        std::fs::write(fixture.folder.join(RECORD_FILE), b"damaged-record").unwrap();
        assert!(
            store
                .resolve_with(0, machine, |_| panic!(
                    "bad record must stop before provider"
                ))
                .is_err()
        );
        assert_eq!(
            std::fs::read(fixture.folder.join(RECORD_FILE)).unwrap(),
            b"damaged-record"
        );
    }

    #[test]
    fn failed_legacy_publication_keeps_old_id_before_cutoff_and_retries_later() {
        let fixture = Fixture::new();
        std::fs::write(fixture.folder.join("device-id"), b"legacy-device-id-01").unwrap();
        let lease = ApplicationLease::acquire(&fixture.folder).unwrap();
        let store = WindowsDeviceIdentity::open(fixture.folder.clone(), &lease).unwrap();
        let held = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(fixture.folder.join("device-id"))
            .unwrap();
        let first = store
            .resolve_with(device_identity::LEGACY_UNTIL_UNIX - 1, machine, no_key)
            .unwrap();
        assert_eq!(first.device_id, "legacy-device-id-01");
        assert!(first.legacy_fallback);
        assert!(!fixture.folder.join(RECORD_FILE).exists());
        assert!(
            store
                .resolve_with(device_identity::LEGACY_UNTIL_UNIX, machine, no_key)
                .is_err()
        );
        drop(held);
        let migrated = store
            .resolve_with(device_identity::LEGACY_UNTIL_UNIX, machine, no_key)
            .unwrap();
        assert_ne!(migrated.device_id, first.device_id);
        assert!(!migrated.legacy_fallback);
    }

    #[test]
    fn simultaneous_new_file_publication_has_one_winner_and_no_partial_or_overwritten_secret() {
        use std::sync::{Arc, Barrier};
        let fixture = Fixture::new();
        let path = fixture.folder.join("published");
        let barrier = Arc::new(Barrier::new(8));
        let threads: Vec<_> = (0..8u8)
            .map(|byte| {
                let path = path.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    (byte, write_raw(&path, &[byte; 32], false))
                })
            })
            .collect();
        let mut winners = Vec::new();
        for thread in threads {
            let (byte, result) = thread.join().unwrap();
            if result.is_ok() {
                winners.push(byte);
            }
        }
        assert_eq!(winners.len(), 1);
        assert_eq!(std::fs::read(&path).unwrap(), vec![winners[0]; 32]);
        assert_eq!(std::fs::read_dir(&fixture.folder).unwrap().count(), 1);
        assert!(write_raw(&path, &[99; 32], false).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), vec![winners[0]; 32]);
    }

    #[test]
    fn native_machine_identifier_is_available_without_exposing_it() {
        let value = machine_id().unwrap();
        assert!(!value.is_empty());
        assert!(value.len() <= 1024);
        assert_eq!(registry_string(&[65, 66, 0]).as_deref(), Some("AB"));
        for malformed in [
            vec![],
            vec![0],
            vec![65],
            vec![65, 0, 66, 0],
            vec![65, 0, 0],
            vec![0xd800, 0],
        ] {
            assert_eq!(registry_string(&malformed), None);
        }
    }
}
