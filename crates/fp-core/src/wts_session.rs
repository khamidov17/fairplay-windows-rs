//! Windows session-state changes (C# `SessionMonitor`): Win+L lock, unlock, fast-user-switch
//! disconnect, remote-session connect and logoff. They cannot be blocked by a user-mode app, so
//! the exam flags them for the teacher. The shell registers its window (the Windows
//! session adapter of fp-lockdown), forwards `WM_WTSSESSION_CHANGE` and emits the event returned here.

/// Event types the session changes raise (the server stores the `win_*` names as `client_*`).
pub const SESSION_LOCKED: &str = "win_session_locked";
pub const SESSION_UNLOCKED: &str = "win_session_unlocked";
pub const OTHER_USER_SESSION: &str = "win_other_user_session";
pub const SESSION_ENDING: &str = "win_session_ending";

pub const WTS_CONSOLE_DISCONNECT: usize = 2;
pub const WTS_REMOTE_CONNECT: usize = 3;
pub const WTS_SESSION_LOGOFF: usize = 6;
pub const WTS_SESSION_LOCK: usize = 7;
pub const WTS_SESSION_UNLOCK: usize = 8;

/// Event type for a remote session connecting (the server already knows `remote_session`).
pub const REMOTE_SESSION_EVENT: &str = "remote_session";

/// Map a `WM_WTSSESSION_CHANGE` wParam to an event `(type, detail)`, or `None` to ignore.
pub fn interpret(wparam: usize) -> Option<(&'static str, &'static str)> {
    match wparam {
        WTS_SESSION_LOCK => Some((
            SESSION_LOCKED,
            "screen locked (Win+L or Ctrl+Alt+Del) during the exam",
        )),
        WTS_SESSION_UNLOCK => Some((SESSION_UNLOCKED, "screen unlocked")),
        WTS_CONSOLE_DISCONNECT => Some((
            OTHER_USER_SESSION,
            "session disconnected (fast user switching)",
        )),
        WTS_REMOTE_CONNECT => Some((REMOTE_SESSION_EVENT, "remote session connected")),
        WTS_SESSION_LOGOFF => Some((SESSION_ENDING, "user logged off")),
        _ => None,
    }
}

/// `WM_ENDSESSION`: the OS is logging off or shutting down while locked. Only an actual ending
/// (`ending == true`) is an event.
pub fn interpret_end_session(ending: bool) -> Option<(&'static str, &'static str)> {
    ending.then_some((SESSION_ENDING, "Windows is logging off or shutting down"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csharp_mappings_keep_their_exact_texts() {
        assert_eq!(
            interpret(7),
            Some((
                "win_session_locked",
                "screen locked (Win+L or Ctrl+Alt+Del) during the exam"
            ))
        );
        assert_eq!(
            interpret(8),
            Some(("win_session_unlocked", "screen unlocked"))
        );
        assert_eq!(
            interpret(2),
            Some((
                "win_other_user_session",
                "session disconnected (fast user switching)"
            ))
        );
    }

    #[test]
    fn remote_and_logoff_are_reported_everything_else_ignored() {
        assert_eq!(interpret(3).map(|e| e.0), Some("remote_session"));
        assert_eq!(interpret(6).map(|e| e.0), Some("win_session_ending"));
        for other in [0usize, 1, 4, 5, 9, 10, 255] {
            assert_eq!(interpret(other), None, "{other}");
        }
        assert!(interpret_end_session(true).is_some());
        assert!(interpret_end_session(false).is_none());
    }
}
