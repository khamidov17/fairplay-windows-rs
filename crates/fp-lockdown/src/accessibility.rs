//! Microsoft accessibility tool launching (C# `AccessibilityLauncher`): the portable allowlist
//! and decisions. The Win32 half is `crate::win::accessibility`.
//!
//! These tools have `uiAccess="true"` manifests, so a normal-user process can only start them
//! through ShellExecute; plain CreateProcess fails with ERROR_ELEVATION_REQUIRED. Fixed System32
//! allowlist only. On the separate exam desktop the tools the student already had running are
//! re-opened, and the on-screen keyboard opens on a tablet in slate mode.

/// The only tools that may be started (executable name without extension, in System32).
pub const TOOLS: [&str; 3] = ["osk", "Magnify", "Narrator"];

pub fn is_allowed_tool(tool: &str) -> bool {
    TOOLS.contains(&tool)
}

/// Which tools to start on the exam desktop: those already running in this session, plus the
/// on-screen keyboard on a tablet in slate mode. `running` names are matched case-insensitively
/// (Windows process names are not case-sensitive); the result uses the allowlist spelling, in
/// allowlist order.
pub fn carry_over_plan(running: &[&str], tablet: bool) -> Vec<&'static str> {
    TOOLS
        .iter()
        .copied()
        .filter(|tool| {
            running.iter().any(|name| name.eq_ignore_ascii_case(tool)) || (tablet && *tool == "osk")
        })
        .collect()
}

pub const NID_READY: i32 = 0x80;
pub const PLATFORM_ROLE_MOBILE: i32 = 2;
pub const PLATFORM_ROLE_SLATE: i32 = 8;

/// Metrics for the tablet test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TabletMetrics {
    /// `GetSystemMetrics(SM_DIGITIZER)`.
    pub digitizer: i32,
    /// `GetSystemMetrics(SM_CONVERTIBLESLATEMODE)` (0 = slate mode).
    pub convertible_slate_mode: i32,
    /// `GetSystemMetrics(SM_SYSTEMDOCKED)`.
    pub system_docked: i32,
    /// `PowerDeterminePlatformRoleEx`.
    pub platform_role: i32,
}

/// A real tablet without a keyboard: a working touch digitizer, slate mode, not docked, and a
/// Slate/Mobile power platform role (the same test Chromium uses; the slate metric alone reads 0
/// on many ordinary touch PCs).
pub fn is_tablet_in_slate_mode(m: TabletMetrics) -> bool {
    if m.digitizer & NID_READY == 0 {
        return false;
    }
    if m.convertible_slate_mode != 0 {
        return false;
    }
    if m.system_docked != 0 {
        return false;
    }
    matches!(m.platform_role, PLATFORM_ROLE_SLATE | PLATFORM_ROLE_MOBILE)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tablet() -> TabletMetrics {
        TabletMetrics {
            digitizer: 0x80 | 0x40,
            convertible_slate_mode: 0,
            system_docked: 0,
            platform_role: 8,
        }
    }

    #[test]
    fn only_the_allowlist_may_start() {
        assert!(
            is_allowed_tool("osk") && is_allowed_tool("Magnify") && is_allowed_tool("Narrator")
        );
        assert!(
            !is_allowed_tool("cmd")
                && !is_allowed_tool("OSK")
                && !is_allowed_tool("..\\osk")
                && !is_allowed_tool("")
        );
    }

    #[test]
    fn carry_over_reopens_running_tools_only() {
        assert!(carry_over_plan(&[], false).is_empty());
        assert_eq!(
            carry_over_plan(&["Narrator", "chrome", "magnify"], false),
            vec!["Magnify", "Narrator"]
        );
        assert_eq!(carry_over_plan(&["osk"], true), vec!["osk"]);
    }

    #[test]
    fn tablet_gets_the_on_screen_keyboard() {
        assert_eq!(carry_over_plan(&[], true), vec!["osk"]);
        assert_eq!(carry_over_plan(&["Magnify"], true), vec!["osk", "Magnify"]);
    }

    #[test]
    fn tablet_test_needs_every_condition() {
        assert!(is_tablet_in_slate_mode(tablet()));
        assert!(is_tablet_in_slate_mode(TabletMetrics {
            platform_role: 2,
            ..tablet()
        }));
        assert!(!is_tablet_in_slate_mode(TabletMetrics {
            digitizer: 0x40,
            ..tablet()
        }));
        assert!(!is_tablet_in_slate_mode(TabletMetrics {
            convertible_slate_mode: 1,
            ..tablet()
        }));
        assert!(!is_tablet_in_slate_mode(TabletMetrics {
            system_docked: 1,
            ..tablet()
        }));
        assert!(!is_tablet_in_slate_mode(TabletMetrics {
            platform_role: 1,
            ..tablet()
        }));
    }
}
