use std::fs::{File, OpenOptions};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
};

pub struct Reservation {
    _folders: Vec<File>,
    _file: File,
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
    Some(Reservation {
        _folders: directories,
        _file: file,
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
        drop(reservation);
        std::fs::write(root.join("answers.pdf"), b"kept").unwrap();
        assert!(reserve(&root, "answers.pdf").is_none());
        assert_eq!(std::fs::read(root.join("answers.pdf")).unwrap(), b"kept");
        std::fs::remove_dir_all(root).unwrap();
    }
}
