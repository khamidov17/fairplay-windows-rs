//! The only unsafe code of the crate: a polite close request to a process's windows, termination of one
//! exact process identity, and plain string reads from the registry.
#![allow(unsafe_code)]

use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HWND, LPARAM};
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW,
};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsWindowVisible, PostMessageW,
    WM_CLOSE,
};

struct Close {
    pid: u32,
    posted: usize,
}

unsafe extern "system" fn close_callback(hwnd: HWND, lparam: LPARAM) -> i32 {
    // SAFETY: `lparam` is the address of the `Close` on the stack of `post_close`, alive for the whole call.
    let state = unsafe { &mut *(lparam as *mut Close) };
    let mut owner = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, &mut owner) };
    if owner == state.pid
        && unsafe { IsWindowVisible(hwnd) } != 0
        && unsafe { GetWindow(hwnd, GW_OWNER) }.is_null()
        && unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) } != 0
    {
        state.posted += 1;
    }
    1
}

/// `WM_CLOSE` to every visible unowned top-level window of `pid` on this desktop. Returns how many accepted it.
pub fn post_close(pid: u32) -> usize {
    let mut state = Close { pid, posted: 0 };
    unsafe { EnumWindows(Some(close_callback), &mut state as *mut Close as LPARAM) };
    state.posted
}

pub enum Terminated {
    Gone,
    Refused,
}

/// End the process `pid` only when its creation time is still `creation_filetime` (never a reused pid).
pub fn terminate(pid: u32, creation_filetime: u64) -> Terminated {
    let handle = unsafe {
        OpenProcess(
            PROCESS_TERMINATE | PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        )
    };
    if handle.is_null() {
        return Terminated::Refused;
    }
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    let result =
        if unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) }
            == 0
        {
            Terminated::Refused
        } else {
            let created =
                (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
            if created != creation_filetime {
                // another process now owns this pid: the one we meant is gone
                Terminated::Gone
            } else if unsafe { TerminateProcess(handle, 1) } == 0 {
                Terminated::Refused
            } else if unsafe { WaitForSingleObject(handle, 2000) } == 0 {
                Terminated::Gone
            } else {
                Terminated::Refused
            }
        };
    unsafe { CloseHandle(handle) };
    result
}

#[derive(Clone, Copy)]
pub enum Root {
    LocalMachine,
    CurrentUser,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A `REG_SZ` value (at most 1024 characters). `None` when the key or value does not exist or is not text.
pub fn reg_sz(root: Root, subkey: &str, name: &str) -> Option<String> {
    let hive: HKEY = match root {
        Root::LocalMachine => HKEY_LOCAL_MACHINE,
        Root::CurrentUser => HKEY_CURRENT_USER,
    };
    let subkey = wide(subkey);
    let name = wide(name);
    let mut buffer = [0u16; 1024];
    let mut bytes = std::mem::size_of_val(&buffer) as u32;
    let status = unsafe {
        RegGetValueW(
            hive,
            subkey.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status != 0 || bytes < 2 || bytes as usize > std::mem::size_of_val(&buffer) {
        return None;
    }
    let units = (bytes as usize / 2).min(buffer.len());
    let end = buffer[..units]
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(units);
    String::from_utf16(&buffer[..end]).ok()
}

/// The battery charge in percent; `None` on a PC without a battery or when Windows does not know.
pub fn battery_percent() -> Option<u8> {
    let mut status = SYSTEM_POWER_STATUS {
        ACLineStatus: 0,
        BatteryFlag: 0,
        BatteryLifePercent: 0,
        SystemStatusFlag: 0,
        BatteryLifeTime: 0,
        BatteryFullLifeTime: 0,
    };
    if unsafe { GetSystemPowerStatus(&mut status) } == 0 {
        return None;
    }
    // 128: no battery, 255: unknown
    (status.BatteryFlag & 128 == 0 && status.BatteryLifePercent <= 100)
        .then_some(status.BatteryLifePercent)
}
