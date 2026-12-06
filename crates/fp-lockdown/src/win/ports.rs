//! Assembles the Windows [`Ports`] for [`crate::lockdown::Lockdown`].
//!
//! Everything that touches Win32 is built here. Four ports decide policy rather than touch the OS
//! and are supplied by the caller, because they belong to fp-core / fp-windows modules that are
//! owned elsewhere: the lock surface (the shell's window), the process host, the process rules and
//! the system probe plus check engine.

use crate::events::LogSink;
use crate::lockdown::Ports;
use crate::machine_policy::MachinePolicy;
use crate::ports::{
    AccessibilityLauncherHost, LockSurface, MonotonicClock, ProcessHost, ProcessRules, SystemProbe,
};
use crate::settings::{AccessibilityKeys, Settings};
use crate::win::{
    accessibility::WindowsAccessibilityLauncher,
    capture::WindowsCapture,
    clipboard::WindowsClipboard,
    desktop_host::WindowsDesktopHost,
    input_language::WindowsInputLanguage,
    keyboard::WindowsKeyboardFactory,
    mouse::WindowsMouseFactory,
    registry_policy::WindowsRegistryPolicy,
    settings::{WindowsExamDesktopLink, WindowsHotkeyJournal, WindowsMachineBackend},
};
use fp_windows::{accessibility::WindowsAccessibility, runtime::LeaseIdentity};
use std::{
    path::PathBuf,
    sync::{Arc, atomic::AtomicU64},
};

/// The ports the Windows layer cannot build by itself.
pub struct External {
    pub surface: Arc<dyn LockSurface>,
    pub procs: Arc<dyn ProcessHost>,
    pub rules: Arc<dyn ProcessRules>,
    pub probe: Arc<dyn SystemProbe>,
}

pub struct WindowsSetup {
    /// `%LOCALAPPDATA%\FairPlay` (journals shared with the watchdog).
    pub state_dir: PathBuf,
    /// The policy journal file (inside `state_dir`).
    pub policy_journal: PathBuf,
    /// The identity of the application lease the process holds for its whole life
    /// (`ApplicationLease::identity`). Plain data, so any thread may use it.
    pub lease: LeaseIdentity,
    pub log: LogSink,
}

/// Why the Windows ports could not be built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupError {
    /// The accessibility journal could not be opened in `state_dir` (not the lease's folder).
    AccessibilityJournal(fp_core::accessibility::Error),
}

/// Build every Windows port. Call on the thread that will run the lock surface's message loop,
/// after the process is on the desktop it will run on (the desktop host detects it).
pub fn windows_ports(external: External, setup: WindowsSetup) -> Result<Ports, SetupError> {
    let log_one = |log: &LogSink, category: &'static str| {
        let log = log.clone();
        move |message: &str| log(category, message)
    };
    // One generation counter: the policy journal and the hotkey journal are bound to the same
    // generation, the one the watchdog is told about.
    let generation = Arc::new(AtomicU64::new(0));
    let hotkeys =
        WindowsAccessibility::open_with_identity(setup.state_dir.clone(), setup.lease.clone())
            .map_err(SetupError::AccessibilityJournal)?;
    let settings = Settings {
        keys: AccessibilityKeys::new(
            Arc::new(WindowsHotkeyJournal(hotkeys)),
            generation.clone(),
            setup.log.clone(),
        ),
        machine: MachinePolicy::new(
            setup.state_dir.clone(),
            Arc::new(WindowsMachineBackend),
            setup.log.clone(),
        ),
    };
    let accessibility: Arc<dyn AccessibilityLauncherHost> = Arc::new(
        WindowsAccessibilityLauncher::new(log_one(&setup.log, "lock")),
    );
    Ok(Ports {
        surface: external.surface,
        desktop: Arc::new(WindowsDesktopHost::detect()),
        procs: external.procs,
        rules: external.rules,
        clock: Arc::new(MonotonicClock),
        probe: external.probe,
        keyboard: Arc::new(WindowsKeyboardFactory),
        mouse: Arc::new(WindowsMouseFactory),
        clipboard: Arc::new(WindowsClipboard),
        capture: Arc::new(WindowsCapture),
        input_language: Arc::new(WindowsInputLanguage::new(log_one(&setup.log, "lock"))),
        accessibility,
        registry: Arc::new(WindowsRegistryPolicy::new(
            setup.lease,
            setup.policy_journal,
            generation,
        )),
        settings: Arc::new(settings),
        exam_desktop: Arc::new(WindowsExamDesktopLink),
    })
}

pub fn restore_shell_and_machine(lease: &fp_windows::runtime::ApplicationLease) -> bool {
    let log = crate::events::null_log();
    let desktop = WindowsDesktopHost::detect();
    let machine = MachinePolicy::new(
        lease.directory().to_path_buf(),
        Arc::new(WindowsMachineBackend),
        log.clone(),
    );
    crate::restore::restore_shell_and_machine(lease.directory(), &desktop, &machine, &*log)
}

pub fn restore_all(
    lease: &fp_windows::runtime::ApplicationLease,
) -> Result<crate::restore::RestoreOutcome, SetupError> {
    let log = crate::events::null_log();
    let generation = Arc::new(AtomicU64::new(0));
    let hotkeys = WindowsAccessibility::open(lease.directory().to_owned(), lease)
        .map_err(SetupError::AccessibilityJournal)?;
    let settings = Settings {
        keys: AccessibilityKeys::new(
            Arc::new(WindowsHotkeyJournal(hotkeys)),
            generation.clone(),
            log.clone(),
        ),
        machine: MachinePolicy::new(
            lease.directory().to_owned(),
            Arc::new(WindowsMachineBackend),
            log.clone(),
        ),
    };
    Ok(crate::restore::Restorer {
        dir: lease.directory().to_owned(),
        desktop: Arc::new(WindowsDesktopHost::detect()),
        settings: Arc::new(settings),
        registry: Arc::new(WindowsRegistryPolicy::new(
            lease.identity(),
            lease.directory().join(fp_windows::watchdog::JOURNAL_FILE),
            generation,
        )),
        log,
    }
    .restore_all())
}
