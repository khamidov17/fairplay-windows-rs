//! Where everything lives. Same folders as the C# Velopack install, so an install, an update and a migration all
//! work in place and the per-user data is never inside a folder that is replaced.
//!
//! ```text
//! %LocalAppData%\FairPlay.Exam\            install root (Velopack's pack id)
//!     current\FairPlay.Shell.exe           the running version (Velopack uses the same folder)
//!     previous\                            kept only between "swapped" and "confirmed healthy"
//!     staging\<version>\app\ + manifest    verified, not yet applied (owner-only ACL)
//!     updater\FairPlay.Shell.exe           copy of the app that performs the swap while current\ is replaced
//!     Uninstall.exe                        the setup stub (uninstall + repair)
//!     update-journal.json                  apply / rollback state machine
//!     Update.exe, packages\                only in a copy that came from a Velopack install
//! %LocalAppData%\FairPlay\                 per-user DATA, never touched by install, update or uninstall
//! ```

use std::path::{Path, PathBuf};

pub const PACK_ID: &str = "FairPlay.Exam";
pub const PRODUCT_NAME: &str = "FairPlay";
pub const PUBLISHER: &str = "FairPlay";
pub const MAIN_EXE: &str = "FairPlay.Shell.exe";
pub const WATCHDOG_EXE: &str = "FairPlay.Watchdog.exe";
pub const UNINSTALLER_EXE: &str = "Uninstall.exe";
pub const VELOPACK_UPDATE_EXE: &str = "Update.exe";
pub const DATA_FOLDER: &str = "FairPlay";
pub const LOCK_MARKER: &str = "locked.marker";
pub const PRELOCK_MARKER: &str = "prelock.marker";
pub const ACTIVE_EXAM_MARKER: &str = "exam-active.marker";
pub const URL_SCHEME: &str = "fairplay";

pub fn valid_version_component(version: &str) -> bool {
    if version.is_empty() || version.len() > 128 || version.trim() != version {
        return false;
    }
    let (base, metadata) = version
        .split_once('+')
        .map_or((version, None), |(base, tail)| (base, Some(tail)));
    let (numeric, prerelease) = base
        .split_once('-')
        .map_or((base, None), |(base, tail)| (base, Some(tail)));
    let parts: Vec<_> = numeric.split('.').collect();
    (3..=4).contains(&parts.len())
        && parts.iter().all(|part| {
            !part.is_empty()
                && part.bytes().all(|byte| byte.is_ascii_digit())
                && part.parse::<i32>().is_ok()
        })
        && [metadata, prerelease].into_iter().flatten().all(|tail| {
            tail.split('.').all(|label| {
                !label.is_empty()
                    && label
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            })
        })
}

/// Folders Windows reports for the current user. Real code asks `SHGetKnownFolderPath`; tests pass temp folders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownFolders {
    pub local_app_data: PathBuf,
    /// `%AppData%\Microsoft\Windows\Start Menu\Programs`
    pub start_menu_programs: PathBuf,
    pub desktop: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    folders: KnownFolders,
}

impl Layout {
    pub fn new(folders: KnownFolders) -> Self {
        Self { folders }
    }

    pub fn folders(&self) -> &KnownFolders {
        &self.folders
    }

    pub fn root(&self) -> PathBuf {
        self.folders.local_app_data.join(PACK_ID)
    }
    pub fn current(&self) -> PathBuf {
        self.root().join("current")
    }
    pub fn previous(&self) -> PathBuf {
        self.root().join("previous")
    }
    pub fn staging(&self) -> PathBuf {
        self.root().join("staging")
    }
    pub fn staged(&self, version: &str) -> PathBuf {
        self.staging().join(version)
    }
    pub fn helper_dir(&self) -> PathBuf {
        self.root().join("updater")
    }
    pub fn journal(&self) -> PathBuf {
        self.root().join("update-journal.json")
    }
    pub fn health_file(&self) -> PathBuf {
        self.root().join("health.ok")
    }
    pub fn main_exe(&self) -> PathBuf {
        self.current().join(MAIN_EXE)
    }
    pub fn uninstaller(&self) -> PathBuf {
        self.root().join(UNINSTALLER_EXE)
    }
    pub fn velopack_update_exe(&self) -> PathBuf {
        self.root().join(VELOPACK_UPDATE_EXE)
    }
    /// `%LocalAppData%\FairPlay`: lock state, markers, logs, cache. Never removed by this crate.
    pub fn data_dir(&self) -> PathBuf {
        self.folders.local_app_data.join(DATA_FOLDER)
    }
    pub fn update_cache(&self) -> PathBuf {
        self.data_dir().join("update-answer.json")
    }
    pub fn update_state(&self) -> PathBuf {
        self.data_dir().join("update-state.json")
    }
    pub fn start_menu_shortcut(&self) -> PathBuf {
        self.folders
            .start_menu_programs
            .join(format!("{PRODUCT_NAME}.lnk"))
    }
    pub fn desktop_shortcut(&self) -> PathBuf {
        self.folders.desktop.join(format!("{PRODUCT_NAME}.lnk"))
    }
}

/// What is installed under the root right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallKind {
    None,
    /// This crate's layout (a `current\` with the main exe and no Velopack `Update.exe`).
    Native,
    /// A C# install made by Velopack: `Update.exe` next to `current\`.
    Velopack,
    /// The root exists but has no usable `current\FairPlay.Shell.exe` (half-removed or interrupted).
    Broken,
}

pub fn detect_install(layout: &Layout) -> InstallKind {
    let root = layout.root();
    if !root.is_dir() {
        return InstallKind::None;
    }
    if !layout.main_exe().is_file() {
        return InstallKind::Broken;
    }
    if layout.velopack_update_exe().is_file() {
        InstallKind::Velopack
    } else {
        InstallKind::Native
    }
}

/// Is `path` inside `parent` (component-wise, case-insensitive like NTFS)? No filesystem access.
pub fn is_inside(path: &Path, parent: &Path) -> bool {
    let lower = |p: &Path| -> Vec<String> {
        p.components()
            .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
            .collect()
    };
    let (p, q) = (lower(path), lower(parent));
    p.len() >= q.len() && p[..q.len()] == q[..]
}

#[cfg(test)]
pub(crate) fn test_layout(base: &Path) -> Layout {
    Layout::new(KnownFolders {
        local_app_data: base.join("Local"),
        start_menu_programs: base.join("Programs"),
        desktop: base.join("Desktop"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use std::fs;

    #[test]
    fn versions_used_as_directories_are_single_safe_components() {
        for value in ["0.0.0", "0.9.1", "1.2.3.4", "1.2.3-beta.1+build-12"] {
            assert!(valid_version_component(value), "{value}");
        }
        for value in [
            "",
            " 1.2.3",
            "1.2.3 ",
            "v1.2.3",
            "1.2",
            "1.2.3-..",
            "1.2.3-a/../../outside",
            "1.2.3+../../outside",
            "1.2.3-a\\..\\outside",
            "1.2.3:stream",
            "1.2.3-",
            "1.2.3+",
            "1.2.3-a.",
            "1.2.3+abc+def",
            "2147483648.0.0",
            "1.2.3\0",
        ] {
            assert!(!valid_version_component(value), "{value}");
        }
    }

    #[test]
    fn layout_matches_velopack_folders() {
        let t = TempDir::new("paths");
        let l = test_layout(t.path());
        assert_eq!(l.root(), t.path().join("Local").join("FairPlay.Exam"));
        assert_eq!(
            l.main_exe(),
            l.root().join("current").join("FairPlay.Shell.exe")
        );
        assert_eq!(l.data_dir(), t.path().join("Local").join("FairPlay"));
        assert_ne!(l.data_dir(), l.root());
        assert!(!is_inside(&l.data_dir(), &l.root()));
        assert!(is_inside(&l.current(), &l.root()));
    }

    #[test]
    fn detects_install_kinds() {
        let t = TempDir::new("kind");
        let l = test_layout(t.path());
        assert_eq!(detect_install(&l), InstallKind::None);
        fs::create_dir_all(l.current()).unwrap();
        assert_eq!(detect_install(&l), InstallKind::Broken);
        fs::write(l.main_exe(), b"x").unwrap();
        assert_eq!(detect_install(&l), InstallKind::Native);
        fs::write(l.velopack_update_exe(), b"x").unwrap();
        assert_eq!(detect_install(&l), InstallKind::Velopack);
    }

    #[test]
    fn inside_is_case_insensitive() {
        assert!(is_inside(
            Path::new("C:/Users/A/AppData/Local/FAIRPLAY.exam/current"),
            Path::new("c:/users/a/appdata/local/FairPlay.Exam")
        ));
        assert!(!is_inside(
            Path::new("C:/Users/A/AppData/Local/FairPlay.Exam2"),
            Path::new("C:/Users/A/AppData/Local/FairPlay.Exam")
        ));
    }
}
