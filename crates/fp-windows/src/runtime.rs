use std::{
    ffi::c_void,
    io,
    mem::{size_of, size_of_val},
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr::null_mut,
    time::Duration,
};

use fp_core::native_lock::Monotonic;
use windows_sys::{
    Win32::{
        Foundation::{ERROR_SUCCESS, FILETIME, WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::{
            Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW},
            RemoteDesktop::{
                WTS_CURRENT_SESSION, WTSFreeMemory, WTSINFOW, WTSQuerySessionInformationW,
                WTSSessionInfo,
            },
            SystemInformation::GetTickCount64,
            Threading::{
                GetCurrentProcessId, GetExitCodeProcess, GetProcessTimes, OpenProcess,
                PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
                QueryFullProcessImageNameW, WaitForSingleObject,
            },
            WindowsProgramming::QueryInterruptTime,
        },
    },
    core::w,
};

use crate::protected_file::{self, FileGate};

const DOTNET_FILETIME_EPOCH: u64 = 504_911_232_000_000_000;

pub fn uptime_millis() -> u64 {
    unsafe { GetTickCount64() }
}

pub fn interrupt_time() -> Duration {
    let mut ticks = 0;
    unsafe { QueryInterruptTime(&mut ticks) };
    Duration::new(ticks / 10_000_000, ((ticks % 10_000_000) * 100) as u32)
}

pub fn interrupt_millis() -> u64 {
    let mut ticks = 0;
    unsafe { QueryInterruptTime(&mut ticks) };
    ticks / 10_000
}

pub fn boot_id() -> Option<u32> {
    let mut value = 0u32;
    let mut bytes = size_of_val(&value) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!(
                "SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Memory Management\\PrefetchParameters"
            ),
            w!("BootId"),
            RRF_RT_REG_DWORD,
            null_mut(),
            std::ptr::from_mut(&mut value).cast(),
            &mut bytes,
        )
    };
    (status == ERROR_SUCCESS && bytes as usize == size_of::<u32>()).then_some(value)
}

struct WtsBuffer(*mut c_void);

impl Drop for WtsBuffer {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { WTSFreeMemory(self.0) };
        }
    }
}

pub fn session_logon_filetime() -> Option<i64> {
    let mut pointer = null_mut();
    let mut bytes = 0;
    let success = unsafe {
        WTSQuerySessionInformationW(
            null_mut(),
            WTS_CURRENT_SESSION,
            WTSSessionInfo,
            &mut pointer,
            &mut bytes,
        )
    };
    let buffer = WtsBuffer(pointer.cast());
    if success == 0 || buffer.0.is_null() || (bytes as usize) < size_of::<WTSINFOW>() {
        return None;
    }
    let info = unsafe { buffer.0.cast::<WTSINFOW>().read_unaligned() };
    (info.LogonTime > 0).then_some(info.LogonTime)
}

pub fn boot_session() -> Option<String> {
    Some(format!("{}/{}", boot_id()?, session_logon_filetime()?))
}

pub fn native_guess_clock() -> Option<Monotonic> {
    Some(Monotonic {
        boot: boot_id()?.to_string(),
        seconds: uptime_millis() as f64 / 1000.0,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessIdentity {
    pid: u32,
    creation_filetime: u64,
}

impl ProcessIdentity {
    pub fn from_legacy_ticks(pid: u32, ticks: i64) -> Option<Self> {
        let creation_filetime = u64::try_from(ticks)
            .ok()?
            .checked_sub(DOTNET_FILETIME_EPOCH)?;
        (pid != 0 && creation_filetime != 0).then_some(Self {
            pid,
            creation_filetime,
        })
    }

    pub fn pid(self) -> u32 {
        self.pid
    }

    pub fn creation_filetime(self) -> u64 {
        self.creation_filetime
    }

    pub fn legacy_ticks(self) -> Option<i64> {
        self.creation_filetime
            .checked_add(DOTNET_FILETIME_EPOCH)?
            .try_into()
            .ok()
    }
}

pub struct ProcessWatch {
    handle: OwnedHandle,
    identity: ProcessIdentity,
}

impl ProcessWatch {
    pub fn current() -> io::Result<Self> {
        Self::open(unsafe { GetCurrentProcessId() })
    }

    pub fn open(pid: u32) -> io::Result<Self> {
        Self::open_with_access(pid, 0)
    }

    fn open_with_access(pid: u32, extra: u32) -> io::Result<Self> {
        if pid == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid process",
            ));
        }
        let handle = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | extra,
                0,
                pid,
            )
        };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        let mut creation = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        if unsafe {
            GetProcessTimes(
                handle.as_raw_handle(),
                &mut creation,
                &mut exit,
                &mut kernel,
                &mut user,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let creation_filetime =
            (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime);
        let watch = Self {
            handle,
            identity: ProcessIdentity {
                pid,
                creation_filetime,
            },
        };
        if creation_filetime == 0 || watch.has_exited()? {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "process is not live",
            ));
        }
        Ok(watch)
    }

    pub fn open_matching(expected: ProcessIdentity) -> io::Result<Self> {
        let watch = Self::open(expected.pid)?;
        if watch.identity != expected {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "process identity changed",
            ));
        }
        Ok(watch)
    }

    pub(crate) fn open_for_termination(expected: ProcessIdentity) -> io::Result<Self> {
        let watch = Self::open_with_access(expected.pid, PROCESS_TERMINATE)?;
        if watch.identity != expected {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "process identity changed",
            ));
        }
        Ok(watch)
    }

    pub fn identity(&self) -> ProcessIdentity {
        self.identity
    }

    pub fn image_path(&self) -> io::Result<PathBuf> {
        let mut bytes = vec![0u16; 32_768];
        let mut length = bytes.len() as u32;
        if unsafe {
            QueryFullProcessImageNameW(self.raw_handle(), 0, bytes.as_mut_ptr(), &mut length)
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if length == 0 || length as usize >= bytes.len() {
            return Err(io::Error::other("invalid process image path"));
        }
        Ok(PathBuf::from(std::ffi::OsString::from_wide(
            &bytes[..length as usize],
        )))
    }

    pub(crate) fn raw_handle(&self) -> *mut c_void {
        self.handle.as_raw_handle()
    }

    pub fn has_exited(&self) -> io::Result<bool> {
        self.wait_for_exit(Duration::ZERO)
    }

    pub fn wait_for_exit(&self, timeout: Duration) -> io::Result<bool> {
        let millis = timeout.as_nanos().div_ceil(1_000_000);
        if millis >= u128::from(u32::MAX) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "timeout too long",
            ));
        }
        match unsafe { WaitForSingleObject(self.handle.as_raw_handle(), millis as u32) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(io::Error::last_os_error()),
        }
    }

    pub fn exit_code(&self) -> io::Result<Option<u32>> {
        if !self.has_exited()? {
            return Ok(None);
        }
        let mut code = 0;
        if unsafe { GetExitCodeProcess(self.handle.as_raw_handle(), &mut code) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Some(code))
    }
}

pub struct ApplicationLease {
    _gate: FileGate,
    owner: ProcessWatch,
    directory: PathBuf,
}

impl ApplicationLease {
    pub fn acquire(application_directory: &Path) -> io::Result<Self> {
        let path = application_directory.join("application-owner.lock");
        let gate_path = protected_file::prepare(&path)
            .map_err(|_| io::Error::other("application ownership path unavailable"))?;
        let directory = std::fs::canonicalize(application_directory)?;
        protected_file::reject_reparse(&directory)
            .map_err(|_| io::Error::other("application ownership directory unavailable"))?;
        let gate_path = directory.join(
            gate_path
                .file_name()
                .ok_or_else(|| io::Error::other("application ownership filename unavailable"))?,
        );
        let gate = FileGate::acquire(&gate_path)
            .map_err(|_| io::Error::other("application ownership unavailable"))?;
        let owner = ProcessWatch::current()?;
        Ok(Self {
            _gate: gate,
            owner,
            directory,
        })
    }

    pub fn owner(&self) -> ProcessIdentity {
        self.owner.identity()
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// The plain-data identity of this lease. It carries no file gate, so it can be cloned and
    /// handed to any thread (the lease itself must stay on the thread that acquired it).
    pub fn identity(&self) -> LeaseIdentity {
        LeaseIdentity {
            owner: self.owner.identity(),
            directory: self.directory.clone(),
        }
    }
}

/// Who owns the application directory: the owning process identity and the canonical directory.
/// Taken from a held [`ApplicationLease`], so holding one proves the lease was acquired by this
/// process; it grants no exclusion by itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeaseIdentity {
    owner: ProcessIdentity,
    directory: PathBuf,
}

impl LeaseIdentity {
    pub fn owner(&self) -> ProcessIdentity {
        self.owner
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }
}

const _: () = {
    const fn send_sync<T: Send + Sync>() {}
    send_sync::<LeaseIdentity>();
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        path::PathBuf,
        process::{Child, Command, Stdio},
        time::Instant,
    };

    use rand_core::{OsRng, RngCore};
    use windows_sys::Win32::Foundation::{GetHandleInformation, HANDLE_FLAG_INHERIT};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let mut random = [0; 16];
            OsRng.try_fill_bytes(&mut random).unwrap();
            let suffix = random
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>();
            let folder = std::env::temp_dir().join(format!("fairplay-runtime-{suffix}"));
            fs::create_dir(&folder).unwrap();
            Self(folder)
        }

        fn command(&self, mode: &str) -> Command {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args(["--exact", "runtime::tests::runtime_child", "--nocapture"])
                .env("FP_RUNTIME_CHILD", mode)
                .env("FP_RUNTIME_FOLDER", &self.0)
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            command
        }

        fn hold_child(&self, mode: &str) -> ChildGuard {
            let mut child = ChildGuard(self.command(mode).spawn().unwrap());
            let deadline = Instant::now() + Duration::from_secs(10);
            while !self.0.join("ready").exists() && Instant::now() < deadline {
                assert!(child.0.try_wait().unwrap().is_none(), "child stopped early");
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(self.0.join("ready").exists(), "child did not become ready");
            child
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct ChildGuard(Child);

    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn runtime_child() {
        let Ok(mode) = std::env::var("FP_RUNTIME_CHILD") else {
            return;
        };
        let folder = PathBuf::from(std::env::var_os("FP_RUNTIME_FOLDER").unwrap());
        if mode == "busy" {
            assert!(ApplicationLease::acquire(&folder).is_err());
            return;
        }
        if mode == "free" {
            assert!(ApplicationLease::acquire(&folder).is_ok());
            return;
        }
        let _lease = (mode == "lease").then(|| ApplicationLease::acquire(&folder).unwrap());
        fs::write(folder.join("ready"), b"ready").unwrap();
        if mode == "exit259" {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !folder.join("finish").exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(folder.join("finish").exists());
            std::process::exit(259);
        }
        std::thread::sleep(Duration::from_secs(30));
    }

    #[test]
    fn clocks_are_non_decreasing_and_use_documented_native_units() {
        let tick = uptime_millis();
        let interrupt = interrupt_time();
        std::thread::sleep(Duration::from_millis(32));
        assert!(uptime_millis() >= tick);
        assert!(interrupt_time() >= interrupt);
        assert!(u128::from(interrupt_millis()) >= interrupt.as_millis());
        let a = uptime_millis();
        let interrupt = interrupt_time().as_millis();
        let b = uptime_millis();
        assert!(interrupt.abs_diff(u128::from(a)) < 1000);
        assert!(interrupt.abs_diff(u128::from(b)) < 1000);
    }

    #[test]
    fn clock_identity_uses_registry_boot_and_session_filetime_without_wall_fallback() {
        let boot = boot_id();
        let logon = session_logon_filetime();
        let expected = boot
            .zip(logon)
            .map(|(boot, logon)| format!("{boot}/{logon}"));
        assert_eq!(boot_session(), expected);
        match native_guess_clock() {
            Some(clock) => {
                assert_eq!(clock.boot, boot.unwrap().to_string());
                assert!(clock.seconds.is_finite());
                assert!(clock.seconds >= 0.0);
                assert!(clock.seconds <= uptime_millis() as f64 / 1000.0);
            }
            None => assert!(boot.is_none()),
        }
    }

    #[test]
    fn current_process_identity_roundtrips_csharp_ticks_and_handle_is_not_inheritable() {
        let watch = ProcessWatch::current().unwrap();
        assert_eq!(watch.identity().pid(), std::process::id());
        assert_eq!(
            ProcessIdentity::from_legacy_ticks(
                watch.identity().pid(),
                watch.identity().legacy_ticks().unwrap(),
            ),
            Some(watch.identity())
        );
        assert!(!watch.has_exited().unwrap());
        assert!(watch.exit_code().unwrap().is_none());
        let reopened = ProcessWatch::open_matching(watch.identity()).unwrap();
        assert_eq!(reopened.identity(), watch.identity());
        let mut flags = 0;
        assert_ne!(
            unsafe { GetHandleInformation(watch.handle.as_raw_handle(), &mut flags) },
            0
        );
        assert_eq!(flags & HANDLE_FLAG_INHERIT, 0);
    }

    #[test]
    fn matching_pid_with_wrong_creation_time_is_rejected() {
        let watch = ProcessWatch::current().unwrap();
        let wrong = ProcessIdentity {
            creation_filetime: watch.identity().creation_filetime + 1,
            ..watch.identity()
        };
        assert!(ProcessWatch::open_matching(wrong).is_err());
        assert!(ProcessWatch::open(0).is_err());
        assert!(ProcessIdentity::from_legacy_ticks(0, i64::MAX).is_none());
        assert!(ProcessIdentity::from_legacy_ticks(1, -1).is_none());
        assert!(ProcessIdentity::from_legacy_ticks(1, DOTNET_FILETIME_EPOCH as i64).is_none());
        assert_eq!(
            ProcessIdentity::from_legacy_ticks(1, DOTNET_FILETIME_EPOCH as i64 + 1)
                .unwrap()
                .creation_filetime(),
            1
        );
    }

    #[test]
    fn oversized_wait_never_turns_into_infinite_or_truncated_timeout() {
        let watch = ProcessWatch::current().unwrap();
        assert!(
            watch
                .wait_for_exit(Duration::from_millis(u64::from(u32::MAX)))
                .is_err()
        );
        assert!(watch.wait_for_exit(Duration::MAX).is_err());
        assert!(!watch.wait_for_exit(Duration::from_nanos(1)).unwrap());
    }

    #[test]
    fn held_process_handle_observes_owned_child_death_and_does_not_reopen_pid() {
        let fixture = Fixture::new();
        let mut child = fixture.hold_child("process");
        let watch = ProcessWatch::open(child.0.id()).unwrap();
        let identity = watch.identity();
        assert!(!watch.wait_for_exit(Duration::from_millis(1)).unwrap());
        child.0.kill().unwrap();
        child.0.wait().unwrap();
        assert!(watch.wait_for_exit(Duration::from_secs(5)).unwrap());
        assert!(watch.exit_code().unwrap().is_some());
        assert_eq!(watch.identity(), identity);
        assert!(ProcessWatch::open_matching(identity).is_err());
    }

    #[test]
    fn exited_process_with_still_active_numeric_exit_code_is_still_exited() {
        let fixture = Fixture::new();
        let mut child = fixture.hold_child("exit259");
        let watch = ProcessWatch::open(child.0.id()).unwrap();
        fs::write(fixture.0.join("finish"), b"finish").unwrap();
        assert!(watch.wait_for_exit(Duration::from_secs(10)).unwrap());
        child.0.wait().unwrap();
        assert_eq!(watch.exit_code().unwrap(), Some(259));
    }

    #[test]
    fn lease_excludes_instances_and_processes_and_does_not_erase_lock_evidence() {
        let fixture = Fixture::new();
        let evidence = fixture.0.join("native-lock.dat");
        fs::write(&evidence, b"saved-evidence").unwrap();
        let lease = ApplicationLease::acquire(&fixture.0).unwrap();
        assert_eq!(lease.owner().pid(), std::process::id());
        assert!(ApplicationLease::acquire(&fixture.0).is_err());
        assert!(fixture.command("busy").status().unwrap().success());
        drop(lease);
        assert!(fixture.command("free").status().unwrap().success());
        assert!(ApplicationLease::acquire(&fixture.0).is_ok());
        assert_eq!(fs::read(evidence).unwrap(), b"saved-evidence");
    }

    #[test]
    fn killed_lease_owner_releases_only_ownership_and_preserves_lock_evidence() {
        let fixture = Fixture::new();
        let evidence = fixture.0.join("native-lock.dat");
        fs::write(&evidence, b"saved-evidence").unwrap();
        let mut child = fixture.hold_child("lease");
        assert!(ApplicationLease::acquire(&fixture.0).is_err());
        child.0.kill().unwrap();
        child.0.wait().unwrap();
        assert!(ApplicationLease::acquire(&fixture.0).is_ok());
        assert_eq!(fs::read(evidence).unwrap(), b"saved-evidence");
    }

    #[test]
    fn lease_rejects_relative_paths_and_file_in_place_of_directory() {
        assert!(ApplicationLease::acquire(Path::new("relative-runtime-test")).is_err());
        let fixture = Fixture::new();
        let file = fixture.0.join("not-a-directory");
        fs::write(&file, b"existing").unwrap();
        assert!(ApplicationLease::acquire(&file).is_err());
        assert_eq!(fs::read(file).unwrap(), b"existing");
    }
}
