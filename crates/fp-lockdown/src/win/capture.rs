//! Excludes the exam window from screen capture (Win10 2004+). Not effective against an HDMI
//! grabber or a phone camera.

use super::screen::hwnd;
use crate::ports::{CaptureHost, Hwnd};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE,
};

#[derive(Clone, Copy, Debug, Default)]
pub struct WindowsCapture;

impl CaptureHost for WindowsCapture {
    fn exclude(&self, window: Hwnd) -> bool {
        unsafe { SetWindowDisplayAffinity(hwnd(window), WDA_EXCLUDEFROMCAPTURE) != 0 }
    }

    fn release(&self, window: Hwnd) -> bool {
        unsafe { SetWindowDisplayAffinity(hwnd(window), WDA_NONE) != 0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_window_is_refused() {
        assert!(!WindowsCapture.exclude(0));
        assert!(!WindowsCapture.release(0));
    }
}
