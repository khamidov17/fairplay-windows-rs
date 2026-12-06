//! `SystemHost`: facts about this PC.

use super::sys;
use crate::ports::{DeviceDiagnostics, DisplayFacts, SystemHost, SystemProcessIdentity};
use fp_update::win::registry::WinHiveReader;
use fp_windows::system_checks;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

pub struct WinSystem {
    cancelled: AtomicBool,
}

impl WinSystem {
    pub fn new() -> Self {
        Self {
            cancelled: AtomicBool::new(false),
        }
    }
}

impl Default for WinSystem {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemHost for WinSystem {
    fn local_day(&self) -> Option<String> {
        sys::local_day()
    }
    fn network_snapshot(&self) -> Result<fp_core::network::NetworkSnapshot, String> {
        let adapters = fp_windows::network::read_adapters().map_err(|error| error.to_string())?;
        fp_core::network::NetworkSnapshot::from_adapters(&adapters)
            .map_err(|_| "Invalid adapter snapshot".into())
    }

    fn cancel_diagnostics(&self) {
        self.cancelled.store(true, Ordering::Release);
    }
    fn diagnostics(&self) -> DeviceDiagnostics {
        DeviceDiagnostics {
            windows: sys::windows_version(),
            vm: system_checks::virtual_machine().map_err(|error| error.to_string()),
            ime: fp_windows::process_observation::snapshot_processes()
                .ok()
                .and_then(|rows| {
                    rows.into_iter()
                        .map(|row| row.executable_name)
                        .find(|name| fp_core::process_policy::is_third_party_ime(name))
                }),
            vpn: sys::active_vpn(),
            free_bytes: fp_update::win::known::known_folders()
                .ok()
                .and_then(|folders| sys::free_bytes(&folders.local_app_data)),
            plugged: sys::plugged_in(),
            machine_policy: sys::machine_policy(),
        }
    }

    fn exam_screen_test(&self) -> Option<(bool, String)> {
        use fp_update::apply::ExamActivity;
        if self.cancelled.load(Ordering::Acquire) {
            return None;
        }
        let directory = match super::data_dir() {
            Ok(directory) => directory,
            Err(error) => return Some((false, error.to_string())),
        };
        let Ok(_operation) = fp_windows::lock_marker::OperationGuard::acquire(&directory) else {
            return None;
        };
        if (fp_update::apply::MarkerActivity {
            data_dir: directory,
        })
        .context()
        .locked
        {
            return None;
        }
        match std::env::current_exe()
            .ok()
            .and_then(|exe| exe.into_os_string().into_string().ok())
        {
            Some(exe) => Some(fp_lockdown::win::exam_desktop::self_test_cancellable(
                &exe,
                std::time::Duration::from_secs(45),
                &|| self.cancelled.load(Ordering::Acquire),
            )),
            None => Some((false, "The application path is unavailable.".into())),
        }
    }
    fn webview2_present(&self) -> bool {
        fp_update::webview2::runtime_version(&WinHiveReader).is_some()
    }

    fn battery_reading(&self) -> Option<fp_core::battery::Reading> {
        sys::battery_reading()
    }

    fn displays(&self) -> DisplayFacts {
        let observed = system_checks::displays();
        // An unreadable fact is reported the blocking way, never as "fine".
        DisplayFacts {
            count: observed.count.map(|n| n as usize).unwrap_or(2),
            mirrored: observed.mirrored.unwrap_or(true),
            remote: observed.remote,
            console: system_checks::on_console_session().unwrap_or(false),
        }
    }

    fn downloads_folder(&self) -> PathBuf {
        std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(std::env::temp_dir)
            .join("Downloads")
    }

    fn is_junction(&self, path: &Path) -> bool {
        // Any reparse point (junction, symlink, mount point) on the folder or one of its parents counts; an
        // unreadable component is treated as one.
        path.ancestors()
            .filter(|ancestor| ancestor.parent().is_some())
            .any(|ancestor| match std::fs::symlink_metadata(ancestor) {
                Ok(meta) => meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0,
                Err(error) => error.kind() != std::io::ErrorKind::NotFound,
            })
    }

    fn boot_session(&self) -> Option<String> {
        fp_windows::runtime::boot_session()
    }

    fn process_identity(&self) -> Option<SystemProcessIdentity> {
        let identity = fp_windows::runtime::ProcessWatch::current()
            .ok()?
            .identity();
        Some(SystemProcessIdentity {
            pid: identity.pid(),
            creation_ticks: identity.legacy_ticks()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_readiness_reads_facts_without_starting_an_exam_or_preview() {
        let system = WinSystem::new();
        let facts = system.diagnostics();
        assert!(
            facts
                .windows
                .is_some_and(|(major, build)| major >= 10 && build > 0)
        );
        assert!(facts.free_bytes.is_some());
        assert!(facts.machine_policy.starts_with("fus="));
        assert!(facts.machine_policy.contains(",rdp="));
        if let Some(percent) = system.battery_percent() {
            assert!(percent <= 100);
        }
    }

    #[test]
    fn cancelled_diagnostics_cannot_start_a_hidden_child() {
        let system = WinSystem::new();
        system.cancel_diagnostics();
        assert_eq!(system.exam_screen_test(), None);
    }
}
