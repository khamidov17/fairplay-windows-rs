use crate::protected_file::{self, SharedFileGate};
use crate::state_files::StateFiles;
use fp_core::diagnostics::{self, LOG_FILE, Line, MAX_LOG_BYTES, OLD_LOG_FILE};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
    GetFileInformationByHandle, WRITE_DAC,
};

fn invalid() -> io::Error {
    io::Error::other("diagnostic storage is not a plain private file")
}

fn directories(directory: &Path) -> io::Result<Vec<File>> {
    if !directory.is_absolute() {
        return Err(invalid());
    }
    let mut current = PathBuf::new();
    let mut held = Vec::new();
    for component in directory.components() {
        match component {
            Component::Prefix(prefix) => {
                current.push(prefix.as_os_str());
                continue;
            }
            Component::RootDir | Component::Normal(_) => current.push(component.as_os_str()),
            _ => return Err(invalid()),
        }
        let created = match std::fs::symlink_metadata(&current) {
            Ok(_) => false,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                std::fs::create_dir(&current)?;
                true
            }
            Err(error) => return Err(error),
        };
        let protect = created || current == directory;
        let file = OpenOptions::new()
            .read(true)
            .access_mode(FILE_READ_ATTRIBUTES | if protect { WRITE_DAC } else { 0 })
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&current)?;
        let metadata = file.metadata()?;
        if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(invalid());
        }
        if protect {
            protected_file::private_acl(&file).map_err(|_| invalid())?;
        }
        held.push(file);
    }
    Ok(held)
}

pub struct LogStore {
    files: StateFiles,
    directory: PathBuf,
    operation: Mutex<()>,
}
impl LogStore {
    pub fn new(directory: PathBuf) -> Self {
        Self {
            files: StateFiles::new(directory.clone()),
            directory,
            operation: Mutex::new(()),
        }
    }

    pub fn append(&self, line: &Line) -> io::Result<()> {
        let bytes = line.as_bytes();
        if bytes.is_empty() || bytes.len() > 2048 {
            return Err(invalid());
        }
        let _operation = self.operation.lock().map_err(|_| invalid())?;
        let _directories = directories(&self.directory)?;
        let _gate = SharedFileGate::acquire(&self.directory.join("fairplay-log.gate"))
            .map_err(|_| invalid())?;
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .access_mode(GENERIC_READ | GENERIC_WRITE | WRITE_DAC)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(self.directory.join(LOG_FILE))?;
        let metadata = file.metadata()?;
        let mut information = BY_HANDLE_FILE_INFORMATION::default();
        if !metadata.is_file()
            || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut information) } == 0
            || information.nNumberOfLinks != 1
        {
            return Err(invalid());
        }
        protected_file::private_acl(&file).map_err(|_| invalid())?;
        if metadata.len().saturating_add(bytes.len() as u64) > MAX_LOG_BYTES as u64 {
            let start = metadata.len().saturating_sub(MAX_LOG_BYTES as u64);
            file.seek(SeekFrom::Start(start))?;
            let mut previous = Vec::new();
            (&mut file)
                .take(MAX_LOG_BYTES as u64)
                .read_to_end(&mut previous)?;
            if start > 0 {
                if let Some(end) = previous.iter().position(|byte| *byte == b'\n') {
                    previous.drain(..=end);
                } else {
                    previous.clear();
                }
            }
            drop(file);
            self.files.write(OLD_LOG_FILE, &previous)?;
            self.files.write(LOG_FILE, bytes)?;
        } else {
            file.seek(SeekFrom::End(0))?;
            file.write_all(bytes)?;
            file.sync_data()?;
        }
        Ok(())
    }

    pub fn recent(&self, limit: usize) -> io::Result<Vec<String>> {
        let _operation = self.operation.lock().map_err(|_| invalid())?;
        let _directories = directories(&self.directory)?;
        let bytes = self
            .files
            .read_bounded(LOG_FILE, MAX_LOG_BYTES)?
            .unwrap_or_default();
        if bytes.len() > MAX_LOG_BYTES {
            return Err(invalid());
        }
        let lines: Vec<_> = String::from_utf8_lossy(&bytes)
            .lines()
            .rev()
            .take(limit.min(1000))
            .map(str::to_owned)
            .collect();
        Ok(lines.into_iter().rev().collect())
    }
}

enum Message {
    Line(Line),
    Flush(mpsc::SyncSender<()>),
}
pub struct DiagnosticLog {
    sender: mpsc::SyncSender<Message>,
    development: bool,
}
impl DiagnosticLog {
    pub fn start(directory: PathBuf, development: bool) -> io::Result<Self> {
        let (sender, receiver) = mpsc::sync_channel(256);
        std::thread::Builder::new()
            .name("fairplay-diagnostics".into())
            .spawn(move || {
                let store = LogStore::new(directory);
                for message in receiver {
                    match message {
                        Message::Line(line) => {
                            let _ = store.append(&line);
                        }
                        Message::Flush(done) => {
                            let _ = done.try_send(());
                        }
                    }
                }
            })?;
        Ok(Self {
            sender,
            development,
        })
    }

    pub fn write(&self, kind: &str, message: &str) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .min(i64::MAX as u128) as i64;
        if let Some(line) = diagnostics::line(kind, message, self.development, now) {
            let _ = self.sender.try_send(Message::Line(line));
        }
    }

    pub fn flush(&self, timeout: Duration) {
        let (done, received) = mpsc::sync_channel(1);
        if self.sender.try_send(Message::Flush(done)).is_ok() {
            let _ = received.recv_timeout(timeout);
        }
    }
}

/// Where low-level crates report facts for the diagnostic log (set once by the shell; development builds keep them).
static SINK: std::sync::OnceLock<fn(&str, &str)> = std::sync::OnceLock::new();

pub fn set_sink(sink: fn(&str, &str)) {
    let _ = SINK.set(sink);
}

pub fn note(kind: &str, message: &str) {
    if let Some(sink) = SINK.get() {
        sink(kind, message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand_core::{OsRng, RngCore};

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "fp-diagnostics-{}-{}",
                std::process::id(),
                OsRng.next_u64()
            ));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn exact_size_rotation_keeps_only_one_old_and_newest_lines() {
        let fixture = Fixture::new();
        let store = LogStore::new(fixture.0.join("logs"));
        let first = diagnostics::line("lock", "first", false, 0).unwrap();
        store.append(&first).unwrap();
        let padded = [
            vec![b'x'; MAX_LOG_BYTES - first.as_bytes().len() - 2],
            b"\r\n".to_vec(),
            first.as_bytes().to_vec(),
        ]
        .concat();
        std::fs::write(store.directory.join(LOG_FILE), &padded).unwrap();
        store
            .append(&diagnostics::line("update", "next", false, 1).unwrap())
            .unwrap();
        assert_eq!(
            std::fs::read(store.directory.join(OLD_LOG_FILE)).unwrap(),
            padded
        );
        assert!(store.recent(1).unwrap()[0].contains("next"));
        std::fs::write(
            store.directory.join(LOG_FILE),
            vec![b'x'; MAX_LOG_BYTES + 4096],
        )
        .unwrap();
        store.append(&first).unwrap();
        assert!(
            std::fs::metadata(store.directory.join(OLD_LOG_FILE))
                .unwrap()
                .len()
                <= MAX_LOG_BYTES as u64
        );
        assert_eq!(std::fs::read_dir(&store.directory).unwrap().count(), 3);
    }

    #[test]
    fn file_hardlinks_and_directory_junctions_leave_external_bytes_untouched() {
        let fixture = Fixture::new();
        let outside = fixture.0.join("outside");
        std::fs::create_dir(&outside).unwrap();
        let target = outside.join(LOG_FILE);
        std::fs::write(&target, b"preserve").unwrap();
        let logs = fixture.0.join("logs");
        std::fs::create_dir(&logs).unwrap();
        std::fs::hard_link(&target, logs.join(LOG_FILE)).unwrap();
        let line = diagnostics::line("error", "failure", false, 0).unwrap();
        assert!(LogStore::new(logs.clone()).append(&line).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"preserve");
        let link = fixture.0.join("link");
        let status = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&link)
            .arg(&outside)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        assert!(LogStore::new(link.clone()).append(&line).is_err());
        assert!(LogStore::new(link.join("child")).append(&line).is_err());
        assert!(!outside.join("child").exists());
        assert_eq!(std::fs::read(target).unwrap(), b"preserve");
        std::fs::remove_dir(link).unwrap();
    }

    #[test]
    fn background_sink_filters_release_and_flushes_only_redacted_data() {
        let fixture = Fixture::new();
        let log = DiagnosticLog::start(fixture.0.join("logs"), false).unwrap();
        log.write("nav", "must not be recorded");
        log.write("lock", "token=supersecret status=500");
        log.flush(Duration::from_secs(3));
        let lines = LogStore::new(fixture.0.join("logs")).recent(10).unwrap();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("status=500"));
        assert!(!lines[0].contains("supersecret"));
        drop(log);
    }
}
