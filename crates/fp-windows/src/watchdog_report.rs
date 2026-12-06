use crate::outbox_store::{FILE_NAME, WindowsOutboxStore};
use crate::runtime::{ApplicationLease, ProcessWatch};
use crate::state_files::StateFiles;
use fp_core::outbox::{Event, Store};
use fp_core::recovery::Owner;
use fp_core::watchdog_report::{MARKER_FILE, MAX_MARKER_BYTES, ManagedReport, NoticeId};
use std::io;
use std::path::PathBuf;
use zeroize::Zeroizing;

pub struct ManagedCrashReporter {
    parent: ProcessWatch,
    owner: Owner,
    directory: PathBuf,
    last: Option<ManagedReport>,
    missing: bool,
    missing_episode: u64,
    pending_missing: Option<(NoticeId, Event)>,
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
        let missing_episode = WindowsOutboxStore::open(directory.join(FILE_NAME))
            .and_then(|mut store| store.load())
            .map_or(0, |snapshot| snapshot.watchdog_missing_episode(owner));
        Ok(Self {
            parent,
            owner,
            directory,
            last: None,
            missing: false,
            missing_episode,
            pending_missing: None,
        })
    }

    pub fn observe(&mut self, managed: bool) -> io::Result<bool> {
        self.observe_at(managed, current_millis()?)
    }

    fn observe_at(&mut self, managed: bool, now: i64) -> io::Result<bool> {
        if !managed || self.parent.has_exited()? {
            return Ok(false);
        }
        let files = StateFiles::new(self.directory.clone());
        match files.read_identified(MARKER_FILE, MAX_MARKER_BYTES)? {
            Some((bytes, _)) => {
                let bytes = Zeroizing::new(bytes);
                if let Some(report) = ManagedReport::from_marker(self.owner, &bytes)
                    && !self.parent.has_exited()?
                {
                    self.last = Some(report);
                    self.missing = false;
                }
            }
            None if !self.parent.has_exited()? => {
                if !self.missing
                    && let Some(report) = self.last.as_ref()
                {
                    if self.pending_missing.is_none() {
                        let stored_episode =
                            WindowsOutboxStore::open(self.directory.join(FILE_NAME))
                                .and_then(|mut store| store.load())
                                .map_err(|_| io::Error::other("report sequence unavailable"))?
                                .watchdog_missing_episode(self.owner);
                        self.missing_episode = self
                            .missing_episode
                            .max(stored_episode)
                            .checked_add(1)
                            .ok_or_else(|| io::Error::other("report sequence exhausted"))?;
                        let event = report
                            .missing_at(now)
                            .ok_or_else(|| io::Error::other("invalid report timestamp"))?;
                        self.pending_missing = Some((
                            NoticeId {
                                owner: self.owner,
                                episode: self.missing_episode,
                            },
                            event,
                        ));
                    }
                    self.missing = true;
                }
            }
            None => {}
        }
        Ok(self.last.is_some())
    }

    pub fn persist_missing(
        &mut self,
        managed: bool,
        due: i64,
    ) -> io::Result<Option<(NoticeId, Event)>> {
        if !managed || self.parent.has_exited()? {
            return Ok(None);
        }
        let Some((id, event)) = self.pending_missing.as_ref() else {
            return Ok(None);
        };
        let pending = WindowsOutboxStore::open(self.directory.join(FILE_NAME))
            .and_then(|mut store| store.record_watchdog_notice(*id, event.clone(), due))
            .map_err(|_| io::Error::other("missing marker report was not durably queued"))?;
        let id = *id;
        self.pending_missing = None;
        Ok(pending.map(|event| (id, event)))
    }

    pub fn persist(
        &self,
        lease: &ApplicationLease,
        managed: bool,
        now_ms: i64,
    ) -> io::Result<bool> {
        self.persist_crash(lease, managed, now_ms, 0)?;
        Ok(managed && self.last.is_some())
    }

    pub fn persist_crash(
        &self,
        lease: &ApplicationLease,
        managed: bool,
        now_ms: i64,
        due: i64,
    ) -> io::Result<Option<(NoticeId, Event)>> {
        if !managed {
            return Ok(None);
        }
        if !self.parent.has_exited()? || std::fs::canonicalize(lease.directory())? != self.directory
        {
            return Err(io::Error::other(
                "crash report is not authorized for this recovery",
            ));
        }
        let missing_result = if let Some((id, event)) = &self.pending_missing {
            WindowsOutboxStore::open(self.directory.join(FILE_NAME))
                .and_then(|mut outbox| outbox.record_watchdog_notice(*id, event.clone(), 0))
                .map(|_| ())
                .map_err(|_| {
                    io::Error::other("missing marker report was not durably queued after death")
                })
        } else {
            Ok(())
        };
        let Some(report) = self.last.as_ref() else {
            return Ok(None);
        };
        let event = report
            .event_at(now_ms)
            .ok_or_else(|| io::Error::other("invalid report timestamp"))?;
        let id = NoticeId::killed(report.owner());
        let pending = WindowsOutboxStore::open(self.directory.join(FILE_NAME))
            .and_then(|mut outbox| outbox.record_watchdog_notice(id, event, due))
            .map_err(|_| io::Error::other("crash report was not durably queued"))?;
        missing_result?;
        Ok(pending.map(|event| (id, event)))
    }
}

pub fn current_millis() -> io::Result<i64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_millis()).ok())
        .ok_or_else(|| io::Error::other("report clock unavailable"))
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
        assert!(reporter.observe_at(true, 1_799_999_999_000).unwrap());
        files
            .write(
                MARKER_FILE,
                &marker(Owner {
                    generation: 16,
                    ..owner
                }),
            )
            .unwrap();
        assert!(reporter.observe_at(true, 1_799_999_999_000).unwrap());
        files.remove(MARKER_FILE).unwrap();
        assert!(reporter.observe_at(true, 1_799_999_999_000).unwrap());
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
        assert_eq!(snapshot.pending(), 2);
        let json: serde_json::Value = serde_json::from_slice(&snapshot.encode().unwrap()).unwrap();
        let entries = json["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0]["event"]["kind"], "win_watchdog_missing");
        assert_eq!(entries[1]["event"]["kind"], "watchdog_app_killed");
        for entry in entries {
            assert_eq!(entry["event"]["token"], "private-report-token");
            assert_eq!(entry["event"]["attempt_id"], "attempt-one");
        }
        let cipher = std::fs::read(fixture.0.join(FILE_NAME)).unwrap();
        assert!(
            !cipher
                .windows(b"private-report-token".len())
                .any(|part| part == b"private-report-token")
        );
    }

    #[test]
    fn live_missing_marker_is_durable_once_per_episode_and_never_releases_supervision() {
        let fixture = Fixture::new();
        let mut child = ChildGuard::new();
        let owner = child.owner();
        let files = StateFiles::new(fixture.0.clone());
        let mut reporter = ManagedCrashReporter::attach(owner, fixture.0.clone()).unwrap();
        assert!(!reporter.observe_at(true, 1000).unwrap());
        assert!(reporter.persist_missing(true, 0).unwrap().is_none());
        files.write(MARKER_FILE, &marker(owner)).unwrap();
        assert!(reporter.observe_at(true, 1000).unwrap());
        files.remove(MARKER_FILE).unwrap();
        assert!(reporter.observe_at(true, 2000).unwrap());
        assert!(reporter.persist_missing(false, 0).unwrap().is_none());
        let (id, event) = reporter.persist_missing(true, 17_000).unwrap().unwrap();
        assert_eq!(id.episode, 1);
        assert_eq!(event.kind, fp_core::watchdog_report::MISSING_KIND);
        assert_eq!(event.token, "private-report-token");
        reporter.observe_at(true, 3000).unwrap();
        assert!(reporter.persist_missing(true, 0).unwrap().is_none());
        let mut outbox = WindowsOutboxStore::open(fixture.0.join(FILE_NAME)).unwrap();
        assert_eq!(outbox.load().unwrap().pending(), 1);
        outbox
            .finish_watchdog_notice(id, &event, true, 4000)
            .unwrap();
        assert_eq!(outbox.load().unwrap().pending(), 0);
        files.write(MARKER_FILE, &marker(owner)).unwrap();
        reporter.observe_at(true, 5000).unwrap();
        files.remove(MARKER_FILE).unwrap();
        reporter.observe_at(true, 6000).unwrap();
        let (second, _) = reporter.persist_missing(true, 0).unwrap().unwrap();
        assert_eq!(second.episode, 2);
        child.stop();
        assert!(reporter.persist_missing(true, 0).unwrap().is_none());
        let lease = ApplicationLease::acquire(&fixture.0).unwrap();
        reporter.persist(&lease, true, 7000).unwrap();
        assert_eq!(outbox.load().unwrap().pending(), 2);
    }

    #[test]
    fn missing_marker_write_failure_preserves_pending_event_for_retry_and_ack_is_exact() {
        let fixture = Fixture::new();
        let child = ChildGuard::new();
        let owner = child.owner();
        let files = StateFiles::new(fixture.0.clone());
        files.write(MARKER_FILE, &marker(owner)).unwrap();
        let mut reporter = ManagedCrashReporter::attach(owner, fixture.0.clone()).unwrap();
        reporter.observe_at(true, 1000).unwrap();
        files.remove(MARKER_FILE).unwrap();
        reporter.observe_at(true, 2000).unwrap();
        std::fs::write(fixture.0.join(FILE_NAME), b"corrupt").unwrap();
        assert!(reporter.persist_missing(true, 0).is_err());
        assert_eq!(
            std::fs::read(fixture.0.join(FILE_NAME)).unwrap(),
            b"corrupt"
        );
        std::fs::remove_file(fixture.0.join(FILE_NAME)).unwrap();
        let (id, event) = reporter.persist_missing(true, 0).unwrap().unwrap();
        let mut store = WindowsOutboxStore::open(fixture.0.join(FILE_NAME)).unwrap();
        let mut wrong = event.clone();
        wrong.token = "different-token".to_owned();
        assert!(
            store
                .finish_watchdog_notice(id, &wrong, true, 3000)
                .is_err()
        );
        assert_eq!(store.load().unwrap().pending(), 1);
        store
            .finish_watchdog_notice(id, &event, false, 3000)
            .unwrap();
        store
            .finish_watchdog_notice(id, &event, true, 3000)
            .unwrap();
        assert_eq!(store.load().unwrap().pending(), 0);
        let restarted = ManagedCrashReporter::attach(owner, fixture.0.clone()).unwrap();
        assert_eq!(restarted.missing_episode, 1);
    }

    #[test]
    fn undurable_missing_notice_is_retried_after_parent_death_before_the_kill_notice() {
        let fixture = Fixture::new();
        let mut child = ChildGuard::new();
        let owner = child.owner();
        let files = StateFiles::new(fixture.0.clone());
        files.write(MARKER_FILE, &marker(owner)).unwrap();
        let mut reporter = ManagedCrashReporter::attach(owner, fixture.0.clone()).unwrap();
        reporter.observe_at(true, 1000).unwrap();
        files.remove(MARKER_FILE).unwrap();
        reporter.observe_at(true, 2000).unwrap();
        std::fs::write(fixture.0.join(FILE_NAME), b"corrupt").unwrap();
        assert!(reporter.persist_missing(true, 0).is_err());
        child.stop();
        std::fs::remove_file(fixture.0.join(FILE_NAME)).unwrap();
        let lease = ApplicationLease::acquire(&fixture.0).unwrap();
        reporter.persist_crash(&lease, true, 3000, 0).unwrap();
        reporter.persist_crash(&lease, true, 4000, 0).unwrap();
        let snapshot = WindowsOutboxStore::open(fixture.0.join(FILE_NAME))
            .unwrap()
            .load()
            .unwrap();
        assert_eq!(snapshot.pending(), 2);
        let decoded: serde_json::Value =
            serde_json::from_slice(&snapshot.encode().unwrap()).unwrap();
        assert_eq!(
            decoded["entries"][0]["event"]["kind"],
            "win_watchdog_missing"
        );
        assert_eq!(
            decoded["entries"][1]["event"]["kind"],
            "watchdog_app_killed"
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
