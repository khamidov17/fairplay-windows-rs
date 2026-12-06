//! Windows exam lockdown: the separate exam desktop, window hiding, shell guard, process
//! enforcement under the DKU and polite policies, policy restoration and the `Lockdown`
//! orchestrator the shell calls (`lock`, `unlock`, status, events, recovery on start).
//!
//! Portable decision logic is separated from Win32 calls: every OS call sits behind a trait in
//! [`ports`], implemented in `win` (Windows only). See `docs/claude-lockdown.md`.

pub mod accessibility;
pub mod clipboard;
pub mod events;
pub mod exam_desktop;
pub mod foreground;
pub mod geometry;
pub mod hider;
pub mod input_language;
pub mod lockdown;
pub mod machine_policy;
pub mod polite;
pub mod ports;
pub mod process_guard;
pub mod restore;
pub mod session;
pub mod settings;
pub mod shell_guard;

#[cfg(test)]
mod testkit;

#[cfg(windows)]
pub mod win;
