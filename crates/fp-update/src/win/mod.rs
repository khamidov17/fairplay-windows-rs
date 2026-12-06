//! Windows adapters: registry, shortcuts, known folders, protected folders, processes, the pinned download transport.
#![allow(unsafe_code)]

pub mod development_source;
pub mod known;
pub mod process;
pub mod public_source;
pub mod registry;
pub mod secure_dir;
pub mod setup;
pub mod shortcuts;
pub mod transport;

use crate::apply::{MarkerActivity, Outcome, ParentWaiter, Services};
use crate::download::ThreadSleeper;
use crate::hooks;
use crate::migration;
use crate::paths::Layout;

pub fn layout() -> std::io::Result<Layout> {
    Ok(Layout::new(known::known_folders()?))
}

pub fn refresh_committed_registration(layout: &Layout) -> crate::error::Result<()> {
    refresh_registration_with(layout, &mut registry::WinRegistry::new())
}

fn refresh_registration_with(
    layout: &Layout,
    registry: &mut dyn crate::registry_plan::Registry,
) -> crate::error::Result<()> {
    let Some(journal) = crate::apply::Journal::load(layout)? else {
        return Ok(());
    };
    let version = match journal.state {
        crate::apply::State::Confirmed => journal.to,
        crate::apply::State::RolledBack => journal.from,
        _ => return Ok(()),
    };
    if registry.has_value(crate::registry_plan::UNINSTALL_KEY, Some("DisplayName"))? {
        registry.set(
            crate::registry_plan::UNINSTALL_KEY,
            Some("DisplayVersion"),
            &crate::registry_plan::Value::Str(version),
        )?;
        registry.flush()?;
    }
    Ok(())
}

/// First thing in the shell's `main`: when the command line is the updater helper's, do its work and return the exit
/// code (0 = applied or nothing to do, 1 = rolled back or failed, 2 = could not even start).
pub fn run_helper_if_requested(args: &[String]) -> Option<i32> {
    let mode = crate::helper::parse(args)?;
    let Ok(layout) = layout() else { return Some(2) };
    let launcher = process::WinLauncher;
    let waiter = process::WinWaiter;
    let wait_pid = match mode {
        crate::helper::Mode::Apply { wait_pid }
        | crate::helper::Mode::Rollback { wait_pid }
        | crate::helper::Mode::Recover { wait_pid } => wait_pid,
    };
    if wait_pid != 0 && !waiter.wait_exit(wait_pid, crate::apply::PARENT_EXIT_TIMEOUT) {
        return Some(1);
    }
    if !process::wait_for_desktop_host(std::time::Duration::from_secs(10)) {
        return Some(1);
    }
    let Ok(_gate) = fp_windows::lock_marker::OperationGuard::acquire(&layout.data_dir()) else {
        return Some(1);
    };
    let activity = MarkerActivity {
        data_dir: layout.data_dir(),
    };
    let services = Services {
        launcher: &launcher,
        waiter: &waiter,
        activity: &activity,
        sleeper: &ThreadSleeper,
    };
    let result = crate::helper::run(&layout, &services, args)?;
    if result.is_ok() && refresh_committed_registration(&layout).is_err() {
        return Some(1);
    }
    Some(match result {
        Ok(
            Outcome::Applied { .. }
            | Outcome::Nothing
            | Outcome::RefusedLocked
            | Outcome::ParentStillRunning,
        ) => 0,
        Ok(Outcome::RolledBack { .. }) | Err(_) => 1,
    })
}

/// Velopack hooks (`--veloapp-updated` ...). `Some(exit code)` = it was a hook, exit now (Velopack waits ~30 s).
pub fn run_velopack_hook_if_requested(args: &[String]) -> Option<i32> {
    let hook = hooks::parse(args)?;
    let version = match &hook {
        hooks::Hook::Install(v)
        | hooks::Hook::Updated(v)
        | hooks::Hook::Obsolete(v)
        | hooks::Hook::Uninstall(v) => v.clone(),
    };
    let Ok(layout) = layout() else { return Some(1) };
    let mut registry = registry::WinRegistry::new();
    let shortcuts = shortcuts::ShellShortcuts;
    Some(
        match migration::run_hook(
            &layout,
            hooks::work(&hook),
            &version,
            &mut registry,
            &shortcuts,
        ) {
            Ok(()) => 0,
            Err(_) => 1,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry_plan::{MemoryRegistry, Registry, UNINSTALL_KEY, Value};

    #[test]
    fn committed_metadata_preserves_velopack_ownership_and_ignores_pending_updates() {
        let temp = crate::testutil::TempDir::new("registration-update");
        let layout = crate::paths::test_layout(temp.path());
        let mut registry = MemoryRegistry::default();
        registry
            .set(
                UNINSTALL_KEY,
                Some("DisplayName"),
                &Value::Str("FairPlay".into()),
            )
            .unwrap();
        registry
            .set(
                UNINSTALL_KEY,
                Some("UninstallString"),
                &Value::Str("original Velopack command".into()),
            )
            .unwrap();
        let mut journal = crate::apply::Journal {
            state: crate::apply::State::Confirmed,
            from: "0.9.0".into(),
            to: "0.9.2".into(),
            starts: 1,
            updated: 1,
            reason: None,
        };
        journal.write(&layout).unwrap();
        refresh_registration_with(&layout, &mut registry).unwrap();
        refresh_registration_with(&layout, &mut registry).unwrap();
        assert_eq!(
            registry
                .get_string(UNINSTALL_KEY, Some("DisplayVersion"))
                .unwrap()
                .as_deref(),
            Some("0.9.2")
        );
        assert_eq!(
            registry
                .get_string(UNINSTALL_KEY, Some("UninstallString"))
                .unwrap()
                .as_deref(),
            Some("original Velopack command")
        );
        journal.state = crate::apply::State::Swapped;
        journal.to = "0.9.3".into();
        journal.write(&layout).unwrap();
        refresh_registration_with(&layout, &mut registry).unwrap();
        assert_eq!(
            registry
                .get_string(UNINSTALL_KEY, Some("DisplayVersion"))
                .unwrap()
                .as_deref(),
            Some("0.9.2")
        );
        journal.state = crate::apply::State::RolledBack;
        journal.write(&layout).unwrap();
        refresh_registration_with(&layout, &mut registry).unwrap();
        assert_eq!(
            registry
                .get_string(UNINSTALL_KEY, Some("DisplayVersion"))
                .unwrap()
                .as_deref(),
            Some("0.9.0")
        );
    }
}
