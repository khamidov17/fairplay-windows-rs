use std::fs::{File, OpenOptions};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FileDispositionInfo, GetFileInformationByHandle,
    SetFileInformationByHandle,
};

pub struct Reservation {
    _folders: Vec<File>,
    file: Option<File>,
    path: PathBuf,
    identity: (u32, u64),
    keep: bool,
}

impl Reservation {
    pub fn finish(mut self, success: bool) {
        self.keep = success;
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        drop(self.file.take());
        if !self.keep {
            let _ = remove_owned(&self.path, self.identity);
        }
    }
}

fn identity(file: &File) -> Option<(u32, u64)> {
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return None;
    }
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }.ok()?;
    Some((
        info.dwVolumeSerialNumber,
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    ))
}

fn remove_owned(path: &Path, expected: (u32, u64)) -> Option<()> {
    let file = match OpenOptions::new()
        .access_mode(DELETE.0 | FILE_READ_ATTRIBUTES.0)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some(()),
        Err(_) => return None,
    };
    if identity(&file)? != expected {
        return None;
    }
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    unsafe {
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            FileDispositionInfo,
            (&disposition as *const FILE_DISPOSITION_INFO).cast(),
            std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    }
    .ok()?;
    Some(())
}

pub fn reserve(folder: &Path, name: &str) -> Option<Reservation> {
    if !folder.is_absolute() || !fp_modes::download::name_safe(Some(name)) {
        return None;
    }
    let mut current = PathBuf::new();
    let mut directories = Vec::new();
    for component in folder.components() {
        match component {
            Component::Prefix(prefix) => {
                current.push(prefix.as_os_str());
                continue;
            }
            Component::RootDir => current.push(component.as_os_str()),
            Component::Normal(name) => {
                current.push(name);
                match std::fs::create_dir(&current) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(_) => return None,
                }
            }
            Component::CurDir | Component::ParentDir => return None,
        }
        let directory = OpenOptions::new()
            .read(true)
            .access_mode(FILE_READ_ATTRIBUTES.0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
            .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
            .open(&current)
            .ok()?;
        let metadata = directory.metadata().ok()?;
        if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return None;
        }
        directories.push(directory);
    }
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
        .open(folder.join(name))
        .ok()?;
    let identity = identity(&file)?;
    Some(Reservation {
        _folders: directories,
        file: Some(file),
        path: folder.join(name),
        identity,
        keep: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn reservation_refuses_junctions_in_any_parent_before_creating_a_destination() {
        let root = std::env::temp_dir().join(format!(
            "fp-download-junction-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let target = root.join("target");
        let junction = root.join("redirect");
        std::fs::create_dir_all(&target).unwrap();
        let output = std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&junction)
            .arg(&target)
            .output()
            .unwrap();
        assert!(output.status.success(), "Could not create test junction");
        assert!(reserve(&junction, "direct.pdf").is_none());
        assert!(reserve(&junction.join("nested"), "nested.pdf").is_none());
        assert!(std::fs::read_dir(&target).unwrap().next().is_none());
        std::fs::remove_dir(junction).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reservation_never_overwrites_an_existing_file_and_holds_the_destination() {
        let root = std::env::temp_dir().join(format!(
            "fp-download-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let reservation = reserve(&root, "answers.pdf").unwrap();
        assert!(reserve(&root, "answers.pdf").is_none());
        assert!(std::fs::remove_file(root.join("answers.pdf")).is_err());
        assert!(std::fs::rename(&root, root.with_extension("moved")).is_err());
        assert!(reserve(&root, "../outside.pdf").is_none());
        reservation.finish(true);
        std::fs::write(root.join("answers.pdf"), b"kept").unwrap();
        assert!(reserve(&root, "answers.pdf").is_none());
        assert_eq!(std::fs::read(root.join("answers.pdf")).unwrap(), b"kept");
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn interrupted_and_unstarted_reservations_remove_only_their_own_partial_file() {
        let root = std::env::temp_dir().join(format!(
            "fp-download-cleanup-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let reservation = reserve(&root, "partial.pdf").unwrap();
        std::fs::write(root.join("partial.pdf"), b"partial bytes").unwrap();
        reservation.finish(false);
        assert!(!root.join("partial.pdf").exists());
        drop(reserve(&root, "not-started.pdf").unwrap());
        assert!(!root.join("not-started.pdf").exists());
        let mut reservation = reserve(&root, "replaced.pdf").unwrap();
        drop(reservation.file.take());
        std::fs::rename(root.join("replaced.pdf"), root.join("original.pdf")).unwrap();
        std::fs::write(root.join("replaced.pdf"), b"someone else's file").unwrap();
        drop(reservation);
        assert_eq!(
            std::fs::read(root.join("replaced.pdf")).unwrap(),
            b"someone else's file"
        );
        assert!(root.join("original.pdf").exists());
        std::fs::remove_dir_all(root).unwrap();
    }
}
