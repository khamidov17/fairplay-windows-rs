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
    AccessibilityLauncherHost, CheckEngine, LockSurface, MonotonicClock, ProcessHost, ProcessRules,
    SystemProbe,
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
    settings::{WindowsExamDesktopLink, WindowsHotkeys, WindowsMachineBackend},
};
use fp_windows::runtime::ApplicationLease;
use std::{path::PathBuf, sync::Arc};

/// The ports the Windows layer cannot build by itself.
pub struct External {
    pub surface: Arc<dyn LockSurface>,
    pub procs: Arc<dyn ProcessHost>,
    pub rules: Arc<dyn ProcessRules>,
    pub probe: Arc<dyn SystemProbe>,
    pub checks: Arc<dyn CheckEngine>,
}

pub struct WindowsSetup {
    /// `%LOCALAPPDATA%\FairPlay` (journals shared with the watchdog).
    pub state_dir: PathBuf,
    /// The policy journal file (inside `state_dir`).
    pub policy_journal: PathBuf,
    /// The application lease for the whole life of the process.
    pub lease: &'static ApplicationLease,
    pub log: LogSink,
}

/// Build every Windows port. Call on the thread that will run the lock surface's message loop,
/// after the process is on the desktop it will run on (the desktop host detects it).
pub fn windows_ports(external: External, setup: WindowsSetup) -> Ports {
    let log_one = |log: &LogSink, category: &'static str| {
        let log = log.clone();
        move |message: &str| log(category, message)
    };
    let settings = Settings {
        keys: AccessibilityKeys::new(
            setup.state_dir.clone(),
            Arc::new(WindowsHotkeys),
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
    Ports {
        surface: external.surface,
        desktop: Arc::new(WindowsDesktopHost::detect()),
        procs: external.procs,
        rules: external.rules,
        clock: Arc::new(MonotonicClock),
        probe: external.probe,
        checks: external.checks,
        keyboard: Arc::new(WindowsKeyboardFactory),
        mouse: Arc::new(WindowsMouseFactory),
        clipboard: Arc::new(WindowsClipboard),
        capture: Arc::new(WindowsCapture),
        input_language: Arc::new(WindowsInputLanguage::new(log_one(&setup.log, "lock"))),
        accessibility,
        registry: Arc::new(WindowsRegistryPolicy::new(
            setup.lease,
            setup.policy_journal,
        )),
        settings: Arc::new(settings),
        exam_desktop: Arc::new(WindowsExamDesktopLink),
    }
}
