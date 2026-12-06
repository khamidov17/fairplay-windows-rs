//! Registration for Windows session-change notifications (C# `SessionMonitor`). The shell
//! registers its window, forwards `WM_WTSSESSION_CHANGE` and passes `wparam` to
//! `crate::session::interpret`.

use windows_sys::Win32::System::RemoteDesktop::{
    WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
};

/// The window message Windows sends for session changes.
pub const WM_WTSSESSION_CHANGE: u32 = 0x02B1;
/// Only changes of this session (not every session on the machine).
pub const NOTIFY_FOR_THIS_SESSION: u32 = 0;

/// Register a window (as `HWND`) for session-change messages. False if Windows refused.
pub fn register(hwnd: isize) -> bool {
    unsafe { WTSRegisterSessionNotification(hwnd as *mut _, NOTIFY_FOR_THIS_SESSION) != 0 }
}

pub fn unregister(hwnd: isize) {
    unsafe {
        WTSUnRegisterSessionNotification(hwnd as *mut _);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registering_a_non_window_is_refused_cleanly() {
        assert!(!register(0));
        unregister(0);
        assert_eq!(WM_WTSSESSION_CHANGE, 0x02B1);
    }
}
