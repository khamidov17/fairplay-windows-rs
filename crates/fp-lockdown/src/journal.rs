#[cfg(not(windows))]
use std::fs::{self, OpenOptions};
use std::io;
#[cfg(not(windows))]
use std::io::{Read, Write};
use std::path::Path;
#[cfg(not(windows))]
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(not(windows))]
static NEXT_FILE: AtomicU64 = AtomicU64::new(0);

#[cfg(not(windows))]
pub(crate) fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("missing journal directory"))?;
    fs::create_dir_all(parent)?;
    let temporary = parent.join(format!(
        ".journal-{}-{}.tmp",
        std::process::id(),
        NEXT_FILE.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)?;
        if fs::read(path)? != bytes {
            return Err(io::Error::other("journal readback mismatch"));
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

#[cfg(not(windows))]
pub(crate) fn read(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::other("journal size limit exceeded"));
    }
    Ok(bytes)
}

#[cfg(windows)]
fn location(path: &Path) -> io::Result<(fp_windows::state_files::StateFiles, &str)> {
    let folder = path
        .parent()
        .ok_or_else(|| io::Error::other("missing journal directory"))?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| io::Error::other("invalid journal name"))?;
    Ok((
        fp_windows::state_files::StateFiles::new(folder.to_owned()),
        name,
    ))
}

/// Under test a failed journal operation names itself in the captured output, so a flaky run shows which operation
/// failed and with which OS error instead of only a later assertion.
#[cfg(windows)]
fn traced<T>(operation: &str, path: &Path, result: io::Result<T>) -> io::Result<T> {
    #[cfg(test)]
    if let Err(error) = &result
        && error.kind() != io::ErrorKind::NotFound
    {
        eprintln!("journal {operation} {}: {error:?}", path.display());
    }
    #[cfg(not(test))]
    let _ = (operation, path);
    result
}

#[cfg(windows)]
pub(crate) fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let result = (|| {
        let (files, name) = location(path)?;
        let _existing = files.read_identified(name, fp_windows::state_files::MAX_STATE_BYTES)?;
        files.write(name, bytes)
    })();
    traced("write", path, result)
}

#[cfg(windows)]
pub(crate) fn read(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let result = (|| {
        let (files, name) = location(path)?;
        let limit =
            usize::try_from(limit).map_err(|_| io::Error::other("invalid journal bound"))?;
        files
            .read_identified(name, limit)?
            .map(|record| record.0)
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
    })();
    traced("read", path, result)
}

pub(crate) fn remove_matching(path: &Path, expected: &[u8]) -> io::Result<()> {
    #[cfg(windows)]
    {
        let result = (|| {
            let (files, name) = location(path)?;
            let Some((bytes, identity)) = files.read_identified(name, expected.len().max(1))?
            else {
                return Ok(());
            };
            if bytes != expected {
                return Err(io::Error::other("journal changed before deletion"));
            }
            files.remove_identified(name, &identity, expected)
        })();
        traced("remove", path, result)
    }
    #[cfg(not(windows))]
    {
        if read(path, expected.len() as u64)? != expected {
            return Err(io::Error::other("journal changed before deletion"));
        }
        fs::remove_file(path)
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    #[test]
    fn bounded_private_journal_rejects_redirects_and_changed_deletion() {
        let directory = crate::testkit::temp_dir("journal-security");
        let path = directory.join("journal.json");
        write(&path, b"original").unwrap();
        assert_eq!(read(&path, 8).unwrap(), b"original");
        assert!(read(&path, 7).is_err());
        assert!(remove_matching(&path, b"other").is_err());
        assert_eq!(read(&path, 8).unwrap(), b"original");
        let link = directory.join("linked.json");
        std::fs::hard_link(&path, &link).unwrap();
        assert!(read(&path, 8).is_err());
        assert!(write(&path, b"changed").is_err());
        assert!(remove_matching(&path, b"original").is_err());
        assert_eq!(std::fs::read(&link).unwrap(), b"original");
        std::fs::remove_file(&link).unwrap();
        remove_matching(&path, b"original").unwrap();
        assert!(!path.exists());
    }
}
