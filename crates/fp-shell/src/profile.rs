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
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    FILE_SHARE_READ, FileDispositionInfo, GetFileInformationByHandle, SetFileInformationByHandle,
    WRITE_DAC,
};
use windows::Win32::System::Com::CoCreateGuid;
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows::core::w;

const CLEANUP_BUDGET: Duration = Duration::from_secs(5);
const MAX_CLEANUP_ENTRIES: usize = 16_384;
const MAX_CLEANUP_DEPTH: usize = 32;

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
    if removable {
        access |= DELETE.0;
    }
    if secure {
        access |= WRITE_DAC.0;
    }
    let file = OpenOptions::new()
        .read(true)
        .access_mode(access)
        .share_mode(FILE_SHARE_READ.0)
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

pub struct Profile {
    path: PathBuf,
    directory: Option<File>,
    _parents: Vec<File>,
    cleanup_allowed: bool,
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
        let directory = open_owned_path(&path, true, true, true)?;
        let ledger = crate::private_profiles::Ledger::open(path.clone())?;
        Ok(Self {
            ledger,
            path,
            directory: Some(directory),
            _parents: parents,
            cleanup_allowed: true,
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
        Self::persistent_at(PathBuf::from(local).join(app_folder).join("webview"))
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
            persistent: true,
            ownership: Some(ownership),
        })
    }

    pub(crate) fn ledger(&self) -> std::rc::Rc<crate::private_profiles::Ledger> {
        self.ledger.clone()
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn browser_requested(&mut self) {
        self.cleanup_allowed = false;
    }

    pub fn cleanup(&mut self, browser_stopped: bool) -> io::Result<()> {
        self.cleanup_allowed = false;
        if !browser_stopped {
            return Err(io::Error::other("Browser shutdown was not acknowledged"));
        }
        if self.directory.is_none() {
            return Ok(());
        }
        if self.persistent {
            self.ownership.take();
            self.directory.take();
            return Ok(());
        }
        let mut remaining = MAX_CLEANUP_ENTRIES;
        clear_directory(
            &self.path,
            Instant::now() + CLEANUP_BUDGET,
            &mut remaining,
            0,
        )?;
        mark_delete(self.directory.as_ref().expect("profile directory checked"))?;
        self.directory.take();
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
        assert!(
            OpenOptions::new()
                .write(true)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
                .open(&path)
                .is_err()
        );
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
