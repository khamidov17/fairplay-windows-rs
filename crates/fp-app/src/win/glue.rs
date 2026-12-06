//! The four lockdown ports that are policy over `fp-core` and observation over `fp-windows` (the lockdown
//! crate leaves them to the app): `ProcessHost`, `ProcessRules`, `SystemProbe` and `CheckEngine`.

use super::sys::{self, Root};
use fp_core::checks;
use fp_core::process_consent::AppAction;
use fp_core::process_policy::{self, AllowedApps};
use fp_lockdown::ports::{
    CheckEngine, CheckFacts, CheckOutcome, CheckReport, DisplayFacts, ProcessEntry, ProcessHost,
    ProcessRules, SystemProbe,
};
use fp_windows::process_observation::{self, SnapshotProcess};
use fp_windows::runtime::{ProcessIdentity, ProcessWatch};
use fp_windows::system_checks::{self, DesktopIdentity};
use std::io::ErrorKind;

// ---- processes ----

pub struct WinProcessHost;

fn identity_of(pid: u32, start_ticks: u64) -> Option<ProcessIdentity> {
    ProcessIdentity::from_legacy_ticks(pid, i64::try_from(start_ticks).ok()?)
}

fn entry_of(row: &SnapshotProcess) -> ProcessEntry {
    let details = process_observation::inspect_process(row).ok();
    let (start_ticks, session_id) = match &details {
        Some(details) => (
            details
                .identity
                .legacy_ticks()
                .and_then(|ticks| u64::try_from(ticks).ok())
                .unwrap_or(0),
            Some(details.session_id),
        ),
        None => (0, None),
    };
    let version = details
        .and_then(|details| details.version.ok().flatten())
        .map(|version| (version.original_name, version.description, version.product));
    let (original_name, description, product) = version.unwrap_or((None, None, None));
    ProcessEntry {
        pid: row.pid,
        parent_pid: row.parent_pid,
        image_name: row.executable_name.clone(),
        name: process_policy::normalize(&row.executable_name),
        start_ticks,
        session_id,
        original_name,
        description,
        product,
    }
}

impl ProcessHost for WinProcessHost {
    fn my_pid(&self) -> u32 {
        std::process::id()
    }

    fn my_session(&self) -> Option<u32> {
        let own = std::process::id();
        let rows = process_observation::snapshot_processes().ok()?;
        let row = rows.iter().find(|row| row.pid == own)?;
        process_observation::inspect_process(row)
            .ok()
            .map(|details| details.session_id)
    }

    fn processes(&self) -> Vec<ProcessEntry> {
        process_observation::snapshot_processes()
            .map(|rows| rows.iter().map(entry_of).collect())
            .unwrap_or_default()
    }

    fn start_ticks(&self, pid: u32) -> u64 {
        ProcessWatch::open(pid)
            .ok()
            .and_then(|watch| watch.identity().legacy_ticks())
            .and_then(|ticks| u64::try_from(ticks).ok())
            .unwrap_or(0)
    }

    fn is_running(&self, pid: u32, start_ticks: u64) -> bool {
        let Some(identity) = identity_of(pid, start_ticks) else {
            return false;
        };
        match ProcessWatch::open_matching(identity) {
            Ok(watch) => !watch.has_exited().unwrap_or(false),
            // gone, or the pid now belongs to another process
            Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::InvalidData | ErrorKind::InvalidInput) => false,
            // unreadable (access denied): it is still there as far as anyone can tell
            Err(_) => true,
        }
    }

    fn ask_to_close(&self, pid: u32, start_ticks: u64) {
        if pid == std::process::id() {
            return;
        }
        let Some(identity) = identity_of(pid, start_ticks) else {
            return;
        };
        if ProcessWatch::open_matching(identity).is_ok() {
            sys::post_close(pid);
        }
    }

    fn terminate(&self, pid: u32, start_ticks: u64) -> bool {
        if pid == std::process::id() {
            return false;
        }
        let Some(identity) = identity_of(pid, start_ticks) else {
            // a process whose start time cannot be read is never ended blindly
            return false;
        };
        matches!(
            sys::terminate(pid, identity.creation_filetime()),
            sys::Terminated::Gone
        )
    }
}

// ---- rules ----

pub struct WinProcessRules;

impl ProcessRules for WinProcessRules {
    fn decide(
        &self,
        name: &str,
        original: Option<&str>,
        has_window: bool,
        teacher_allowed: &[String],
        extra_keep: &[String],
    ) -> AppAction {
        let names = serde_json::Value::Array(
            teacher_allowed
                .iter()
                .map(|name| serde_json::Value::String(name.clone()))
                .collect(),
        );
        let teacher = AllowedApps::from_value(&names);
        let extra: Vec<&str> = extra_keep.iter().map(String::as_str).collect();
        process_policy::decide(name, original, has_window, &teacher, &extra, None)
    }

    fn is_denied(&self, name: &str) -> bool {
        process_policy::is_denied(name)
    }

    fn friendly_name(
        &self,
        process: &str,
        description: Option<&str>,
        product: Option<&str>,
    ) -> String {
        process_policy::friendly_name(process, description, product)
    }
}

// ---- system probe ----

const IFEO: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Image File Execution Options";
const LOCK_SCREEN_TOOLS: [&str; 7] = [
    "utilman.exe",
    "sethc.exe",
    "osk.exe",
    "narrator.exe",
    "magnify.exe",
    "displayswitch.exe",
    "atbroker.exe",
];
const CURSOR_VALUES: [&str; 15] = [
    "Arrow",
    "Help",
    "AppStarting",
    "Wait",
    "Crosshair",
    "IBeam",
    "NWPen",
    "No",
    "SizeNS",
    "SizeWE",
    "SizeNWSE",
    "SizeNESW",
    "SizeAll",
    "UpArrow",
    "Hand",
];

pub struct WinProbe {
    desktop: Option<DesktopIdentity>,
}

impl WinProbe {
    /// Captures the desktop of the calling thread: build it on the thread that shows the exam window.
    pub fn new() -> Self {
        Self {
            desktop: DesktopIdentity::capture_current_thread().ok(),
        }
    }
}

impl Default for WinProbe {
    fn default() -> Self {
        Self::new()
    }
}

fn standard_cursor(path: &str) -> bool {
    let path = path.trim().to_lowercase();
    path.is_empty()
        || path.starts_with("%systemroot%\\cursors\\")
        || path.starts_with("c:\\windows\\cursors\\")
}

impl SystemProbe for WinProbe {
    fn virtual_machine(&self) -> (bool, String) {
        match system_checks::virtual_machine() {
            Ok(Some(detail)) => (true, detail),
            Ok(None) => (false, String::new()),
            // a probe that fails reports the blocking value
            Err(error) => (true, format!("virtual machine check failed: {error}")),
        }
    }

    fn displays(&self) -> DisplayFacts {
        let observed = system_checks::displays();
        DisplayFacts {
            count: observed.count.unwrap_or(2),
            mirrored: observed.mirrored.unwrap_or(true),
            remote: observed.remote,
        }
    }

    fn on_console_session(&self) -> bool {
        system_checks::on_console_session().unwrap_or(false)
    }

    fn third_party_ime(&self) -> Option<String> {
        process_observation::snapshot_processes()
            .ok()?
            .into_iter()
            .map(|row| row.executable_name)
            .find(|name| process_policy::is_third_party_ime(name))
    }

    fn input_desktop_is_ours(&self) -> bool {
        self.desktop
            .as_ref()
            .and_then(|desktop| desktop.is_input_desktop().ok())
            .unwrap_or(false)
    }

    fn accessibility_hijack(&self) -> Option<String> {
        let found: Vec<String> = LOCK_SCREEN_TOOLS
            .iter()
            .filter(|tool| {
                sys::reg_sz(Root::LocalMachine, &format!("{IFEO}\\{tool}"), "Debugger")
                    .is_some_and(|debugger| !debugger.trim().is_empty())
            })
            .map(|tool| (*tool).to_owned())
            .collect();
        (!found.is_empty()).then(|| format!("a debugger is set on {}", found.join(", ")))
    }

    fn custom_cursors(&self) -> Option<String> {
        let custom: Vec<&str> = CURSOR_VALUES
            .iter()
            .copied()
            .filter(|name| {
                sys::reg_sz(Root::CurrentUser, "Control Panel\\Cursors", name)
                    .is_some_and(|path| !standard_cursor(&path))
            })
            .collect();
        (!custom.is_empty()).then(|| format!("custom cursor files for {}", custom.join(", ")))
    }

    fn machine_policy_summary(&self) -> String {
        "the optional machine policy is applied only when FairPlay runs elevated".to_owned()
    }
}

// ---- check engine ----

pub struct WinChecks;

impl CheckEngine for WinChecks {
    fn evaluate(&self, facts: &CheckFacts) -> CheckOutcome {
        let outcome = checks::evaluate(&checks::CheckFacts {
            vm: facts.vm,
            vm_detail: &facts.vm_detail,
            display_count: facts.display_count,
            mirrored: facts.mirrored,
            on_console: facts.on_console,
            hook_healthy: facts.hook_healthy,
            input_ok: facts.input_ok,
            input_detail: &facts.input_detail,
            blocked_processes: &facts.blocked_processes,
            pending_processes: &facts.pending_processes,
            input_desktop_ours: facts.input_desktop_ours,
            separate_desktop: facts.separate_desktop,
            separate_desktop_required: facts.separate_desktop_required,
            elevated: facts.elevated,
        });
        CheckOutcome {
            blocking_text: outcome.blocking_text(),
            can_close: outcome.can_close(),
            reports: outcome
                .reports
                .iter()
                .map(|report| CheckReport {
                    key: report.key.clone(),
                    event_type: report.event_type.to_owned(),
                    detail: report.detail.clone(),
                })
                .collect(),
            summary: outcome.summary,
        }
    }
}
