use crate::system_checks::ProbeError;
use std::mem::size_of;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
};
use windows_sys::Win32::System::RemoteDesktop::{
    WTS_CURRENT_SESSION, WTSFreeMemory, WTSQuerySessionInformationW, WTSUserName,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::System::WindowsProgramming::GetUserNameW;

fn error() -> ProbeError {
    ProbeError::Unavailable(unsafe { GetLastError() })
}

pub fn startup_allowed() -> Result<bool, ProbeError> {
    let mut raw = null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) } == 0 {
        return Err(error());
    }
    let token = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut returned = 0;
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenElevation,
            (&mut elevation as *mut TOKEN_ELEVATION).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
    } == 0
    {
        return Err(error());
    }
    if returned != size_of::<TOKEN_ELEVATION>() as u32 {
        return Err(ProbeError::InvalidData);
    }
    if elevation.TokenIsElevated == 0 {
        return Ok(true);
    }
    let session = session_user()?;
    let mut name = [0u16; 257];
    let mut length = name.len() as u32;
    if unsafe { GetUserNameW(name.as_mut_ptr(), &mut length) } == 0 {
        return Err(error());
    }
    if length == 0 || length as usize > name.len() || name[length as usize - 1] != 0 {
        return Err(ProbeError::InvalidData);
    }
    let current =
        String::from_utf16(&name[..length as usize - 1]).map_err(|_| ProbeError::InvalidData)?;
    Ok(same_account(&session, &current))
}

fn same_account(session: &str, current: &str) -> bool {
    session.is_empty() || (!current.is_empty() && session.to_lowercase() == current.to_lowercase())
}

struct SessionBuffer(*mut u16);
impl Drop for SessionBuffer {
    fn drop(&mut self) {
        unsafe { WTSFreeMemory(self.0.cast()) };
    }
}

fn session_user() -> Result<String, ProbeError> {
    let mut raw = null_mut();
    let mut bytes = 0;
    if unsafe {
        WTSQuerySessionInformationW(
            null_mut(),
            WTS_CURRENT_SESSION,
            WTSUserName,
            &mut raw,
            &mut bytes,
        )
    } == 0
    {
        return Err(error());
    }
    let buffer = SessionBuffer(raw);
    if bytes == 0 {
        return Ok(String::new());
    }
    if buffer.0.is_null() || bytes > 514 || bytes % 2 != 0 {
        return Err(ProbeError::InvalidData);
    }
    let units = unsafe { std::slice::from_raw_parts(buffer.0, bytes as usize / 2) };
    let Some(end) = units.iter().position(|unit| *unit == 0) else {
        return Err(ProbeError::InvalidData);
    };
    String::from_utf16(&units[..end]).map_err(|_| ProbeError::InvalidData)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn elevated_account_matching_preserves_case_and_empty_session_rules() {
        assert!(same_account("Student", "student"));
        assert!(same_account("Élève", "élève"));
        assert!(same_account("", "service"));
        assert!(!same_account("Student", "Administrator"));
        assert!(!same_account("Student", ""));
    }
    #[test]
    fn native_startup_account_probe_is_read_only_and_bounded() {
        assert!(startup_allowed().is_ok());
        assert!(session_user().is_ok_and(|name| name.encode_utf16().count() <= 256));
    }
}
