//! What the blocking overlay shows (BlockingScreen.cs).

use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Alert,
    Calm,
    Hidden,
}

pub const RELOCK_SETTLE: Duration = Duration::from_secs(10);

/// Appended by the check evaluator to a blocking reason (CheckOutcome.StuckHint).
pub const STUCK_HINT: &str = "\n\nStuck? Invigilator: Ctrl+Alt+E";

/// NativeLeaveText.ReleaseMessage.
pub const RELEASE_MESSAGE: &str = "Your instructor can release this PC from DKU OJ. It unlocks by itself, usually within about 25 seconds. If you finished, use the hand-in on the exam page.";

/// Outside the native lock it stays the alert screen; right after a relock nothing is shown; then calm.
pub fn look_for(native_lock_active: bool, since_relock: Option<Duration>) -> Look {
    if !native_lock_active {
        Look::Alert
    } else if since_relock.is_some_and(|s| s < RELOCK_SETTLE) {
        Look::Hidden
    } else {
        Look::Calm
    }
}

pub fn display_text(look: Look, reason: &str) -> String {
    match look {
        Look::Hidden => String::new(),
        Look::Calm => calm_text(reason),
        Look::Alert => reason.to_owned(),
    }
}

/// The reasons without the "Stuck? Invigilator" code hint, then the release message.
pub fn calm_text(reason: &str) -> String {
    let body = reason.find(STUCK_HINT).map_or(reason, |i| &reason[..i]);
    format!("{body}\n\n{RELEASE_MESSAGE}")
}
