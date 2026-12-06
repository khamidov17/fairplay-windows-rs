use crate::protected_file::{self, FileGate};
use fp_core::outbox::{Error, LegacySource, MAX_JSON_BYTES, Snapshot, Store};
use std::path::PathBuf;
use zeroize::Zeroizing;

const ENTROPY: &[u8] = b"fairplay-event-outbox|v1";
pub const FILE_NAME: &str = "event-outbox.dat";

pub struct WindowsOutboxStore {
    path: PathBuf,
    coordination: PathBuf,
}

impl WindowsOutboxStore {
    pub fn record_watchdog(
        &mut self,
        owner: fp_core::recovery::Owner,
        event: fp_core::outbox::Event,
    ) -> Result<(), Error> {
        let _gate = FileGate::acquire(&self.coordination).map_err(|_| Error::Unavailable)?;
        let current = self.read_locked()?;
        let replacement = current.record_watchdog(owner, event)?;
        if replacement != current {
            self.write_locked(&replacement)?;
        }
        Ok(())
    }

    pub fn record_watchdog_notice(
        &mut self,
        id: fp_core::watchdog_report::NoticeId,
        event: fp_core::outbox::Event,
        due: i64,
    ) -> Result<Option<fp_core::outbox::Event>, Error> {
        let _gate = FileGate::acquire(&self.coordination).map_err(|_| Error::Unavailable)?;
        let current = self.read_locked()?;
        let replacement = current.record_watchdog_notice(id, event, due)?;
        if replacement != current {
            self.write_locked(&replacement)?;
        }
        Ok(replacement.watchdog_event(id))
    }

    pub fn finish_watchdog_notice(
        &mut self,
        id: fp_core::watchdog_report::NoticeId,
        event: &fp_core::outbox::Event,
        delivered: bool,
        now: i64,
    ) -> Result<(), Error> {
        let _gate = FileGate::acquire(&self.coordination).map_err(|_| Error::Unavailable)?;
        let current = self.read_locked()?;
        let replacement = current.finish_watchdog_notice(id, event, delivered, now)?;
        if replacement != current {
            self.write_locked(&replacement)?;
        }
        Ok(())
    }

    pub fn open(path: PathBuf) -> Result<Self, Error> {
        let coordination = protected_file::prepare(&path).map_err(|_| Error::Unavailable)?;
        Ok(Self { path, coordination })
    }

    pub fn migrate_legacy(&mut self, now: i64) -> Result<(), Error> {
        let _gate = FileGate::acquire(&self.coordination).map_err(|_| Error::Unavailable)?;
        let directory = self.path.parent().ok_or(Error::InvalidData)?;
        let files = crate::state_files::StateFiles::new(directory.to_owned());
        let mut snapshot = self.read_locked()?;
        for source in [LegacySource::Events, LegacySource::Kills] {
            if let Some((bytes, identity)) = files
                .read_identified(source.filename(), MAX_JSON_BYTES)
                .map_err(|_| Error::Unavailable)?
            {
                let bytes = Zeroizing::new(bytes);
                let replacement = snapshot.import_legacy(source, &identity, &bytes, now)?;
                if replacement != snapshot {
                    self.write_locked(&replacement)?;
                    snapshot = replacement;
                }
                files
                    .remove_identified(source.filename(), &identity, &bytes)
                    .map_err(|_| Error::NotDurable)?;
            }
            let finished = snapshot.finish_legacy_import(source)?;
            if finished != snapshot {
                self.write_locked(&finished)?;
                snapshot = finished;
            }
        }
        Ok(())
    }

    fn write_locked(&self, snapshot: &Snapshot) -> Result<(), Error> {
        protected_file::write_bounded(&self.path, ENTROPY, &snapshot.encode()?, MAX_JSON_BYTES)
            .map_err(|_| Error::NotDurable)?;
        if self.read_locked()? != *snapshot {
            return Err(Error::NotDurable);
        }
        Ok(())
    }

    fn read_locked(&self) -> Result<Snapshot, Error> {
        match protected_file::read_bounded(&self.path, ENTROPY, MAX_JSON_BYTES)
            .map_err(|_| Error::Unavailable)?
        {
            Some(bytes) => Snapshot::decode(&bytes),
            None => Ok(Snapshot::default()),
        }
    }
}

impl Store for WindowsOutboxStore {
    fn load(&mut self) -> Result<Snapshot, Error> {
        let _gate = FileGate::acquire(&self.coordination).map_err(|_| Error::Unavailable)?;
        self.read_locked()
    }

    fn compare_and_store(
        &mut self,
        expected: &Snapshot,
        replacement: &Snapshot,
    ) -> Result<(), Error> {
        let bytes = replacement.encode()?;
        let _gate = FileGate::acquire(&self.coordination).map_err(|_| Error::Unavailable)?;
        if self.read_locked()? != *expected {
            return Err(Error::Conflict);
        }
        protected_file::write_bounded(&self.path, ENTROPY, &bytes, MAX_JSON_BYTES)
            .map_err(|_| Error::NotDurable)?;
        if self.read_locked()? != *replacement {
            return Err(Error::NotDurable);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fp_core::outbox::MAX_ENTRIES;
    use rand_core::{OsRng, RngCore};

    const LEGACY_EVENT: &str = "{\"aid\":\"attempt-one\",\"token\":\"private-legacy-token\",\"session\":\"private-session\",\"type\":\"blocked_shortcut\",\"detail\":\"Alt+Tab\",\"time\":\"2026-12-06T00:00:00Z\",\"count\":3,\"due\":1000,\"auth\":2}\n";
    const LEGACY_KILL: &str = "{\"attempt_id\":\"attempt-one\",\"token\":\"private-legacy-token\",\"session\":null,\"type\":\"watchdog_app_killed\",\"detail\":\"crash\",\"client_time\":\"2026-12-06T00:00:00Z\"}\n";

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "fairplay-outbox-{}-{}",
                std::process::id(),
                OsRng.next_u64()
            ));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn path(&self) -> PathBuf {
            self.0.join("events.dat")
        }
        fn open(&self) -> WindowsOutboxStore {
            WindowsOutboxStore::open(self.path()).unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn snapshot(count: usize) -> Snapshot {
        let entries: Vec<_> = (1..=count).map(|id| serde_json::json!({
            "id": id, "count": 1, "due": 0, "auth": 0,
                "event": { "attempt_id": "attempt-one", "token": format!("private-outbox-token-sentinel{}", "x".repeat(3999 - "private-outbox-token-sentinel".len())), "session": "private-session-sentinel", "kind": "other_app_foreground", "detail": "x".repeat(1500), "client_time": "2026-12-06T00:00:00Z" }
        })).collect();
        Snapshot::decode(&serde_json::to_vec(&serde_json::json!({"version": 1, "next_id": count + 1, "retry_not_before": 0, "entries": entries})).unwrap()).unwrap()
    }

    #[test]
    fn legacy_events_and_kills_import_with_duplicate_lines_and_private_credentials() {
        let fixture = Fixture::new();
        std::fs::write(
            fixture.0.join(LegacySource::Events.filename()),
            LEGACY_EVENT.repeat(2),
        )
        .unwrap();
        std::fs::write(fixture.0.join(LegacySource::Kills.filename()), LEGACY_KILL).unwrap();
        let mut store = fixture.open();
        store.migrate_legacy(1000).unwrap();
        assert_eq!(store.load().unwrap().pending(), 3);
        for source in [LegacySource::Events, LegacySource::Kills] {
            assert!(!fixture.0.join(source.filename()).exists());
        }
        let bytes = std::fs::read(fixture.path()).unwrap();
        assert!(
            !bytes
                .windows(b"private-legacy-token".len())
                .any(|part| part == b"private-legacy-token")
        );
        drop(store);
        let mut reopened = fixture.open();
        reopened.migrate_legacy(1000).unwrap();
        assert_eq!(reopened.load().unwrap().pending(), 3);
        std::fs::write(
            fixture.0.join(LegacySource::Events.filename()),
            LEGACY_EVENT,
        )
        .unwrap();
        reopened.migrate_legacy(1000).unwrap();
        assert_eq!(reopened.load().unwrap().pending(), 4);
    }

    #[test]
    fn failed_source_delete_and_later_append_replay_only_unimported_records() {
        use std::io::Write;
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
        let fixture = Fixture::new();
        let path = fixture.0.join(LegacySource::Events.filename());
        std::fs::write(&path, LEGACY_EVENT.repeat(2)).unwrap();
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&path)
            .unwrap();
        let mut store = fixture.open();
        assert_eq!(store.migrate_legacy(1000), Err(Error::NotDurable));
        assert_eq!(store.load().unwrap().pending(), 2);
        drop(store);
        let mut reopened = fixture.open();
        assert_eq!(reopened.migrate_legacy(1000), Err(Error::NotDurable));
        assert_eq!(reopened.load().unwrap().pending(), 2);
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(LEGACY_EVENT.as_bytes())
            .unwrap();
        assert_eq!(reopened.migrate_legacy(1000), Err(Error::NotDurable));
        assert_eq!(reopened.load().unwrap().pending(), 3);
        drop(held);
        reopened.migrate_legacy(1000).unwrap();
        assert!(!path.exists());
        assert_eq!(reopened.load().unwrap().pending(), 3);
    }

    #[test]
    fn malformed_legacy_events_leave_plaintext_and_existing_protected_outbox_untouched() {
        let fixture = Fixture::new();
        let path = fixture.0.join(LegacySource::Events.filename());
        let mut store = fixture.open();
        store
            .compare_and_store(&Snapshot::default(), &snapshot(1))
            .unwrap();
        let original = std::fs::read(fixture.path()).unwrap();
        let malformed = format!("{LEGACY_EVENT}invalid\n");
        std::fs::write(&path, &malformed).unwrap();
        assert_eq!(store.migrate_legacy(1000), Err(Error::InvalidData));
        assert_eq!(std::fs::read(&path).unwrap(), malformed.as_bytes());
        assert_eq!(std::fs::read(fixture.path()).unwrap(), original);
    }

    #[test]
    fn all_five_hundred_events_survive_dpapi_restart_without_broadening_old_storage_limits() {
        let fixture = Fixture::new();
        let snapshot = snapshot(MAX_ENTRIES);
        let plain = snapshot.encode().unwrap();
        assert!(plain.len() > fp_core::native_lock_json::MAX_JSON);
        assert!(plain.len() < MAX_JSON_BYTES);
        let mut store = fixture.open();
        assert_eq!(store.load().unwrap(), Snapshot::default());
        store
            .compare_and_store(&Snapshot::default(), &snapshot)
            .unwrap();
        drop(store);
        assert_eq!(fixture.open().load().unwrap(), snapshot);
        let cipher = std::fs::read(fixture.path()).unwrap();
        assert!(
            !cipher
                .windows(b"private-outbox-token-sentinel".len())
                .any(|bytes| bytes == b"private-outbox-token-sentinel")
        );
        assert!(protected_file::read(&fixture.path(), ENTROPY).is_err());
        assert!(protected_file::write(&fixture.path(), ENTROPY, &plain).is_err());
        assert_eq!(fixture.open().load().unwrap(), snapshot);
    }

    #[test]
    fn stale_outbox_writers_and_locked_transactions_never_erase_new_events() {
        let fixture = Fixture::new();
        let mut first = fixture.open();
        let mut second = fixture.open();
        first
            .compare_and_store(&Snapshot::default(), &snapshot(1))
            .unwrap();
        assert_eq!(
            second.compare_and_store(&Snapshot::default(), &Snapshot::default()),
            Err(Error::Conflict)
        );
        let held = FileGate::acquire(&first.coordination).unwrap();
        assert_eq!(second.load(), Err(Error::Unavailable));
        assert_eq!(
            second.compare_and_store(&snapshot(1), &snapshot(2)),
            Err(Error::Unavailable)
        );
        drop(held);
        assert_eq!(second.load().unwrap(), snapshot(1));
        second
            .compare_and_store(&snapshot(1), &Snapshot::default())
            .unwrap();
        assert!(fixture.path().exists());
        assert_eq!(first.load().unwrap().pending(), 0);
    }

    #[test]
    fn damaged_wrong_domain_and_oversized_outboxes_fail_closed() {
        let fixture = Fixture::new();
        let mut store = fixture.open();
        for bytes in [b"{}".to_vec(), vec![0; MAX_JSON_BYTES + 16_385]] {
            std::fs::write(fixture.path(), &bytes).unwrap();
            assert!(store.load().is_err());
            assert!(
                store
                    .compare_and_store(&Snapshot::default(), &snapshot(1))
                    .is_err()
            );
            assert_eq!(std::fs::read(fixture.path()).unwrap(), bytes);
        }
        protected_file::write(
            &fixture.path(),
            b"different-domain",
            &Snapshot::default().encode().unwrap(),
        )
        .unwrap();
        assert!(store.load().is_err());
        protected_file::write(&fixture.path(), ENTROPY, b"{\"version\":99}").unwrap();
        assert_eq!(store.load(), Err(Error::InvalidData));
        assert!(
            protected_file::write_bounded(&fixture.path(), ENTROPY, b"{}", MAX_JSON_BYTES + 1)
                .is_err()
        );
        assert!(
            protected_file::read_bounded(&fixture.path(), ENTROPY, MAX_JSON_BYTES + 1).is_err()
        );
    }
}
