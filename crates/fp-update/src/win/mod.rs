//! Windows adapters: registry, shortcuts, known folders, protected folders, processes, the pinned download transport.
#![allow(unsafe_code)]

pub mod known;
pub mod process;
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
    Some(match crate::helper::run(&layout, &services, args)? {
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
