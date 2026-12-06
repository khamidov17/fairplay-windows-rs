use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};

use crate::protected_file::{self, FileGate, wide};
use fp_core::{
    native_lock::{Monotonic, NativeLockState, NativeLockStore, StoreError, reconcile},
    native_lock_json::{decode, encode},
};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS},
    System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegFlushKey, RegOpenKeyExW,
        RegQueryValueExW, RegSetValueExW,
    },
};

const ENTROPY: &[u8] = b"fairplay-native-lock|v1";

pub fn saved_registry_state(registry_subkey: &str) -> Result<bool, StoreError> {
    if !registry_subkey.starts_with("Software\\") {
        return Err(StoreError);
    }
    let subkey = wide(OsStr::new(registry_subkey))?;
    let mut handle = null_mut();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut handle,
        )
    };
    if matches!(status, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
        return Ok(false);
    }
    if status != ERROR_SUCCESS {
        return Err(StoreError);
    }
    let key = RegistryKey(handle);
    let name = wide(OsStr::new("state"))?;
    let mut length = 0;
    match unsafe {
        RegQueryValueExW(
            key.0,
            name.as_ptr(),
            null(),
            null_mut(),
            null_mut(),
            &mut length,
        )
    } {
        ERROR_SUCCESS => Ok(true),
        ERROR_FILE_NOT_FOUND => Ok(false),
        _ => Err(StoreError),
    }
}

fn read_primary(path: &Path) -> Result<Option<NativeLockState>, StoreError> {
    protected_file::read(path, ENTROPY)?
        .map(|bytes| decode(&bytes))
        .transpose()
}

fn write_primary(path: &Path, state: &NativeLockState) -> Result<(), StoreError> {
    protected_file::write(path, ENTROPY, &encode(state)?)?;
    if read_primary(path)?.as_ref() != Some(state) {
        return Err(StoreError);
    }
    Ok(())
}

struct RegistryKey(HKEY);

impl Drop for RegistryKey {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

fn registry_key(subkey: &[u16], create: bool) -> Result<Option<RegistryKey>, StoreError> {
    let mut key = null_mut();
    let status = unsafe {
        if create {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                null(),
                REG_OPTION_NON_VOLATILE,
                KEY_QUERY_VALUE | KEY_SET_VALUE,
                null(),
                &mut key,
                null_mut(),
            )
        } else {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                KEY_QUERY_VALUE | KEY_SET_VALUE,
                &mut key,
            )
        }
    };
    match status {
        ERROR_SUCCESS => Ok(Some(RegistryKey(key))),
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND if !create => Ok(None),
        _ => Err(StoreError),
    }
}

fn read_secondary(subkey: &[u16]) -> Result<Option<NativeLockState>, StoreError> {
    let Some(key) = registry_key(subkey, false)? else {
        return Ok(None);
    };
    let name = wide(OsStr::new("state"))?;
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
    if status != ERROR_SUCCESS
        || kind != REG_SZ
        || !(2..=131_074).contains(&length)
        || length % 2 != 0
    {
        return Err(StoreError);
    }
    let mut data = vec![0u16; length as usize / 2];
    let status = unsafe {
        RegQueryValueExW(
            key.0,
            name.as_ptr(),
            null(),
            &mut kind,
            data.as_mut_ptr().cast(),
            &mut length,
        )
    };
    if status != ERROR_SUCCESS || kind != REG_SZ || length < 2 || length % 2 != 0 {
        return Err(StoreError);
    }
    data.truncate(length as usize / 2);
    if data.pop() != Some(0) || data.contains(&0) {
        return Err(StoreError);
    }
    let text = String::from_utf16(&data).map_err(|_| StoreError)?;
    Ok(Some(decode(text.as_bytes())?.without_verifier()))
}

fn write_secondary(subkey: &[u16], state: &NativeLockState) -> Result<(), StoreError> {
    let state = state.without_verifier();
    let bytes = encode(&state)?;
    let json = std::str::from_utf8(&bytes).map_err(|_| StoreError)?;
    let value = wide(OsStr::new(json))?;
    let key = registry_key(subkey, true)?.ok_or(StoreError)?;
    let name = wide(OsStr::new("state"))?;
    if unsafe {
        RegSetValueExW(
            key.0,
            name.as_ptr(),
            0,
            REG_SZ,
            value.as_ptr().cast(),
            (value.len() * 2) as u32,
        )
    } != ERROR_SUCCESS
        || unsafe { RegFlushKey(key.0) } != ERROR_SUCCESS
        || read_secondary(subkey)?.as_ref() != Some(&state)
    {
        return Err(StoreError);
    }
    Ok(())
}

pub struct WindowsNativeLockStore {
    path: PathBuf,
    subkey: Vec<u16>,
    coordination: PathBuf,
}

impl WindowsNativeLockStore {
    pub fn open(path: PathBuf, registry_subkey: &str) -> Result<Self, StoreError> {
        if !path.is_absolute()
            || registry_subkey.is_empty()
            || !registry_subkey.starts_with("Software\\")
        {
            return Err(StoreError);
        }
        let coordination = protected_file::prepare(&path)?;
        Ok(Self {
            path,
            subkey: wide(OsStr::new(registry_subkey))?,
            coordination,
        })
    }

    pub fn transaction(
        &mut self,
        now_ms: i64,
        monotonic: Monotonic,
    ) -> Result<NativeLockTransaction<'_>, StoreError> {
        let gate = FileGate::acquire(&self.coordination)?;
        Ok(NativeLockTransaction {
            owner: self,
            _gate: gate,
            now_ms,
            monotonic,
        })
    }
}

pub struct NativeLockTransaction<'a> {
    owner: &'a mut WindowsNativeLockStore,
    _gate: FileGate,
    now_ms: i64,
    monotonic: Monotonic,
}

impl NativeLockTransaction<'_> {
    pub fn load_protected(&self) -> Result<Option<NativeLockState>, StoreError> {
        read_primary(&self.owner.path)
    }

    pub fn clear(&mut self) -> Result<(), StoreError> {
        match std::fs::remove_file(&self.owner.path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(StoreError),
        }
        if let Some(key) = registry_key(&self.owner.subkey, false)? {
            let name = wide(OsStr::new("state"))?;
            let status = unsafe { RegDeleteValueW(key.0, name.as_ptr()) };
            if !matches!(status, ERROR_SUCCESS | ERROR_FILE_NOT_FOUND)
                || unsafe { RegFlushKey(key.0) } != ERROR_SUCCESS
            {
                return Err(StoreError);
            }
        }
        if read_primary(&self.owner.path)?.is_some()
            || read_secondary(&self.owner.subkey)?.is_some()
        {
            return Err(StoreError);
        }
        Ok(())
    }
}

impl NativeLockStore for NativeLockTransaction<'_> {
    fn load(&mut self) -> Result<Option<NativeLockState>, StoreError> {
        let primary = read_primary(&self.owner.path);
        let secondary = read_secondary(&self.owner.subkey)?;
        if primary.is_err() && secondary.is_none() {
            return Err(StoreError);
        }
        let primary = primary.unwrap_or(None);
        let result = reconcile(
            primary.as_ref(),
            secondary.as_ref(),
            self.now_ms,
            &self.monotonic,
        )?;
        if let Some(state) = result.repair_primary {
            write_primary(&self.owner.path, &state)?;
        }
        if let Some(state) = result.repair_secondary {
            write_secondary(&self.owner.subkey, &state)?;
        }
        Ok(result.state)
    }

    fn save(&mut self, state: NativeLockState) -> Result<(), StoreError> {
        let primary = if state.secret_lost {
            Ok(())
        } else {
            write_primary(&self.owner.path, &state)
        };
        let secondary = write_secondary(&self.owner.subkey, &state);
        primary.and(secondary)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protected_file::dpapi;
    use fp_core::{crypto::native_exit::Verifier, native_lock::Binding};
    use rand_core::{OsRng, RngCore};
    use std::process::{Command, Stdio};
    use windows_sys::Win32::System::Registry::{REG_BINARY, RegDeleteTreeW};

    const NOW: i64 = 1_800_000_000_123;

    fn mono() -> Monotonic {
        Monotonic {
            boot: "boot-7".to_owned(),
            seconds: 42.5,
        }
    }

    fn state() -> NativeLockState {
        let mut state = NativeLockState::new("K7QM3XPA".to_owned(), NOW).unwrap();
        state.generation = 3;
        state.verifier = Some(Verifier {
            salt: [0; 16],
            iterations: 1,
            hash: [1; 32],
        });
        state.verifier_created = NOW / 1000;
        state.verifier_signature = Some("signature".to_owned());
        state.device = Some("device-1234".to_owned());
        state.boot = Some("boot-7/session-1".to_owned());
        state.last_attempt_ms = Some(NOW);
        state.until_ms = Some(NOW + 300_000);
        state.wait_boot = Some("boot-7".to_owned());
        state.wait_mono = Some(342.5);
        state.retry_not_before_ms = Some(NOW + 30_000);
        state.binding = Some(Binding {
            session: "session-1".to_owned(),
            device: "device-1234".to_owned(),
            user: "student".to_owned(),
            contest: "exam".to_owned(),
        });
        state
    }

    struct Fixture {
        folder: PathBuf,
        subkey: String,
    }

    impl Fixture {
        fn new() -> Self {
            let mut nonce = [0; 16];
            OsRng.try_fill_bytes(&mut nonce).unwrap();
            let id = nonce.iter().map(|v| format!("{v:02x}")).collect::<String>();
            let folder = std::env::temp_dir().join(format!("fairplay-native-store-{id}"));
            std::fs::create_dir(&folder).unwrap();
            Self {
                folder,
                subkey: format!("Software\\FairPlay-RustTests-NativeStore-{id}"),
            }
        }

        fn path(&self) -> PathBuf {
            self.folder.join("native-lock.dat")
        }

        fn open(&self) -> WindowsNativeLockStore {
            WindowsNativeLockStore::open(self.path(), &self.subkey).unwrap()
        }

        fn key(&self) -> Vec<u16> {
            wide(OsStr::new(&self.subkey)).unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            unsafe {
                RegDeleteTreeW(HKEY_CURRENT_USER, self.key().as_ptr());
            }
            let _ = std::fs::remove_dir_all(&self.folder);
        }
    }

    #[test]
    fn saved_registry_probe_reads_presence_without_creating_or_decoding_state() {
        let fixture = Fixture::new();
        assert!(!saved_registry_state(&fixture.subkey).unwrap());
        assert!(registry_key(&fixture.key(), false).unwrap().is_none());
        let key = registry_key(&fixture.key(), true).unwrap().unwrap();
        assert!(!saved_registry_state(&fixture.subkey).unwrap());
        let name = wide(OsStr::new("state")).unwrap();
        let malformed = [1u8, 2, 3];
        assert_eq!(
            unsafe {
                RegSetValueExW(
                    key.0,
                    name.as_ptr(),
                    0,
                    REG_BINARY,
                    malformed.as_ptr(),
                    malformed.len() as u32,
                )
            },
            ERROR_SUCCESS
        );
        assert!(saved_registry_state(&fixture.subkey).unwrap());
        assert!(read_secondary(&fixture.key()).is_err());
        assert_eq!(
            unsafe { RegDeleteValueW(key.0, name.as_ptr()) },
            ERROR_SUCCESS
        );
        assert!(!saved_registry_state(&fixture.subkey).unwrap());
        assert!(saved_registry_state("\0").is_err());
    }

    #[test]
    fn dpapi_current_account_roundtrip_detects_ciphertext_tampering() {
        let plain = encode(&state()).unwrap();
        let sealed = dpapi(&plain, ENTROPY, true).unwrap();
        assert_ne!(sealed.as_slice(), plain.as_slice());
        assert_eq!(dpapi(&sealed, ENTROPY, false).unwrap(), plain);
        let mut damaged = sealed.to_vec();
        let index = damaged.len() / 2;
        damaged[index] ^= 1;
        assert!(dpapi(&damaged, ENTROPY, false).is_err());
        assert!(dpapi(&[], ENTROPY, false).is_err());
    }

    #[test]
    fn dual_store_roundtrips_and_registry_never_has_verifier_or_boot_authority() {
        let fixture = Fixture::new();
        let mut store = fixture.open();
        let mut transaction = store.transaction(NOW, mono()).unwrap();
        assert!(transaction.load().unwrap().is_none());
        transaction.save(state()).unwrap();
        assert_eq!(transaction.load().unwrap(), Some(state()));
        assert_eq!(transaction.load_protected().unwrap(), Some(state()));
        let secondary = read_secondary(&fixture.key()).unwrap().unwrap();
        assert_eq!(secondary, state().without_verifier());
        assert!(secondary.verifier_signature.is_none());
        assert!(secondary.boot.is_none());
        let sealed = std::fs::read(fixture.path()).unwrap();
        assert!(!sealed.windows(8).any(|v| v == b"K7QM3XPA"));
        transaction.clear().unwrap();
        assert!(transaction.load().unwrap().is_none());
        assert!(!fixture.path().exists());
    }

    #[test]
    fn deleted_or_corrupt_primary_is_penalised_once_and_cannot_be_resurrected() {
        for corrupt in [false, true] {
            let fixture = Fixture::new();
            let mut store = fixture.open();
            let mut transaction = store.transaction(NOW, mono()).unwrap();
            transaction.save(state()).unwrap();
            let original = std::fs::read(fixture.path()).unwrap();
            if corrupt {
                std::fs::write(fixture.path(), b"broken").unwrap();
            } else {
                std::fs::remove_file(fixture.path()).unwrap();
            }
            let lost = transaction.load().unwrap().unwrap();
            assert!(lost.secret_lost && lost.verifier.is_none());
            assert_eq!(lost.attempts, 5);
            assert_eq!(transaction.load().unwrap(), Some(lost.clone()));
            std::fs::write(fixture.path(), original).unwrap();
            assert_eq!(transaction.load().unwrap(), Some(lost.clone()));
            assert_eq!(transaction.load_protected().unwrap(), Some(lost));
        }
    }

    #[test]
    fn corrupt_only_copy_is_an_error_instead_of_an_unlocked_state() {
        let fixture = Fixture::new();
        std::fs::write(fixture.path(), b"corrupt").unwrap();
        let mut store = fixture.open();
        assert!(store.transaction(NOW, mono()).unwrap().load().is_err());
        assert_eq!(std::fs::read(fixture.path()).unwrap(), b"corrupt");
    }

    #[test]
    fn protected_readback_has_no_repair_side_effects_and_full_load_repairs_absent_secondary() {
        let fixture = Fixture::new();
        write_primary(&fixture.path(), &state()).unwrap();
        let mut store = fixture.open();
        let mut transaction = store.transaction(NOW, mono()).unwrap();
        assert_eq!(transaction.load_protected().unwrap(), Some(state()));
        assert!(read_secondary(&fixture.key()).unwrap().is_none());
        assert_eq!(transaction.load().unwrap(), Some(state()));
        assert_eq!(
            read_secondary(&fixture.key()).unwrap(),
            Some(state().without_verifier())
        );
    }

    #[test]
    fn corrupt_secondary_type_length_or_json_cannot_hide_behind_valid_primary() {
        for (kind, bytes) in [
            (REG_BINARY, vec![0u8; 2]),
            (REG_SZ, vec![0u8; 3]),
            (REG_SZ, vec![0u8; 131_076]),
            (REG_SZ, vec![b'{', 0, b'}', 0, 0, 0]),
        ] {
            let fixture = Fixture::new();
            let mut store = fixture.open();
            let mut transaction = store.transaction(NOW, mono()).unwrap();
            transaction.save(state()).unwrap();
            let key = registry_key(&fixture.key(), true).unwrap().unwrap();
            let name = wide(OsStr::new("state")).unwrap();
            assert_eq!(
                unsafe {
                    RegSetValueExW(
                        key.0,
                        name.as_ptr(),
                        0,
                        kind,
                        bytes.as_ptr(),
                        bytes.len() as u32,
                    )
                },
                ERROR_SUCCESS
            );
            assert!(transaction.load().is_err());
            assert_eq!(transaction.load_protected().unwrap(), Some(state()));
        }
    }

    #[test]
    fn interrupted_primary_first_registration_repairs_secondary_and_keeps_counters() {
        let fixture = Fixture::new();
        let mut store = fixture.open();
        let mut transaction = store.transaction(NOW, mono()).unwrap();
        let mut old = state();
        old.attempts = 7;
        transaction.save(old.clone()).unwrap();
        let mut new = state();
        new.lock_id = "AAAAAAAA".to_owned();
        new.generation += 1;
        write_primary(&fixture.path(), &new).unwrap();
        let repaired = transaction.load().unwrap().unwrap();
        assert_eq!(repaired.lock_id, new.lock_id);
        assert_eq!(repaired.verifier, new.verifier);
        assert_eq!(repaired.attempts, old.attempts);
        assert_eq!(
            read_secondary(&fixture.key()).unwrap(),
            Some(repaired.without_verifier())
        );
        assert_eq!(transaction.load_protected().unwrap(), Some(repaired));
    }

    #[test]
    fn failed_primary_write_still_records_secondary_but_reports_failure() {
        let fixture = Fixture::new();
        std::fs::create_dir(fixture.path()).unwrap();
        let mut store = fixture.open();
        let mut transaction = store.transaction(NOW, mono()).unwrap();
        assert!(transaction.save(state()).is_err());
        assert_eq!(
            read_secondary(&fixture.key()).unwrap(),
            Some(state().without_verifier())
        );
        assert!(transaction.load().unwrap().unwrap().secret_lost);
        assert_eq!(std::fs::read_dir(&fixture.folder).unwrap().count(), 2);
    }

    #[test]
    fn failed_secondary_write_never_reports_a_fully_durable_save() {
        let fixture = Fixture::new();
        let bad_key = format!("{}\\{}", fixture.subkey, "x".repeat(300));
        let mut store = WindowsNativeLockStore::open(fixture.path(), &bad_key).unwrap();
        let mut transaction = store.transaction(NOW, mono()).unwrap();
        assert!(transaction.save(state()).is_err());
        assert_eq!(transaction.load_protected().unwrap(), Some(state()));
    }

    fn child_command(fixture: &Fixture, mode: &str) -> Command {
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .arg("--exact")
            .arg("native_store::tests::native_store_child")
            .arg("--nocapture")
            .env("FP_NATIVE_STORE_CHILD", mode)
            .env("FP_NATIVE_STORE_PATH", fixture.path())
            .env("FP_NATIVE_STORE_SUBKEY", &fixture.subkey);
        child
    }

    #[test]
    fn native_store_child() {
        let Ok(mode) = std::env::var("FP_NATIVE_STORE_CHILD") else {
            return;
        };
        let path = PathBuf::from(std::env::var_os("FP_NATIVE_STORE_PATH").unwrap());
        let key = std::env::var("FP_NATIVE_STORE_SUBKEY").unwrap();
        let mut store = WindowsNativeLockStore::open(path.clone(), &key).unwrap();
        let transaction = store.transaction(NOW, mono());
        if mode == "busy" {
            assert!(transaction.is_err());
        } else {
            let _transaction = transaction.unwrap();
            if mode == "hold" {
                std::fs::write(path.with_extension("ready"), b"ready").unwrap();
                std::thread::sleep(std::time::Duration::from_secs(60));
            }
        }
    }

    #[test]
    fn transaction_excludes_other_instances_and_processes_until_guard_drops() {
        let fixture = Fixture::new();
        let mut first = fixture.open();
        let mut second = fixture.open();
        let held = first.transaction(NOW, mono()).unwrap();
        assert!(second.transaction(NOW, mono()).is_err());
        let output = child_command(&fixture, "busy").output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        drop(held);
        assert!(second.transaction(NOW, mono()).is_ok());
        assert!(
            child_command(&fixture, "free")
                .output()
                .unwrap()
                .status
                .success()
        );
    }

    #[test]
    fn killed_owner_releases_transaction_lock_without_resetting_saved_state() {
        let fixture = Fixture::new();
        let mut store = fixture.open();
        store
            .transaction(NOW, mono())
            .unwrap()
            .save(state())
            .unwrap();
        let mut child = child_command(&fixture, "hold")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !fixture.path().with_extension("ready").exists()
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let ready = fixture.path().with_extension("ready").exists();
        let excluded = store.transaction(NOW, mono()).is_err();
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(ready && excluded);
        assert_eq!(
            store.transaction(NOW, mono()).unwrap().load().unwrap(),
            Some(state())
        );
    }
}
