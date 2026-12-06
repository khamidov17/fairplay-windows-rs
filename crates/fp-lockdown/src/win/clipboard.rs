//! Clipboard primitives (C# `Native.GetClipboardSequenceNumber`, `ClipboardGuard.Empty`).

use crate::ports::ClipboardHost;
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardSequenceNumber, OpenClipboard,
};

#[derive(Clone, Copy, Debug, Default)]
pub struct WindowsClipboard;

impl ClipboardHost for WindowsClipboard {
    fn sequence_number(&self) -> u32 {
        unsafe { GetClipboardSequenceNumber() }
    }

    fn empty(&self) -> bool {
        unsafe {
            if OpenClipboard(std::ptr::null_mut()) == 0 {
                return false;
            }
            let emptied = EmptyClipboard() != 0;
            CloseClipboard();
            emptied
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequence_number_is_readable_and_empty_does_not_panic() {
        let clipboard = WindowsClipboard;
        let _ = clipboard.sequence_number();
        // May legitimately be false on a locked-down runner; it must only not panic.
        let _ = clipboard.empty();
    }
}
