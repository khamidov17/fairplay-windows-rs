//! Win32 half of the accessibility tool launcher (C# `AccessibilityLauncher`).

use crate::accessibility::{
    TOOLS, TabletMetrics, carry_over_plan, is_allowed_tool, is_tablet_in_slate_mode,
};
use crate::ports::AccessibilityLauncherHost;
use std::path::PathBuf;
use std::ptr::null;
use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SW_SHOWNORMAL};

const SM_DIGITIZER: i32 = 94;
const SM_CONVERTIBLESLATEMODE: i32 = 0x2003;
const SM_SYSTEMDOCKED: i32 = 0x2004;
/// `POWER_PLATFORM_ROLE_V2`.
const POWER_PLATFORM_ROLE_V2: u32 = 2;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn system_directory() -> Option<PathBuf> {
    let mut buf = [0u16; 260];
    let len = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    (len > 0 && len < buf.len()).then(|| PathBuf::from(String::from_utf16_lossy(&buf[..len])))
}

/// `PowerDeterminePlatformRoleEx`, loaded dynamically (powrprof.dll); `None` when unavailable.
fn platform_role() -> Option<i32> {
    let library = wide("powrprof.dll");
    let module = unsafe { LoadLibraryW(library.as_ptr()) };
    if module.is_null() {
        return None;
    }
    let entry = unsafe { GetProcAddress(module, c"PowerDeterminePlatformRoleEx".as_ptr().cast()) }?;
    let role: unsafe extern "system" fn(u32) -> i32 = unsafe { std::mem::transmute(entry) };
    Some(unsafe { role(POWER_PLATFORM_ROLE_V2) })
}

/// A real tablet without a keyboard (see `crate::accessibility::is_tablet_in_slate_mode`).
pub fn is_tablet_in_slate_mode_now() -> bool {
    let Some(role) = platform_role() else {
        return false;
    };
    is_tablet_in_slate_mode(TabletMetrics {
        digitizer: unsafe { GetSystemMetrics(SM_DIGITIZER) },
        convertible_slate_mode: unsafe { GetSystemMetrics(SM_CONVERTIBLESLATEMODE) },
        system_docked: unsafe { GetSystemMetrics(SM_SYSTEMDOCKED) },
        platform_role: role,
    })
}

/// Names (without `.exe`) of this session's running processes that are allowlisted tools.
fn running_tools_in_my_session() -> Vec<&'static str> {
    let mut my_session = 0u32;
    if unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut my_session) } == 0 {
        return Vec::new();
    }
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot.is_null() || snapshot as isize == -1 {
        return Vec::new();
    }
    let mut found = Vec::new();
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut more = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
    while more {
        let len = entry
            .szExeFile
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.szExeFile.len());
        let image = String::from_utf16_lossy(&entry.szExeFile[..len]);
        let stem = image
            .strip_suffix(".exe")
            .or_else(|| image.strip_suffix(".EXE"))
            .unwrap_or(&image);
        if let Some(tool) = TOOLS.iter().copied().find(|t| t.eq_ignore_ascii_case(stem)) {
            let mut session = 0u32;
            // This user's session only.
            if unsafe { ProcessIdToSessionId(entry.th32ProcessID, &mut session) } != 0
                && session == my_session
                && !found.contains(&tool)
            {
                found.push(tool);
            }
        }
        more = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
    }
    unsafe { CloseHandle(snapshot) };
    found
}

pub struct WindowsAccessibilityLauncher {
    log: Box<dyn Fn(&str) + Send + Sync>,
}

impl WindowsAccessibilityLauncher {
    /// `log` receives lines for the "a11y" category.
    pub fn new(log: impl Fn(&str) + Send + Sync + 'static) -> Self {
        Self { log: Box::new(log) }
    }

    /// Exam-desktop child, at startup (run on a worker thread): re-open on this desktop the tools
    /// the student already had running, and the on-screen keyboard on a tablet in slate mode.
    pub fn carry_over(&self) {
        let tablet = is_tablet_in_slate_mode_now();
        let running = running_tools_in_my_session();
        for tool in carry_over_plan(&running, tablet) {
            self.start(tool);
        }
        if tablet {
            (self.log)("tablet in slate mode detected");
        }
    }
}

impl AccessibilityLauncherHost for WindowsAccessibilityLauncher {
    /// Start one allowlisted tool from System32 through ShellExecute. False when it is not on the
    /// allowlist, does not exist, or could not be started. Never panics.
    fn start(&self, tool: &str) -> bool {
        if !is_allowed_tool(tool) {
            return false;
        }
        let Some(directory) = system_directory() else {
            return false;
        };
        let exe = directory.join(format!("{tool}.exe"));
        if !exe.is_file() {
            return false;
        }
        let path = wide(&exe.to_string_lossy());
        let verb = wide("open");
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                path.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            )
        };
        // ShellExecute reports success with a value greater than 32.
        let started = result as usize > 32;
        (self.log)(&if started {
            format!("started {tool}")
        } else {
            format!("could not start {tool} (code {})", result as usize)
        });
        started
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launcher() -> WindowsAccessibilityLauncher {
        WindowsAccessibilityLauncher::new(|_| {})
    }

    #[test]
    fn tools_outside_the_allowlist_are_never_started() {
        let l = launcher();
        assert!(!l.start("cmd"));
        assert!(!l.start("..\\cmd"));
        assert!(!l.start("OSK"));
        assert!(!l.start(""));
    }

    #[test]
    fn system_directory_and_session_scan_work() {
        let dir = system_directory().expect("system directory");
        assert!(dir.join("osk.exe").exists() || dir.join("notepad.exe").exists() || dir.exists());
        let running = running_tools_in_my_session();
        assert!(running.iter().all(|t| TOOLS.contains(t)));
    }

    #[test]
    fn tablet_probe_does_not_panic() {
        let _ = is_tablet_in_slate_mode_now();
    }
}
