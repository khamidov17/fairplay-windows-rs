use crate::outbox_store::{FILE_NAME, WindowsOutboxStore};
use crate::runtime::{ApplicationLease, ProcessWatch};
use crate::state_files::StateFiles;
use fp_core::recovery::Owner;
use fp_core::watchdog_report::{MARKER_FILE, MAX_MARKER_BYTES, ManagedReport};
use std::io;
use std::path::PathBuf;
use zeroize::Zeroizing;

pub struct ManagedCrashReporter {
    parent: ProcessWatch,
    owner: Owner,
    directory: PathBuf,
    last: Option<ManagedReport>,
}

impl ManagedCrashReporter {
    pub fn attach(owner: Owner, directory: PathBuf) -> io::Result<Self> {
        if owner.pid == std::process::id() {
            return Err(io::Error::other("report parent cannot be this process"));
        }
        let parent = ProcessWatch::open(owner.pid)?;
        if parent.identity().creation_filetime() != owner.creation_filetime || owner.generation == 0
        {
            return Err(io::Error::other("report owner identity changed"));
        }
        crate::process_effects::verify_current_user_session(&parent)
            .map_err(|_| io::Error::other("report owner is outside this user session"))?;
        let directory = std::fs::canonicalize(directory)?;
        Ok(Self {
            parent,
            owner,
            directory,
            last: None,
        })
    }

    pub fn observe(&mut self, managed: bool) -> io::Result<bool> {
        if !managed || self.parent.has_exited()? {
            return Ok(false);
        }
        let files = StateFiles::new(self.directory.clone());
        if let Some((bytes, _)) = files.read_identified(MARKER_FILE, MAX_MARKER_BYTES)? {
            let bytes = Zeroizing::new(bytes);
            if let Some(report) = ManagedReport::from_marker(self.owner, &bytes)
                && !self.parent.has_exited()?
            {
                self.last = Some(report);
            }
        }
        Ok(self.last.is_some())
    }

    pub fn persist(
        &self,
        lease: &ApplicationLease,
        managed: bool,
        now_ms: i64,
    ) -> io::Result<bool> {
        if !managed {
            return Ok(false);
        }
        if !self.parent.has_exited()? || std::fs::canonicalize(lease.directory())? != self.directory
        {
            return Err(io::Error::other(
                "crash report is not authorized for this recovery",
            ));
        }
        let Some(report) = self.last.as_ref() else {
            return Ok(false);
        };
        let event = report
            .event_at(now_ms)
            .ok_or_else(|| io::Error::other("invalid report timestamp"))?;
        WindowsOutboxStore::open(self.directory.join(FILE_NAME))
            .and_then(|mut outbox| outbox.record_watchdog(report.owner(), event))
            .map_err(|_| io::Error::other("crash report was not durably queued"))?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fp_core::outbox::Store;
    use rand_core::{OsRng, RngCore};
    use std::process::{Child, Command, Stdio};
    use std::time::Duration;

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "fairplay-crash-report-{}-{}",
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
    struct ChildGuard(Child);
    impl ChildGuard {
        fn new() -> Self {
            Self(
                Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", "watchdog_report::tests::report_parent_fixture"])
                    .env("FP_REPORT_PARENT_FIXTURE", "1")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap(),
            )
        }
        fn owner(&self) -> Owner {
            let identity = ProcessWatch::open(self.0.id()).unwrap().identity();
            Owner {
                pid: identity.pid(),
                creation_filetime: identity.creation_filetime(),
                generation: 15,
            }
        }
        fn stop(&mut self) {
            self.0.kill().unwrap();
            self.0.wait().unwrap();
        }
    }
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn report_parent_fixture() {
        if std::env::var_os("FP_REPORT_PARENT_FIXTURE").is_some() {
            std::thread::sleep(Duration::from_secs(20));
        }
    }

    fn marker(owner: Owner) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({"ServerUrl":"https://untrusted.invalid/", "AttemptId":"attempt-one", "Token":"private-report-token", "Session":"private-session", "OwnerPid":owner.pid,"OwnerStartTicks":owner.creation_filetime+504_911_232_000_000_000u64,"LockGeneration":owner.generation})).unwrap()
    }

    #[test]
    fn report_retains_last_live_bound_credentials_and_persists_once_after_authorized_death() {
        let fixture = Fixture::new();
        let other = Fixture::new();
        let mut child = ChildGuard::new();
        let owner = child.owner();
        let files = StateFiles::new(fixture.0.clone());
        files.write(MARKER_FILE, &marker(owner)).unwrap();
        let mut reporter = ManagedCrashReporter::attach(owner, fixture.0.clone()).unwrap();
        assert!(reporter.observe(true).unwrap());
        files
            .write(
                MARKER_FILE,
                &marker(Owner {
                    generation: 16,
                    ..owner
                }),
            )
            .unwrap();
        assert!(reporter.observe(true).unwrap());
        files.remove(MARKER_FILE).unwrap();
        assert!(reporter.observe(true).unwrap());
        let lease = ApplicationLease::acquire(&fixture.0).unwrap();
        assert!(reporter.persist(&lease, true, 1_800_000_000_000).is_err());
        child.stop();
        let foreign = ApplicationLease::acquire(&other.0).unwrap();
        assert!(reporter.persist(&foreign, true, 1_800_000_000_000).is_err());
        assert!(!reporter.persist(&lease, false, 1_800_000_000_000).unwrap());
        assert!(reporter.persist(&lease, true, 1_800_000_000_000).unwrap());
        assert!(reporter.persist(&lease, true, 1_800_000_001_000).unwrap());
        let snapshot = WindowsOutboxStore::open(fixture.0.join(FILE_NAME))
            .unwrap()
            .load()
            .unwrap();
        assert_eq!(snapshot.pending(), 1);
        let json: serde_json::Value = serde_json::from_slice(&snapshot.encode().unwrap()).unwrap();
        assert_eq!(json["entries"][0]["event"]["token"], "private-report-token");
        assert_eq!(json["entries"][0]["event"]["kind"], "watchdog_app_killed");
        let cipher = std::fs::read(fixture.0.join(FILE_NAME)).unwrap();
        assert!(
            !cipher
                .windows(b"private-report-token".len())
                .any(|part| part == b"private-report-token")
        );
    }

    #[test]
    fn reporter_never_acquires_credentials_after_death_or_overwrites_a_corrupt_outbox() {
        let fixture = Fixture::new();
        let mut child = ChildGuard::new();
        let owner = child.owner();
        let files = StateFiles::new(fixture.0.clone());
        files.write(MARKER_FILE, &marker(owner)).unwrap();
        let mut cached = ManagedCrashReporter::attach(owner, fixture.0.clone()).unwrap();
        assert!(cached.observe(true).unwrap());
        let mut uncached = ManagedCrashReporter::attach(owner, fixture.0.clone()).unwrap();
        assert!(!uncached.observe(false).unwrap());
        child.stop();
        assert!(!uncached.observe(true).unwrap());
        let lease = ApplicationLease::acquire(&fixture.0).unwrap();
        assert!(!uncached.persist(&lease, true, 1_800_000_000_000).unwrap());
        assert!(!fixture.0.join(FILE_NAME).exists());
        std::fs::write(fixture.0.join(FILE_NAME), b"corrupt").unwrap();
        assert!(cached.persist(&lease, true, 1_800_000_000_000).is_err());
        assert_eq!(
            std::fs::read(fixture.0.join(FILE_NAME)).unwrap(),
            b"corrupt"
        );
    }
}
