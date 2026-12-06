//! The only unsafe code of the crate: a polite close request to a process's windows, termination of one
//! exact process identity, and plain string reads from the registry.
#![allow(unsafe_code)]

use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows_sys::Win32::System::Registry::{HKEY, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
};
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
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A `REG_SZ` value (at most 1024 characters). `None` when the key or value does not exist or is not text.
pub fn reg_sz(root: Root, subkey: &str, name: &str) -> Option<String> {
    let hive: HKEY = match root {
        Root::LocalMachine => HKEY_LOCAL_MACHINE,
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
pub fn battery_reading() -> Option<fp_core::battery::Reading> {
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
    fp_core::battery::Reading::from_power_status(
        status.ACLineStatus,
        status.BatteryFlag,
        status.BatteryLifePercent,
    )
}

pub fn plugged_in() -> bool {
    let mut status = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut status) != 0 && status.ACLineStatus == 1 }
}

pub fn windows_version() -> Option<(u32, u32)> {
    use windows_sys::Wdk::System::SystemServices::RtlGetVersion;
    use windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW;
    let mut version = OSVERSIONINFOW {
        dwOSVersionInfoSize: std::mem::size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    (unsafe { RtlGetVersion(&mut version) } >= 0)
        .then_some((version.dwMajorVersion, version.dwBuildNumber))
}

pub fn free_bytes(path: &std::path::Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let text: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut free = 0;
    (unsafe { GetDiskFreeSpaceExW(text.as_ptr(), &mut free, null_mut(), null_mut()) } != 0)
        .then_some(free)
}

fn reg_dword(subkey: &str, name: &str) -> Option<u32> {
    use windows_sys::Win32::System::Registry::{RRF_RT_REG_DWORD, RRF_SUBKEY_WOW6464KEY};
    let subkey = wide(subkey);
    let name = wide(name);
    let mut value = 0u32;
    let mut length = 4;
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            subkey.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD | RRF_SUBKEY_WOW6464KEY,
            null_mut(),
            (&mut value as *mut u32).cast(),
            &mut length,
        )
    };
    (status == 0 && length == 4).then_some(value)
}

pub fn machine_policy() -> String {
    let fus = reg_dword(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System",
        "HideFastUserSwitching",
    );
    let rdp = reg_dword(
        r"SYSTEM\CurrentControlSet\Control\Terminal Server",
        "fDenyTSConnections",
    );
    format!(
        "fus={},rdp={}",
        if fus == Some(1) { "hidden" } else { "visible" },
        if rdp == Some(1) { "off" } else { "on" }
    )
}

pub fn active_vpn() -> Option<String> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        FreeMibTable, GetIfTable2, MIB_IF_TABLE2,
    };
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    struct Table(*mut MIB_IF_TABLE2);
    impl Drop for Table {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { FreeMibTable(self.0.cast()) };
            }
        }
    }
    let mut pointer = null_mut();
    let status = unsafe { GetIfTable2(&mut pointer) };
    let table = Table(pointer);
    if status != 0 || table.0.is_null() {
        return None;
    }
    let count = unsafe { (*table.0).NumEntries } as usize;
    if count > 4096 {
        return None;
    }
    let rows = unsafe {
        std::slice::from_raw_parts(
            std::ptr::addr_of!((*table.0).Table)
                .cast::<windows_sys::Win32::NetworkManagement::IpHelper::MIB_IF_ROW2>(),
            count,
        )
    };
    for row in rows.iter().filter(|row| row.OperStatus == IfOperStatusUp) {
        let text = |units: &[u16]| {
            String::from_utf16(&units[..units.iter().position(|unit| *unit == 0)?]).ok()
        };
        let description = text(&row.Description)?;
        let alias = text(&row.Alias)?;
        let name = format!("{description} {alias}").to_lowercase();
        if [
            "vpn",
            "anyconnect",
            "cisco",
            "globalprotect",
            "pangp",
            "fortinet",
            "forticlient",
            "wireguard",
            "openvpn",
            "tap-windows",
            "wintun",
        ]
        .iter()
        .any(|word| name.contains(word))
        {
            return Some(if description.is_empty() {
                alias
            } else {
                description
            });
        }
    }
    None
}

pub fn local_day() -> Option<String> {
    let mut value = windows_sys::Win32::Foundation::SYSTEMTIME::default();
    unsafe {
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut value);
    }
    if !(1..=12).contains(&value.wMonth) || !(1..=31).contains(&value.wDay) || value.wYear < 1970 {
        return None;
    }
    Some(fp_modes::file_access::site_data::day(
        i32::from(value.wYear),
        u32::from(value.wMonth),
        u32::from(value.wDay),
    ))
}
