use crate::protected_file::{self, FileGate};
use fp_core::outbox::{Error, MAX_JSON_BYTES, Snapshot, Store};
use std::path::PathBuf;

const ENTROPY: &[u8] = b"fairplay-event-outbox|v1";

pub struct WindowsOutboxStore {
    path: PathBuf,
    coordination: PathBuf,
}

impl WindowsOutboxStore {
    pub fn open(path: PathBuf) -> Result<Self, Error> {
        let coordination = protected_file::prepare(&path).map_err(|_| Error::Unavailable)?;
        Ok(Self { path, coordination })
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
