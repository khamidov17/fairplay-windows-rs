use crate::profile_cleanup::LegacyKind;
use std::fs::{File, OpenOptions};
use std::io;
use std::mem::size_of;
use std::os::windows::{fs::MetadataExt, fs::OpenOptionsExt, io::AsRawHandle};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};
use webview2_com::take_pwstr;
use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
use windows::Win32::Security::{
    DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
    SetKernelObjectSecurity,
};
use windows::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY,
    FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, FileDispositionInfo,
    GetFileInformationByHandle, SetFileInformationByHandle, WRITE_DAC,
};
use windows::Win32::System::Com::CoCreateGuid;
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows::core::w;

const CLEANUP_BUDGET: Duration = Duration::from_secs(5);
/// How long a private profile's delete is retried while a file is still held by a browser helper process. Measured on
/// GitHub windows-latest: three browser runs in two CI runs (48855459049, 48855393252) finished their smoke checks and
/// then failed this delete on the first attempt (sharing violation, os error 32).
const BUSY_FILE_RETRY: Duration = Duration::from_secs(3);
const MAX_CLEANUP_ENTRIES: usize = 16_384;
const MAX_CLEANUP_DEPTH: usize = 32;

/// ERROR_SHARING_VIOLATION or ERROR_LOCK_VIOLATION: another process still has the file open.
fn is_busy(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(32 | 33))
}

fn io_error(error: windows::core::Error) -> io::Error {
    io::Error::other(format!(
        "Windows operation failed: 0x{:08x}",
        error.code().0 as u32
    ))
}

struct Descriptor(PSECURITY_DESCRIPTOR);

impl Drop for Descriptor {
    fn drop(&mut self) {
        unsafe {
            let _ = LocalFree(Some(HLOCAL(self.0.0)));
        }
    }
}

fn private_acl(file: &File) -> io::Result<()> {
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            w!("D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)"),
            1,
            &mut descriptor,
            None,
        )
        .map_err(io_error)?;
        let descriptor = Descriptor(descriptor);
        SetKernelObjectSecurity(
            HANDLE(file.as_raw_handle()),
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            descriptor.0,
        )
        .map_err(io_error)
    }
}

fn open_owned_path(
    path: &Path,
    directory: bool,
    removable: bool,
    secure: bool,
) -> io::Result<File> {
    let mut access = FILE_READ_ATTRIBUTES.0;
    if directory {
        access |= FILE_LIST_DIRECTORY.0;
    }
    if removable {
        access |= DELETE.0;
    }
    if secure {
        access |= WRITE_DAC.0;
    }
    let file = OpenOptions::new()
        .read(true)
        .access_mode(access)
        .share_mode(FILE_SHARE_READ.0 | if directory { FILE_SHARE_WRITE.0 } else { 0 })
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    let metadata = file.metadata()?;
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
        || metadata.is_dir() != directory
    {
        return Err(io::Error::other("Unsafe browser profile path"));
    }
    if secure {
        private_acl(&file)?;
    }
    Ok(file)
}

fn directory_identity(file: &File) -> io::Result<(u32, u64)> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe {
        GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info).map_err(io_error)?;
    }
    Ok((
        info.dwVolumeSerialNumber,
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    ))
}

fn reopen_cleanup_directory(path: &Path, identity: (u32, u64)) -> io::Result<File> {
    let directory = open_owned_path(path, true, true, false)?;
    if directory_identity(&directory)? != identity {
        return Err(io::Error::other("Browser profile changed before cleanup"));
    }
    Ok(directory)
}

fn mark_delete(file: &File) -> io::Result<()> {
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    unsafe {
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            FileDispositionInfo,
            std::ptr::from_ref(&disposition).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
        .map_err(io_error)?;
    }
    Ok(())
}

fn clear_directory(
    path: &Path,
    deadline: Instant,
    remaining: &mut usize,
    depth: usize,
) -> io::Result<()> {
    if depth > MAX_CLEANUP_DEPTH {
        return Err(io::Error::other("Browser profile exceeds cleanup depth"));
    }
    for entry in std::fs::read_dir(path)? {
        if Instant::now() >= deadline || *remaining == 0 {
            return Err(io::Error::other("Browser profile exceeds cleanup budget"));
        }
        *remaining -= 1;
        let path = entry?.path();
        let metadata = std::fs::symlink_metadata(&path)?;
        let directory = metadata.is_dir();
        let file = open_owned_path(&path, directory, true, false)?;
        if directory {
            clear_directory(&path, deadline, remaining, depth + 1)?;
        }
        mark_delete(&file)?;
    }
    Ok(())
}

#[derive(Default, Debug)]
struct CleanupReport {
    removed: usize,
    retained: usize,
}

struct CleanupBudget {
    deadline: Instant,
    remaining: usize,
}

impl CleanupBudget {
    fn exhausted(&self) -> bool {
        Instant::now() >= self.deadline || self.remaining == 0
    }
}

fn hold_legacy_children(
    path: &Path,
    budget: &mut CleanupBudget,
    depth: usize,
    held: &mut Vec<File>,
) -> io::Result<()> {
    if depth > MAX_CLEANUP_DEPTH {
        return Err(io::Error::other("Legacy profile exceeds cleanup depth"));
    }
    for entry in std::fs::read_dir(path)? {
        if budget.exhausted() {
            return Err(io::Error::other("Legacy profile cleanup budget expired"));
        }
        budget.remaining -= 1;
        let path = entry?.path();
        let directory = std::fs::symlink_metadata(&path)?.is_dir();
        let file = open_owned_path(&path, directory, true, false)?;
        if directory {
            hold_legacy_children(&path, budget, depth + 1, held)?;
        }
        held.push(file);
    }
    Ok(())
}

fn sweep_legacy(
    parent: &Path,
    kind: LegacyKind,
    budget: &mut CleanupBudget,
    report: &mut CleanupReport,
) -> io::Result<()> {
    if budget.exhausted() {
        return Err(io::Error::other("Legacy profile cleanup budget expired"));
    }
    let _parent = open_owned_path(parent, true, false, false)?;
    for entry in std::fs::read_dir(parent)? {
        if budget.exhausted() {
            return Err(io::Error::other("Legacy profile cleanup budget expired"));
        }
        budget.remaining -= 1;
        let entry = entry?;
        if !entry
            .file_name()
            .to_str()
            .is_some_and(|name| kind.owns(name))
        {
            continue;
        }
        let path = entry.path();
        let removed = (|| -> io::Result<()> {
            let directory = open_owned_path(&path, true, true, false)?;
            let mut held = Vec::new();
            hold_legacy_children(&path, budget, 0, &mut held)?;
            for file in held {
                if Instant::now() >= budget.deadline {
                    return Err(io::Error::other("Legacy profile cleanup budget expired"));
                }
                mark_delete(&file)?;
            }
            if Instant::now() >= budget.deadline {
                return Err(io::Error::other("Legacy profile cleanup budget expired"));
            }
            mark_delete(&directory)
        })();
        if removed.is_ok() {
            report.removed += 1;
        } else {
            report.retained += 1;
        }
    }
    Ok(())
}

pub struct Profile {
    path: PathBuf,
    directory: Option<File>,
    _parents: Vec<File>,
    cleanup_allowed: bool,
    cleanup_identity: Option<(u32, u64)>,
    persistent: bool,
    ownership: Option<File>,
    ledger: std::rc::Rc<crate::private_profiles::Ledger>,
}

impl Profile {
    pub fn new() -> io::Result<Self> {
        Self::in_folder("FairPlayRustDevelopment")
    }

    pub fn in_folder(app_folder: &str) -> io::Result<Self> {
        let local = unsafe {
            take_pwstr(
                SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_DEFAULT, None)
                    .map_err(io_error)?,
            )
        };
        let local = PathBuf::from(local);
        if !local.is_absolute() {
            return Err(io::Error::other("Browser profile root is not absolute"));
        }
        let mut parents = Vec::new();
        for ancestor in local.ancestors().collect::<Vec<_>>().into_iter().rev() {
            parents.push(open_owned_path(ancestor, true, false, false)?);
        }
        let mut root = local;
        for segment in [app_folder, "Profiles"] {
            root.push(segment);
            match std::fs::create_dir(&root) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
            parents.push(open_owned_path(&root, true, false, true)?);
        }
        let nonce = unsafe { CoCreateGuid().map_err(io_error)? };
        let path = root.join(format!("profile-{nonce:?}"));
        std::fs::create_dir(&path)?;
        let directory = open_owned_path(&path, true, false, true)?;
        let cleanup_identity = Some(directory_identity(&directory)?);
        let ledger = crate::private_profiles::Ledger::open(path.clone())?;
        Ok(Self {
            ledger,
            path,
            directory: Some(directory),
            _parents: parents,
            cleanup_allowed: true,
            cleanup_identity,
            persistent: false,
            ownership: None,
        })
    }

    pub fn persistent_in_folder(app_folder: &str) -> io::Result<Self> {
        let local = unsafe {
            take_pwstr(
                SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_DEFAULT, None)
                    .map_err(io_error)?,
            )
        };
        let local = PathBuf::from(local);
        let profile = Self::persistent_at(local.join(app_folder).join("webview"))?;
        let development = local.join("FairPlayRustDevelopment");
        if profile.start_legacy_cleanup(Some(development)).is_err() {
            eprintln!("Old private browser folder cleanup could not start.");
        }
        Ok(profile)
    }

    pub(crate) fn persistent_at(path: PathBuf) -> io::Result<Self> {
        if !path.is_absolute() {
            return Err(io::Error::other("Browser profile root is not absolute"));
        }
        let mut current = PathBuf::new();
        let mut parents = Vec::new();
        for component in path.components() {
            match component {
                Component::Prefix(prefix) => {
                    current.push(prefix.as_os_str());
                    continue;
                }
                Component::RootDir => current.push(component.as_os_str()),
                Component::Normal(part) => {
                    current.push(part);
                    match std::fs::create_dir(&current) {
                        Ok(()) => {}
                        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                        Err(error) => return Err(error),
                    }
                }
                Component::CurDir | Component::ParentDir => {
                    return Err(io::Error::other("Unsafe browser profile path"));
                }
            }
            parents.push(open_owned_path(&current, true, false, current == path)?);
        }
        let directory = parents
            .pop()
            .ok_or_else(|| io::Error::other("Browser profile directory is missing"))?;
        let ownership = OpenOptions::new()
            .read(true)
            .write(true)
            .access_mode(GENERIC_READ.0 | GENERIC_WRITE.0 | WRITE_DAC.0)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(path.join("fairplay-rust-profile.lock"))?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        unsafe {
            GetFileInformationByHandle(HANDLE(ownership.as_raw_handle()), &mut info)
                .map_err(io_error)?;
        }
        if !ownership.metadata()?.is_file()
            || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
            || info.nNumberOfLinks != 1
        {
            return Err(io::Error::other("Unsafe browser profile ownership file"));
        }
        private_acl(&ownership)?;
        let ledger = crate::private_profiles::Ledger::open(path.clone())?;
        Ok(Self {
            ledger,
            path,
            directory: Some(directory),
            _parents: parents,
            cleanup_allowed: false,
            cleanup_identity: None,
            persistent: true,
            ownership: Some(ownership),
        })
    }

    fn start_legacy_cleanup(
        &self,
        development: Option<PathBuf>,
    ) -> io::Result<std::thread::JoinHandle<()>> {
        if !self.persistent {
            return Err(io::Error::other(
                "Legacy cleanup requires persistent profile ownership",
            ));
        }
        let root = self
            .path
            .parent()
            .ok_or_else(|| io::Error::other("Browser profile parent is missing"))?
            .to_owned();
        let mut leases = self
            ._parents
            .iter()
            .map(File::try_clone)
            .collect::<io::Result<Vec<_>>>()?;
        leases.push(
            self.ownership
                .as_ref()
                .ok_or_else(|| io::Error::other("Browser profile ownership is missing"))?
                .try_clone()?,
        );
        leases.push(
            self.directory
                .as_ref()
                .ok_or_else(|| io::Error::other("Browser profile directory is missing"))?
                .try_clone()?,
        );
        std::thread::Builder::new()
            .name("private-profile-cleanup".into())
            .spawn(move || {
                let _leases = leases;
                let mut budget = CleanupBudget {
                    deadline: Instant::now() + CLEANUP_BUDGET,
                    remaining: MAX_CLEANUP_ENTRIES,
                };
                let mut report = CleanupReport::default();
                let _ = sweep_legacy(&root, LegacyKind::CSharp, &mut budget, &mut report);
                let _ = sweep_legacy(
                    &root.join("Profiles"),
                    LegacyKind::Rust,
                    &mut budget,
                    &mut report,
                );
                if let Some(development) = development
                    && let Ok(_parent) = open_owned_path(&development, true, false, false)
                {
                    let _ = sweep_legacy(
                        &development.join("Profiles"),
                        LegacyKind::Rust,
                        &mut budget,
                        &mut report,
                    );
                }
                if report.retained != 0 || budget.exhausted() {
                    eprintln!("Old private browser folders remain for cleanup on a later start.");
                }
            })
    }

    pub(crate) fn ledger(&self) -> std::rc::Rc<crate::private_profiles::Ledger> {
        self.ledger.clone()
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn is_persistent(&self) -> bool {
        self.persistent
    }

    pub fn browser_requested(&mut self) {
        self.cleanup_allowed = false;
    }

    pub fn cleanup(&mut self, browser_stopped: bool) -> io::Result<()> {
        self.cleanup_allowed = false;
        if !browser_stopped {
            return Err(io::Error::other("Browser shutdown was not acknowledged"));
        }
        if self.directory.is_none() && self.cleanup_identity.is_none() {
            return Ok(());
        }
        if self.persistent {
            self.ownership.take();
            self.directory.take();
            return Ok(());
        }
        let identity = self
            .cleanup_identity
            .ok_or_else(|| io::Error::other("Browser cleanup identity is missing"))?;
        // The browser has exited, but one of its helper processes (crash reporter, utility) can still hold a file for a
        // moment: Windows then refuses the delete with a sharing violation. That is retried briefly; any other
        // refusal, and a file that stays busy, still fails and keeps the profile for a later start.
        let retry_until = Instant::now() + BUSY_FILE_RETRY;
        loop {
            self.directory.take();
            let attempt = (|| {
                self.directory = Some(reopen_cleanup_directory(&self.path, identity)?);
                let mut remaining = MAX_CLEANUP_ENTRIES;
                clear_directory(
                    &self.path,
                    Instant::now() + CLEANUP_BUDGET,
                    &mut remaining,
                    0,
                )?;
                mark_delete(self.directory.as_ref().expect("profile directory checked"))
            })();
            match attempt {
                Ok(()) => break,
                Err(error) if is_busy(&error) && Instant::now() < retry_until => {
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(error) => return Err(error),
            }
        }
        self.directory.take();
        self.cleanup_identity = None;
        Ok(())
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        if self.cleanup_allowed && self.cleanup(true).is_err() {
            eprintln!("The private development browser profile could not be removed.");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn legacy_budget() -> CleanupBudget {
        CleanupBudget {
            deadline: Instant::now() + CLEANUP_BUDGET,
            remaining: MAX_CLEANUP_ENTRIES,
        }
    }

    fn legacy_folder(root: &Path, name: &str) -> PathBuf {
        let path = root.join(name);
        std::fs::create_dir_all(path.join("cache")).unwrap();
        std::fs::write(path.join("cache/data"), b"private cookie").unwrap();
        path
    }

    #[test]
    fn legacy_sweep_preserves_default_unknown_and_nonfolder_entries() {
        let mut root = Profile::new().unwrap();
        let app_root = root.path().join("legacy");
        std::fs::create_dir(&app_root).unwrap();
        let mut persistent = Profile::persistent_at(app_root.join("webview")).unwrap();
        let default = legacy_folder(persistent.path(), "Default");
        let unknown = legacy_folder(&app_root, "site-webview-backup");
        let exact = legacy_folder(&app_root, "site-webview");
        let generated = legacy_folder(&app_root, "box-webview-0123456789abcdef0123456789abcdef");
        let nonfolder = app_root.join("homework-webview");
        std::fs::write(&nonfolder, b"not a browser folder").unwrap();
        persistent
            .start_legacy_cleanup(None)
            .unwrap()
            .join()
            .unwrap();
        assert!(!exact.exists());
        assert!(!generated.exists());
        assert_eq!(
            std::fs::read(default.join("cache/data")).unwrap(),
            b"private cookie"
        );
        assert_eq!(
            std::fs::read(unknown.join("cache/data")).unwrap(),
            b"private cookie"
        );
        assert_eq!(std::fs::read(nonfolder).unwrap(), b"not a browser folder");
        persistent.cleanup(true).unwrap();
        drop(persistent);
        root.cleanup(true).unwrap();
    }

    #[test]
    fn legacy_sweep_preflights_locked_trees_before_removing_any_data() {
        let mut root = Profile::new().unwrap();
        let app_root = root.path().join("legacy");
        std::fs::create_dir(&app_root).unwrap();
        let path = legacy_folder(&app_root, "exam-webview");
        let busy_path = path.join("cache/busy");
        std::fs::write(&busy_path, b"live answer").unwrap();
        let busy = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ.0)
            .open(&busy_path)
            .unwrap();
        let mut report = CleanupReport::default();
        sweep_legacy(
            &app_root,
            LegacyKind::CSharp,
            &mut legacy_budget(),
            &mut report,
        )
        .unwrap();
        assert_eq!(report.removed, 0);
        assert_eq!(report.retained, 1);
        assert_eq!(
            std::fs::read(path.join("cache/data")).unwrap(),
            b"private cookie"
        );
        assert_eq!(std::fs::read(&busy_path).unwrap(), b"live answer");
        drop(busy);
        sweep_legacy(
            &app_root,
            LegacyKind::CSharp,
            &mut legacy_budget(),
            &mut report,
        )
        .unwrap();
        assert_eq!(report.removed, 1);
        assert!(!path.exists());
        root.cleanup(true).unwrap();
    }

    #[test]
    fn legacy_sweep_refuses_root_and_nested_junctions_without_partial_deletion() {
        let mut root = Profile::new().unwrap();
        let app_root = root.path().join("legacy");
        std::fs::create_dir(&app_root).unwrap();
        let target = legacy_folder(&app_root, "untouched");
        let parent = legacy_folder(&app_root, "site-webview");
        let direct = app_root.join("exam-webview");
        let nested = parent.join("escape");
        for junction in [&direct, &nested] {
            let output = std::process::Command::new("cmd")
                .args(["/d", "/c", "mklink", "/J"])
                .arg(junction)
                .arg(&target)
                .output()
                .unwrap();
            assert!(output.status.success());
        }
        let mut report = CleanupReport::default();
        sweep_legacy(
            &app_root,
            LegacyKind::CSharp,
            &mut legacy_budget(),
            &mut report,
        )
        .unwrap();
        assert_eq!(report.retained, 2);
        assert_eq!(report.removed, 0);
        assert_eq!(
            std::fs::read(target.join("cache/data")).unwrap(),
            b"private cookie"
        );
        assert_eq!(
            std::fs::read(parent.join("cache/data")).unwrap(),
            b"private cookie"
        );
        std::fs::remove_dir(direct).unwrap();
        std::fs::remove_dir(nested).unwrap();
        root.cleanup(true).unwrap();
    }

    #[test]
    fn legacy_sweep_unlinks_hardlinks_without_modifying_external_bytes() {
        let mut root = Profile::new().unwrap();
        let app_root = root.path().join("legacy");
        std::fs::create_dir(&app_root).unwrap();
        let keep = app_root.join("keep");
        std::fs::write(&keep, b"offline answers").unwrap();
        let path = legacy_folder(&app_root, "homework-webview");
        std::fs::hard_link(&keep, path.join("linked")).unwrap();
        let mut report = CleanupReport::default();
        sweep_legacy(
            &app_root,
            LegacyKind::CSharp,
            &mut legacy_budget(),
            &mut report,
        )
        .unwrap();
        assert_eq!(report.removed, 1);
        assert!(!path.exists());
        assert_eq!(std::fs::read(keep).unwrap(), b"offline answers");
        root.cleanup(true).unwrap();
    }

    #[test]
    fn preledger_sweep_preserves_live_random_environments_and_unknown_names() {
        let mut root = Profile::new().unwrap();
        let app_root = root.path().join("legacy");
        std::fs::create_dir(&app_root).unwrap();
        let profiles = app_root.join("Profiles");
        std::fs::create_dir(&profiles).unwrap();
        let dead = legacy_folder(&profiles, "profile-12345678-1234-1234-1234-123456789abc");
        let live = legacy_folder(&profiles, "profile-12345678-1234-1234-1234-123456789abd");
        let unknown = legacy_folder(&profiles, "profile-mine");
        let default = legacy_folder(&profiles, "Default");
        let live_handle = open_owned_path(&live, true, true, true).unwrap();
        let mut report = CleanupReport::default();
        sweep_legacy(
            &profiles,
            LegacyKind::Rust,
            &mut legacy_budget(),
            &mut report,
        )
        .unwrap();
        assert_eq!(report.removed, 1);
        assert_eq!(report.retained, 1);
        assert!(!dead.exists());
        for path in [&live, &unknown, &default] {
            assert_eq!(
                std::fs::read(path.join("cache/data")).unwrap(),
                b"private cookie"
            );
        }
        drop(live_handle);
        root.cleanup(true).unwrap();
    }

    #[test]
    fn legacy_cleanup_budget_is_shared_and_does_not_delete_unscanned_data() {
        let mut root = Profile::new().unwrap();
        let app_root = root.path().join("legacy");
        std::fs::create_dir(&app_root).unwrap();
        let path = legacy_folder(&app_root, "site-webview");
        let mut report = CleanupReport::default();
        let mut budget = CleanupBudget {
            deadline: Instant::now(),
            remaining: 100,
        };
        assert!(sweep_legacy(&app_root, LegacyKind::CSharp, &mut budget, &mut report).is_err());
        assert_eq!(
            std::fs::read(path.join("cache/data")).unwrap(),
            b"private cookie"
        );
        budget.deadline = Instant::now() + CLEANUP_BUDGET;
        budget.remaining = 1;
        let _ = sweep_legacy(&app_root, LegacyKind::CSharp, &mut budget, &mut report);
        assert!(budget.exhausted());
        assert_eq!(
            std::fs::read(path.join("cache/data")).unwrap(),
            b"private cookie"
        );
        assert!(sweep_legacy(&app_root, LegacyKind::CSharp, &mut budget, &mut report).is_err());
        root.cleanup(true).unwrap();
    }

    #[test]
    fn held_profile_ancestors_cannot_be_renamed_while_children_are_live() {
        let mut root = Profile::new().unwrap();
        let ancestor = root.path().join("parent");
        let mut child = Profile::persistent_at(ancestor.join("webview")).unwrap();
        let replacement = ancestor.with_extension("moved");
        assert!(std::fs::rename(&ancestor, &replacement).is_err());
        std::fs::write(child.path().join("saved"), b"offline answers").unwrap();
        child.cleanup(true).unwrap();
        drop(child);
        std::fs::rename(&ancestor, &replacement).unwrap();
        assert_eq!(
            std::fs::read(replacement.join("webview/saved")).unwrap(),
            b"offline answers"
        );
        root.cleanup(true).unwrap();
    }

    #[test]
    fn profile_ledger_operates_while_root_is_held_and_cleanup_reopens_original_identity() {
        let mut profile = Profile::new().unwrap();
        let name = "fpv12-12345678-1234-1234-1234-123456789abc-7";
        profile.ledger().add(name).unwrap();
        assert_eq!(profile.ledger().names(), [name]);
        assert_eq!(
            crate::private_profiles::Ledger::open(profile.path().to_owned())
                .unwrap()
                .names(),
            [name]
        );
        assert!(std::fs::rename(profile.path(), profile.path().with_extension("moved")).is_err());
        profile.cleanup(true).unwrap();
        assert!(!profile.path().exists());
    }

    #[test]
    fn cleanup_refuses_same_path_replacement_and_retries_original_after_return() {
        let mut profile = Profile::new().unwrap();
        let path = profile.path().to_owned();
        std::fs::write(path.join("original"), b"private").unwrap();
        profile.directory.take();
        let moved = path.with_extension("moved");
        std::fs::rename(&path, &moved).unwrap();
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("keep"), b"unrelated").unwrap();
        assert!(profile.cleanup(true).is_err());
        assert_eq!(std::fs::read(path.join("keep")).unwrap(), b"unrelated");
        assert_eq!(std::fs::read(moved.join("original")).unwrap(), b"private");
        std::fs::remove_file(path.join("keep")).unwrap();
        std::fs::remove_dir(&path).unwrap();
        std::fs::rename(&moved, &path).unwrap();
        profile.cleanup(true).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn persistent_profile_retains_legacy_bytes_and_excludes_a_second_owner() {
        let mut root = Profile::new().unwrap();
        let path = root.path().join("webview");
        let mut first = Profile::persistent_at(path.clone()).unwrap();
        let marker = path.join("Default");
        std::fs::create_dir(&marker).unwrap();
        std::fs::write(marker.join("offline-answer"), b"saved answer").unwrap();
        assert!(Profile::persistent_at(path.clone()).is_err());
        assert!(std::fs::rename(&path, path.with_extension("moved")).is_err());
        first.browser_requested();
        assert!(first.cleanup(false).is_err());
        first.cleanup(true).unwrap();
        drop(first);
        let mut second = Profile::persistent_at(path).unwrap();
        assert_eq!(
            std::fs::read(marker.join("offline-answer")).unwrap(),
            b"saved answer"
        );
        second.cleanup(true).unwrap();
        drop(second);
        root.cleanup(true).unwrap();
    }

    #[test]
    fn persistent_profile_refuses_junction_ancestors_and_hardlinked_ownership() {
        let mut root = Profile::new().unwrap();
        let target = root.path().join("target");
        std::fs::create_dir(&target).unwrap();
        let junction = root.path().join("link");
        let output = std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&junction)
            .arg(&target)
            .output()
            .unwrap();
        assert!(output.status.success());
        assert!(Profile::persistent_at(junction.join("webview")).is_err());
        assert!(!target.join("webview").exists());
        std::fs::remove_dir(junction).unwrap();
        let outside = root.path().join("keep");
        std::fs::write(&outside, b"preserve").unwrap();
        std::fs::hard_link(&outside, target.join("fairplay-rust-profile.lock")).unwrap();
        assert!(Profile::persistent_at(target).is_err());
        assert_eq!(std::fs::read(outside).unwrap(), b"preserve");
        root.cleanup(true).unwrap();
    }

    #[test]
    fn cleanup_removes_only_the_owned_profile_and_preserves_sibling() {
        let mut profile = Profile::new().unwrap();
        let mut sibling = Profile::new().unwrap();
        std::fs::create_dir(profile.path().join("cache")).unwrap();
        std::fs::write(profile.path().join("cache/data"), b"data").unwrap();
        std::fs::write(sibling.path().join("keep"), b"untouched").unwrap();
        let path = profile.path().to_owned();
        profile.cleanup(true).unwrap();
        assert!(!path.exists());
        assert_eq!(
            std::fs::read(sibling.path().join("keep")).unwrap(),
            b"untouched"
        );
        sibling.cleanup(true).unwrap();
    }

    #[test]
    fn live_profile_cannot_be_renamed_and_requires_shutdown_acknowledgment() {
        let mut profile = Profile::new().unwrap();
        let path = profile.path().to_owned();
        let replacement = path.with_extension("moved");
        assert!(std::fs::rename(&path, &replacement).is_err());
        let writable_directory = OpenOptions::new()
            .write(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
            .open(&path)
            .unwrap();
        assert!(
            OpenOptions::new()
                .access_mode(DELETE.0)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
                .open(&path)
                .is_err()
        );
        std::fs::write(path.join("write-sharing"), b"kept").unwrap();
        std::fs::rename(path.join("write-sharing"), path.join("renamed-child")).unwrap();
        assert_eq!(std::fs::read(path.join("renamed-child")).unwrap(), b"kept");
        drop(writable_directory);
        assert!(std::fs::rename(&path, &replacement).is_err());
        profile.browser_requested();
        assert!(profile.cleanup(false).is_err());
        assert!(path.is_dir());
        profile.cleanup(true).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn cleanup_budget_leaves_owned_directory_for_later_recovery() {
        let mut profile = Profile::new().unwrap();
        std::fs::write(profile.path().join("keep"), b"data").unwrap();
        assert!(clear_directory(profile.path(), Instant::now(), &mut 10, 0).is_err());
        assert_eq!(std::fs::read(profile.path().join("keep")).unwrap(), b"data");
        profile.cleanup(true).unwrap();
    }

    #[test]
    fn busy_file_refuses_cleanup_and_retry_keeps_profile_ownership() {
        let mut profile = Profile::new().unwrap();
        let path = profile.path().to_owned();
        let file_path = path.join("busy");
        std::fs::write(&file_path, b"browser data").unwrap();
        let busy = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ.0)
            .open(&file_path)
            .unwrap();
        assert!(profile.cleanup(true).is_err());
        assert!(path.is_dir());
        assert!(std::fs::rename(&path, path.with_extension("moved")).is_err());
        assert_eq!(std::fs::read(&file_path).unwrap(), b"browser data");
        drop(busy);
        profile.cleanup(true).unwrap();
        assert!(!path.exists());
        profile.cleanup(true).unwrap();
    }

    #[test]
    fn cleanup_unlinks_hard_link_without_overwriting_sibling_data() {
        let mut profile = Profile::new().unwrap();
        let mut sibling = Profile::new().unwrap();
        let target = sibling.path().join("keep");
        std::fs::write(&target, b"untouched").unwrap();
        profile.directory.take();
        sibling.directory.take();
        std::fs::hard_link(&target, profile.path().join("linked")).unwrap();
        profile.directory = Some(open_owned_path(profile.path(), true, true, true).unwrap());
        sibling.directory = Some(open_owned_path(sibling.path(), true, true, true).unwrap());
        profile.cleanup(true).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"untouched");
        sibling.cleanup(true).unwrap();
    }

    #[test]
    fn cleanup_refuses_junction_without_touching_its_target() {
        let mut profile = Profile::new().unwrap();
        let mut sibling = Profile::new().unwrap();
        std::fs::write(sibling.path().join("keep"), b"untouched").unwrap();
        let junction = profile.path().join("escape");
        let output = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&junction)
            .arg(sibling.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "Could not create test junction");
        assert!(profile.cleanup(true).is_err());
        assert_eq!(
            std::fs::read(sibling.path().join("keep")).unwrap(),
            b"untouched"
        );
        std::fs::remove_dir(junction).unwrap();
        profile.cleanup(true).unwrap();
        sibling.cleanup(true).unwrap();
    }
}
