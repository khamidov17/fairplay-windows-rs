//! Win32 half of the separate exam desktop (C# `ExamDesktop`). Decisions live in
//! `crate::exam_desktop`; this module creates, switches and restores desktops.
//!
//! Process layout: the host (normal desktop, no window) creates the desktop and starts the app
//! there (`--exam-desktop`); the app signals "ready" once its first page rendered; the host then
//! switches the screen. The host ALWAYS switches back and closes the desktop, on every path.

use crate::exam_desktop::{
    self as logic, Action, AdoptCandidate, DESKTOP_NAME, HOST_MUTEX_NAME, HostResult, InputDesktop,
    LOCKED_EVENT_NAME, Observation, READY_EVENT_NAME, SELF_TEST_ARG, SELF_TEST_DESKTOP,
    SELF_TEST_READY_EVENT, SelfTestOutcome,
};
use crate::ports::LockMarkerProbe;
use std::ffi::c_void;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, FILETIME, GetLastError, HANDLE, HWND, LPARAM, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
    QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, CreateDesktopW, EnumDesktopWindows, GetThreadDesktop, GetUserObjectInformationW,
    HDESK, OpenDesktopW, OpenInputDesktop, SwitchDesktop,
};
use windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, CreateEventW, CreateMutexW, CreateProcessW, GetCurrentProcessId,
    GetCurrentThreadId, GetExitCodeProcess, GetProcessTimes, OpenEventW, OpenMutexW, OpenProcess,
    PROCESS_INFORMATION, ResetEvent, ResumeThread, STARTUPINFOW, SetEvent, TerminateProcess,
    WaitForMultipleObjects, WaitForSingleObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

const GENERIC_ALL: u32 = 0x1000_0000;
const DESKTOP_READOBJECTS: u32 = 0x0001;
const DESKTOP_SWITCHDESKTOP: u32 = 0x0100;
const SYNCHRONIZE: u32 = 0x0010_0000;
const PROCESS_TERMINATE: u32 = 0x0001;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const EVENT_MODIFY_STATE: u32 = 0x0002;
const UOI_NAME: i32 = 2;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A kernel handle closed on drop.
struct Handle(HANDLE);

impl Handle {
    fn new(raw: HANDLE) -> Option<Self> {
        (!raw.is_null()).then_some(Self(raw))
    }
    fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

/// A desktop handle closed on drop.
struct Desktop(HDESK);

impl Desktop {
    fn new(raw: HDESK) -> Option<Self> {
        (!raw.is_null()).then_some(Self(raw))
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        unsafe {
            CloseDesktop(self.0);
        }
    }
}

fn desktop_name(desk: HDESK) -> String {
    if desk.is_null() {
        return String::new();
    }
    let mut buf = [0u16; 256];
    let mut needed = 0u32;
    let ok = unsafe {
        GetUserObjectInformationW(
            desk,
            UOI_NAME,
            buf.as_mut_ptr().cast::<c_void>(),
            std::mem::size_of_val(&buf) as u32,
            &mut needed,
        )
    };
    if ok == 0 {
        return String::new();
    }
    let units = ((needed as usize) / 2).min(buf.len());
    String::from_utf16_lossy(&buf[..units])
        .trim_end_matches('\0')
        .to_owned()
}

/// Name of the calling thread's desktop (`Default` normally), or an empty string if unknown.
pub fn current_thread_desktop_name() -> String {
    // Not owned: do not close.
    desktop_name(unsafe { GetThreadDesktop(GetCurrentThreadId()) })
}

/// True when this process's UI thread is on the exam desktop.
pub fn is_current_process_on_exam_desktop() -> bool {
    current_thread_desktop_name().eq_ignore_ascii_case(DESKTOP_NAME)
}

/// A desktop host (and so very likely an exam app) is running in this session.
pub fn host_running() -> bool {
    let name = wide(HOST_MUTEX_NAME);
    let handle = unsafe { OpenMutexW(SYNCHRONIZE, 0, name.as_ptr()) };
    if let Some(handle) = Handle::new(handle) {
        drop(handle);
        return true;
    }
    // Only "does not exist" means no host; any other refusal (access denied) means one runs.
    let error = unsafe { GetLastError() };
    error != windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND
}

// ---- child side ------------------------------------------------------------------------

static LOCKED_EVENT: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static CHILD_MARK: AtomicPtr<c_void> = AtomicPtr::new(null_mut());

/// Create (once) a named kernel object and keep it for the life of the process.
fn keep_named(slot: &AtomicPtr<c_void>, create: impl FnOnce() -> HANDLE) -> HANDLE {
    let current = slot.load(Ordering::Acquire);
    if !current.is_null() {
        return current;
    }
    let created = create();
    if created.is_null() {
        return null_mut();
    }
    match slot.compare_exchange(null_mut(), created, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => created,
        Err(existing) => {
            unsafe { CloseHandle(created) };
            existing
        }
    }
}

/// Child, at startup: hold a per-pid named mutex for the life of the process, so the host can
/// tell a real exam-desktop child (e.g. the watchdog's relaunch) from any other process.
pub fn mark_as_child() {
    let name = wide(&logic::child_mark_name(unsafe { GetCurrentProcessId() }));
    keep_named(&CHILD_MARK, || unsafe {
        CreateMutexW(null(), 0, name.as_ptr())
    });
}

/// Child: tell the host whether the exam is LOCKED. A kernel event (not the student-writable
/// marker file) is what the host trusts for pulling the screen back.
pub fn set_locked(locked: bool) {
    let name = wide(LOCKED_EVENT_NAME);
    let event = keep_named(&LOCKED_EVENT, || unsafe {
        CreateEventW(null(), 1, 0, name.as_ptr())
    });
    if event.is_null() {
        return;
    }
    unsafe {
        if locked {
            SetEvent(event);
        } else {
            ResetEvent(event);
        }
    }
    if locked {
        // The lock's own check needs the exam desktop to be the input desktop, and the host switches the screen
        // only after "ready". "Ready" normally comes from the first start-page render, but a deep-link start
        // can begin its exam (and so its lock) before a cold WebView2 has rendered that page: the lock's check
        // then waits for a switch the host is still waiting to do, until the host's 60 s timeout kills the app
        // (seen on the first launch after an install on windows-latest). A taken lock is itself the proof the
        // window exists: let the host switch now. A no-op when there is no host.
        signal_ready();
    }
}

/// The state of the locked event as the host sees it, or `None` when it does not exist.
pub fn locked_event_state() -> Option<bool> {
    let name = wide(LOCKED_EVENT_NAME);
    let handle = Handle::new(unsafe { OpenEventW(SYNCHRONIZE, 0, name.as_ptr()) })?;
    event_state(handle.raw())
}

fn event_state(handle: HANDLE) -> Option<bool> {
    match unsafe { WaitForSingleObject(handle, 0) } {
        WAIT_OBJECT_0 => Some(true),
        windows_sys::Win32::Foundation::WAIT_TIMEOUT => Some(false),
        _ => None,
    }
}

/// Child, before any UI: a fresh desktop has no text-services monitor (ctfmon), so IMEs would
/// not work there. Start a local one, language bar off (CHECKLAYOUTANDTIPENABLED |
/// LANGUAGEBAROFF), as Safe Exam Browser does. Harmless on the normal desktop.
pub fn init_text_services() {
    let library = wide("MsCtfMonitor.dll");
    let module = unsafe { LoadLibraryW(library.as_ptr()) };
    if module.is_null() {
        return;
    }
    let Some(entry) = (unsafe { GetProcAddress(module, c"InitLocalMsCtfMonitor".as_ptr().cast()) })
    else {
        return;
    };
    // The module stays loaded: the monitor lives as long as the process.
    let init: unsafe extern "system" fn(i32) -> i32 = unsafe { std::mem::transmute(entry) };
    unsafe { init(0x1 | 0x2) };
}

fn signal_event(name: &str) {
    let name = wide(name);
    if let Some(event) = Handle::new(unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr()) }) {
        unsafe { SetEvent(event.raw()) };
    }
}

/// Child: the window is up and the first page rendered: the host may switch to us.
pub fn signal_ready() {
    signal_event(READY_EVENT_NAME);
}

/// Self-test child: the page engine rendered on the test desktop.
pub fn signal_self_test_ready() {
    signal_event(SELF_TEST_READY_EVENT);
}

/// Switch the screen to the normal desktop. Used by the child on exit, so the user is never left
/// looking at an empty exam desktop (e.g. if the host was killed), and by the host as fallback.
pub fn switch_back_to_default() {
    let name = wide("Default");
    if let Some(desk) =
        Desktop::new(unsafe { OpenDesktopW(name.as_ptr(), 0, 0, DESKTOP_SWITCHDESKTOP) })
    {
        unsafe { SwitchDesktop(desk.0) };
    }
}

// ---- host side -------------------------------------------------------------------------

/// What the host needs to run the app on the exam desktop.
#[derive(Clone)]
pub struct HostConfig {
    pub exe_path: String,
    pub args: Vec<String>,
    /// Image name of the app (e.g. `fairplay-shell.exe`), used to find the watchdog's relaunch.
    pub adopt_image_name: String,
    /// The shell's native lock marker.
    pub marker: Arc<dyn LockMarkerProbe>,
    /// Diagnostic lines (category "desktop").
    pub log: Arc<dyn Fn(&str) + Send + Sync>,
}

/// How [`run_host`] ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostOutcome {
    pub result: HostResult,
    pub exit_code: i32,
}

struct StartedProcess {
    handle: Handle,
    pid: u32,
    job: Option<Handle>,
}

fn exit_code_of(handle: HANDLE) -> i32 {
    let mut code = 0u32;
    if unsafe { GetExitCodeProcess(handle, &mut code) } != 0 {
        code as i32
    } else {
        -1
    }
}

fn failed_start_outcome(handle: HANDLE, timeout: Duration, log: &dyn Fn(&str)) -> HostOutcome {
    if unsafe { WaitForSingleObject(handle, 0) } != WAIT_OBJECT_0 {
        if unsafe { TerminateProcess(handle, 1) } == 0 {
            log(&format!(
                "startup child termination failed (err {})",
                unsafe { GetLastError() }
            ));
        }
        let millis = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX - 1);
        let waited = unsafe { WaitForSingleObject(handle, millis) };
        if waited != WAIT_OBJECT_0 {
            let error = if waited == windows_sys::Win32::Foundation::WAIT_FAILED {
                Some(unsafe { GetLastError() })
            } else {
                None
            };
            log(&format!(
                "startup child exit unconfirmed (wait {waited}, error {error:?}); normal desktop fallback refused"
            ));
            return HostOutcome {
                result: HostResult::Finished,
                exit_code: 1,
            };
        }
    }
    HostOutcome {
        result: HostResult::Unavailable,
        exit_code: 0,
    }
}

fn start_on_desktop(exe_path: &str, args: &[String], desktop: &str) -> Result<StartedProcess, u32> {
    start_on_desktop_mode(exe_path, args, desktop, false)
}

fn start_on_desktop_mode(
    exe_path: &str,
    args: &[String],
    desktop: &str,
    contained: bool,
) -> Result<StartedProcess, u32> {
    if !Path::new(exe_path).is_absolute()
        || exe_path.contains('\0')
        || args.iter().any(|arg| arg.contains('\0'))
    {
        return Err(87);
    }
    let job = if contained {
        let job = Handle::new(unsafe { CreateJobObjectW(null(), null()) })
            .ok_or_else(|| unsafe { GetLastError() })?;
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if unsafe {
            SetInformationJobObject(
                job.raw(),
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of_val(&limits) as u32,
            )
        } == 0
        {
            return Err(unsafe { GetLastError() });
        }
        Some(job)
    } else {
        None
    };
    let application = wide(exe_path);
    let mut command = wide(&logic::build_command_line(exe_path, args));
    let desktop_path = wide(&format!(r"WinSta0\{desktop}"));
    let directory = Path::new(exe_path)
        .parent()
        .map(|p| wide(&p.to_string_lossy()));
    let mut startup: STARTUPINFOW = unsafe { std::mem::zeroed() };
    startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    startup.lpDesktop = desktop_path.as_ptr().cast_mut();
    let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        CreateProcessW(
            application.as_ptr(),
            command.as_mut_ptr(),
            null(),
            null(),
            0,
            if contained { CREATE_SUSPENDED } else { 0 },
            null(),
            directory.as_ref().map_or(null(), |d| d.as_ptr()),
            &startup,
            &mut info,
        )
    };
    if ok == 0 {
        return Err(unsafe { GetLastError() });
    }
    let handle = Handle::new(info.hProcess).ok_or(0u32)?;
    let Some(thread) = Handle::new(info.hThread) else {
        unsafe {
            TerminateProcess(handle.raw(), 1);
            WaitForSingleObject(handle.raw(), 3000);
        }
        return Err(0);
    };
    if let Some(job) = job.as_ref()
        && (unsafe { AssignProcessToJobObject(job.raw(), handle.raw()) } == 0
            || unsafe { ResumeThread(thread.raw()) } == u32::MAX)
    {
        let error = unsafe { GetLastError() };
        unsafe {
            TerminateProcess(handle.raw(), 1);
            WaitForSingleObject(handle.raw(), 3000);
        }
        return Err(error);
    }
    Ok(StartedProcess {
        handle,
        pid: info.dwProcessId,
        job,
    })
}

/// Switches back to the original desktop and closes the exam desktop, on every path out of the
/// host (normal end, early return, panic).
struct DesktopRestore {
    exam: Desktop,
    original: Option<Desktop>,
    original_name: String,
    log: Arc<dyn Fn(&str) + Send + Sync>,
    switched: bool,
}

impl Drop for DesktopRestore {
    fn drop(&mut self) {
        match &self.original {
            Some(original) => {
                unsafe { SwitchDesktop(original.0) };
            }
            None => switch_back_to_default(),
        }
        if self.switched {
            (self.log)(&format!("switched screen back to {}", self.original_name));
        }
        // `exam` is closed after this runs; the desktop is destroyed with its last thread.
        let _ = &self.exam;
    }
}

fn input_desktop() -> InputDesktop {
    match Desktop::new(unsafe { OpenInputDesktop(0, 0, DESKTOP_READOBJECTS) }) {
        None => InputDesktop::Secure,
        Some(desk) => InputDesktop::Named(desktop_name(desk.0)),
    }
}

fn unix_ms_now() -> u64 {
    let mut ft = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    unsafe { GetSystemTimeAsFileTime(&mut ft) };
    filetime_to_unix_ms(&ft)
}

fn filetime_to_unix_ms(ft: &FILETIME) -> u64 {
    let ticks = (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime);
    (ticks / 10_000).saturating_sub(11_644_473_600_000)
}

fn process_start_ms(handle: HANDLE) -> Option<u64> {
    process_creation_filetime(handle)
        .map(|ticks| (ticks / 10_000).saturating_sub(11_644_473_600_000))
}

fn process_creation_filetime(handle: HANDLE) -> Option<u64> {
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    let ok = unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) };
    (ok != 0).then(|| (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

fn process_ids_named(image_name: &str) -> Vec<u32> {
    let mut found = Vec::new();
    let Some(snapshot) = Handle::new(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) })
    else {
        return found;
    };
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut more = unsafe { Process32FirstW(snapshot.raw(), &mut entry) } != 0;
    while more {
        let len = entry
            .szExeFile
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.szExeFile.len());
        if String::from_utf16_lossy(&entry.szExeFile[..len]).eq_ignore_ascii_case(image_name) {
            found.push(entry.th32ProcessID);
        }
        more = unsafe { Process32NextW(snapshot.raw(), &mut entry) } != 0;
    }
    found
}

fn has_child_mark(pid: u32) -> bool {
    let name = wide(&logic::child_mark_name(pid));
    Handle::new(unsafe { OpenMutexW(SYNCHRONIZE, 0, name.as_ptr()) }).is_some()
}

fn has_exam_window(pid: u32) -> bool {
    struct Probe {
        pid: u32,
        found: bool,
    }
    unsafe extern "system" fn inspect(hwnd: HWND, context: LPARAM) -> i32 {
        let probe = unsafe { &mut *(context as *mut Probe) };
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid == probe.pid {
            probe.found = true;
        }
        1
    }
    let name = wide(DESKTOP_NAME);
    let Some(desktop) =
        Desktop::new(unsafe { OpenDesktopW(name.as_ptr(), 0, 0, DESKTOP_READOBJECTS | 0x0040) })
    else {
        return false;
    };
    let mut probe = Probe { pid, found: false };
    (unsafe {
        EnumDesktopWindows(
            desktop.0,
            Some(inspect),
            (&mut probe as *mut Probe) as LPARAM,
        )
    }) != 0
        && probe.found
}

fn matches_adopt_identity(config: &HostConfig, pid: u32, handle: HANDLE) -> bool {
    let Ok(process) = fp_windows::runtime::ProcessWatch::open(pid) else {
        return false;
    };
    if fp_windows::process_effects::verify_current_user_session(&process).is_err() {
        return false;
    }
    let Ok(image) = process.image_path().and_then(std::fs::canonicalize) else {
        return false;
    };
    let Ok(expected) = std::fs::canonicalize(&config.exe_path) else {
        return false;
    };
    image == expected
        && process_creation_filetime(handle) == Some(process.identity().creation_filetime())
        && has_exam_window(pid)
        && process.has_exited().is_ok_and(|exited| !exited)
}

/// Look for a fresh exam-desktop child (the watchdog's relaunch) for up to ~10 s.
fn try_adopt(config: &HostConfig, dead_pid: u32) -> Option<StartedProcess> {
    let my_pid = unsafe { GetCurrentProcessId() };
    for _ in 0..logic::ADOPT_TRIES {
        std::thread::sleep(logic::ADOPT_INTERVAL);
        for pid in process_ids_named(&config.adopt_image_name) {
            if pid == my_pid || pid == dead_pid {
                continue;
            }
            let access = SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE;
            let Some(handle) = Handle::new(unsafe { OpenProcess(access, 0, pid) }) else {
                continue;
            };
            let candidate = AdoptCandidate {
                pid,
                started_ms: process_start_ms(handle.raw()),
                has_child_mark: has_child_mark(pid),
            };
            if logic::is_adoptable(my_pid, dead_pid, candidate, unix_ms_now())
                && matches_adopt_identity(config, pid, handle.raw())
            {
                return Some(StartedProcess {
                    handle,
                    pid,
                    job: None,
                });
            }
        }
    }
    None
}

/// Wait for the app to exit. While locked, pull the screen back if something switched it to
/// another (non-secure) desktop. If the app is killed and the watchdog relaunches it on the exam
/// desktop, adopt the new instance and keep going.
fn supervise(config: &HostConfig, mut child: StartedProcess, exam: &Desktop) -> i32 {
    loop {
        let exited = unsafe {
            WaitForSingleObject(child.handle.raw(), logic::SUPERVISE_POLL.as_millis() as u32)
        } == WAIT_OBJECT_0;
        let observation = Observation {
            child_exit: exited.then(|| exit_code_of(child.handle.raw())),
            marker_exists: exited && (config.marker.exists() || locked_event_state() == Some(true)),
            input: if exited {
                InputDesktop::Secure
            } else {
                input_desktop()
            },
        };
        let action = logic::supervise_step(&observation, || {
            logic::is_exam_locked(locked_event_state(), config.marker.as_ref())
        });
        match action {
            Action::Continue => {}
            Action::Finished(code) => {
                (config.log)(&format!("app pid={} exited code={code}", child.pid));
                return code;
            }
            Action::Adopt { exit_code } => {
                (config.log)(&format!("app pid={} exited code={exit_code}", child.pid));
                match try_adopt(config, child.pid) {
                    Some(next) => {
                        (config.log)(&format!("adopted relaunched app pid={}", next.pid));
                        child = next;
                    }
                    None => return exit_code,
                }
            }
            Action::PullBack { from } => {
                let ok = unsafe { SwitchDesktop(exam.0) } != 0;
                (config.log)(&format!(
                    "screen switched to desktop '{from}' while locked; pulled back ({})",
                    if ok { "ok" } else { "failed" }
                ));
            }
        }
    }
}

/// Wait for the first of the two handles (index 0 or 1), or the timeout (`None`).
fn wait_any(first: HANDLE, second: HANDLE, timeout: Duration) -> Option<usize> {
    let handles = [first, second];
    let millis = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX - 1);
    let result = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, millis) };
    match result {
        r if r == WAIT_OBJECT_0 => Some(0),
        r if r == WAIT_OBJECT_0 + 1 => Some(1),
        _ => None,
    }
}

/// Create a named manual-reset event, initially unsignalled.
fn create_event(name: &str) -> Option<Handle> {
    let name = wide(name);
    Handle::new(unsafe { CreateEventW(null(), 1, 0, name.as_ptr()) })
}

/// Host: create the exam desktop, run the app there and supervise it until it exits.
/// `Unavailable` when the caller should run the app normally instead (the desktop could not be
/// created, or the app failed to start on it).
pub fn run_host(config: &HostConfig) -> HostOutcome {
    let log = &config.log;
    let unavailable = HostOutcome {
        result: HostResult::Unavailable,
        exit_code: 0,
    };

    let mutex_name = wide(HOST_MUTEX_NAME);
    let mutex = unsafe { CreateMutexW(null(), 1, mutex_name.as_ptr()) };
    let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    let Some(host_mutex) = Handle::new(mutex) else {
        return unavailable;
    };
    if already {
        return HostOutcome {
            result: HostResult::AnotherHostRunning,
            exit_code: 0,
        };
    }
    let _host_mutex = host_mutex;

    let mut original_name = current_thread_desktop_name();
    if original_name.is_empty() {
        original_name = "Default".to_owned();
    }

    let desktop_name_wide = wide(DESKTOP_NAME);
    let exam = unsafe {
        CreateDesktopW(
            desktop_name_wide.as_ptr(),
            null(),
            null(),
            0,
            GENERIC_ALL,
            null(),
        )
    };
    let Some(exam) = Desktop::new(exam) else {
        log(&format!(
            "CreateDesktop failed (err {}); using normal desktop",
            unsafe { GetLastError() }
        ));
        return unavailable;
    };
    let original_wide = wide(&original_name);
    let original =
        Desktop::new(unsafe { OpenDesktopW(original_wide.as_ptr(), 0, 0, DESKTOP_SWITCHDESKTOP) });
    let mut restore = DesktopRestore {
        exam,
        original,
        original_name,
        log: config.log.clone(),
        switched: false,
    };

    let Some(ready) = create_event(READY_EVENT_NAME) else {
        return unavailable;
    };
    unsafe { ResetEvent(ready.raw()) };

    let args = logic::child_args(&config.args);
    let child = match start_on_desktop(&config.exe_path, &args, DESKTOP_NAME) {
        Ok(child) => child,
        Err(error) => {
            log(&format!(
                "could not start app on exam desktop (err {error})"
            ));
            return unavailable;
        }
    };
    log(&format!(
        "app started on exam desktop pid={}; waiting for first page",
        child.pid
    ));

    match wait_any(ready.raw(), child.handle.raw(), logic::READY_TIMEOUT) {
        Some(0) => {}
        Some(1) if exit_code_of(child.handle.raw()) == 0 => {
            // The app was closed normally before its first page (the student quit while it started): that is
            // the end, not a failed start. Falling back would open a second app on the normal desktop that
            // nobody asked for and that outlives the quit.
            log(
                "app closed normally before its first page; not falling back to the normal desktop",
            );
            return HostOutcome {
                result: HostResult::Finished,
                exit_code: 0,
            };
        }
        other => {
            let why = if other == Some(1) {
                format!(
                    "app exited early (code {})",
                    exit_code_of(child.handle.raw())
                )
            } else {
                "timed out".to_owned()
            };
            log(&format!(
                "exam desktop start failed: {why}; checking child exit before fallback"
            ));
            return failed_start_outcome(child.handle.raw(), Duration::from_secs(3), &**log);
        }
    }

    restore.switched = unsafe { SwitchDesktop(restore.exam.0) } != 0;
    log(&if restore.switched {
        "switched screen to exam desktop".to_owned()
    } else {
        format!("SwitchDesktop failed (err {})", unsafe { GetLastError() })
    });

    let exit_code = supervise(config, child, &restore.exam);
    HostOutcome {
        result: HostResult::Finished,
        exit_code,
    }
}

/// "Check this PC": can the exam screen open here? Starts a copy of the app with `--selftest` on
/// a hidden, separate desktop and waits until its page engine rendered a page there. Never
/// switches the screen. Returns `(ok, detail)`.
#[derive(Debug, PartialEq, Eq)]
enum ScreenWait {
    Rendered,
    Stopped,
    TimedOut,
    Cancelled,
}

fn wait_screen_check(
    ready: HANDLE,
    child: HANDLE,
    timeout: Duration,
    cancelled: &dyn Fn() -> bool,
) -> ScreenWait {
    let started = Instant::now();
    loop {
        if cancelled() {
            return ScreenWait::Cancelled;
        }
        if started.elapsed() >= timeout {
            return ScreenWait::TimedOut;
        }
        let remaining = timeout
            .saturating_sub(started.elapsed())
            .min(Duration::from_millis(100));
        let handles = [ready, child];
        let waited = unsafe {
            WaitForMultipleObjects(
                handles.len() as u32,
                handles.as_ptr(),
                0,
                remaining.as_millis().max(1) as u32,
            )
        };
        match waited {
            WAIT_OBJECT_0 => {
                return if cancelled() {
                    ScreenWait::Cancelled
                } else {
                    ScreenWait::Rendered
                };
            }
            result if result == WAIT_OBJECT_0 + 1 => return ScreenWait::Stopped,
            windows_sys::Win32::Foundation::WAIT_TIMEOUT => {}
            _ => return ScreenWait::Stopped,
        }
    }
}

fn active_job_processes(job: &Handle) -> Option<u32> {
    let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
    (unsafe {
        QueryInformationJobObject(
            job.raw(),
            JobObjectBasicAccountingInformation,
            (&mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
            std::mem::size_of_val(&info) as u32,
            null_mut(),
        )
    } != 0)
        .then_some(info.ActiveProcesses)
}

fn stop_screen_check(child: &StartedProcess) -> bool {
    if let Some(job) = child.job.as_ref() {
        unsafe {
            TerminateJobObject(job.raw(), 0);
        }
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(3) {
            if active_job_processes(job) == Some(0) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    } else {
        false
    }
}

pub fn self_test(exe_path: &str, timeout: Duration) -> (bool, String) {
    self_test_cancellable(exe_path, timeout, &|| false)
}

pub fn self_test_cancellable(
    exe_path: &str,
    timeout: Duration,
    cancelled: &dyn Fn() -> bool,
) -> (bool, String) {
    if cancelled() {
        return (false, "The screen check was cancelled.".into());
    }
    let name = wide(SELF_TEST_DESKTOP);
    let Some(desktop) = Desktop::new(unsafe {
        CreateDesktopW(name.as_ptr(), null(), null(), 0, GENERIC_ALL, null())
    }) else {
        return (
            false,
            format!("could not create a separate desktop (error {})", unsafe {
                GetLastError()
            }),
        );
    };
    let Some(ready) = create_event(SELF_TEST_READY_EVENT) else {
        return (false, "could not create the test signal".to_owned());
    };
    unsafe { ResetEvent(ready.raw()) };
    let child = match start_on_desktop_mode(
        exe_path,
        &[SELF_TEST_ARG.to_owned()],
        SELF_TEST_DESKTOP,
        true,
    ) {
        Ok(child) => child,
        Err(error) => {
            return (
                false,
                format!("could not start the test copy (error {error})"),
            );
        }
    };
    let outcome = wait_screen_check(ready.raw(), child.handle.raw(), timeout, cancelled);
    let code = exit_code_of(child.handle.raw());
    let stopped = stop_screen_check(&child);
    drop(child);
    drop(desktop);
    if !stopped {
        return (
            false,
            "The screen-check processes did not stop in time.".into(),
        );
    }
    let outcome = match outcome {
        ScreenWait::Cancelled => return (false, "The screen check was cancelled.".into()),
        ScreenWait::Rendered => SelfTestOutcome::Rendered,
        ScreenWait::Stopped => SelfTestOutcome::ChildStopped,
        ScreenWait::TimedOut => SelfTestOutcome::TimedOut,
    };
    logic::self_test_message(outcome, code, timeout.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_requested(name: &str) -> bool {
        let args: Vec<_> = std::env::args().collect();
        args.windows(2)
            .any(|pair| pair[0] == "--exact" && pair[1] == name)
    }

    #[test]
    fn screen_process_leaf_fixture() {
        if fixture_requested("win::exam_desktop::tests::screen_process_leaf_fixture") {
            std::thread::sleep(Duration::from_secs(60));
        }
    }

    #[test]
    fn screen_process_parent_fixture() {
        if fixture_requested("win::exam_desktop::tests::screen_process_parent_fixture") {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "win::exam_desktop::tests::screen_process_leaf_fixture",
                    "--nocapture",
                ])
                .spawn()
                .unwrap();
            std::thread::sleep(Duration::from_secs(60));
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn assert_screen_stop_cleans_tree(cancel: bool) {
        let exe = std::env::current_exe().unwrap();
        let args = [
            "--exact",
            "win::exam_desktop::tests::screen_process_parent_fixture",
            "--nocapture",
        ]
        .map(str::to_owned);
        let child = start_on_desktop_mode(
            exe.to_str().unwrap(),
            &args,
            &current_thread_desktop_name(),
            true,
        )
        .unwrap();
        let job = child.job.as_ref().unwrap();
        let began = Instant::now();
        while active_job_processes(job).unwrap() < 2 {
            assert!(
                began.elapsed() < Duration::from_secs(10),
                "fixture descendant did not start"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let ready = Handle::new(unsafe { CreateEventW(null(), 1, 0, null()) }).unwrap();
        let began = Instant::now();
        let outcome = wait_screen_check(
            ready.raw(),
            child.handle.raw(),
            if cancel {
                Duration::from_secs(45)
            } else {
                Duration::from_millis(30)
            },
            &|| cancel && began.elapsed() >= Duration::from_millis(50),
        );
        assert_eq!(
            outcome,
            if cancel {
                ScreenWait::Cancelled
            } else {
                ScreenWait::TimedOut
            }
        );
        assert!(began.elapsed() < Duration::from_secs(2));
        assert!(stop_screen_check(&child));
        assert_eq!(active_job_processes(job), Some(0));
        assert_eq!(
            unsafe { WaitForSingleObject(child.handle.raw(), 1000) },
            WAIT_OBJECT_0
        );
    }

    #[test]
    fn cancelling_screen_wait_terminates_its_actual_process_and_descendant() {
        assert_screen_stop_cleans_tree(true);
    }

    #[test]
    fn screen_timeout_terminates_its_actual_process_and_descendant() {
        assert_screen_stop_cleans_tree(false);
    }

    #[test]
    fn startup_fallback_requires_actual_child_exit() {
        let pid = unsafe { GetCurrentProcessId() };
        let unkillable = Handle::new(unsafe { OpenProcess(SYNCHRONIZE, 0, pid) }).unwrap();
        let denied = failed_start_outcome(unkillable.raw(), Duration::from_millis(1), &|_| {});
        assert_eq!(denied.result, HostResult::Finished);
        assert_ne!(denied.exit_code, 0);
        assert_eq!(
            unsafe { WaitForSingleObject(unkillable.raw(), 0) },
            windows_sys::Win32::Foundation::WAIT_TIMEOUT
        );
        let invalid = failed_start_outcome(null_mut(), Duration::from_millis(1), &|_| {});
        assert_eq!(invalid.result, HostResult::Finished);
        assert_ne!(invalid.exit_code, 0);

        let exe = std::env::current_exe().unwrap();
        let args = [
            "--exact",
            "win::exam_desktop::tests::screen_process_leaf_fixture",
            "--nocapture",
        ]
        .map(str::to_owned);
        let child = start_on_desktop_mode(
            exe.to_str().unwrap(),
            &args,
            &current_thread_desktop_name(),
            true,
        )
        .unwrap();
        let stopped = failed_start_outcome(child.handle.raw(), Duration::from_secs(3), &|_| {});
        assert_eq!(stopped.result, HostResult::Unavailable);
        assert_eq!(
            unsafe { WaitForSingleObject(child.handle.raw(), 0) },
            WAIT_OBJECT_0
        );
        let repeated = failed_start_outcome(child.handle.raw(), Duration::ZERO, &|_| {});
        assert_eq!(repeated.result, HostResult::Unavailable);
    }

    #[test]
    fn screen_check_cancelled_before_start_creates_no_process() {
        let (ok, detail) =
            self_test_cancellable("not an executable", Duration::from_secs(45), &|| true);
        assert!(!ok);
        assert!(detail.contains("cancelled"));
    }

    #[test]
    fn host_arguments_round_trip_through_windows_parser() {
        let exe = r"C:\App Dir\FairPlay.Shell.exe";
        let args = [r"C:\trailing dir\", r#"a\"quoted"#, "学生", ""];
        let command = wide(&logic::build_command_line(exe, &args));
        let mut count = 0;
        let parsed = unsafe {
            windows_sys::Win32::UI::Shell::CommandLineToArgvW(command.as_ptr(), &mut count)
        };
        assert!(!parsed.is_null());
        let actual: Vec<String> = unsafe { std::slice::from_raw_parts(parsed, count as usize) }
            .iter()
            .map(|argument| {
                let mut length = 0;
                while unsafe { *argument.add(length) } != 0 {
                    length += 1;
                }
                String::from_utf16(unsafe { std::slice::from_raw_parts(*argument, length) })
                    .unwrap()
            })
            .collect();
        unsafe { windows_sys::Win32::Foundation::LocalFree(parsed.cast()) };
        assert_eq!(
            actual,
            std::iter::once(exe)
                .chain(args)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn adoption_refuses_same_name_without_matching_path_identity_and_exam_window() {
        struct Marker;
        impl LockMarkerProbe for Marker {
            fn exists(&self) -> bool {
                true
            }
            fn owner_alive(&self) -> bool {
                true
            }
        }
        let pid = unsafe { GetCurrentProcessId() };
        let handle = Handle::new(unsafe {
            OpenProcess(SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid)
        })
        .unwrap();
        let exe = std::env::current_exe().unwrap();
        let mut config = HostConfig {
            exe_path: exe.to_string_lossy().into_owned(),
            args: Vec::new(),
            adopt_image_name: exe.file_name().unwrap().to_string_lossy().into_owned(),
            marker: Arc::new(Marker),
            log: Arc::new(|_| {}),
        };
        if !is_current_process_on_exam_desktop() {
            assert!(!matches_adopt_identity(&config, pid, handle.raw()));
        }
        config.exe_path = exe
            .parent()
            .unwrap()
            .join("unrelated.exe")
            .to_string_lossy()
            .into_owned();
        assert!(!matches_adopt_identity(&config, pid, handle.raw()));
        assert!(!matches_adopt_identity(&config, pid, null_mut()));
    }

    #[test]
    fn current_thread_is_not_on_the_exam_desktop() {
        assert!(!is_current_process_on_exam_desktop());
    }

    #[test]
    fn filetime_conversion_hits_the_unix_epoch() {
        // 1970-01-01 in FILETIME ticks.
        let ticks = 116_444_736_000_000_000u64;
        let ft = FILETIME {
            dwLowDateTime: ticks as u32,
            dwHighDateTime: (ticks >> 32) as u32,
        };
        assert_eq!(filetime_to_unix_ms(&ft), 0);
        assert!(unix_ms_now() > 1_600_000_000_000);
    }

    #[test]
    fn locked_event_round_trips() {
        set_locked(true);
        assert_eq!(locked_event_state(), Some(true));
        set_locked(false);
        assert_eq!(locked_event_state(), Some(false));
    }

    #[test]
    fn unavailable_lock_event_retains_live_marker_fallback() {
        struct LiveMarker;
        impl LockMarkerProbe for LiveMarker {
            fn exists(&self) -> bool {
                true
            }
            fn owner_alive(&self) -> bool {
                true
            }
        }
        let event = Handle::new(unsafe { CreateEventW(null(), 1, 0, null()) }).unwrap();
        assert_eq!(event_state(event.raw()), Some(false));
        assert!(!logic::is_exam_locked(
            event_state(event.raw()),
            &LiveMarker
        ));
        assert_ne!(unsafe { SetEvent(event.raw()) }, 0);
        assert_eq!(event_state(event.raw()), Some(true));
        assert!(logic::is_exam_locked(event_state(event.raw()), &LiveMarker));
        assert_eq!(event_state(null_mut()), None);
        assert!(logic::is_exam_locked(event_state(null_mut()), &LiveMarker));
    }

    #[test]
    fn child_mark_is_visible_to_the_host() {
        mark_as_child();
        assert!(has_child_mark(unsafe { GetCurrentProcessId() }));
        assert!(!has_child_mark(0xFFFF_FFF0));
    }

    #[test]
    fn private_desktop_can_be_created_opened_and_closed() {
        let name = wide(&format!("FairPlayUnitTest{}", std::process::id()));
        let Some(created) = Desktop::new(unsafe {
            CreateDesktopW(name.as_ptr(), null(), null(), 0, GENERIC_ALL, null())
        }) else {
            return; // a session without desktop rights: nothing to test
        };
        let opened =
            Desktop::new(unsafe { OpenDesktopW(name.as_ptr(), 0, 0, DESKTOP_READOBJECTS) });
        assert!(opened.is_some());
        assert_eq!(
            desktop_name(created.0),
            format!("FairPlayUnitTest{}", std::process::id())
        );
    }

    #[test]
    fn a_process_started_on_the_current_desktop_is_waited_for() {
        let exe = r"C:\Windows\System32\cmd.exe";
        if !Path::new(exe).exists() {
            return;
        }
        let current = current_thread_desktop_name();
        if current.is_empty() {
            return;
        }
        let started = start_on_desktop(exe, &["/c".to_owned(), "exit 7".to_owned()], &current);
        let Ok(started) = started else { return };
        assert_eq!(
            wait_any(
                started.handle.raw(),
                started.handle.raw(),
                Duration::from_secs(20)
            ),
            Some(0)
        );
        assert_eq!(exit_code_of(started.handle.raw()), 7);
    }
}
