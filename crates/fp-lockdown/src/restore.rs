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
use std::path::{Path, PathBuf};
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
    pub accessibility_clean: bool,
    pub shell_clean: bool,
    /// Machine policy fully restored (or none was journaled).
    pub machine_clean: bool,
    /// A registry journal was pending before this restore.
    pub registry_was_pending: bool,
}

impl RestoreOutcome {
    /// Nothing is left to restore.
    pub fn clean(&self) -> bool {
        self.registry_clean && self.machine_clean && self.accessibility_clean && self.shell_clean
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
        let shell_was_changed = pending(&self.dir.join(shell_guard::FLAG_FILE))
            || pending(&self.dir.join(hider::FILE_NAME));
        let registry_was_pending = guarded(false, || self.registry.has_pending());

        let taskbars_clean = guarded(false, || {
            shell_guard::restore_taskbars(&self.dir, &*self.desktop, &*self.log);
            !pending(&self.dir.join(shell_guard::FLAG_FILE))
        });
        let (windows_shown, windows_clean) = guarded((0, false), || {
            let shown = hider::restore_from_file(&self.dir, &*self.desktop);
            (shown, !pending(&self.dir.join(hider::FILE_NAME)))
        });
        let accessibility_clean = guarded(false, || self.settings.restore_accessibility_hotkeys());
        let machine_clean = guarded(false, || self.settings.restore_machine_policy());
        let registry_clean = guarded(false, || self.registry.restore());
        if windows_shown > 0 {
            guarded((), || {
                (self.log)(
                    "shell",
                    &format!("restored {windows_shown} hidden windows from a previous run"),
                )
            });
        }
        RestoreOutcome {
            shell_was_changed,
            windows_shown,
            registry_clean,
            accessibility_clean,
            shell_clean: taskbars_clean && windows_clean,
            machine_clean,
            registry_was_pending,
        }
    }
}

pub fn restore_shell_and_machine(
    dir: &Path,
    desktop: &dyn DesktopHost,
    machine: &crate::machine_policy::MachinePolicy,
    log: &dyn Fn(&str, &str),
) -> bool {
    let taskbars = guarded(false, || {
        shell_guard::restore_taskbars(dir, desktop, log);
        !pending(&dir.join(shell_guard::FLAG_FILE))
    });
    let windows = guarded(false, || {
        hider::restore_from_file(dir, desktop);
        !pending(&dir.join(hider::FILE_NAME))
    });
    let machine = guarded(false, || machine.restore());
    taskbars && windows && machine
}

fn pending(path: &Path) -> bool {
    !matches!(std::fs::symlink_metadata(path), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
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

    struct Set(Arc<Order>, bool, bool);
    impl SystemSettings for Set {
        fn disable_accessibility_hotkeys(&self) -> bool {
            true
        }
        fn restore_accessibility_hotkeys(&self) -> bool {
            self.0.0.lock().unwrap().push("a11y");
            self.2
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
            settings: Arc::new(Set(order.clone(), machine_ok, true)),
            registry: Arc::new(Reg(order.clone(), pending, registry_ok)),
            log: crate::events::null_log(),
        };
        (r, order, desktop)
    }

    #[cfg(unix)]
    #[test]
    fn dangling_shell_journal_links_keep_recovery_pending() {
        for name in [hider::FILE_NAME, shell_guard::FLAG_FILE] {
            let (r, _, _) = restorer(false, true, true);
            let path = r.dir.join(name);
            std::os::unix::fs::symlink(r.dir.join("missing"), &path).unwrap();
            let out = r.restore_all();
            assert!(out.shell_was_changed);
            assert!(!out.shell_clean);
            assert!(!out.clean());
            assert!(std::fs::symlink_metadata(path).unwrap().is_symlink());
        }
    }

    #[cfg(windows)]
    #[test]
    fn dangling_shell_junctions_keep_recovery_pending() {
        for name in [hider::FILE_NAME, shell_guard::FLAG_FILE] {
            let (r, _, _) = restorer(false, true, true);
            let path = r.dir.join(name);
            let target = r.dir.join("target");
            std::fs::create_dir(&target).unwrap();
            let status = std::process::Command::new("cmd.exe")
                .args(["/D", "/C", "mklink", "/J"])
                .arg(&path)
                .arg(&target)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(status.success());
            std::fs::remove_dir(target).unwrap();
            let out = r.restore_all();
            assert!(out.shell_was_changed);
            assert!(!out.shell_clean);
            assert!(!out.clean());
            assert!(std::fs::symlink_metadata(&path).is_ok());
            std::fs::remove_dir(path).unwrap();
        }
    }

    #[test]
    fn corrupt_hidden_window_evidence_keeps_recovery_pending() {
        let (r, _, _) = restorer(false, true, true);
        let path = r.dir.join(hider::FILE_NAME);
        std::fs::write(&path, b"corrupt evidence").unwrap();
        let out = r.restore_all();
        assert!(!out.shell_clean);
        assert!(!out.clean());
        assert_eq!(std::fs::read(path).unwrap(), b"corrupt evidence");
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
    fn incomplete_accessibility_or_shell_restore_is_not_reported_clean() {
        let (mut r, order, desktop) = restorer(false, true, true);
        r.settings = Arc::new(Set(order.clone(), true, false));
        let out = r.restore_all();
        assert!(!out.accessibility_clean && !out.clean());
        assert!(out.registry_clean && out.machine_clean && out.shell_clean);
        r.settings = Arc::new(Set(order, true, true));
        std::fs::write(r.dir.join(shell_guard::FLAG_FILE), "x").unwrap();
        desktop.with(|state| state.refuse_show = true);
        let out = r.restore_all();
        assert!(!out.shell_clean && !out.clean());
        assert!(r.dir.join(shell_guard::FLAG_FILE).exists());
        desktop.with(|state| state.refuse_show = false);
        assert!(r.restore_all().clean());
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

    struct Machine(Mutex<Option<u32>>);

    impl crate::machine_policy::MachineBackend for Machine {
        fn is_elevated(&self) -> bool {
            true
        }
        fn read(&self) -> Result<crate::machine_policy::PriorValue, String> {
            let value = *self.0.lock().unwrap();
            Ok(crate::machine_policy::PriorValue {
                existed: value.is_some(),
                dword: value,
            })
        }
        fn write(&self, value: u32) -> Result<(), String> {
            *self.0.lock().unwrap() = Some(value);
            Ok(())
        }
        fn delete(&self) -> Result<(), String> {
            *self.0.lock().unwrap() = None;
            Ok(())
        }
    }

    #[test]
    fn watchdog_shell_failure_does_not_skip_machine_restore_and_is_retryable() {
        let directory = temp_dir("watchdog-shell-machine");
        let desktop = FakeDesktop::new();
        desktop.with(|state| {
            state.taskbars = vec![(500, false)];
            state.refuse_show = true;
        });
        let machine = Arc::new(Machine(Mutex::new(Some(9))));
        let policy = crate::machine_policy::MachinePolicy::new(
            directory.clone(),
            machine.clone(),
            crate::events::null_log(),
        );
        assert!(policy.apply());
        std::fs::write(directory.join(shell_guard::FLAG_FILE), "x").unwrap();
        assert!(!restore_shell_and_machine(
            &directory,
            &desktop,
            &policy,
            &|_, _| {}
        ));
        assert_eq!(*machine.0.lock().unwrap(), Some(9));
        assert!(!directory.join(crate::machine_policy::FILE_NAME).exists());
        assert!(directory.join(shell_guard::FLAG_FILE).exists());
        desktop.with(|state| state.refuse_show = false);
        assert!(restore_shell_and_machine(
            &directory,
            &desktop,
            &policy,
            &|_, _| {}
        ));
        assert!(desktop.with(|state| state.taskbars[0].1));
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn watchdog_machine_corruption_does_not_skip_shell_or_discard_evidence() {
        let directory = temp_dir("watchdog-corrupt-machine");
        let desktop = FakeDesktop::new();
        desktop.with(|state| state.taskbars = vec![(500, false)]);
        let machine = Arc::new(Machine(Mutex::new(Some(1))));
        let policy = crate::machine_policy::MachinePolicy::new(
            directory.clone(),
            machine.clone(),
            crate::events::null_log(),
        );
        let journal = directory.join(crate::machine_policy::FILE_NAME);
        std::fs::write(&journal, b"corrupt").unwrap();
        std::fs::write(directory.join(shell_guard::FLAG_FILE), "x").unwrap();
        assert!(!restore_shell_and_machine(
            &directory,
            &desktop,
            &policy,
            &|_, _| {}
        ));
        assert!(desktop.with(|state| state.taskbars[0].1));
        assert_eq!(std::fs::read(&journal).unwrap(), b"corrupt");
        assert_eq!(*machine.0.lock().unwrap(), Some(1));
        let _ = std::fs::remove_dir_all(directory);
    }
}
