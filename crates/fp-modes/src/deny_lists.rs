//! Which processes are blocked during an exam and which are always kept (port of `DenyLists.cs`).
//!
//! Matching is EXACT (case-insensitive) on the executable base name (any ".exe" suffix is stripped) - audit
//! H7. Substring matching used to kill legitimate software ("qq" hit QQPinyin, "obs" hit mobsync/Obsidian,
//! "line" hit Outline, "wg" made anything immune). A few families that genuinely vary by suffix use an
//! explicit small prefix list instead. The Guard layer feeds in real process names.

#[path = "deny_lists_data.rs"]
mod data;

pub use data::{
    ACCESSIBILITY_KEEP, AI_ASSISTANTS, IME_PREFIXES, LAUNCHERS, MEETING_SHARE, MESSAGING,
    REMOTE_CONTROL, SCREEN_CAPTURE, SYSTEM_KEEP, THIRD_PARTY_IME, VIRTUAL_MACHINES, VPN_KEEP,
};

/// What a process name matched, so callers can message the student precisely.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    None,
    RemoteControl,
    ScreenCapture,
    Ai,
    Launcher,
    Messaging,
    Vm,
    Ime,
}

/// Lower-cased base name with any ".exe" suffix removed.
fn base_name(exe: &str) -> String {
    let n = exe.trim().to_lowercase();
    n.strip_suffix(".exe").map(str::to_owned).unwrap_or(n)
}

fn exact_any(base: &str, list: &[&str]) -> bool {
    list.contains(&base)
}

fn prefix_any(base: &str, prefixes: &[&str]) -> bool {
    prefixes.iter().any(|p| base.starts_with(p))
}

/// Exact (case-insensitive) base-name match against a list.
pub fn matches_any(exe: &str, list: &[&str]) -> bool {
    exact_any(&base_name(exe), list)
}

/// Is a running process name a known third-party IME?
pub fn is_third_party_ime(exe: &str) -> bool {
    let n = base_name(exe);
    exact_any(&n, THIRD_PARTY_IME) || prefix_any(&n, IME_PREFIXES)
}

pub fn is_kept(exe: &str, extra_keep: &[&str]) -> bool {
    let n = base_name(exe);
    exact_any(&n, SYSTEM_KEEP)
        || exact_any(&n, ACCESSIBILITY_KEEP)
        || exact_any(&n, VPN_KEEP)
        || exact_any(&n, extra_keep)
}

/// What category a process falls in, ignoring the keep lists. IME is informational: IMEs are flagged,
/// never killed, so they are not part of `is_denied`.
pub fn match_kind(exe: &str) -> Kind {
    let n = base_name(exe);
    if exact_any(&n, REMOTE_CONTROL) {
        Kind::RemoteControl
    } else if exact_any(&n, SCREEN_CAPTURE) || exact_any(&n, MEETING_SHARE) {
        Kind::ScreenCapture
    } else if exact_any(&n, AI_ASSISTANTS) {
        Kind::Ai
    } else if exact_any(&n, LAUNCHERS) {
        Kind::Launcher
    } else if exact_any(&n, MESSAGING) {
        Kind::Messaging
    } else if exact_any(&n, VIRTUAL_MACHINES) {
        Kind::Vm
    } else if exact_any(&n, THIRD_PARTY_IME) || prefix_any(&n, IME_PREFIXES) {
        Kind::Ime
    } else {
        Kind::None
    }
}

/// True for an app that must be force-killed (remote control, screen-share, AI, recorders, VMs, messaging).
pub fn is_denied(exe: &str) -> bool {
    let n = base_name(exe);
    if is_kept(&n, &[]) {
        return false;
    }
    [
        REMOTE_CONTROL,
        SCREEN_CAPTURE,
        MEETING_SHARE,
        AI_ASSISTANTS,
        LAUNCHERS,
        MESSAGING,
        VIRTUAL_MACHINES,
    ]
    .iter()
    .any(|list| exact_any(&n, list))
}
