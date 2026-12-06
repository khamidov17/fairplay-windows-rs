use super::session::{MAX_PENDING_LEAVES, StoreError};
use super::wire::PendingLeave;

pub const LEGACY_PENDING_FILE: &str = "pending-leave.json";
pub const MAX_LEGACY_PENDING_BYTES: usize = 64 * 1024;

pub fn merge_pending(
    current: &[PendingLeave],
    legacy: &[u8],
) -> Result<Vec<PendingLeave>, StoreError> {
    if legacy.len() > MAX_LEGACY_PENDING_BYTES || !valid(current) {
        return Err(StoreError::InvalidData);
    }
    let records: Vec<PendingLeave> =
        serde_json::from_slice(legacy).map_err(|_| StoreError::InvalidData)?;
    if !valid(&records) {
        return Err(StoreError::InvalidData);
    }
    let mut merged = current.to_vec();
    for record in records {
        if let Some(existing) = merged
            .iter()
            .find(|item| item.attempt_id == record.attempt_id)
        {
            if existing != &record {
                return Err(StoreError::Conflict);
            }
        } else {
            merged.push(record);
        }
    }
    if !valid(&merged) {
        return Err(StoreError::InvalidData);
    }
    Ok(merged)
}

fn valid(records: &[PendingLeave]) -> bool {
    records.len() <= MAX_PENDING_LEAVES
        && records.iter().enumerate().all(|(index, record)| {
            record.is_valid()
                && records[..index]
                    .iter()
                    .all(|previous| previous.attempt_id != record.attempt_id)
        })
}

#[cfg(test)]
mod tests {
    use super::super::wire::LeaveReason;
    use super::*;

    fn record(number: usize) -> PendingLeave {
        PendingLeave {
            attempt_id: format!("attempt-{number:08}"),
            attempt_token: format!("attempt-secret-token-{number:08}"),
            reason: LeaveReason::Offline,
            at: 1_800_000_000,
        }
    }

    #[test]
    fn preserves_exact_legacy_records_and_restarts_idempotently() {
        let raw = br#"[{"attempt_id":"attempt-00000001","attempt_token":"attempt-secret-token-00000001","reason":"offline","at":1800000000}]"#;
        let merged = merge_pending(&[record(2)], raw).unwrap();
        assert!(merged == [record(2), record(1)]);
        assert!(merge_pending(&merged, raw).unwrap() == merged);
    }

    #[test]
    fn refuses_rotated_token_or_changed_reason_without_choosing_authority() {
        let mut rotated = record(1);
        rotated.attempt_token.push_str("-new");
        assert!(matches!(
            merge_pending(&[record(1)], &serde_json::to_vec(&[rotated]).unwrap()),
            Err(StoreError::Conflict)
        ));
        let mut changed = record(1);
        changed.reason = LeaveReason::BeforeAnswering;
        assert!(matches!(
            merge_pending(&[record(1)], &serde_json::to_vec(&[changed]).unwrap()),
            Err(StoreError::Conflict)
        ));
    }

    #[test]
    fn refuses_corruption_duplicates_and_capacity_overflow_without_eviction() {
        for bad in [b"null".as_slice(), b"{}", b"[null]", b"["] {
            assert!(merge_pending(&[], bad).is_err());
        }
        assert!(merge_pending(&[], &vec![32; MAX_LEGACY_PENDING_BYTES + 1]).is_err());
        assert!(merge_pending(&[], &serde_json::to_vec(&[record(1), record(1)]).unwrap()).is_err());
        let full: Vec<_> = (0..MAX_PENDING_LEAVES).map(record).collect();
        assert!(
            merge_pending(
                &full,
                &serde_json::to_vec(&[record(MAX_PENDING_LEAVES)]).unwrap()
            )
            .is_err()
        );
        assert!(merge_pending(&full, b"[]").unwrap() == full);
    }
}
