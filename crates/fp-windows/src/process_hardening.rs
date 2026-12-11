//! Hardening of FairPlay's own process (2026-12-11, `docs/hardening-1211.md`).
//!
//! * A protected process DACL: no other process, whatever its user, may read or write our memory,
//!   create threads in us, duplicate our handles, terminate, suspend or reconfigure us, or create a
//!   child that claims us as its parent. Everything else a monitor or a watchdog needs (query,
//!   synchronize, read the security descriptor) stays. SYSTEM keeps full access. Our own code uses the
//!   process pseudo handle, which the DACL does not restrict. Handles opened before the DACL was set
//!   (the one the parent got from `CreateProcess`) keep their rights.
//! * Mitigation policies that are safe for an unsigned Rust program with an out-of-process WebView2:
//!   no extension points (AppInit DLLs, global hooks, legacy IMEs), no remote or low-integrity images,
//!   System32 images preferred. Never applied to the WebView2 processes (they are not ours to change).
//! * The default DLL search path is System32 plus the application directory: no current directory,
//!   no `PATH`.
//!
//! Dynamic-code prohibition is deliberately not applied: the shell file dialogs and input-method
//! frameworks load third-party code into this process that allocates executable memory.

use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{ERROR_SUCCESS, GetLastError, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1, SE_KERNEL_OBJECT,
    SetSecurityInfo,
};
use windows_sys::Win32::Security::{
    ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, PROTECTED_DACL_SECURITY_INFORMATION,
};
use windows_sys::Win32::System::LibraryLoader::{
    LOAD_LIBRARY_SEARCH_APPLICATION_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, ProcessExtensionPointDisablePolicy, ProcessImageLoadPolicy,
    SetProcessMitigationPolicy,
};

pub const PROCESS_TERMINATE: u32 = 0x0001;
pub const PROCESS_CREATE_THREAD: u32 = 0x0002;
pub const PROCESS_VM_OPERATION: u32 = 0x0008;
pub const PROCESS_VM_READ: u32 = 0x0010;
pub const PROCESS_VM_WRITE: u32 = 0x0020;
pub const PROCESS_DUP_HANDLE: u32 = 0x0040;
pub const PROCESS_CREATE_PROCESS: u32 = 0x0080;
pub const PROCESS_SET_QUOTA: u32 = 0x0100;
pub const PROCESS_SET_INFORMATION: u32 = 0x0200;
pub const PROCESS_SUSPEND_RESUME: u32 = 0x0800;

/// What no other process may do to us.
pub const DENIED: u32 = PROCESS_TERMINATE
    | PROCESS_CREATE_THREAD
    | PROCESS_VM_OPERATION
    | PROCESS_VM_READ
    | PROCESS_VM_WRITE
    | PROCESS_DUP_HANDLE
    | PROCESS_CREATE_PROCESS
    | PROCESS_SET_QUOTA
    | PROCESS_SET_INFORMATION
    | PROCESS_SUSPEND_RESUME;

/// What everyone keeps: PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, READ_CONTROL,
/// SYNCHRONIZE.
pub const ALLOWED: u32 = 0x0400 | 0x1000 | 0x0002_0000 | 0x0010_0000;

/// SYSTEM everything; the owner only READ_CONTROL (the owner's implicit WRITE_DAC would let a
/// same-user process take the protection off again); deny first, then allow the rest to everyone.
pub fn sddl() -> String {
    format!("D:P(A;;GA;;;SY)(A;;0x20000;;;OW)(D;;0x{DENIED:X};;;WD)(A;;0x{ALLOWED:X};;;WD)")
}

/// What was applied (each step independent: one failing never skips the others).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub dacl: Result<(), u32>,
    pub extension_points: Result<(), u32>,
    pub image_load: Result<(), u32>,
    pub dll_directories: Result<(), u32>,
}

impl Report {
    pub fn all_applied(&self) -> bool {
        self.dacl.is_ok()
            && self.extension_points.is_ok()
            && self.image_load.is_ok()
            && self.dll_directories.is_ok()
    }

    pub fn summary(&self) -> String {
        let one = |name: &str, result: &Result<(), u32>| match result {
            Ok(()) => format!("{name}=ok"),
            Err(code) => format!("{name}=error {code}"),
        };
        [
            one("dacl", &self.dacl),
            one("extension_points", &self.extension_points),
            one("image_load", &self.image_load),
            one("dll_directories", &self.dll_directories),
        ]
        .join(", ")
    }
}

/// Apply everything to the calling process. Safe to call more than once.
pub fn apply() -> Report {
    Report {
        dacl: protect_process(),
        extension_points: disable_extension_points(),
        image_load: restrict_image_loads(),
        dll_directories: restrict_dll_directories(),
    }
}

fn protect_process() -> Result<(), u32> {
    let sddl: Vec<u16> = sddl().encode_utf16().chain(Some(0)).collect();
    let mut descriptor = null_mut();
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        )
    } == 0
    {
        return Err(unsafe { GetLastError() });
    }
    let mut present = 0;
    let mut defaulted = 0;
    let mut dacl: *mut ACL = null_mut();
    let result = if unsafe {
        GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted)
    } == 0
        || present == 0
        || dacl.is_null()
    {
        Err(unsafe { GetLastError() }.max(1))
    } else {
        // The pseudo handle of the current process carries every right, whatever the DACL says.
        let status = unsafe {
            SetSecurityInfo(
                GetCurrentProcess(),
                SE_KERNEL_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                dacl,
                null_mut(),
            )
        };
        if status == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(status)
        }
    };
    unsafe {
        LocalFree(descriptor);
    }
    result
}

fn disable_extension_points() -> Result<(), u32> {
    // PROCESS_MITIGATION_EXTENSION_POINT_DISABLE_POLICY: one flags word, bit 0 DisableExtensionPoints.
    let flags: u32 = 1;
    if unsafe {
        SetProcessMitigationPolicy(
            ProcessExtensionPointDisablePolicy,
            std::ptr::from_ref(&flags).cast(),
            size_of::<u32>(),
        )
    } == 0
    {
        return Err(unsafe { GetLastError() });
    }
    Ok(())
}

fn restrict_image_loads() -> Result<(), u32> {
    // Bit 0 NoRemoteImages, bit 1 NoLowMandatoryLabelImages, bit 2 PreferSystem32Images.
    let flags: u32 = 0b111;
    if unsafe {
        SetProcessMitigationPolicy(
            ProcessImageLoadPolicy,
            std::ptr::from_ref(&flags).cast(),
            size_of::<u32>(),
        )
    } == 0
    {
        return Err(unsafe { GetLastError() });
    }
    Ok(())
}

fn restrict_dll_directories() -> Result<(), u32> {
    if unsafe {
        SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32 | LOAD_LIBRARY_SEARCH_APPLICATION_DIR)
    } == 0
    {
        return Err(unsafe { GetLastError() });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_descriptor_denies_exactly_the_attack_rights_and_keeps_the_monitor_rights() {
        assert_eq!(DENIED & ALLOWED, 0);
        for right in [
            PROCESS_VM_READ,
            PROCESS_VM_WRITE,
            PROCESS_VM_OPERATION,
            PROCESS_CREATE_THREAD,
            PROCESS_TERMINATE,
            PROCESS_DUP_HANDLE,
        ] {
            assert_ne!(DENIED & right, 0);
        }
        // query (limited and full), read the descriptor, wait for exit
        for right in [0x1000, 0x0400, 0x0002_0000, 0x0010_0000] {
            assert_ne!(ALLOWED & right, 0);
        }
        let text = sddl();
        assert!(
            text.starts_with("D:P(A;;GA;;;SY)(A;;0x20000;;;OW)(D;;0xBFB;;;WD)"),
            "{text}"
        );
        assert!(text.ends_with("(A;;0x121400;;;WD)"), "{text}");
    }

    fn diagnostics(pid: u32) -> String {
        use windows_sys::Win32::Security::Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo,
        };
        use windows_sys::Win32::System::Threading::OpenProcess;
        let privileges = std::process::Command::new("whoami")
            .arg("/priv")
            .output()
            .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
            .unwrap_or_default();
        let mut text = String::new();
        unsafe {
            let handle = OpenProcess(0x0002_0000, 0, pid);
            if !handle.is_null() {
                let mut descriptor = std::ptr::null_mut();
                if GetSecurityInfo(
                    handle,
                    SE_KERNEL_OBJECT,
                    DACL_SECURITY_INFORMATION,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut descriptor,
                ) == 0
                {
                    let mut string = std::ptr::null_mut();
                    if ConvertSecurityDescriptorToStringSecurityDescriptorW(
                        descriptor,
                        SDDL_REVISION_1,
                        DACL_SECURITY_INFORMATION,
                        &mut string,
                        std::ptr::null_mut(),
                    ) != 0
                    {
                        let mut length = 0;
                        while *string.add(length) != 0 {
                            length += 1;
                        }
                        text = String::from_utf16_lossy(std::slice::from_raw_parts(string, length));
                    }
                }
            }
        }
        format!("child DACL: {text}\nprivileges:\n{privileges}")
    }

    /// The hardened process: applies everything, says so, then waits to be killed by the test.
    #[test]
    fn hardened_child_for_the_memory_read_test() {
        if std::env::var_os("FAIRPLAY_HARDENING_CHILD").is_none() {
            return;
        }
        let report = apply();
        println!("HARDENED {}", report.summary());
        // the child can still use itself: its own memory, its own pseudo handle, its own threads
        let local = [7u8; 4];
        let mut copy = [0u8; 4];
        let mut read = 0usize;
        let ok = unsafe {
            windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory(
                GetCurrentProcess(),
                local.as_ptr().cast(),
                copy.as_mut_ptr().cast(),
                4,
                &mut read,
            )
        };
        println!("SELF_READ {}", ok != 0 && copy == local);
        std::thread::sleep(std::time::Duration::from_secs(60));
    }

    /// A standard (non-elevated-privilege) caller: the runner is an administrator whose token has
    /// SeDebugPrivilege, and that privilege bypasses every process DACL by design. A real student
    /// (or malware running as the student) never has it, so the probe runs on this thread under a
    /// copy of the token with every privilege except SeChangeNotify removed.
    struct StandardToken;
    impl StandardToken {
        fn enter() -> Self {
            use windows_sys::Win32::Foundation::HANDLE;
            use windows_sys::Win32::Security::{
                CreateRestrictedToken, DISABLE_MAX_PRIVILEGE, DuplicateTokenEx,
                SecurityImpersonation, TOKEN_DUPLICATE, TOKEN_QUERY, TokenImpersonation,
            };
            use windows_sys::Win32::System::Threading::{OpenProcessToken, SetThreadToken};
            unsafe {
                let mut token: HANDLE = null_mut();
                assert_ne!(
                    OpenProcessToken(
                        GetCurrentProcess(),
                        TOKEN_DUPLICATE | TOKEN_QUERY,
                        &mut token
                    ),
                    0,
                    "OpenProcessToken {}",
                    GetLastError()
                );
                let mut restricted: HANDLE = null_mut();
                assert_ne!(
                    CreateRestrictedToken(
                        token,
                        DISABLE_MAX_PRIVILEGE,
                        0,
                        std::ptr::null(),
                        0,
                        std::ptr::null(),
                        0,
                        std::ptr::null(),
                        &mut restricted,
                    ),
                    0,
                    "CreateRestrictedToken {}",
                    GetLastError()
                );
                let mut impersonation: HANDLE = null_mut();
                assert_ne!(
                    DuplicateTokenEx(
                        restricted,
                        0xF01FF,
                        std::ptr::null(),
                        SecurityImpersonation,
                        TokenImpersonation,
                        &mut impersonation,
                    ),
                    0,
                    "DuplicateTokenEx {}",
                    GetLastError()
                );
                assert_ne!(
                    SetThreadToken(std::ptr::null(), impersonation),
                    0,
                    "SetThreadToken {}",
                    GetLastError()
                );
            }
            StandardToken
        }
    }
    impl Drop for StandardToken {
        fn drop(&mut self) {
            unsafe {
                windows_sys::Win32::System::Threading::SetThreadToken(std::ptr::null(), null_mut());
            }
        }
    }

    #[test]
    fn a_same_user_process_cannot_read_write_inject_duplicate_or_terminate_but_can_still_watch() {
        use std::io::{BufRead, BufReader};
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        };
        struct Killed(std::process::Child);
        impl Drop for Killed {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let mut child = Killed(
            std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "process_hardening::tests::hardened_child_for_the_memory_read_test",
                    "--nocapture",
                ])
                .env("FAIRPLAY_HARDENING_CHILD", "1")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap(),
        );
        let stdout = child.0.stdout.take().unwrap();
        let mut lines = BufReader::new(stdout).lines();
        let mut hardened = None;
        let mut self_read = None;
        while hardened.is_none() || self_read.is_none() {
            let line = lines.next().expect("child ended early").unwrap();
            if let Some(rest) = line.strip_prefix("HARDENED ") {
                hardened = Some(rest.to_owned());
            }
            if let Some(rest) = line.strip_prefix("SELF_READ ") {
                self_read = Some(rest.to_owned());
            }
        }
        let hardened = hardened.unwrap();
        assert!(
            hardened.starts_with("dacl=ok"),
            "the DACL must always apply: {hardened}"
        );
        assert_eq!(self_read.unwrap(), "true");
        let pid = child.0.id();
        let diagnostics_text = diagnostics(pid);
        let _standard = StandardToken::enter();
        for (name, right) in [
            ("VM_READ", PROCESS_VM_READ),
            ("VM_WRITE", PROCESS_VM_WRITE),
            ("VM_OPERATION", PROCESS_VM_OPERATION),
            ("CREATE_THREAD", PROCESS_CREATE_THREAD),
            ("TERMINATE", PROCESS_TERMINATE),
            ("DUP_HANDLE", PROCESS_DUP_HANDLE),
            ("SUSPEND_RESUME", PROCESS_SUSPEND_RESUME),
            ("SET_INFORMATION", PROCESS_SET_INFORMATION),
            ("ALL_ACCESS", 0x001F_FFFF),
        ] {
            let handle = unsafe { OpenProcess(right, 0, pid) };
            assert!(
                handle.is_null(),
                "{name} must be refused for a same-user process\n{diagnostics_text}"
            );
            assert_eq!(unsafe { GetLastError() }, 5, "{name}: access denied");
        }
        // the watchdog and the process monitors still work
        let watch = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                pid,
            )
        };
        assert!(!watch.is_null(), "query and wait must stay allowed");
        // ... but ReadProcessMemory through that handle is refused
        let mut byte = 0u8;
        let mut read = 0usize;
        let ok = unsafe {
            ReadProcessMemory(
                watch,
                std::ptr::null(),
                std::ptr::from_mut(&mut byte).cast(),
                1,
                &mut read,
            )
        };
        assert_eq!(ok, 0);
        unsafe {
            CloseHandle(watch);
        }
    }
}
