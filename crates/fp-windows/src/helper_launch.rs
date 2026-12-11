use crate::{
    protected_file,
    runtime::{ApplicationLease, LeaseIdentity, ProcessWatch},
};
use fp_core::{
    recovery::Owner,
    watchdog::{
        DISARM_RESTART_BYTE, MANAGED_RESTART_BYTE, NATIVE_RESTART_BYTE, READY_BYTES, RELEASE_BYTE,
        RESTART_BYTE, Ready, RestartMode,
    },
};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs::{File, OpenOptions},
    io::{self, Read, Seek, SeekFrom},
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{
        FILETIME, HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_SHARE_READ, FILE_SHARE_WRITE, ReadFile, WriteFile,
    },
    System::{
        Pipes::{CreatePipe, PeekNamedPipe},
        Threading::{
            CREATE_NO_WINDOW, CREATE_SUSPENDED, CreateProcessW, DeleteProcThreadAttributeList,
            EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, GetProcessId, GetProcessTimes,
            InitializeProcThreadAttributeList, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
            PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW,
            TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
        },
    },
};

const MAX_HELPER_BYTES: u64 = 64 * 1024 * 1024;
const READY_TIMEOUT: Duration = Duration::from_secs(5);
const RELEASE_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy)]
pub struct HelperPin([u8; 32]);
impl HelperPin {
    pub const fn sha256(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The watchdog pin the release workflow embedded in this build. A build without one cannot
    /// launch any helper.
    pub fn from_release(
        config: &fp_core::config::ReleaseConfig,
    ) -> Result<Self, fp_core::config::ConfigError> {
        config.trusted_watchdog_sha256().map(|digest| Self(*digest))
    }
}

pub struct VerifiedHelper {
    path: PathBuf,
    _image: File,
    _directories: Vec<File>,
}

pub struct VerifiedParentImage(VerifiedHelper);

impl VerifiedParentImage {
    pub(crate) fn capture(parent: &ProcessWatch) -> io::Result<Self> {
        if parent.has_exited()? {
            return Err(invalid());
        }
        let path = parent.image_path()?;
        let mut file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file()
            || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || metadata.len() > MAX_HELPER_BYTES
        {
            return Err(invalid());
        }
        let mut hash = Sha256::new();
        let mut buffer = [0u8; 65_536];
        let mut total = 0u64;
        loop {
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            total = total.checked_add(count as u64).ok_or_else(invalid)?;
            if total > MAX_HELPER_BYTES {
                return Err(invalid());
            }
            hash.update(&buffer[..count]);
        }
        let image = VerifiedHelper::open(&path, HelperPin::sha256(hash.finalize().into()))?;
        if parent.has_exited()? || parent.image_path()? != path {
            return Err(invalid());
        }
        Ok(Self(image))
    }

    pub fn launch(self, native: bool, exam_desktop: bool) -> io::Result<()> {
        self.start(native, exam_desktop, None).map(drop)
    }

    /// Relaunch asking the new app to confirm through the named event `token` once its own lock is in
    /// force. The returned child handle lets the caller see whether it is still alive or end it.
    pub fn launch_confirmed(
        &self,
        native: bool,
        exam_desktop: bool,
        token: &str,
    ) -> io::Result<std::process::Child> {
        self.start(native, exam_desktop, Some(token))
    }

    fn start(
        &self,
        native: bool,
        exam_desktop: bool,
        confirm: Option<&str>,
    ) -> io::Result<std::process::Child> {
        let mut command = std::process::Command::new(&self.0.path);
        if exam_desktop {
            command.arg("--exam-desktop");
        }
        if native {
            command.arg("--relock");
        }
        if let Some(token) = confirm {
            command.env(crate::relock_confirm::ENV, token);
        }
        command
            .current_dir(self.0.path.parent().ok_or_else(invalid)?)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
    }
}

impl VerifiedHelper {
    pub fn open(path: &Path, expected: HelperPin) -> io::Result<Self> {
        let directories = hold_directories(path.parent().ok_or_else(invalid)?)?;
        if !path.is_absolute()
            || path.file_name().is_none()
            || path
                .extension()
                .is_none_or(|ext| !ext.eq_ignore_ascii_case("exe"))
        {
            return Err(invalid());
        }
        let mut file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file()
            || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || metadata.len() < 64
            || metadata.len() > MAX_HELPER_BYTES
        {
            return Err(invalid());
        }
        let mut hash = Sha256::new();
        let mut buffer = [0; 65_536];
        let mut count = 0u64;
        loop {
            let read = file.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            count = count.checked_add(read as u64).ok_or_else(invalid)?;
            if count > MAX_HELPER_BYTES {
                return Err(invalid());
            }
            hash.update(&buffer[..read]);
        }
        if count != metadata.len() || hash.finalize().as_slice() != expected.0 {
            return Err(invalid());
        }
        file.rewind()?;
        let mut dos = [0; 64];
        file.read_exact(&mut dos)?;
        let pe_offset = u32::from_le_bytes(dos[60..64].try_into().map_err(|_| invalid())?) as u64;
        if &dos[..2] != b"MZ"
            || pe_offset < 64
            || pe_offset.checked_add(26).is_none_or(|end| end > count)
        {
            return Err(invalid());
        }
        file.seek(SeekFrom::Start(pe_offset))?;
        let mut pe = [0; 26];
        file.read_exact(&mut pe)?;
        let flags = u16::from_le_bytes([pe[22], pe[23]]);
        if &pe[..4] != b"PE\0\0"
            || u16::from_le_bytes([pe[4], pe[5]]) != 0x8664
            || u16::from_le_bytes([pe[20], pe[21]]) < 2
            || flags & 2 == 0
            || flags & 0x2000 != 0
            || u16::from_le_bytes([pe[24], pe[25]]) != 0x20b
        {
            return Err(invalid());
        }
        Ok(Self {
            path: path.to_owned(),
            _image: file,
            _directories: directories,
        })
    }

    pub fn launch(self, lease: &ApplicationLease, generation: u64) -> io::Result<WatchdogChild> {
        self.launch_with_identity(&lease.identity(), generation)
    }

    pub fn launch_with_identity(
        self,
        lease: &LeaseIdentity,
        generation: u64,
    ) -> io::Result<WatchdogChild> {
        if generation == 0 || lease.owner() != ProcessWatch::current()?.identity() {
            return Err(invalid());
        }
        let state_directories = hold_directories(lease.directory())?;
        let owner = Owner {
            pid: lease.owner().pid(),
            creation_filetime: lease.owner().creation_filetime(),
            generation,
        };
        let (control_read, control_write) = pipe()?;
        let (ready_read, ready_write) = pipe()?;
        let stderr = OpenOptions::new().write(true).open(r"\\.\NUL")?;
        let child_handles = [
            control_read.as_raw_handle(),
            ready_write.as_raw_handle(),
            stderr.as_raw_handle(),
        ];
        for handle in child_handles {
            if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) }
                == 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        let mut attributes = Attributes::new(child_handles)?;
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = child_handles[0];
        startup.StartupInfo.hStdOutput = child_handles[1];
        startup.StartupInfo.hStdError = child_handles[2];
        startup.lpAttributeList = attributes.pointer();
        let application = wide(self.path.as_os_str())?;
        let working = wide(self.path.parent().ok_or_else(invalid)?.as_os_str())?;
        let args = [
            self.path.as_os_str().to_owned(),
            "--monitor-policy-recovery".into(),
            owner.pid.to_string().into(),
            owner.creation_filetime.to_string().into(),
            generation.to_string().into(),
            lease.directory().as_os_str().to_owned(),
        ];
        let mut command = command_line(&args)?;
        let mut info = PROCESS_INFORMATION::default();
        if unsafe {
            CreateProcessW(
                application.as_ptr(),
                command.as_mut_ptr(),
                null(),
                null(),
                1,
                CREATE_NO_WINDOW | CREATE_SUSPENDED | EXTENDED_STARTUPINFO_PRESENT,
                null(),
                working.as_ptr(),
                &startup.StartupInfo,
                &mut info,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut process = PendingProcess {
            handle: unsafe { OwnedHandle::from_raw_handle(info.hProcess) },
            armed: true,
        };
        let thread = unsafe { OwnedHandle::from_raw_handle(info.hThread) };
        drop(control_read);
        drop(ready_write);
        drop(stderr);
        let identity = process_identity(&process.handle)?;
        if identity.0 != info.dwProcessId || identity.0 == owner.pid {
            return Err(invalid());
        }
        if unsafe { ResumeThread(thread.as_raw_handle()) } != 1 {
            return Err(io::Error::last_os_error());
        }
        drop(thread);
        let ready = await_ready(&ready_read, &process.handle, owner, identity)?;
        let owned_process = process.handle.try_clone()?;
        process.armed = false;
        Ok(WatchdogChild {
            process: owned_process,
            control: Some(control_write),
            ready,
            _helper: self,
            _state_directories: state_directories,
            _lease: lease.clone(),
        })
    }
}

pub struct WatchdogChild {
    process: OwnedHandle,
    control: Option<OwnedHandle>,
    ready: Ready,
    _helper: VerifiedHelper,
    _state_directories: Vec<File>,
    _lease: LeaseIdentity,
}

impl WatchdogChild {
    pub fn readiness(&self) -> Ready {
        self.ready
    }
    pub fn is_running(&self) -> io::Result<bool> {
        Ok(!exited(&self.process, Duration::ZERO)?)
    }
    pub fn arm_restart(&self, mode: RestartMode) -> io::Result<()> {
        self.send_intent(match mode {
            RestartMode::Site => RESTART_BYTE,
            RestartMode::Managed => MANAGED_RESTART_BYTE,
            RestartMode::Native => NATIVE_RESTART_BYTE,
        })
    }

    pub fn disarm_restart(&self) -> io::Result<()> {
        if !self.is_running()? {
            return Ok(());
        }
        match self.send_intent(DISARM_RESTART_BYTE) {
            Err(_) if !self.is_running()? => Ok(()),
            result => result,
        }
    }

    fn send_intent(&self, intent: u8) -> io::Result<()> {
        if !self.is_running()? {
            return Err(invalid());
        }
        let control = self.control.as_ref().ok_or_else(invalid)?;
        let mut written = 0;
        if unsafe {
            WriteFile(
                control.as_raw_handle(),
                &intent,
                1,
                &mut written,
                null_mut(),
            )
        } == 0
            || written != 1
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    pub fn release(mut self) -> io::Result<()> {
        let result = (|| {
            if exited(&self.process, Duration::ZERO)? {
                return Err(io::Error::other("watchdog exited before release"));
            }
            let control = self.control.take().ok_or_else(invalid)?;
            let mut written = 0;
            if unsafe {
                WriteFile(
                    control.as_raw_handle(),
                    &RELEASE_BYTE,
                    1,
                    &mut written,
                    null_mut(),
                )
            } == 0
                || written != 1
            {
                return Err(io::Error::last_os_error());
            }
            drop(control);
            if !exited(&self.process, RELEASE_TIMEOUT)? {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "watchdog release timed out",
                ));
            }
            let mut code = 0;
            if unsafe { GetExitCodeProcess(self.process.as_raw_handle(), &mut code) } == 0 {
                return Err(io::Error::last_os_error());
            }
            if code != 0 {
                return Err(io::Error::other("watchdog release failed"));
            }
            Ok(())
        })();
        if result.is_err() {
            terminate_owned(&self.process);
        }
        result
    }
}

struct PendingProcess {
    handle: OwnedHandle,
    armed: bool,
}
impl Drop for PendingProcess {
    fn drop(&mut self) {
        if self.armed {
            terminate_owned(&self.handle);
        }
    }
}
fn terminate_owned(process: &OwnedHandle) {
    if !matches!(exited(process, Duration::ZERO), Ok(true)) {
        unsafe {
            TerminateProcess(process.as_raw_handle(), 4);
        }
        let _ = exited(process, Duration::from_secs(1));
    }
}
fn exited(process: &OwnedHandle, timeout: Duration) -> io::Result<bool> {
    match unsafe { WaitForSingleObject(process.as_raw_handle(), timeout.as_millis() as u32) } {
        WAIT_OBJECT_0 => Ok(true),
        WAIT_TIMEOUT => Ok(false),
        _ => Err(io::Error::last_os_error()),
    }
}
fn process_identity(process: &OwnedHandle) -> io::Result<(u32, u64)> {
    let pid = unsafe { GetProcessId(process.as_raw_handle()) };
    let mut creation = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    if pid == 0
        || unsafe {
            GetProcessTimes(
                process.as_raw_handle(),
                &mut creation,
                &mut exit,
                &mut kernel,
                &mut user,
            )
        } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let creation = (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime);
    if creation == 0 {
        return Err(invalid());
    }
    Ok((pid, creation))
}
fn await_ready(
    pipe: &OwnedHandle,
    process: &OwnedHandle,
    owner: Owner,
    identity: (u32, u64),
) -> io::Result<Ready> {
    let deadline = Instant::now() + READY_TIMEOUT;
    let mut bytes = [0; READY_BYTES];
    let mut offset = 0;
    loop {
        if exited(process, Duration::ZERO)? {
            return Err(io::Error::other("watchdog exited before readiness"));
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "watchdog readiness timed out",
            ));
        }
        let mut available = 0;
        if unsafe {
            PeekNamedPipe(
                pipe.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                &mut available,
                null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if available as usize > READY_BYTES - offset {
            return Err(invalid());
        }
        if available != 0 {
            let mut count = 0;
            if unsafe {
                ReadFile(
                    pipe.as_raw_handle(),
                    bytes[offset..].as_mut_ptr(),
                    available,
                    &mut count,
                    null_mut(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            if count == 0 || count > available {
                return Err(invalid());
            }
            offset += count as usize;
        }
        if offset == READY_BYTES {
            let ready = Ready::decode(&bytes)
                .filter(|ready| ready.matches(owner, identity.0, identity.1))
                .ok_or_else(invalid)?;
            let mut trailing = 0;
            if unsafe {
                PeekNamedPipe(
                    pipe.as_raw_handle(),
                    null_mut(),
                    0,
                    null_mut(),
                    &mut trailing,
                    null_mut(),
                )
            } == 0
                || trailing != 0
                || exited(process, Duration::ZERO)?
            {
                return Err(invalid());
            }
            return Ok(ready);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
fn pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
    let mut read = null_mut();
    let mut write = null_mut();
    if unsafe { CreatePipe(&mut read, &mut write, null(), 4096) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe {
        (
            OwnedHandle::from_raw_handle(read),
            OwnedHandle::from_raw_handle(write),
        )
    })
}
struct Attributes {
    storage: Vec<usize>,
    _handles: Box<[HANDLE; 3]>,
}
impl Attributes {
    fn new(handles: [HANDLE; 3]) -> io::Result<Self> {
        let mut size = 0;
        unsafe {
            InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut size);
        }
        if size == 0 || size > 65_536 {
            return Err(invalid());
        }
        let mut storage = vec![0usize; size.div_ceil(std::mem::size_of::<usize>())];
        if unsafe {
            InitializeProcThreadAttributeList(storage.as_mut_ptr().cast(), 1, 0, &mut size)
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut value = Self {
            storage,
            _handles: Box::new(handles),
        };
        if unsafe {
            UpdateProcThreadAttribute(
                value.pointer(),
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                value._handles.as_ptr().cast(),
                std::mem::size_of_val(&*value._handles),
                null_mut(),
                null(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(value)
    }
    fn pointer(&mut self) -> *mut std::ffi::c_void {
        self.storage.as_mut_ptr().cast()
    }
}
impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe {
            DeleteProcThreadAttributeList(self.pointer());
        }
    }
}
fn hold_directories(path: &Path) -> io::Result<Vec<File>> {
    if !path.is_absolute()
        || path.components().any(|c| {
            matches!(
                c,
                std::path::Component::CurDir | std::path::Component::ParentDir
            )
        })
    {
        return Err(invalid());
    }
    let mut held = Vec::new();
    for directory in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(directory)?;
        let metadata = file.metadata()?;
        if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(invalid());
        }
        held.push(file);
    }
    Ok(held)
}
fn wide(value: &OsStr) -> io::Result<Vec<u16>> {
    protected_file::wide(value).map_err(|_| invalid())
}
fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid trusted helper input")
}
fn command_line(args: &[std::ffi::OsString]) -> io::Result<Vec<u16>> {
    const LIMIT: usize = 32_766;
    let mut output = Vec::new();
    for (index, arg) in args.iter().enumerate() {
        if index != 0 {
            output.push(b' ' as u16);
        }
        output.push(b'"' as u16);
        if output.len() > LIMIT {
            return Err(invalid());
        }
        let mut backslashes = 0;
        for unit in arg.encode_wide() {
            if unit == 0 {
                return Err(invalid());
            }
            if unit == b'\\' as u16 {
                backslashes += 1;
                if output.len() + backslashes > LIMIT {
                    return Err(invalid());
                }
                continue;
            }
            let count = if unit == b'"' as u16 {
                backslashes * 2 + 1
            } else {
                backslashes
            };
            if output.len() + count + 1 > LIMIT {
                return Err(invalid());
            }
            output.extend(std::iter::repeat_n(b'\\' as u16, count));
            backslashes = 0;
            output.push(unit);
        }
        if output.len() + backslashes * 2 + 1 > LIMIT {
            return Err(invalid());
        }
        output.extend(std::iter::repeat_n(b'\\' as u16, backslashes * 2));
        output.push(b'"' as u16);
    }
    output.push(0);
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verified_parent_image_fixture() {
        if std::env::var_os("FP_PARENT_IMAGE_FIXTURE").is_some() {
            std::thread::sleep(Duration::from_secs(30));
        }
    }

    #[test]
    fn captured_parent_image_stays_immutable_after_parent_death() {
        use rand_core::{OsRng, RngCore};
        let dir = std::env::temp_dir().join(format!(
            "fairplay-parent-image-{}-{}",
            std::process::id(),
            OsRng.next_u64()
        ));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("parent.exe");
        std::fs::copy(std::env::current_exe().unwrap(), &path).unwrap();
        let mut child = std::process::Command::new(&path)
            .args([
                "--exact",
                "helper_launch::tests::verified_parent_image_fixture",
            ])
            .env("FP_PARENT_IMAGE_FIXTURE", "1")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let process = ProcessWatch::open(child.id()).unwrap();
        let captured = VerifiedParentImage::capture(&process);
        child.kill().unwrap();
        child.wait().unwrap();
        let captured = captured.unwrap();
        assert!(VerifiedParentImage::capture(&process).is_err());
        assert!(OpenOptions::new().write(true).open(&path).is_err());
        assert!(std::fs::rename(&path, dir.join("replaced.exe")).is_err());
        drop(captured);
        assert!(OpenOptions::new().write(true).open(&path).is_ok());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn helper_child_and_identity_can_cross_worker_threads() {
        fn send_sync<T: Send + Sync>() {}
        send_sync::<WatchdogChild>();
        send_sync::<LeaseIdentity>();
    }

    #[test]
    fn command_arguments_quote_spaces_quotes_trailing_slashes_and_unicode() {
        let encoded = command_line(&[
            "C:\\app files\\helper.exe".into(),
            "a\"b".into(),
            "C:\\state files\\".into(),
            "学生".into(),
            "".into(),
        ])
        .unwrap();
        assert_eq!(
            String::from_utf16(&encoded[..encoded.len() - 1]).unwrap(),
            "\"C:\\app files\\helper.exe\" \"a\\\"b\" \"C:\\state files\\\\\" \"学生\" \"\""
        );
        assert!(command_line(&["embedded\0nul".into()]).is_err());
        assert!(command_line(&["a".repeat(32_767).into()]).is_err());
    }

    #[test]
    fn pipe_parent_endpoints_are_not_inheritable_and_handle_list_is_exact() {
        use windows_sys::Win32::Foundation::GetHandleInformation;
        let (read, write) = pipe().unwrap();
        for handle in [&read, &write] {
            let mut flags = u32::MAX;
            assert_ne!(
                unsafe { GetHandleInformation(handle.as_raw_handle(), &mut flags) },
                0
            );
            assert_eq!(flags & HANDLE_FLAG_INHERIT, 0);
        }
        let (_output_read, output_write) = pipe().unwrap();
        let stderr = OpenOptions::new().write(true).open(r"\\.\NUL").unwrap();
        let handles = [
            read.as_raw_handle(),
            output_write.as_raw_handle(),
            stderr.as_raw_handle(),
        ];
        for handle in handles {
            assert_ne!(
                unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) },
                0
            );
        }
        let mut attrs = Attributes::new(handles).unwrap();
        assert_eq!(*attrs._handles, handles);
        assert!(!attrs.pointer().is_null());
        let mut flags = u32::MAX;
        assert_ne!(
            unsafe { GetHandleInformation(write.as_raw_handle(), &mut flags) },
            0
        );
        assert_eq!(flags & HANDLE_FLAG_INHERIT, 0);
    }
}
