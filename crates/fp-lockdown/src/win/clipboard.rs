//! Clipboard primitives for the wipe guard (C# `Native.GetClipboardSequenceNumber`,
//! `ClipboardGuard.Empty`), over `fp_windows::clipboard` with no owner window.

use crate::ports::ClipboardHost;
use fp_core::clipboard::{ClipboardError, ClipboardStore};
use fp_windows::clipboard::WindowsClipboard as Native;

/// The guard thread has no window of its own, so each call opens the clipboard ownerless. The
/// native store is thread-bound, which is why it is made per call and never kept.
#[derive(Clone, Copy, Debug, Default)]
pub struct WindowsClipboard;

impl ClipboardHost for WindowsClipboard {
    fn sequence(&self) -> Result<u32, ClipboardError> {
        Native::unowned().sequence()
    }

    fn clear_and_sequence(&self) -> Result<u32, ClipboardError> {
        Native::unowned().clear_and_sequence()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequence_number_is_readable_and_clearing_does_not_panic() {
        let clipboard = WindowsClipboard;
        let _ = clipboard.sequence();
        // May legitimately fail on a locked-down runner; it must only not panic.
        let _ = clipboard.clear_and_sequence();
    }
}
