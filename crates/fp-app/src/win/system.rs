//! `SystemHost`: facts about this PC.

use super::sys;
use crate::ports::{DisplayFacts, SystemHost, SystemProcessIdentity};
use fp_update::win::registry::WinHiveReader;
use fp_windows::system_checks;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

pub struct WinSystem;

impl WinSystem {
    pub fn new() -> Self {
        Self
    }
}

impl Default for WinSystem {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemHost for WinSystem {
    fn webview2_present(&self) -> bool {
        fp_update::webview2::runtime_version(&WinHiveReader).is_some()
    }

    fn battery_percent(&self) -> Option<u8> {
        sys::battery_percent()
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
