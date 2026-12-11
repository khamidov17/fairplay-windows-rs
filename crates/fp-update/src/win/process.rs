use crate::apply::{AppProcess, Launcher, ParentWaiter};
use fp_windows::runtime::ProcessWatch;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::time::Duration;
use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
use windows_sys::Win32::System::Threading::{
    CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CREATE_SUSPENDED, CreateProcessW, DETACHED_PROCESS,
    PROCESS_INFORMATION, ResumeThread, STARTUPINFOW, TerminateProcess, WaitForSingleObject,
};

pub(crate) const SHELL_INSTANCE_MUTEX: &str = r"Local\FairPlay.Shell.SingleInstance";

pub(crate) struct ShellExclusion {
    _handle: OwnedHandle,
}

impl ShellExclusion {
    pub(crate) fn acquire(name: &str) -> io::Result<Self> {
        use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
        use windows_sys::Win32::System::Threading::CreateMutexW;
        let units = terminated(std::ffi::OsStr::new(name))?;
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, units.as_ptr()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let status = unsafe { GetLastError() };
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        if status == ERROR_ALREADY_EXISTS {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "FairPlay is still running",
            ));
        }
        Ok(Self { _handle: handle })
    }
}

impl ShellExclusion {
    /// Like [`Self::acquire`], but a running shell that is closing gets up to `wait` to exit. The C# app starts
    /// `Setup.exe --silent` and only then shuts itself down, so the installer is always started a moment before
    /// the old app is gone; refusing at once would turn every such update into an error box.
    pub(crate) fn acquire_within(name: &str, wait: Duration) -> io::Result<Self> {
        let deadline = std::time::Instant::now() + wait;
        loop {
            match Self::acquire(name) {
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock
                        && std::time::Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(200));
                }
                other => return other,
            }
        }
    }
}

pub struct WinLauncher;

pub struct Spawned(OwnedHandle, Option<OwnedHandle>);

use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JobObjectBasicAccountingInformation, QueryInformationJobObject, TerminateJobObject,
};

fn active_processes(job: &OwnedHandle) -> io::Result<u32> {
    let mut accounting = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    let ok = unsafe {
        QueryInformationJobObject(
            job.as_raw_handle(),
            JobObjectBasicAccountingInformation,
            (&mut accounting as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
            std::mem::size_of_val(&accounting) as u32,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(accounting.ActiveProcesses)
}

impl AppProcess for Spawned {
    fn has_exited(&mut self) -> bool {
        unsafe { WaitForSingleObject(self.0.as_raw_handle(), 0) == WAIT_OBJECT_0 }
    }

    fn kill(&mut self) -> bool {
        if let Some(job) = &self.1 {
            unsafe {
                TerminateJobObject(job.as_raw_handle(), 1);
            }
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while active_processes(job).ok() != Some(0) && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        unsafe {
            if WaitForSingleObject(self.0.as_raw_handle(), 0) != WAIT_OBJECT_0 {
                TerminateProcess(self.0.as_raw_handle(), 1);
                WaitForSingleObject(self.0.as_raw_handle(), 5_000);
            }
        }
        self.has_exited()
            && self
                .1
                .as_ref()
                .is_none_or(|job| active_processes(job).ok() == Some(0))
    }
}

fn terminated(value: &std::ffi::OsStr) -> io::Result<Vec<u16>> {
    let mut units: Vec<u16> = value.encode_wide().collect();
    if units.is_empty() || units.contains(&0) || units.len() > 32_766 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid process path",
        ));
    }
    units.push(0);
    Ok(units)
}

fn assign_job(process: &mut Spawned, job: OwnedHandle) -> io::Result<()> {
    if unsafe { AssignProcessToJobObject(job.as_raw_handle(), process.0.as_raw_handle()) } == 0 {
        let error = io::Error::last_os_error();
        return Err(crate::error::failed_launch(error, || process.kill()));
    }
    process.1 = Some(job);
    Ok(())
}

fn resume_thread(process: &mut Spawned, thread: &OwnedHandle) -> io::Result<()> {
    if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
        let error = io::Error::last_os_error();
        return Err(crate::error::failed_launch(error, || process.kill()));
    }
    Ok(())
}

fn create_default(exe: &Path, args: &[&str], flags: u32) -> io::Result<(Spawned, OwnedHandle)> {
    let exe = exe.canonicalize()?;
    let executable = terminated(exe.as_os_str())?;
    let directory = terminated(
        exe.parent()
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "process directory is missing")
            })?
            .as_os_str(),
    )?;
    let mut arguments: Vec<Vec<u16>> = vec![exe.as_os_str().encode_wide().collect()];
    arguments.extend(args.iter().map(|arg| arg.encode_utf16().collect()));
    let mut command = crate::command_line::encode(&arguments)?;
    let mut desktop: Vec<u16> = "winsta0\\Default".encode_utf16().chain(Some(0)).collect();
    let startup = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        lpDesktop: desktop.as_mut_ptr(),
        ..Default::default()
    };
    let mut process = PROCESS_INFORMATION::default();
    let created = unsafe {
        CreateProcessW(
            executable.as_ptr(),
            command.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            flags,
            std::ptr::null(),
            directory.as_ptr(),
            &startup,
            &mut process,
        )
    };
    if created == 0 {
        return Err(io::Error::last_os_error());
    }
    let thread = unsafe { OwnedHandle::from_raw_handle(process.hThread) };
    let child = unsafe { OwnedHandle::from_raw_handle(process.hProcess) };
    Ok((Spawned(child, None), thread))
}

fn spawn_default(exe: &Path, args: &[&str], flags: u32, track_tree: bool) -> io::Result<Spawned> {
    let job = if track_tree {
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Some(unsafe { OwnedHandle::from_raw_handle(handle) })
    } else {
        None
    };
    let (mut process, thread) = create_default(
        exe,
        args,
        flags | if track_tree { CREATE_SUSPENDED } else { 0 },
    )?;
    if let Some(job) = job {
        assign_job(&mut process, job)?;
        resume_thread(&mut process, &thread)?;
    }
    drop(thread);
    Ok(process)
}

impl crate::apply::UpdateGuard for ShellExclusion {}
impl crate::apply::UpdateGuard for fp_windows::lock_marker::OperationGuard {}

impl Launcher for WinLauncher {
    fn operation_guard(
        &self,
        layout: &crate::paths::Layout,
    ) -> io::Result<Box<dyn crate::apply::UpdateGuard>> {
        fp_windows::lock_marker::OperationGuard::acquire(&layout.data_dir())
            .map(|guard| Box::new(guard) as Box<dyn crate::apply::UpdateGuard>)
    }

    fn exclude_app(&self) -> io::Result<Box<dyn crate::apply::UpdateGuard>> {
        ShellExclusion::acquire(SHELL_INSTANCE_MUTEX)
            .map(|guard| Box::new(guard) as Box<dyn crate::apply::UpdateGuard>)
    }

    fn start_app(&self, exe: &Path, args: &[&str]) -> io::Result<Box<dyn AppProcess>> {
        spawn_default(exe, args, CREATE_NEW_PROCESS_GROUP, true)
            .map(|process| Box::new(process) as Box<dyn AppProcess>)
    }

    fn spawn_helper(&self, exe: &Path, args: &[String]) -> io::Result<()> {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        spawn_default(
            exe,
            &args,
            DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW,
            false,
        )
        .map(drop)
    }
}

pub fn wait_for_desktop_host(timeout: Duration) -> bool {
    wait_for_named_host(r"Local\FairPlay.ExamDesktop.Host", timeout)
}

fn wait_for_named_host(name: &str, timeout: Duration) -> bool {
    use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows_sys::Win32::System::Threading::OpenMutexW;
    let name: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let handle = unsafe { OpenMutexW(0x0010_0000, 0, name.as_ptr()) };
        if handle.is_null() {
            return io::Error::last_os_error().raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32);
        }
        drop(unsafe { OwnedHandle::from_raw_handle(handle) });
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub struct WinWaiter;

impl ParentWaiter for WinWaiter {
    fn wait_exit(&self, pid: u32, timeout: Duration) -> bool {
        match ProcessWatch::open(pid) {
            Ok(watch) => watch.wait_for_exit(timeout).unwrap_or(false),
            // not found / invalid pid: it is already gone
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::InvalidInput
                ) =>
            {
                true
            }
            Err(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn cmd() -> std::path::PathBuf {
        std::path::PathBuf::from(
            std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".into()),
        )
    }

    #[test]
    #[ignore = "subprocess fixture invoked by mutation_guards_release_before_child_startup"]
    fn update_startup_guard_child() {
        let root = std::env::var_os("FAIRPLAY_UPDATE_TEST_GUARD_ROOT").unwrap();
        let name = std::env::var("FAIRPLAY_UPDATE_TEST_GUARD_MUTEX").unwrap();
        let layout = crate::paths::test_layout(Path::new(&root));
        let _operation = WinLauncher.operation_guard(&layout).unwrap();
        let _exclusion = ShellExclusion::acquire(&name).unwrap();
    }

    #[test]
    fn mutation_guards_release_before_child_startup() {
        let base = crate::testutil::TempDir::new("update-mutation-guards");
        let layout = crate::paths::test_layout(base.path());
        let name = format!(r"Local\FairPlay.UpdateGuardTest.{}", std::process::id());
        let operation = WinLauncher.operation_guard(&layout).unwrap();
        let exclusion = ShellExclusion::acquire(&name).unwrap();
        assert!(WinLauncher.operation_guard(&layout).is_err());
        assert!(ShellExclusion::acquire(&name).is_err());
        drop((exclusion, operation));
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "win::process::tests::update_startup_guard_child",
                "--nocapture",
            ])
            .env("FAIRPLAY_UPDATE_TEST_GUARD_ROOT", base.path())
            .env("FAIRPLAY_UPDATE_TEST_GUARD_MUTEX", name)
            .spawn()
            .unwrap();
        let started = std::time::Instant::now();
        assert_eq!(
            crate::child_wait::wait(
                &mut child,
                Duration::from_secs(15),
                || started.elapsed(),
                std::thread::sleep,
            ),
            crate::child_wait::Outcome::Completed
        );
        assert!(child.try_wait().unwrap().unwrap().success());
    }

    #[test]
    fn waiter_sees_a_child_exit_and_a_missing_pid() {
        let child = Command::new(cmd()).args(["/C", "exit 0"]).spawn().unwrap();
        let pid = child.id();
        assert!(WinWaiter.wait_exit(pid, Duration::from_secs(10)));
        drop(child);
        assert!(WinWaiter.wait_exit(0, Duration::from_millis(10)));
    }

    #[test]
    fn waiter_times_out_on_a_live_process() {
        let mut child = Command::new(cmd())
            .args(["/C", "ping -n 20 127.0.0.1 >nul"])
            .spawn()
            .unwrap();
        assert!(!WinWaiter.wait_exit(child.id(), Duration::from_millis(200)));
        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn native_job_assignment_failure_confirms_suspended_child_exit() {
        use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;
        use windows_sys::Win32::System::JobObjects::OpenJobObjectW;
        use windows_sys::Win32::System::SystemServices::JOB_OBJECT_QUERY;

        let name = format!(
            r"Local\FairPlay.UpdateAssignmentTest.{}",
            std::process::id()
        );
        let name = terminated(std::ffi::OsStr::new(&name)).unwrap();
        let job = unsafe { CreateJobObjectW(std::ptr::null(), name.as_ptr()) };
        assert!(!job.is_null(), "{}", io::Error::last_os_error());
        let job = unsafe { OwnedHandle::from_raw_handle(job) };
        let restricted = unsafe { OpenJobObjectW(JOB_OBJECT_QUERY, 0, name.as_ptr()) };
        assert!(!restricted.is_null(), "{}", io::Error::last_os_error());
        let restricted = unsafe { OwnedHandle::from_raw_handle(restricted) };
        let mut process = spawn_default(&cmd(), &["/C", "exit 0"], CREATE_SUSPENDED, false)
            .expect("create suspended child");
        assert!(!process.has_exited());
        let result = assign_job(&mut process, restricted);
        let exited = process.has_exited();
        if !exited {
            process.kill();
        }
        assert_eq!(
            result.unwrap_err().raw_os_error(),
            Some(ERROR_ACCESS_DENIED as i32)
        );
        assert!(
            exited,
            "failed assignment must confirm child exit before returning"
        );
        assert!(process.1.is_none());
        assert_eq!(active_processes(&job).unwrap(), 0);
    }

    #[test]
    fn native_resume_failure_confirms_assigned_suspended_child_exit() {
        use windows_sys::Win32::Foundation::{DuplicateHandle, ERROR_ACCESS_DENIED};
        use windows_sys::Win32::System::Threading::{
            GetCurrentProcess, THREAD_QUERY_LIMITED_INFORMATION,
        };

        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        assert!(!job.is_null(), "{}", io::Error::last_os_error());
        let job = unsafe { OwnedHandle::from_raw_handle(job) };
        let (mut process, thread) = create_default(&cmd(), &["/C", "exit 0"], CREATE_SUSPENDED)
            .expect("create suspended child");
        let mut restricted = std::ptr::null_mut();
        let duplicated = unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                thread.as_raw_handle(),
                GetCurrentProcess(),
                &mut restricted,
                THREAD_QUERY_LIMITED_INFORMATION,
                0,
                0,
            )
        };
        let duplicate_error = io::Error::last_os_error();
        if duplicated == 0 {
            process.kill();
        }
        assert_ne!(duplicated, 0, "{duplicate_error}");
        let restricted = unsafe { OwnedHandle::from_raw_handle(restricted) };
        assign_job(&mut process, job).expect("assign suspended child to job");
        let result = resume_thread(&mut process, &restricted);
        let exited = process.has_exited();
        let remaining = active_processes(process.1.as_ref().unwrap());
        if !exited || !remaining.as_ref().is_ok_and(|count| *count == 0) {
            process.kill();
        }
        assert_eq!(
            result.unwrap_err().raw_os_error(),
            Some(ERROR_ACCESS_DENIED as i32)
        );
        assert!(
            exited,
            "failed resume must confirm child exit before returning"
        );
        assert_eq!(remaining.unwrap(), 0);
    }

    #[test]
    fn failed_launch_cleanup_confirms_a_suspended_native_child_exit() {
        let mut process = spawn_default(&cmd(), &["/C", "exit 0"], CREATE_SUSPENDED, false)
            .expect("create suspended child");
        assert!(!process.has_exited());
        let error = crate::error::failed_launch(io::Error::from_raw_os_error(5), || process.kill());
        assert_eq!(error.raw_os_error(), Some(5));
        assert!(process.has_exited());
    }

    #[test]
    fn launcher_reports_exit_and_kill() {
        let mut p = WinLauncher.start_app(&cmd(), &["/C", "exit 3"]).unwrap();
        for _ in 0..100 {
            if p.has_exited() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(p.has_exited());
        let mut live = WinLauncher
            .start_app(&cmd(), &["/C", "ping -n 30 127.0.0.1 >nul"])
            .unwrap();
        assert!(!live.has_exited());
        assert!(live.kill());
        assert!(live.has_exited());
    }

    #[test]
    #[ignore = "subprocess fixture invoked by failed_update_termination_covers_the_app_host_and_its_descendants"]
    fn update_tree_host_child() {
        let mut leaf = Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "win::process::tests::update_tree_leaf_child",
                "--nocapture",
            ])
            .spawn()
            .expect("create native updater descendant fixture");
        let started = std::time::Instant::now();
        let outcome = crate::child_wait::wait(
            &mut leaf,
            Duration::from_secs(30),
            || started.elapsed(),
            std::thread::sleep,
        );
        assert_ne!(outcome, crate::child_wait::Outcome::Unconfirmed);
    }

    #[test]
    #[ignore = "subprocess fixture invoked by update_tree_host_child"]
    fn update_tree_leaf_child() {
        std::thread::sleep(Duration::from_secs(30));
    }

    #[test]
    fn failed_update_termination_covers_the_app_host_and_its_descendants() {
        let mut child = spawn_default(
            &std::env::current_exe().unwrap(),
            &[
                "--ignored",
                "--exact",
                "win::process::tests::update_tree_host_child",
                "--nocapture",
            ],
            CREATE_NO_WINDOW,
            true,
        )
        .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let descendants = (|| -> io::Result<u32> {
            loop {
                let active = active_processes(child.1.as_ref().unwrap())?;
                if active >= 2 || child.has_exited() || std::time::Instant::now() >= deadline {
                    return Ok(active);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        })();
        let mut exit_code = 0;
        let exit_status = unsafe {
            windows_sys::Win32::System::Threading::GetExitCodeProcess(
                child.0.as_raw_handle(),
                &mut exit_code,
            )
        };
        let exit_code = (exit_status != 0).then_some(exit_code);
        let terminated = child.kill();
        let remaining = active_processes(child.1.as_ref().unwrap());
        assert!(terminated, "updater could not confirm fixture tree exit");
        assert!(
            descendants.as_ref().is_ok_and(|count| *count >= 2),
            "native fixture must create a descendant: active={descendants:?} host_exit_code={exit_code:?}"
        );
        assert_eq!(remaining.unwrap(), 0);
        assert!(child.has_exited());
    }

    #[test]
    fn helper_waits_for_the_original_desktop_host_to_release_its_image() {
        use windows_sys::Win32::System::Threading::CreateMutexW;
        let name = format!(r"Local\FairPlay.UpdateHostTest.{}", std::process::id());
        let units: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, units.as_ptr()) };
        assert!(!handle.is_null());
        let owner = unsafe { OwnedHandle::from_raw_handle(handle) };
        assert!(!wait_for_named_host(&name, Duration::from_millis(30)));
        let released = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(owner);
        });
        assert!(wait_for_named_host(&name, Duration::from_secs(5)));
        released.join().unwrap();
    }

    #[test]
    #[ignore = "subprocess fixture invoked by launcher_selects_default_desktop"]
    fn default_desktop_child() {
        use windows_sys::Win32::System::StationsAndDesktops::{
            GetThreadDesktop, GetUserObjectInformationW, UOI_NAME,
        };
        use windows_sys::Win32::System::Threading::GetCurrentThreadId;
        let mut name = [0u16; 256];
        let mut needed = 0;
        unsafe {
            let desktop = GetThreadDesktop(GetCurrentThreadId());
            assert_ne!(
                GetUserObjectInformationW(
                    desktop,
                    UOI_NAME,
                    name.as_mut_ptr().cast(),
                    std::mem::size_of_val(&name) as u32,
                    &mut needed,
                ),
                0
            );
        }
        let end = name.iter().position(|unit| *unit == 0).unwrap();
        assert_eq!(String::from_utf16(&name[..end]).unwrap(), "Default");
    }

    #[test]
    fn launcher_selects_default_desktop() {
        std::thread::spawn(|| {
            use windows_sys::Win32::System::StationsAndDesktops::{
                CloseDesktop, CreateDesktopW, GetThreadDesktop, SetThreadDesktop,
            };
            use windows_sys::Win32::System::Threading::{GetCurrentThreadId, GetExitCodeProcess};
            let name: Vec<u16> = format!("FairPlayUpdateTest{}", std::process::id())
                .encode_utf16()
                .chain(Some(0))
                .collect();
            let original = unsafe { GetThreadDesktop(GetCurrentThreadId()) };
            let desktop = unsafe {
                CreateDesktopW(
                    name.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    0x1000_0000,
                    std::ptr::null(),
                )
            };
            assert!(!desktop.is_null(), "{}", io::Error::last_os_error());
            struct Restore {
                original: windows_sys::Win32::System::StationsAndDesktops::HDESK,
                desktop: windows_sys::Win32::System::StationsAndDesktops::HDESK,
            }
            impl Drop for Restore {
                fn drop(&mut self) {
                    unsafe {
                        SetThreadDesktop(self.original);
                        CloseDesktop(self.desktop);
                    }
                }
            }
            let _restore = Restore { original, desktop };
            assert_ne!(unsafe { SetThreadDesktop(desktop) }, 0);
            let mut child = spawn_default(
                &std::env::current_exe().unwrap(),
                &[
                    "--ignored",
                    "--exact",
                    "win::process::tests::default_desktop_child",
                    "--nocapture",
                ],
                CREATE_NO_WINDOW,
                false,
            )
            .unwrap();
            let wait = unsafe { WaitForSingleObject(child.0.as_raw_handle(), 30_000) };
            if wait != WAIT_OBJECT_0 {
                child.kill();
            }
            assert_eq!(wait, WAIT_OBJECT_0);
            let mut code = u32::MAX;
            assert_ne!(
                unsafe { GetExitCodeProcess(child.0.as_raw_handle(), &mut code) },
                0
            );
            assert_eq!(code, 0);
        })
        .join()
        .unwrap();
    }
}
