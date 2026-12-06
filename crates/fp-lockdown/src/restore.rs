//! The ordered, exact restoration of everything the lock changes (C# `PolicyJournal.Restore`).
//!
//! Called on unlock, by the watchdog when the shell died, at the next launch and by
//! `--restore-only`. Safe to call when nothing was applied and from any process. Order:
//! taskbar, hidden windows, accessibility hotkeys, machine policy, then the registry policies.
//! Each step is independent: one that fails (or panics) never stops the others, and anything
//! that could not be restored stays journaled for the next attempt.

use crate::events::LogSink;
use crate::hider;
use crate::ports::{DesktopHost, RegistryPolicy, SystemSettings};
use crate::shell_guard;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Arc;

/// What a restore did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RestoreOutcome {
    /// A taskbar flag or a hidden-window record existed.
    pub shell_was_changed: bool,
    /// Hidden windows shown again from the on-disk record.
    pub windows_shown: usize,
    /// Registry policies fully restored (or none were pending).
    pub registry_clean: bool,
    /// Machine policy fully restored (or none was journaled).
    pub machine_clean: bool,
    /// A registry journal was pending before this restore.
    pub registry_was_pending: bool,
}

impl RestoreOutcome {
    /// Nothing is left to restore.
    pub fn clean(&self) -> bool {
        self.registry_clean && self.machine_clean
    }

    /// Something was applied by an earlier run (the caller may tell the teacher).
    pub fn restored_something(&self) -> bool {
        self.shell_was_changed || self.registry_was_pending || self.windows_shown > 0
    }
}

pub struct Restorer {
    pub dir: PathBuf,
    pub desktop: Arc<dyn DesktopHost>,
    pub settings: Arc<dyn SystemSettings>,
    pub registry: Arc<dyn RegistryPolicy>,
    pub log: LogSink,
}

impl Restorer {
    pub fn restore_all(&self) -> RestoreOutcome {
        let shell_was_changed = self.dir.join(shell_guard::FLAG_FILE).exists()
            || self.dir.join(hider::FILE_NAME).exists();
        let registry_was_pending = guarded(false, || self.registry.has_pending());

        guarded((), || {
            shell_guard::restore_taskbars(&self.dir, &*self.desktop, &*self.log)
        });
        let windows_shown = guarded(0, || hider::restore_from_file(&self.dir, &*self.desktop));
        guarded((), || self.settings.restore_accessibility_hotkeys());
        let machine_clean = guarded(false, || self.settings.restore_machine_policy());
        let registry_clean = guarded(false, || self.registry.restore());
        if windows_shown > 0 {
            (self.log)(
                "shell",
                &format!("restored {windows_shown} hidden windows from a previous run"),
            );
        }
        RestoreOutcome {
            shell_was_changed,
            windows_shown,
            registry_clean,
            machine_clean,
            registry_was_pending,
        }
    }
}

fn guarded<T>(fallback: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(fallback)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{FakeDesktop, temp_dir};
    use std::sync::Mutex;

    #[derive(Default)]
    struct Order(Mutex<Vec<&'static str>>);

    struct Reg(Arc<Order>, bool, bool);
    impl RegistryPolicy for Reg {
        fn apply_default(&self) -> Result<(), String> {
            Ok(())
        }
        fn restore(&self) -> bool {
            self.0.0.lock().unwrap().push("registry");
            self.2
        }
        fn has_pending(&self) -> bool {
            self.1
        }
    }

    struct Set(Arc<Order>, bool);
    impl SystemSettings for Set {
        fn disable_accessibility_hotkeys(&self) -> bool {
            true
        }
        fn restore_accessibility_hotkeys(&self) {
            self.0.0.lock().unwrap().push("a11y");
        }
        fn apply_machine_policy(&self) -> bool {
            false
        }
        fn restore_machine_policy(&self) -> bool {
            self.0.0.lock().unwrap().push("machine");
            self.1
        }
        fn is_elevated(&self) -> bool {
            false
        }
    }

    fn restorer(
        pending: bool,
        registry_ok: bool,
        machine_ok: bool,
    ) -> (Restorer, Arc<Order>, Arc<FakeDesktop>) {
        let order = Arc::new(Order::default());
        let desktop = Arc::new(FakeDesktop::new());
        desktop.with(|s| s.taskbars = vec![(500, false)]);
        let r = Restorer {
            dir: temp_dir("restore"),
            desktop: desktop.clone(),
            settings: Arc::new(Set(order.clone(), machine_ok)),
            registry: Arc::new(Reg(order.clone(), pending, registry_ok)),
            log: crate::events::null_log(),
        };
        (r, order, desktop)
    }

    #[test]
    fn restores_in_the_documented_order_and_reports() {
        let (r, order, desktop) = restorer(true, true, true);
        std::fs::write(r.dir.join(shell_guard::FLAG_FILE), "x").unwrap();
        desktop.add_window(50, 100, "App", true);
        desktop.with(|s| s.windows[0].entry.visible = false);
        std::fs::write(
            r.dir.join(hider::FILE_NAME),
            r#"[{"hwnd":50,"pid":100,"class":"App"}]"#,
        )
        .unwrap();
        let out = r.restore_all();
        assert_eq!(
            *order.0.lock().unwrap(),
            vec!["a11y", "machine", "registry"]
        );
        assert!(desktop.with(|s| s.taskbars[0].1), "taskbar shown");
        assert!(desktop.visible(50));
        assert!(
            out.clean()
                && out.restored_something()
                && out.windows_shown == 1
                && out.registry_was_pending
        );
        // taskbar was restored before the hidden windows
        let calls = desktop.calls();
        let tb = calls.iter().position(|c| c == "show 500").unwrap();
        let win = calls.iter().position(|c| c == "shown_na 50").unwrap();
        assert!(tb < win);
    }

    #[test]
    fn a_step_that_fails_never_stops_the_others() {
        let (r, order, _) = restorer(true, false, false);
        let out = r.restore_all();
        assert_eq!(
            *order.0.lock().unwrap(),
            vec!["a11y", "machine", "registry"]
        );
        assert!(!out.registry_clean && !out.machine_clean && !out.clean());
    }

    #[test]
    fn nothing_applied_means_nothing_restored_and_safe_to_repeat() {
        let (r, _, desktop) = restorer(false, true, true);
        let out = r.restore_all();
        assert!(out.clean() && !out.restored_something());
        r.restore_all();
        assert!(
            desktop.with(|s| !s.taskbars[0].1),
            "no flag: the taskbar is not touched"
        );
    }
}
