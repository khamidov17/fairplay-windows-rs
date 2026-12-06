//! Windows backends for the accessibility hotkeys (`SystemParametersInfo`), the elevated
//! machine policy (`HKLM`), the exam-desktop link and the session-user check.

use crate::machine_policy::{MachineBackend, PriorValue, runs_as_session_user};
use crate::ports::ExamDesktopLink;
use crate::settings::{HotkeyBackend, HotkeyFlags};
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, HANDLE},
    Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
    System::{
        Registry::{
            HKEY, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_DWORD,
            REG_OPTION_NON_VOLATILE, RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegFlushKey,
            RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
        },
        RemoteDesktop::{WTSFreeMemory, WTSQuerySessionInformationW, WTSUserName},
        Threading::{GetCurrentProcess, OpenProcessToken},
        WindowsProgramming::GetUserNameW,
    },
    UI::WindowsAndMessaging::{
        SPI_GETFILTERKEYS, SPI_GETSTICKYKEYS, SPI_GETTOGGLEKEYS, SPI_SETFILTERKEYS,
        SPI_SETSTICKYKEYS, SPI_SETTOGGLEKEYS, SystemParametersInfoW,
    },
};

// ---- accessibility hotkeys -----------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct StickyKeys {
    cb_size: u32,
    flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ToggleKeys {
    cb_size: u32,
    flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FilterKeys {
    cb_size: u32,
    flags: u32,
    wait_ms: u32,
    delay_ms: u32,
    repeat_ms: u32,
    bounce_ms: u32,
}

/// Sticky / Filter / Toggle Keys flags through `SystemParametersInfoW`, session only (no
/// `SPIF_UPDATEINIFILE`, so a crash never leaves a changed setting on disk).
pub struct WindowsHotkeys;

fn get<T: Default>(action: u32, set_size: impl FnOnce(&mut T, u32)) -> Option<T> {
    let mut value = T::default();
    let size = std::mem::size_of::<T>() as u32;
    set_size(&mut value, size);
    let ok = unsafe { SystemParametersInfoW(action, size, (&mut value as *mut T).cast(), 0) };
    (ok != 0).then_some(value)
}

fn put<T>(action: u32, value: &mut T) -> bool {
    let size = std::mem::size_of::<T>() as u32;
    unsafe { SystemParametersInfoW(action, size, (value as *mut T).cast(), 0) != 0 }
}

impl HotkeyBackend for WindowsHotkeys {
    fn get(&self) -> Option<HotkeyFlags> {
        let sticky = get::<StickyKeys>(SPI_GETSTICKYKEYS, |v, s| v.cb_size = s)?;
        let filter = get::<FilterKeys>(SPI_GETFILTERKEYS, |v, s| v.cb_size = s)?;
        let toggle = get::<ToggleKeys>(SPI_GETTOGGLEKEYS, |v, s| v.cb_size = s)?;
        Some(HotkeyFlags {
            sticky: sticky.flags,
            filter: filter.flags,
            toggle: toggle.flags,
        })
    }

    fn set(&self, flags: HotkeyFlags) -> bool {
        // Read the whole structure again so every other field (delays, bounce time) is kept.
        let (Some(mut sticky), Some(mut filter), Some(mut toggle)) = (
            get::<StickyKeys>(SPI_GETSTICKYKEYS, |v, s| v.cb_size = s),
            get::<FilterKeys>(SPI_GETFILTERKEYS, |v, s| v.cb_size = s),
            get::<ToggleKeys>(SPI_GETTOGGLEKEYS, |v, s| v.cb_size = s),
        ) else {
            return false;
        };
        sticky.flags = flags.sticky;
        filter.flags = flags.filter;
        toggle.flags = flags.toggle;
        // Non-short-circuit: try all three even when one is refused.
        let a = put(SPI_SETSTICKYKEYS, &mut sticky);
        let b = put(SPI_SETFILTERKEYS, &mut filter);
        let c = put(SPI_SETTOGGLEKEYS, &mut toggle);
        a & b & c
    }
}

// ---- machine policy (HKLM) ------------------------------------------------------------------

const MACHINE_SUBKEY: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\System";
const MACHINE_VALUE: &str = "HideFastUserSwitching";

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

/// True when this process runs with an elevated administrator token.
pub fn is_elevated() -> bool {
    let mut token: HANDLE = null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return false;
    }
    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut returned = 0u32;
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            (&mut elevation as *mut TOKEN_ELEVATION).cast(),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
    };
    unsafe {
        CloseHandle(token);
    }
    ok != 0 && elevation.TokenIsElevated != 0
}

#[derive(Default)]
pub struct WindowsMachineBackend;

impl WindowsMachineBackend {
    fn subkey(&self) -> Vec<u16> {
        wide(MACHINE_SUBKEY)
    }

    fn open(&self, create: bool, write: bool) -> Result<Option<Key>, String> {
        let subkey = self.subkey();
        let access = KEY_QUERY_VALUE | if write { KEY_SET_VALUE } else { 0 };
        let mut key = null_mut();
        let status = unsafe {
            if create {
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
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
                RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey.as_ptr(), 0, access, &mut key)
            }
        };
        match status {
            ERROR_SUCCESS => Ok(Some(Key(key))),
            s if s == ERROR_FILE_NOT_FOUND && !create => Ok(None),
            s => Err(format!("registry open failed ({s})")),
        }
    }
}

impl MachineBackend for WindowsMachineBackend {
    fn is_elevated(&self) -> bool {
        is_elevated()
    }

    fn read(&self) -> Result<PriorValue, String> {
        let Some(key) = self.open(false, false)? else {
            return Ok(PriorValue {
                existed: false,
                dword: None,
            });
        };
        let name = wide(MACHINE_VALUE);
        let mut kind = 0u32;
        let mut bytes = [0u8; 4];
        let mut len = 4u32;
        let status = unsafe {
            RegQueryValueExW(
                key.0,
                name.as_ptr(),
                null(),
                &mut kind,
                bytes.as_mut_ptr(),
                &mut len,
            )
        };
        match status {
            ERROR_FILE_NOT_FOUND => Ok(PriorValue {
                existed: false,
                dword: None,
            }),
            ERROR_SUCCESS => Ok(PriorValue {
                existed: true,
                dword: (kind == REG_DWORD && len == 4).then(|| u32::from_le_bytes(bytes)),
            }),
            // ERROR_MORE_DATA: it exists with another type or size, so it is not a DWORD.
            234 => Ok(PriorValue {
                existed: true,
                dword: None,
            }),
            s => Err(format!("registry read failed ({s})")),
        }
    }

    fn write(&self, value: u32) -> Result<(), String> {
        let key = self
            .open(true, true)?
            .ok_or_else(|| "registry key missing".to_owned())?;
        let name = wide(MACHINE_VALUE);
        let bytes = value.to_le_bytes();
        let status =
            unsafe { RegSetValueExW(key.0, name.as_ptr(), 0, REG_DWORD, bytes.as_ptr(), 4) };
        if status != ERROR_SUCCESS || unsafe { RegFlushKey(key.0) } != ERROR_SUCCESS {
            return Err(format!("registry write failed ({status})"));
        }
        Ok(())
    }

    fn delete(&self) -> Result<(), String> {
        let Some(key) = self.open(false, true)? else {
            return Ok(());
        };
        let name = wide(MACHINE_VALUE);
        let status = unsafe { RegDeleteValueW(key.0, name.as_ptr()) };
        if status != ERROR_SUCCESS && status != ERROR_FILE_NOT_FOUND {
            return Err(format!("registry delete failed ({status})"));
        }
        unsafe {
            RegFlushKey(key.0);
        }
        Ok(())
    }
}

// ---- session user -----------------------------------------------------------------------------

fn session_user() -> Option<String> {
    let mut buffer: *mut u16 = null_mut();
    let mut bytes = 0u32;
    // WTS_CURRENT_SERVER_HANDLE is 0; WTS_CURRENT_SESSION is u32::MAX.
    let ok = unsafe {
        WTSQuerySessionInformationW(
            null_mut(),
            u32::MAX,
            WTSUserName,
            (&mut buffer as *mut *mut u16).cast(),
            &mut bytes,
        )
    };
    if ok == 0 || buffer.is_null() {
        return None;
    }
    let mut len = 0usize;
    unsafe {
        while *buffer.add(len) != 0 && len < 512 {
            len += 1;
        }
    }
    let name = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(buffer, len) });
    unsafe {
        WTSFreeMemory(buffer.cast());
    }
    Some(name)
}

fn current_user() -> String {
    let mut buffer = [0u16; 257];
    let mut len = buffer.len() as u32;
    if unsafe { GetUserNameW(buffer.as_mut_ptr(), &mut len) } == 0 || len == 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..(len as usize - 1).min(buffer.len())])
}

/// This process runs as the user signed in to this session (not an account typed at the UAC
/// prompt). True when it cannot tell.
pub fn is_session_user() -> bool {
    runs_as_session_user(session_user().as_deref(), &current_user())
}

// ---- exam desktop link --------------------------------------------------------------------------

/// [`ExamDesktopLink`] over the named kernel objects of `win::exam_desktop`.
pub struct WindowsExamDesktopLink;

impl ExamDesktopLink for WindowsExamDesktopLink {
    fn is_current_process_on_exam_desktop(&self) -> bool {
        super::exam_desktop::is_current_process_on_exam_desktop()
    }
    fn set_locked(&self, locked: bool) {
        super::exam_desktop::set_locked(locked);
    }
    fn host_running(&self) -> bool {
        super::exam_desktop::host_running()
    }
    fn switch_back_to_default(&self) {
        super::exam_desktop::switch_back_to_default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkey_flags_read_all_three_or_none() {
        // A headless runner may refuse the query; when it answers, all three come back.
        let _ = WindowsHotkeys.get();
    }

    #[test]
    fn the_current_user_is_named_and_the_session_checks_answer() {
        assert!(!current_user().is_empty());
        let _ = is_session_user();
        let _ = is_elevated();
    }

    #[test]
    fn the_machine_value_can_be_read_without_elevation() {
        let backend = WindowsMachineBackend;
        let prior = backend.read().expect("reading HKLM needs no elevation");
        if !prior.existed {
            assert_eq!(prior.dword, None);
        }
    }
}
