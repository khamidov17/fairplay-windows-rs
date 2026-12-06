//! The exam page is the first tab; an approved reference site opens in another. Leaving the exam tab for a
//! reference clears the clipboard once (port of `ClipboardSeparation.cs`).

pub const EXAM_TAB_INDEX: i32 = 0;

/// True only when the student moves from the exam tab to another tab. Moving back, or between reference
/// tabs, clears nothing.
pub fn should_clear(from_index: i32, to_index: i32) -> bool {
    from_index == EXAM_TAB_INDEX && to_index > EXAM_TAB_INDEX
}
