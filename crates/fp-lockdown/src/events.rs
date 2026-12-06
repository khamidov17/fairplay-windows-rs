//! Integrity-event type names the lockdown raises (C# `EventTypes`). The names the server
//! already knows reach the dashboard unchanged; the `win_*` names are stored as `client_*`.

pub const LOCK_STARTED: &str = "lock_started";
pub const LOCK_ENDED: &str = "lock_ended";
pub const TAP_UNAVAILABLE: &str = "tap_unavailable";
pub const OTHER_APP_FOREGROUND: &str = "other_app_foreground";
pub const PROCESS_BLOCKED: &str = "process_blocked";
pub const TAP_LOST: &str = "tap_lost";
pub const SYNTHETIC_INPUT: &str = "synthetic_input";
pub const BLOCKED_SHORTCUT: &str = "blocked_shortcut";

pub const SESSION_LOCKED: &str = "win_session_locked";
pub const SESSION_UNLOCKED: &str = "win_session_unlocked";
pub const OTHER_USER_SESSION: &str = "win_other_user_session";
pub const POLICY_RESTORED: &str = "win_policy_restored";
pub const SESSION_ENDING: &str = "win_session_ending";
pub const CLIPBOARD_WIPE_FAILED: &str = "win_clipboard_wipe_failed";
pub const VIRTUAL_DESKTOP_SWITCH: &str = "win_virtual_desktop_switch";
pub const FOREIGN_DESKTOP: &str = "win_foreign_desktop";

// Names the lock raises that the server stores as `client_<name>`.
pub const CLIENT_ACCESSIBILITY_TOOL: &str = "client_accessibility_tool";
pub const CLIENT_ACCESSIBILITY_TOOL_FAILED: &str = "client_accessibility_tool_failed";
pub const CLIENT_ACCESSIBILITY_HIJACK: &str = "client_accessibility_hijack";
pub const CLIENT_CUSTOM_CURSOR: &str = "client_custom_cursor";
pub const CLIENT_MACHINE_POLICY: &str = "client_machine_policy";
pub const CLIENT_LOCK_MODE: &str = "client_lock_mode";
pub const CLIENT_WINDOW_HIDDEN: &str = "client_window_hidden";
pub const CLIENT_WINDOW_HIDE_FAILED: &str = "client_window_hide_failed";
pub const WIN_CHECK_ERROR: &str = "win_check_error";

/// The two lock modes reported with [`CLIENT_LOCK_MODE`].
pub const LOCK_MODE_SEPARATE_DESKTOP: &str = "separate exam desktop";
pub const LOCK_MODE_NORMAL_DESKTOP: &str = "normal desktop (fallback guards)";

/// Callback that receives `(type, detail)`. Must be cheap and non-blocking: it is called from
/// timer, hook-adjacent and worker threads.
pub type EventSink = std::sync::Arc<dyn Fn(&str, &str) + Send + Sync>;

/// A sink that drops everything (device-test preview, tests).
pub fn silent_sink() -> EventSink {
    std::sync::Arc::new(|_, _| {})
}

/// Diagnostic log line sink `(category, message)` (C# `EventLog.Write`). Never carries typed text,
/// tokens or codes.
pub type LogSink = std::sync::Arc<dyn Fn(&str, &str) + Send + Sync>;

/// A log sink that drops everything.
pub fn null_log() -> LogSink {
    std::sync::Arc::new(|_, _| {})
}
