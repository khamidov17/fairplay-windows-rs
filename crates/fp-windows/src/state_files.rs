use crate::protected_file;
use rand_core::{OsRng, RngCore};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY,
    FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, FileDispositionInfo,
    GetFileInformationByHandle, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    SetFileInformationByHandle, WRITE_DAC,
};

pub const MAX_STATE_BYTES: usize = 1024 * 1024;
const MAX_MIGRATION_BYTES: usize = 4 * 1024 * 1024;

pub struct StateFiles {
    directory: PathBuf,
    operation: Mutex<()>,
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "state path is not a plain bounded file",
    )
}

fn hold_directory(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .access_mode(FILE_READ_ATTRIBUTES | FILE_LIST_DIRECTORY)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(invalid());
    }
    Ok(file)
}

fn plain_file(file: &File) -> io::Result<()> {
    let meta = file.metadata()?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if !meta.is_file()
        || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
        || info.nNumberOfLinks != 1
    {
        return Err(invalid());
    }
    Ok(())
}

fn wide(path: &Path) -> io::Result<Vec<u16>> {
    let value: Vec<u16> = path.as_os_str().encode_wide().collect();
    if value.contains(&0) {
        return Err(invalid());
    }
    Ok(value.into_iter().chain(Some(0)).collect())
}

impl StateFiles {
    pub fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            operation: Mutex::new(()),
        }
    }

    pub fn path(&self, name: &str) -> io::Result<PathBuf> {
        let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
        if name.is_empty()
            || name.len() > 128
            || name.starts_with('.')
            || name.ends_with('.')
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
            || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || ((stem.starts_with("COM") || stem.starts_with("LPT"))
                && stem.len() == 4
                && matches!(stem.as_bytes()[3], b'1'..=b'9'))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid state filename",
            ));
        }
        Ok(self.directory.join(name))
    }

    pub(crate) fn directories(&self) -> io::Result<Vec<File>> {
        if !self.directory.is_absolute() {
            return Err(invalid());
        }
        let mut path = PathBuf::new();
        let mut held = Vec::new();
        for component in self.directory.components() {
            match component {
                Component::Prefix(prefix) => {
                    path.push(prefix.as_os_str());
                    continue;
                }
                Component::RootDir => path.push(component.as_os_str()),
                Component::Normal(part) => path.push(part),
                Component::CurDir | Component::ParentDir => return Err(invalid()),
            }
            held.push(hold_directory(&path)?);
        }
        Ok(held)
    }

    fn read_file(path: &Path, limit: usize) -> io::Result<Option<Vec<u8>>> {
        let file = match OpenOptions::new()
            .read(true)
            .access_mode(GENERIC_READ | WRITE_DAC)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        plain_file(&file)?;
        if file.metadata()?.len() > limit as u64 {
            return Err(invalid());
        }
        protected_file::private_acl(&file).map_err(|_| invalid())?;
        let mut bytes = Vec::new();
        file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > limit {
            return Err(invalid());
        }
        Ok(Some(bytes))
    }

    pub fn read(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        self.read_bounded(name, MAX_STATE_BYTES)
    }

    pub(crate) fn read_bounded(&self, name: &str, limit: usize) -> io::Result<Option<Vec<u8>>> {
        if limit == 0 || limit > 6_000_000 {
            return Err(invalid());
        }
        let path = self.path(name)?;
        let _operation = self.operation.lock().map_err(|_| invalid())?;
        let _directories = self.directories()?;
        Self::read_file(&path, limit)
    }

    pub fn read_identified(
        &self,
        name: &str,
        limit: usize,
    ) -> io::Result<Option<(Vec<u8>, String)>> {
        if limit == 0 || limit > MAX_MIGRATION_BYTES {
            return Err(invalid());
        }
        let path = self.path(name)?;
        let _operation = self.operation.lock().map_err(|_| invalid())?;
        let _directories = self.directories()?;
        let file = match OpenOptions::new()
            .read(true)
            .access_mode(GENERIC_READ | WRITE_DAC)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let identity = file_identity(&file)?;
        protected_file::private_acl(&file).map_err(|_| invalid())?;
        let bytes = bounded_bytes(&file, limit)?;
        Ok(Some((bytes, identity)))
    }

    pub fn remove_identified(&self, name: &str, identity: &str, expected: &[u8]) -> io::Result<()> {
        if expected.len() > MAX_MIGRATION_BYTES {
            return Err(invalid());
        }
        let path = self.path(name)?;
        let _operation = self.operation.lock().map_err(|_| invalid())?;
        let _directories = self.directories()?;
        let file = match OpenOptions::new()
            .read(true)
            .access_mode(GENERIC_READ | DELETE)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        if file_identity(&file)? != identity || bounded_bytes(&file, expected.len())? != expected {
            return Err(invalid());
        }
        let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
        if unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileDispositionInfo,
                (&disposition as *const FILE_DISPOSITION_INFO).cast(),
                std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        drop(file);
        if path.try_exists()? {
            return Err(invalid());
        }
        Ok(())
    }

    pub fn write(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        self.write_bounded(name, bytes, MAX_STATE_BYTES)
    }

    pub(crate) fn write_bounded(&self, name: &str, bytes: &[u8], limit: usize) -> io::Result<()> {
        if limit == 0 || limit > 6_000_000 {
            return Err(invalid());
        }
        let path = self.path(name)?;
        if bytes.len() > limit {
            return Err(invalid());
        }
        let _operation = self.operation.lock().map_err(|_| invalid())?;
        let _directories = self.directories()?;
        let mut nonce = [0; 16];
        OsRng.try_fill_bytes(&mut nonce).map_err(|_| invalid())?;
        let suffix = nonce
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let temporary = self.directory.join(format!(".state-{suffix}.tmp"));
        let result = (|| {
            let mut file = OpenOptions::new()
                .write(true)
                .access_mode(GENERIC_WRITE | WRITE_DAC)
                .create_new(true)
                .share_mode(0)
                .open(&temporary)?;
            protected_file::private_acl(&file).map_err(|_| invalid())?;
            file.write_all(bytes)?;
            file.sync_all()?;
            drop(file);
            let source = wide(&temporary)?;
            let destination = wide(&path)?;
            if unsafe {
                MoveFileExW(
                    source.as_ptr(),
                    destination.as_ptr(),
                    MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            if Self::read_file(&path, limit)?.as_deref() != Some(bytes) {
                return Err(invalid());
            }
            Ok(())
        })();
        let _ = std::fs::remove_file(temporary);
        result
    }

    pub fn remove(&self, name: &str) -> io::Result<()> {
        let path = self.path(name)?;
        let _operation = self.operation.lock().map_err(|_| invalid())?;
        let _directories = self.directories()?;
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        if path.try_exists()? {
            return Err(invalid());
        }
        Ok(())
    }
}

fn file_identity(file: &File) -> io::Result<String> {
    plain_file(file)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(format!(
        "{:08x}:{:08x}{:08x}",
        info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow
    ))
}

fn bounded_bytes(file: &File, limit: usize) -> io::Result<Vec<u8>> {
    if file.metadata()?.len() > limit as u64 {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(invalid());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "fairplay-state-files-{}-{}",
                std::process::id(),
                OsRng.next_u64()
            ));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn files(&self) -> StateFiles {
            StateFiles::new(self.0.clone())
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn directory_guards_block_root_and_ancestor_rename_until_operation_finishes() {
        let fixture = Fixture::new();
        let ancestor = fixture.0.join("parent");
        let root = ancestor.join("state");
        std::fs::create_dir_all(&root).unwrap();
        let files = StateFiles::new(root.clone());
        let held = files.directories().unwrap();
        assert!(std::fs::rename(&root, ancestor.join("moved-state")).is_err());
        assert!(std::fs::rename(&ancestor, fixture.0.join("moved-parent")).is_err());
        files.write("locked.marker", b"owned").unwrap();
        assert_eq!(files.read("locked.marker").unwrap().unwrap(), b"owned");
        drop(held);
        let moved = fixture.0.join("moved-parent");
        std::fs::rename(&ancestor, &moved).unwrap();
        assert_eq!(
            std::fs::read(moved.join("state/locked.marker")).unwrap(),
            b"owned"
        );
    }

    #[test]
    fn identified_removal_refuses_changed_bytes_and_replaced_file_identity() {
        let fixture = Fixture::new();
        let files = fixture.files();
        let path = fixture.0.join("events.jsonl");
        std::fs::write(&path, b"same").unwrap();
        let (bytes, identity) = files.read_identified("events.jsonl", 100).unwrap().unwrap();
        std::fs::write(&path, b"next").unwrap();
        assert!(
            files
                .remove_identified("events.jsonl", &identity, &bytes)
                .is_err()
        );
        std::fs::rename(&path, fixture.0.join("original.jsonl")).unwrap();
        std::fs::write(&path, b"same").unwrap();
        assert!(
            files
                .remove_identified("events.jsonl", &identity, &bytes)
                .is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        let (replacement, new_identity) =
            files.read_identified("events.jsonl", 100).unwrap().unwrap();
        assert_ne!(identity, new_identity);
        files
            .remove_identified("events.jsonl", &new_identity, &replacement)
            .unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn preserves_legacy_bytes_and_replaces_atomically_with_bounded_readback() {
        let fixture = Fixture::new();
        let files = fixture.files();
        assert_eq!(files.read("locked.marker").unwrap(), None);
        let original = br#"{"AttemptId":"legacy","Token":"secret"}"#;
        std::fs::write(fixture.0.join("locked.marker"), original).unwrap();
        assert_eq!(files.read("locked.marker").unwrap().unwrap(), original);
        files.write("locked.marker", b"next").unwrap();
        assert_eq!(files.read("locked.marker").unwrap().unwrap(), b"next");
        assert!(
            files
                .write("locked.marker", &vec![0; MAX_STATE_BYTES + 1])
                .is_err()
        );
        assert_eq!(files.read("locked.marker").unwrap().unwrap(), b"next");
        files.remove("locked.marker").unwrap();
        files.remove("locked.marker").unwrap();
        assert!(std::fs::read_dir(&fixture.0).unwrap().next().is_none());
    }

    #[test]
    fn refuses_traversal_device_names_and_oversized_existing_files() {
        let fixture = Fixture::new();
        let files = fixture.files();
        for name in [
            "../outside",
            "a/b",
            "a\\b",
            "a:stream",
            "NUL",
            "CON.txt",
            "LPT1.log",
            ".",
            "a.",
        ] {
            assert!(files.read(name).is_err(), "{name}");
            assert!(files.write(name, b"bad").is_err(), "{name}");
            assert!(files.remove(name).is_err(), "{name}");
        }
        std::fs::write(fixture.0.join("oversized"), vec![0; MAX_STATE_BYTES + 1]).unwrap();
        assert!(files.read("oversized").is_err());
    }

    #[test]
    fn hard_link_reads_are_refused_and_replacement_never_overwrites_sibling_bytes() {
        let fixture = Fixture::new();
        let original = fixture.0.join("original");
        let linked = fixture.0.join("locked.marker");
        std::fs::write(&original, b"preserve").unwrap();
        std::fs::hard_link(&original, &linked).unwrap();
        let files = fixture.files();
        assert!(files.read("locked.marker").is_err());
        files.write("locked.marker", b"new record").unwrap();
        assert_eq!(std::fs::read(&original).unwrap(), b"preserve");
        assert_eq!(files.read("locked.marker").unwrap().unwrap(), b"new record");
    }

    #[test]
    fn state_directory_junction_never_reads_writes_or_removes_target_records() {
        let fixture = Fixture::new();
        let target = fixture.0.join("target");
        let link = fixture.0.join("link");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("locked.marker"), b"preserve").unwrap();
        let output = std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .output()
            .unwrap();
        assert!(output.status.success());
        let files = StateFiles::new(link.clone());
        assert!(files.read("locked.marker").is_err());
        assert!(files.write("locked.marker", b"bad").is_err());
        assert!(files.remove("locked.marker").is_err());
        assert_eq!(
            std::fs::read(target.join("locked.marker")).unwrap(),
            b"preserve"
        );
        std::fs::remove_dir(link).unwrap();
    }
}
