use crate::lock_marker::{OperationGuard, UpdateLockMarker, marker_owner_alive};
use crate::runtime::{ApplicationLease, ProcessIdentity, ProcessWatch};
use crate::state_files::StateFiles;
use serde::Deserialize;
use std::io;
use std::path::Path;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_INVALID_PARAMETER,
    ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, GetLastError, HANDLE,
};
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::Threading::{CreateMutexW, ReleaseMutex};
use zeroize::Zeroizing;

const RUN_ONCE: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce";
const RUN: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const VALUE: &str = "FairPlayRestore";
const LEGACY_VALUE: &str = "FairPlayRelock";
fn invalid() -> io::Error {
    io::Error::other("the recovery startup entry could not be verified")
}
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}
fn status(value: u32) -> io::Result<()> {
    if value == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(value as i32))
    }
}
struct Key(HKEY);
impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

pub fn command(executable: &Path) -> io::Result<String> {
    let text = executable.to_str().ok_or_else(invalid)?;
    if !executable.is_absolute()
        || !text.to_ascii_lowercase().ends_with(".exe")
        || text.chars().any(|ch| ch == '"' || ch.is_control())
    {
        return Err(invalid());
    }
    let command = format!("\"{text}\" --restore-only");
    if command.encode_utf16().count() > 260 {
        return Err(invalid());
    }
    Ok(command)
}

pub struct RunOnce {
    once: String,
    run: String,
}
impl Default for RunOnce {
    fn default() -> Self {
        Self {
            once: RUN_ONCE.into(),
            run: RUN.into(),
        }
    }
}
impl RunOnce {
    fn open(path: &str, create: bool) -> io::Result<Option<Key>> {
        let mut key = null_mut();
        let path = wide(path);
        let result = unsafe {
            if create {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    path.as_ptr(),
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
                    path.as_ptr(),
                    0,
                    KEY_QUERY_VALUE | KEY_SET_VALUE,
                    &mut key,
                )
            }
        };
        if !create && matches!(result, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
            return Ok(None);
        }
        status(result)?;
        Ok(Some(Key(key)))
    }
    fn read(key: &Key, name: &str) -> io::Result<Option<Vec<u16>>> {
        let name = wide(name);
        let mut kind = 0;
        let mut length = 0;
        let result = unsafe {
            RegQueryValueExW(
                key.0,
                name.as_ptr(),
                null(),
                &mut kind,
                null_mut(),
                &mut length,
            )
        };
        if result == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        status(result)?;
        if kind != REG_SZ || length > 2048 || length % 2 != 0 {
            return Err(invalid());
        }
        let mut value = vec![0u16; length as usize / 2];
        let expected = length;
        status(unsafe {
            RegQueryValueExW(
                key.0,
                name.as_ptr(),
                null(),
                &mut kind,
                value.as_mut_ptr().cast(),
                &mut length,
            )
        })?;
        if kind != REG_SZ || length != expected || value.last() != Some(&0) {
            return Err(invalid());
        }
        Ok(Some(value))
    }
    pub fn arm(&self, executable: &Path) -> io::Result<()> {
        let value = wide(&command(executable)?);
        let name = wide(VALUE);
        let key = Self::open(&self.once, true)?.ok_or_else(invalid)?;
        status(unsafe {
            RegSetValueExW(
                key.0,
                name.as_ptr(),
                0,
                REG_SZ,
                value.as_ptr().cast(),
                (value.len() * 2) as u32,
            )
        })?;
        status(unsafe { RegFlushKey(key.0) })?;
        if Self::read(&key, VALUE)?.as_ref() != Some(&value) {
            return Err(invalid());
        }
        Ok(())
    }
    pub fn arm_current(&self) -> io::Result<()> {
        self.arm(&std::env::current_exe()?)
    }
    fn remove(path: &str, name: &str) -> io::Result<()> {
        let Some(key) = Self::open(path, false)? else {
            return Ok(());
        };
        let result = unsafe { RegDeleteValueW(key.0, wide(name).as_ptr()) };
        if result != ERROR_FILE_NOT_FOUND {
            status(result)?;
        }
        status(unsafe { RegFlushKey(key.0) })
    }
    pub fn clear(&self) -> io::Result<()> {
        Self::remove(&self.once, VALUE)
    }
    pub fn remove_legacy(&self) -> io::Result<()> {
        Self::remove(&self.run, LEGACY_VALUE)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct LegacyOwner {
    owner_pid: u32,
    owner_start_ticks: i64,
}
fn legacy_dead(files: &StateFiles, name: &str) -> io::Result<bool> {
    let Some(bytes) = files.read_bounded(name, 16 * 1024)? else {
        return Ok(true);
    };
    let bytes = Zeroizing::new(bytes);
    let record: LegacyOwner = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    let expected = ProcessIdentity::from_legacy_ticks(record.owner_pid, record.owner_start_ticks)
        .ok_or_else(invalid)?;
    match ProcessWatch::open(expected.pid()) {
        Ok(process) => Ok(process.identity() != expected || process.has_exited()?),
        Err(error)
            if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32)
                || error.kind() == io::ErrorKind::NotFound =>
        {
            Ok(true)
        }
        Err(error) => Err(error),
    }
}

pub fn ensure_no_live_legacy_owner(directory: &Path) -> io::Result<()> {
    let files = StateFiles::new(directory.to_owned());
    if legacy_dead(&files, "locked.marker")? && legacy_dead(&files, "prelock.marker")? {
        Ok(())
    } else {
        Err(invalid())
    }
}

pub struct LegacyInstanceGuard(Vec<HANDLE>);
impl LegacyInstanceGuard {
    pub fn acquire() -> io::Result<Self> {
        Self::pair(
            "Local\\FairPlay.Shell.SingleInstance",
            "Local\\FairPlay.ExamDesktop.Host",
        )
    }
    fn pair(app: &str, desktop: &str) -> io::Result<Self> {
        let mut app = Self::named(app)?;
        let mut desktop = Self::named(desktop)?;
        app.0.append(&mut desktop.0);
        Ok(app)
    }
    fn named(name: &str) -> io::Result<Self> {
        let handle = unsafe { CreateMutexW(null(), 1, wide(name).as_ptr()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let existing = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        if existing {
            unsafe { CloseHandle(handle) };
            Err(invalid())
        } else {
            Ok(Self(vec![handle]))
        }
    }
}
impl Drop for LegacyInstanceGuard {
    fn drop(&mut self) {
        for handle in self.0.drain(..) {
            unsafe {
                ReleaseMutex(handle);
                CloseHandle(handle);
            }
        }
    }
}

pub fn restore_exclusive(
    directory: &Path,
    restore: impl FnOnce(&ApplicationLease) -> bool,
) -> io::Result<bool> {
    let lease = ApplicationLease::acquire(directory)?;
    let operation = OperationGuard::acquire(lease.directory())?;
    if marker_owner_alive(lease.directory()).map_err(|_| invalid())? == Some(true) {
        return Err(invalid());
    }
    ensure_no_live_legacy_owner(lease.directory())?;
    if !restore(&lease) {
        return Ok(false);
    }
    UpdateLockMarker::new(lease.identity())
        .clear_recovered_owner(&operation)
        .map_err(|_| invalid())?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand_core::{OsRng, RngCore};
    struct Fixture {
        registry: String,
        directory: std::path::PathBuf,
    }
    impl Fixture {
        fn new() -> Self {
            let id = format!("{}-{}", std::process::id(), OsRng.next_u64());
            let directory = std::env::temp_dir().join(format!("fp-runonce-{id}"));
            std::fs::create_dir(&directory).unwrap();
            Self {
                registry: format!("Software\\FairPlayTests\\RunOnce-{id}"),
                directory,
            }
        }
        fn store(&self) -> RunOnce {
            RunOnce {
                once: format!("{}\\RunOnce", self.registry),
                run: format!("{}\\Run", self.registry),
            }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            unsafe {
                RegDeleteTreeW(HKEY_CURRENT_USER, wide(&self.registry).as_ptr());
            }
            let _ = std::fs::remove_dir_all(&self.directory);
        }
    }
    #[test]
    fn registry_roundtrip_quotes_current_exe_and_changes_only_owned_values() {
        let fixture = Fixture::new();
        let store = fixture.store();
        let exe = std::env::current_exe().unwrap();
        store.arm(&exe).unwrap();
        let key = RunOnce::open(&store.once, false).unwrap().unwrap();
        let other = wide("UnrelatedApplication");
        let data = wide("preserve");
        status(unsafe {
            RegSetValueExW(
                key.0,
                other.as_ptr(),
                0,
                REG_SZ,
                data.as_ptr().cast(),
                (data.len() * 2) as u32,
            )
        })
        .unwrap();
        assert_eq!(
            RunOnce::read(&key, VALUE).unwrap(),
            Some(wide(&command(&exe).unwrap()))
        );
        store.clear().unwrap();
        store.clear().unwrap();
        assert_eq!(RunOnce::read(&key, VALUE).unwrap(), None);
        assert_eq!(
            RunOnce::read(&key, "UnrelatedApplication").unwrap(),
            Some(data.clone())
        );
        let legacy = RunOnce::open(&store.run, true).unwrap().unwrap();
        for name in [LEGACY_VALUE, "UnrelatedApplication"] {
            status(unsafe {
                RegSetValueExW(
                    legacy.0,
                    wide(name).as_ptr(),
                    0,
                    REG_SZ,
                    data.as_ptr().cast(),
                    (data.len() * 2) as u32,
                )
            })
            .unwrap();
        }
        store.remove_legacy().unwrap();
        assert_eq!(RunOnce::read(&legacy, LEGACY_VALUE).unwrap(), None);
        assert_eq!(
            RunOnce::read(&legacy, "UnrelatedApplication").unwrap(),
            Some(data)
        );
        for path in [
            "relative.exe",
            "C:\\bad\"argument.exe",
            "C:\\bad\n.exe",
            "C:\\script.cmd",
        ] {
            assert!(command(Path::new(path)).is_err());
        }
        assert!(command(Path::new(&format!("C:\\{}.exe", "x".repeat(260)))).is_err());
    }
    #[test]
    fn legacy_named_instance_blocks_recovery_without_marker() {
        let name = format!(
            "Local\\FairPlay.Tests.Legacy-{}-{}",
            std::process::id(),
            OsRng.next_u64()
        );
        let held = LegacyInstanceGuard::named(&name).unwrap();
        assert!(LegacyInstanceGuard::named(&name).is_err());
        drop(held);
        assert!(LegacyInstanceGuard::named(&name).is_ok());
    }
    #[test]
    fn a_supervisor_between_child_restarts_blocks_standalone_recovery() {
        let prefix = format!(
            "Local\\FairPlay.Tests.Recovery-{}-{}",
            std::process::id(),
            OsRng.next_u64()
        );
        let app = format!("{prefix}-app");
        let host = format!("{prefix}-host");
        let running_host = LegacyInstanceGuard::named(&host).unwrap();
        assert!(LegacyInstanceGuard::pair(&app, &host).is_err());
        assert!(LegacyInstanceGuard::named(&app).is_ok());
        drop(running_host);
        let recovery = LegacyInstanceGuard::pair(&app, &host).unwrap();
        assert!(LegacyInstanceGuard::named(&app).is_err());
        assert!(LegacyInstanceGuard::named(&host).is_err());
        drop(recovery);
        assert!(LegacyInstanceGuard::named(&app).is_ok());
        assert!(LegacyInstanceGuard::named(&host).is_ok());
    }

    #[test]
    fn a_reused_legacy_pid_does_not_block_recovery_but_malformed_ownership_does() {
        let fixture = Fixture::new();
        let owner = ProcessWatch::current().unwrap().identity();
        let marker = serde_json::to_vec(&serde_json::json!({"OwnerPid":owner.pid(),"OwnerStartTicks":owner.legacy_ticks().unwrap() - 10})).unwrap();
        let path = fixture.directory.join("locked.marker");
        std::fs::write(&path, &marker).unwrap();
        assert!(ensure_no_live_legacy_owner(&fixture.directory).is_ok());
        assert_eq!(std::fs::read(&path).unwrap(), marker);
        for invalid in [
            b"{}".as_slice(),
            b"{\"OwnerPid\":0,\"OwnerStartTicks\":0}",
            b"invalid",
        ] {
            std::fs::write(&path, invalid).unwrap();
            assert!(ensure_no_live_legacy_owner(&fixture.directory).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), invalid);
        }
    }

    #[test]
    fn restore_only_refuses_live_lease_operation_and_legacy_owner_without_effects() {
        let fixture = Fixture::new();
        let lease = ApplicationLease::acquire(&fixture.directory).unwrap();
        assert!(restore_exclusive(&fixture.directory, |_| panic!("live restore")).is_err());
        drop(lease);
        let operation = OperationGuard::acquire(&fixture.directory).unwrap();
        assert!(restore_exclusive(&fixture.directory, |_| panic!("active operation")).is_err());
        drop(operation);
        let owner = ProcessWatch::current().unwrap().identity();
        let marker=serde_json::to_vec(&serde_json::json!({"OwnerPid":owner.pid(),"OwnerStartTicks":owner.legacy_ticks().unwrap()})).unwrap();
        for name in ["locked.marker", "prelock.marker"] {
            std::fs::write(fixture.directory.join(name), &marker).unwrap();
            assert!(ensure_no_live_legacy_owner(&fixture.directory).is_err());
            assert!(
                restore_exclusive(&fixture.directory, |_| panic!("live legacy owner")).is_err()
            );
            std::fs::remove_file(fixture.directory.join(name)).unwrap();
        }
        std::fs::write(fixture.directory.join("locked.marker"), b"invalid").unwrap();
        assert!(restore_exclusive(&fixture.directory, |_| panic!("unreadable owner")).is_err());
        std::fs::remove_file(fixture.directory.join("locked.marker")).unwrap();
        assert!(!restore_exclusive(&fixture.directory, |_| false).unwrap());
        assert!(restore_exclusive(&fixture.directory, |_| true).unwrap());
    }
}
