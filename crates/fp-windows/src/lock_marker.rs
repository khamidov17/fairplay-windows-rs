use crate::protected_file;
use crate::runtime::{LeaseIdentity, ProcessWatch};
use fp_core::native_lock::StoreError;
use std::io;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::ERROR_INVALID_PARAMETER;

pub const FILE_NAME: &str = "exam-active.marker";
const ENTROPY: &[u8] = b"fairplay-exam-active|v1";
const LENGTH: usize = 24;

pub fn marker_owner_alive(directory: &Path) -> Result<Option<bool>, StoreError> {
    let Some(record) = protected_file::read_bounded(&directory.join(FILE_NAME), ENTROPY, LENGTH)?
    else {
        return Ok(None);
    };
    if record.len() != LENGTH || &record[..4] != b"FPL1" {
        return Err(StoreError);
    }
    let pid = u32::from_le_bytes(record[4..8].try_into().map_err(|_| StoreError)?);
    let creation = u64::from_le_bytes(record[8..16].try_into().map_err(|_| StoreError)?);
    let generation = u64::from_le_bytes(record[16..24].try_into().map_err(|_| StoreError)?);
    if pid == 0 || creation == 0 || generation == 0 {
        return Err(StoreError);
    }
    match ProcessWatch::open(pid) {
        Ok(process) => Ok(Some(
            process.identity().creation_filetime() == creation
                && !process.has_exited().map_err(|_| StoreError)?,
        )),
        Err(error)
            if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32)
                || error.kind() == io::ErrorKind::NotFound =>
        {
            Ok(Some(false))
        }
        Err(_) => Err(StoreError),
    }
}

pub struct OperationGuard {
    _gate: protected_file::SharedFileGate,
    directory: PathBuf,
}

impl OperationGuard {
    pub fn acquire(directory: &Path) -> io::Result<Self> {
        let path = protected_file::prepare(&directory.join("exam-update.lock"))
            .map_err(|_| io::Error::other("exam/update operation path is unavailable"))?;
        let directory = std::fs::canonicalize(directory)?;
        protected_file::reject_reparse(&directory)
            .map_err(|_| io::Error::other("exam/update operation directory is unavailable"))?;
        let path = directory
            .join(path.file_name().ok_or_else(|| {
                io::Error::other("exam/update operation filename is unavailable")
            })?);
        let gate = protected_file::SharedFileGate::acquire(&path)
            .map_err(|_| io::Error::other("an exam or installation operation is active"))?;
        Ok(Self {
            _gate: gate,
            directory,
        })
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }
}

const _: () = {
    const fn send_sync<T: Send + Sync>() {}
    send_sync::<OperationGuard>();
};

pub struct UpdateLockMarker {
    path: PathBuf,
    lease: LeaseIdentity,
}

pub struct PreviousMarker(Option<Vec<u8>>);

impl UpdateLockMarker {
    pub fn new(lease: LeaseIdentity) -> Self {
        Self {
            path: lease.directory().join(FILE_NAME),
            lease,
        }
    }

    pub fn directory(&self) -> &Path {
        self.lease.directory()
    }

    pub fn is_pending(&self) -> bool {
        self.path.try_exists().unwrap_or(true)
    }

    pub fn clear_recovered_owner(&self, operation: &OperationGuard) -> Result<(), StoreError> {
        if std::fs::canonicalize(self.directory()).map_err(|_| StoreError)? != operation.directory()
        {
            return Err(StoreError);
        }
        let Some(record) = self.read()? else {
            return Ok(());
        };
        let pid = u32::from_le_bytes(record[4..8].try_into().map_err(|_| StoreError)?);
        let creation = u64::from_le_bytes(record[8..16].try_into().map_err(|_| StoreError)?);
        let generation = u64::from_le_bytes(record[16..24].try_into().map_err(|_| StoreError)?);
        if pid == 0 || creation == 0 || generation == 0 {
            return Err(StoreError);
        }
        let dead = match ProcessWatch::open(pid) {
            Ok(process) => {
                process.identity().creation_filetime() != creation
                    || process.has_exited().map_err(|_| StoreError)?
            }
            Err(error) => {
                error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32)
                    || error.kind() == io::ErrorKind::NotFound
            }
        };
        if !dead || self.read()?.as_ref() != Some(&record) {
            return Err(StoreError);
        }
        std::fs::remove_file(&self.path).map_err(|_| StoreError)?;
        if self.path.try_exists().map_err(|_| StoreError)? {
            return Err(StoreError);
        }
        Ok(())
    }

    fn record(&self, generation: u64) -> Result<Vec<u8>, StoreError> {
        if generation == 0 || self.lease.owner().pid() != std::process::id() {
            return Err(StoreError);
        }
        let mut bytes = b"FPL1".to_vec();
        bytes.extend_from_slice(&self.lease.owner().pid().to_le_bytes());
        bytes.extend_from_slice(&self.lease.owner().creation_filetime().to_le_bytes());
        bytes.extend_from_slice(&generation.to_le_bytes());
        Ok(bytes)
    }

    fn read(&self) -> Result<Option<Vec<u8>>, StoreError> {
        let value = protected_file::read_bounded(&self.path, ENTROPY, LENGTH)?;
        value
            .map(|bytes| {
                if bytes.len() != LENGTH || &bytes[..4] != b"FPL1" {
                    return Err(StoreError);
                }
                Ok(bytes.to_vec())
            })
            .transpose()
    }

    pub fn begin(&self, generation: u64) -> Result<PreviousMarker, StoreError> {
        let record = self.record(generation)?;
        let previous = self.read()?;
        if let Some(previous) = &previous {
            let pid = u32::from_le_bytes(previous[4..8].try_into().map_err(|_| StoreError)?);
            let creation = u64::from_le_bytes(previous[8..16].try_into().map_err(|_| StoreError)?);
            let prior_generation =
                u64::from_le_bytes(previous[16..24].try_into().map_err(|_| StoreError)?);
            if pid == 0 || creation == 0 || prior_generation == 0 {
                return Err(StoreError);
            }
            if pid == self.lease.owner().pid() && creation == self.lease.owner().creation_filetime()
            {
                if prior_generation >= generation {
                    return Err(StoreError);
                }
            } else {
                let dead = match ProcessWatch::open(pid) {
                    Ok(process) => {
                        process.identity().creation_filetime() != creation
                            || process.has_exited().map_err(|_| StoreError)?
                    }
                    Err(error) => {
                        error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32)
                            || error.kind() == std::io::ErrorKind::NotFound
                    }
                };
                if !dead {
                    return Err(StoreError);
                }
            }
        }
        protected_file::write_bounded(&self.path, ENTROPY, &record, LENGTH)?;
        if self.read()?.as_ref() != Some(&record) {
            return Err(StoreError);
        }
        Ok(PreviousMarker(previous))
    }

    pub fn cancel(&self, generation: u64, previous: PreviousMarker) -> Result<(), StoreError> {
        self.replace(generation, previous.0.as_deref())
    }

    pub fn release(&self, generation: u64) -> Result<(), StoreError> {
        self.replace(generation, None)
    }

    fn replace(&self, generation: u64, previous: Option<&[u8]>) -> Result<(), StoreError> {
        let expected = self.record(generation)?;
        if self.read()?.as_ref() != Some(&expected) {
            return Err(StoreError);
        }
        match previous {
            Some(previous) => {
                protected_file::write_bounded(&self.path, ENTROPY, previous, LENGTH)?;
                if self.read()?.as_deref() != Some(previous) {
                    return Err(StoreError);
                }
            }
            None => {
                std::fs::remove_file(&self.path).map_err(|_| StoreError)?;
                if self.path.try_exists().map_err(|_| StoreError)? {
                    return Err(StoreError);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::ApplicationLease;
    use rand_core::{OsRng, RngCore};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "fairplay-update-marker-{}-{}",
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
    fn marker_precedes_lock_and_only_matching_generation_can_release_it() {
        let fixture = Fixture::new();
        let lease = ApplicationLease::acquire(&fixture.0).unwrap();
        let marker = UpdateLockMarker::new(lease.identity());
        assert!(marker.begin(0).is_err());
        assert!(!fixture.0.join(FILE_NAME).exists());
        marker.begin(7).unwrap();
        let bytes = std::fs::read(fixture.0.join(FILE_NAME)).unwrap();
        assert_ne!(bytes, marker.record(7).unwrap());
        assert!(marker.release(6).is_err());
        assert!(marker.begin(7).is_err());
        assert!(fixture.0.join(FILE_NAME).exists());
        marker.release(7).unwrap();
        assert!(!fixture.0.join(FILE_NAME).exists());
    }

    #[test]
    fn failed_lock_restores_prior_marker_and_corruption_refuses_new_locks() {
        let fixture = Fixture::new();
        let lease = ApplicationLease::acquire(&fixture.0).unwrap();
        let marker = UpdateLockMarker::new(lease.identity());
        let previous = marker.begin(1).unwrap();
        marker.cancel(1, previous).unwrap();
        assert!(marker.read().unwrap().is_none());
        marker.begin(2).unwrap();
        let previous = marker.begin(3).unwrap();
        marker.cancel(3, previous).unwrap();
        assert_eq!(marker.read().unwrap(), Some(marker.record(2).unwrap()));
        let path = fixture.0.join(FILE_NAME);
        std::fs::write(&path, b"corrupt").unwrap();
        assert!(marker.begin(4).is_err());
        assert!(marker.release(2).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"corrupt");
    }

    #[test]
    fn recovered_marker_cleanup_requires_dead_identity_and_matching_operation_directory() {
        let fixture = Fixture::new();
        let other = Fixture::new();
        let lease = ApplicationLease::acquire(&fixture.0).unwrap();
        let marker = UpdateLockMarker::new(lease.identity());
        let gate = OperationGuard::acquire(&fixture.0).unwrap();
        let other_gate = OperationGuard::acquire(&other.0).unwrap();
        marker.begin(1).unwrap();
        assert_eq!(marker_owner_alive(&fixture.0).unwrap(), Some(true));
        assert!(marker.clear_recovered_owner(&gate).is_err());
        let mut old = marker.record(1).unwrap();
        old[8..16].copy_from_slice(&(lease.owner().creation_filetime() + 1).to_le_bytes());
        protected_file::write_bounded(&marker.path, ENTROPY, &old, LENGTH).unwrap();
        assert_eq!(marker_owner_alive(&fixture.0).unwrap(), Some(false));
        assert!(marker.clear_recovered_owner(&other_gate).is_err());
        assert!(marker.is_pending());
        marker.clear_recovered_owner(&gate).unwrap();
        assert!(!marker.is_pending());
        assert_eq!(marker_owner_alive(&fixture.0).unwrap(), None);
        std::fs::write(&marker.path, b"corrupt").unwrap();
        assert!(marker.clear_recovered_owner(&gate).is_err());
        assert!(marker_owner_alive(&fixture.0).is_err());
        assert!(marker.is_pending());
    }

    #[test]
    fn operation_guard_child() {
        let Some(path) = std::env::var_os("FP_OPERATION_GUARD_TEST_DIRECTORY") else {
            return;
        };
        assert!(OperationGuard::acquire(&PathBuf::from(path)).is_err());
    }

    #[test]
    fn operation_guard_excludes_threads_and_processes_until_explicit_drop() {
        let fixture = Fixture::new();
        let guard = OperationGuard::acquire(&fixture.0).unwrap();
        assert_eq!(
            guard.directory(),
            std::fs::canonicalize(&fixture.0).unwrap()
        );
        assert!(OperationGuard::acquire(&fixture.0).is_err());
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "lock_marker::tests::operation_guard_child",
                "--nocapture",
            ])
            .env("FP_OPERATION_GUARD_TEST_DIRECTORY", &fixture.0)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let start = std::time::Instant::now();
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success());
                break;
            }
            if start.elapsed() > std::time::Duration::from_secs(10) {
                let _ = child.kill();
                let _ = child.wait();
                panic!("operation exclusion child timed out");
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let directory = fixture.0.clone();
        std::thread::spawn(move || {
            assert!(OperationGuard::acquire(&directory).is_err());
            drop(guard);
            assert!(OperationGuard::acquire(&directory).is_ok());
        })
        .join()
        .unwrap();
        assert!(OperationGuard::acquire(&fixture.0).is_ok());
    }
}
