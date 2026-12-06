use std::fs::{File, OpenOptions};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_READ, FILE_SHARE_WRITE,
};

pub struct Reservation {
    _folder: File,
    _file: File,
}

pub fn reserve(folder: &Path, name: &str) -> Option<Reservation> {
    if !folder.is_absolute() || !fp_modes::download::name_safe(Some(name)) {
        return None;
    }
    std::fs::create_dir_all(folder).ok()?;
    let directory = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
        .open(folder)
        .ok()?;
    if directory.metadata().ok()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return None;
    }
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
        .open(folder.join(name))
        .ok()?;
    Some(Reservation {
        _folder: directory,
        _file: file,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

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
