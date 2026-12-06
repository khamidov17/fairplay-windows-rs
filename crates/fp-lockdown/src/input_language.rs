//! Win+Space / Win+Shift+Space input-language switching (C# `InputLanguage`): the portable
//! choice of the next layout and the exact log texts. The Win32 half is
//! `crate::win::input_language`.
//!
//! The keyboard layout is per thread and `ActivateKeyboardLayout` changes only the calling
//! thread, so the switch is requested by posting `WM_INPUTLANGCHANGEREQUEST` with an explicit HKL
//! to the focused window (a WebView2 child owned by another process) and to its top-level
//! ancestor. A request with an explicit HKL is idempotent, so both may act.

use fp_core::input::next_layout_index;

pub const WM_INPUTLANGCHANGEREQUEST: u32 = 0x0050;
/// An explicit HKL in lParam (the language bar's form).
pub const INPUTLANGCHANGE_SYSCHARSET: isize = 0x0001;
pub const GA_ROOT: u32 = 2;
/// The delay before the focused thread's layout is checked and logged.
pub const VERIFY_DELAY_MS: u64 = 300;

pub const NO_FOCUS: &str = "no focused window";
pub const ONLY_ONE: &str = "only one input language";
pub const POST_FAILED: &str = "post failed";

/// `0xXXXXXXXX` of the low 32 bits of an HKL.
pub fn format_hkl(hkl: isize) -> String {
    format!("0x{:08X}", (hkl as u64) & 0xFFFF_FFFF)
}

/// The index of the layout to switch to, or `None` when there is only one (or none).
pub fn choose_next(list: &[isize], current: isize, forward: bool) -> Option<usize> {
    let count = i32::try_from(list.len()).ok()?;
    let current_index = list
        .iter()
        .position(|&h| h == current)
        .and_then(|i| i32::try_from(i).ok())
        .unwrap_or(-1);
    next_layout_index(count, current_index, forward)
}

pub fn focus_label(focus_pid: u32, own_pid: u32) -> String {
    if focus_pid == own_pid {
        "in FairPlay".to_owned()
    } else {
        format!("in pid {focus_pid}")
    }
}

/// `{from} -> {to} ({index+1} of {n}, focus in FairPlay|in pid N)`.
pub fn switch_text(
    from: isize,
    to: isize,
    index: usize,
    count: usize,
    focus_pid: u32,
    own_pid: u32,
) -> String {
    format!(
        "{} -> {} ({} of {}, focus {})",
        format_hkl(from),
        format_hkl(to),
        index + 1,
        count,
        focus_label(focus_pid, own_pid)
    )
}

/// The line logged ~300 ms after the request (C# writes it under the "input" log category).
pub fn verify_text(now: isize, asked: isize, focus_pid: u32, own_pid: u32) -> String {
    if now == asked {
        format!("Win+Space: focus thread now {}", format_hkl(asked))
    } else {
        format!(
            "Win+Space: focus thread still {} (asked {}; focus {})",
            format_hkl(now),
            format_hkl(asked),
            focus_label(focus_pid, own_pid)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hkl_formatting_uses_the_low_32_bits() {
        assert_eq!(format_hkl(0x0409_0409), "0x04090409");
        assert_eq!(format_hkl(0x1), "0x00000001");
        assert_eq!(format_hkl(-1), "0xFFFFFFFF");
    }

    #[test]
    fn cycles_forward_and_backward_with_wraparound() {
        let l = [10, 20, 30];
        assert_eq!(choose_next(&l, 10, true), Some(1));
        assert_eq!(choose_next(&l, 30, true), Some(0));
        assert_eq!(choose_next(&l, 10, false), Some(2));
        assert_eq!(choose_next(&l, 20, false), Some(0));
    }

    #[test]
    fn unknown_current_goes_to_the_first_and_single_layout_is_refused() {
        assert_eq!(choose_next(&[10, 20], 99, true), Some(0));
        assert_eq!(choose_next(&[10], 10, true), None);
        assert_eq!(choose_next(&[], 10, true), None);
    }

    #[test]
    fn texts_match_the_csharp_log_lines() {
        assert_eq!(
            switch_text(0x0409_0409, 0x0419_0419, 1, 3, 77, 77),
            "0x04090409 -> 0x04190419 (2 of 3, focus in FairPlay)"
        );
        assert!(switch_text(1, 2, 0, 2, 5, 77).ends_with("(1 of 2, focus in pid 5)"));
        assert_eq!(
            verify_text(2, 2, 5, 77),
            "Win+Space: focus thread now 0x00000002"
        );
        assert_eq!(
            verify_text(1, 2, 5, 77),
            "Win+Space: focus thread still 0x00000001 (asked 0x00000002; focus in pid 5)"
        );
        assert_eq!(
            (NO_FOCUS, ONLY_ONE, POST_FAILED),
            (
                "no focused window",
                "only one input language",
                "post failed"
            )
        );
    }
}
