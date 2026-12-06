use std::path::PathBuf;

use fp_core::connect::{
    session::{MAX_PENDING_LEAVES, PendingLeaveStore, StoreError},
    wire::PendingLeave,
};
use zeroize::Zeroizing;

use crate::protected_file::{self, FileGate};

const ENTROPY: &[u8] = b"fairplay-connect-pending-leave|v1";

fn valid(records: &[PendingLeave]) -> bool {
    records.len() <= MAX_PENDING_LEAVES
        && records.iter().enumerate().all(|(index, record)| {
            record.is_valid()
                && !records[..index]
                    .iter()
                    .any(|previous| previous.attempt_id == record.attempt_id)
        })
}

pub struct WindowsPendingLeaveStore {
    path: PathBuf,
    coordination: PathBuf,
}

impl WindowsPendingLeaveStore {
    pub fn open(path: PathBuf) -> Result<Self, StoreError> {
        let coordination = protected_file::prepare(&path).map_err(|_| StoreError::Unavailable)?;
        Ok(Self { path, coordination })
    }

    pub fn migrate_legacy(&mut self) -> Result<(), StoreError> {
        use fp_core::connect::migration::{LEGACY_PENDING_FILE, merge_pending};
        let _gate = FileGate::acquire(&self.coordination).map_err(|_| StoreError::Unavailable)?;
        let directory = self.path.parent().ok_or(StoreError::InvalidData)?;
        let files = crate::state_files::StateFiles::new(directory.to_path_buf());
        let Some((legacy, identity)) = files
            .read_identified(
                LEGACY_PENDING_FILE,
                fp_core::connect::migration::MAX_LEGACY_PENDING_BYTES,
            )
            .map_err(|_| StoreError::Unavailable)?
        else {
            return Ok(());
        };
        let legacy = Zeroizing::new(legacy);
        let current = self.read_locked()?;
        let merged = merge_pending(&current, &legacy)?;
        let bytes =
            Zeroizing::new(serde_json::to_vec(&merged).map_err(|_| StoreError::InvalidData)?);
        protected_file::write(&self.path, ENTROPY, &bytes).map_err(|_| StoreError::NotDurable)?;
        if self.read_locked()? != merged {
            return Err(StoreError::NotDurable);
        }
        files
            .remove_identified(LEGACY_PENDING_FILE, &identity, &legacy)
            .map_err(|_| StoreError::NotDurable)?;
        Ok(())
    }

    fn read_locked(&self) -> Result<Vec<PendingLeave>, StoreError> {
        let Some(plain) =
            protected_file::read(&self.path, ENTROPY).map_err(|_| StoreError::Unavailable)?
        else {
            return Ok(Vec::new());
        };
        let records: Vec<PendingLeave> =
            serde_json::from_slice(&plain).map_err(|_| StoreError::InvalidData)?;
        if !valid(&records) {
            return Err(StoreError::InvalidData);
        }
        Ok(records)
    }
}

impl PendingLeaveStore for WindowsPendingLeaveStore {
    fn load(&mut self) -> Result<Vec<PendingLeave>, StoreError> {
        let _gate = FileGate::acquire(&self.coordination).map_err(|_| StoreError::Unavailable)?;
        self.read_locked()
    }

    fn compare_and_store(
        &mut self,
        expected: &[PendingLeave],
        replacement: &[PendingLeave],
    ) -> Result<(), StoreError> {
        if !valid(expected) || !valid(replacement) {
            return Err(StoreError::InvalidData);
        }
        let _gate = FileGate::acquire(&self.coordination).map_err(|_| StoreError::Unavailable)?;
        if self.read_locked()? != expected {
            return Err(StoreError::Conflict);
        }
        let bytes =
            Zeroizing::new(serde_json::to_vec(replacement).map_err(|_| StoreError::InvalidData)?);
        protected_file::write(&self.path, ENTROPY, &bytes).map_err(|_| StoreError::NotDurable)?;
        if self.read_locked()? != replacement {
            return Err(StoreError::NotDurable);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fp_core::connect::wire::LeaveReason;
    use rand_core::{OsRng, RngCore};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let mut nonce = [0; 16];
            OsRng.try_fill_bytes(&mut nonce).unwrap();
            let name = nonce.iter().map(|v| format!("{v:02x}")).collect::<String>();
            let path = std::env::temp_dir().join(format!("fairplay-pending-leave-{name}"));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> PathBuf {
            self.0.join("pending-leave.dat")
        }

        fn open(&self) -> WindowsPendingLeaveStore {
            WindowsPendingLeaveStore::open(self.path()).unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn record(n: usize) -> PendingLeave {
        PendingLeave {
            attempt_id: format!("attempt-{n:08}"),
            attempt_token: format!("secret-attempt-token-{n:08}"),
            reason: LeaveReason::Offline,
            at: 1_800_000_000,
        }
    }

    #[test]
    fn imports_legacy_json_only_after_encrypted_readback_and_resumes_partial_import() {
        let fixture = Fixture::new();
        let legacy = fixture
            .0
            .join(fp_core::connect::migration::LEGACY_PENDING_FILE);
        let records = vec![record(1), record(2)];
        let raw = serde_json::to_vec(&records).unwrap();
        std::fs::write(&legacy, &raw).unwrap();
        let mut store = fixture.open();
        store.migrate_legacy().unwrap();
        assert!(store.load().unwrap() == records);
        assert!(!legacy.exists());
        let cipher = std::fs::read(fixture.path()).unwrap();
        assert!(
            !cipher
                .windows(records[0].attempt_token.len())
                .any(|part| part == records[0].attempt_token.as_bytes())
        );
        std::fs::write(&legacy, raw).unwrap();
        drop(store);
        let mut reopened = fixture.open();
        reopened.migrate_legacy().unwrap();
        assert!(reopened.load().unwrap() == records);
        assert!(!legacy.exists());
    }

    #[test]
    fn corrupt_conflicting_or_blocked_legacy_import_preserves_both_stores() {
        let fixture = Fixture::new();
        let legacy = fixture
            .0
            .join(fp_core::connect::migration::LEGACY_PENDING_FILE);
        let mut store = fixture.open();
        store.compare_and_store(&[], &[record(1)]).unwrap();
        let original = std::fs::read(fixture.path()).unwrap();
        for raw in [
            b"invalid".to_vec(),
            serde_json::to_vec(&[record(1), record(1)]).unwrap(),
        ] {
            std::fs::write(&legacy, &raw).unwrap();
            assert!(store.migrate_legacy().is_err());
            assert_eq!(std::fs::read(&legacy).unwrap(), raw);
            assert_eq!(std::fs::read(fixture.path()).unwrap(), original);
        }
        let mut rotated = record(1);
        rotated.attempt_token.push_str("-rotated");
        let raw = serde_json::to_vec(&[rotated]).unwrap();
        std::fs::write(&legacy, &raw).unwrap();
        assert_eq!(store.migrate_legacy(), Err(StoreError::Conflict));
        assert_eq!(std::fs::read(&legacy).unwrap(), raw);
        assert_eq!(std::fs::read(fixture.path()).unwrap(), original);
        let _gate = FileGate::acquire(&store.coordination).unwrap();
        assert_eq!(store.migrate_legacy(), Err(StoreError::Unavailable));
        assert_eq!(std::fs::read(&legacy).unwrap(), raw);
    }

    #[test]
    fn denied_plaintext_delete_retains_encrypted_import_and_retries_without_duplicates() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
        let fixture = Fixture::new();
        let legacy = fixture
            .0
            .join(fp_core::connect::migration::LEGACY_PENDING_FILE);
        let raw = serde_json::to_vec(&[record(2)]).unwrap();
        std::fs::write(&legacy, &raw).unwrap();
        let mut store = fixture.open();
        store.compare_and_store(&[], &[record(1)]).unwrap();
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&legacy)
            .unwrap();
        assert_eq!(store.migrate_legacy(), Err(StoreError::NotDurable));
        assert_eq!(std::fs::read(&legacy).unwrap(), raw);
        assert!(store.load().unwrap() == [record(1), record(2)]);
        drop(held);
        drop(store);
        let mut restarted = fixture.open();
        restarted.migrate_legacy().unwrap();
        assert!(restarted.load().unwrap() == [record(1), record(2)]);
        assert!(!legacy.exists());
    }

    #[test]
    fn pending_leave_survives_restart_with_encrypted_credentials_and_exact_schema() {
        let fixture = Fixture::new();
        let records = vec![record(1), record(2)];
        let mut first = fixture.open();
        assert!(first.load().unwrap().is_empty());
        first.compare_and_store(&[], &records).unwrap();
        drop(first);
        let mut reopened = fixture.open();
        assert!(reopened.load().unwrap() == records);
        let cipher = std::fs::read(fixture.path()).unwrap();
        assert!(
            !cipher
                .windows(records[0].attempt_token.len())
                .any(|part| part == records[0].attempt_token.as_bytes())
        );
        let plain = protected_file::read(&fixture.path(), ENTROPY)
            .unwrap()
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&plain).unwrap();
        assert_eq!(json[0]["attempt_id"], records[0].attempt_id);
        assert_eq!(json[0]["attempt_token"], records[0].attempt_token);
        assert_eq!(json[0]["reason"], "offline");
        assert_eq!(json[0]["at"], records[0].at);
        reopened.compare_and_store(&records, &[]).unwrap();
        assert!(fixture.path().exists());
        assert!(fixture.open().load().unwrap().is_empty());
    }

    #[test]
    fn stale_writer_cannot_erase_another_attempt_or_new_token() {
        let fixture = Fixture::new();
        let mut first = fixture.open();
        let mut second = fixture.open();
        let old = first.load().unwrap();
        let next = vec![record(1)];
        second.compare_and_store(&old, &next).unwrap();
        assert_eq!(
            first.compare_and_store(&old, &[]),
            Err(StoreError::Conflict)
        );
        let mut rotated = next.clone();
        rotated[0].attempt_token = "rotated-new-attempt-token".into();
        second.compare_and_store(&next, &rotated).unwrap();
        assert_eq!(
            first.compare_and_store(&next, &[]),
            Err(StoreError::Conflict)
        );
        assert!(first.load().unwrap() == rotated);
    }

    #[test]
    fn pending_record_capacity_duplicates_and_invalid_tokens_are_refused() {
        let fixture = Fixture::new();
        let mut store = fixture.open();
        let records: Vec<_> = (0..MAX_PENDING_LEAVES).map(record).collect();
        store.compare_and_store(&[], &records).unwrap();
        let too_many: Vec<_> = (0..=MAX_PENDING_LEAVES).map(record).collect();
        assert_eq!(
            store.compare_and_store(&records, &too_many),
            Err(StoreError::InvalidData)
        );
        let duplicate = vec![record(1), record(1)];
        assert_eq!(
            store.compare_and_store(&records, &duplicate),
            Err(StoreError::InvalidData)
        );
        let mut invalid = record(1);
        invalid.attempt_token = "short".into();
        assert_eq!(
            store.compare_and_store(&records, &[invalid]),
            Err(StoreError::InvalidData)
        );
        assert!(store.load().unwrap() == records);
    }

    #[test]
    fn corrupt_plaintext_oversize_and_wrong_domain_files_never_become_empty() {
        let fixture = Fixture::new();
        let mut store = fixture.open();
        for bytes in [b"[]".to_vec(), vec![0u8; 100_000]] {
            std::fs::write(fixture.path(), &bytes).unwrap();
            assert!(store.load().is_err());
            assert!(store.compare_and_store(&[], &[]).is_err());
            assert_eq!(std::fs::read(fixture.path()).unwrap(), bytes);
        }
        protected_file::write(&fixture.path(), b"fairplay-native-lock|v1", b"[]").unwrap();
        assert!(store.load().is_err());
        protected_file::write(&fixture.path(), ENTROPY, b"{}").unwrap();
        assert!(matches!(store.load(), Err(StoreError::InvalidData)));
        protected_file::write(
            &fixture.path(),
            ENTROPY,
            &serde_json::to_vec(&vec![record(1), record(1)]).unwrap(),
        )
        .unwrap();
        assert!(matches!(store.load(), Err(StoreError::InvalidData)));
    }

    #[test]
    fn pending_writes_and_reads_fail_closed_while_other_transaction_owns_gate() {
        let fixture = Fixture::new();
        let mut store = fixture.open();
        let held = FileGate::acquire(&store.coordination).unwrap();
        assert!(matches!(store.load(), Err(StoreError::Unavailable)));
        assert_eq!(
            store.compare_and_store(&[], &[record(1)]),
            Err(StoreError::Unavailable)
        );
        drop(held);
        store.compare_and_store(&[], &[record(1)]).unwrap();
    }
}
