use fp_core::clipboard::*;

#[derive(Default)]
struct Store {
    content: Vec<u8>,
    unsupported: Vec<u32>,
    sequence: u32,
    clears: usize,
    writes: usize,
    reads: usize,
    fail_read: bool,
    fail_clear: bool,
    fail_write: bool,
    fail_sequence: bool,
    foreign_after_clear: bool,
}

impl ClipboardStore for Store {
    fn read(&mut self) -> Result<ClipboardSnapshot, ClipboardError> {
        self.reads += 1;
        if self.fail_read {
            return Err(ClipboardError::Unavailable);
        }
        let formats = if self.content.is_empty() {
            vec![]
        } else {
            vec![ClipboardFormat::new(13, self.content.clone())?]
        };
        ClipboardSnapshot::new(formats, self.unsupported.clone())
    }
    fn clear(&mut self) -> Result<(), ClipboardError> {
        self.clears += 1;
        if self.fail_clear {
            return Err(ClipboardError::Unavailable);
        }
        self.content.clear();
        self.sequence = self.sequence.wrapping_add(1);
        Ok(())
    }
    fn write(&mut self, snapshot: &ClipboardSnapshot) -> Result<(), ClipboardError> {
        self.writes += 1;
        if self.fail_write {
            return Err(ClipboardError::Unavailable);
        }
        self.content = snapshot
            .formats()
            .first()
            .map_or(vec![], |format| format.bytes().to_vec());
        self.sequence = self.sequence.wrapping_add(1);
        Ok(())
    }
    fn clear_and_sequence(&mut self) -> Result<u32, ClipboardError> {
        self.clear()?;
        let token = self.sequence()?;
        if self.foreign_after_clear {
            self.foreign_after_clear = false;
            self.content = b"foreign write after atomic wipe".to_vec();
            self.sequence = self.sequence.wrapping_add(1);
        }
        Ok(token)
    }
    fn sequence(&mut self) -> Result<u32, ClipboardError> {
        if self.fail_sequence {
            Err(ClipboardError::Unavailable)
        } else {
            Ok(self.sequence)
        }
    }
}

#[test]
fn keeper_captures_once_and_restores_original_only_after_successful_clear_and_write() {
    let mut store = Store {
        content: b"student".to_vec(),
        unsupported: vec![2],
        ..Default::default()
    };
    let mut keeper = ClipboardKeeper::default();
    keeper.engage(&mut store).unwrap();
    assert_eq!(keeper.unsupported(), &[2]);
    store.content = b"exam".to_vec();
    keeper.engage(&mut store).unwrap();
    assert_eq!(store.reads, 1);
    assert_eq!(store.content, b"exam");
    store.fail_clear = true;
    assert!(keeper.release(&mut store).is_err());
    assert!(keeper.is_engaged());
    assert_eq!(store.writes, 0);
    assert_eq!(store.content, b"exam");
    store.fail_clear = false;
    store.fail_write = true;
    assert!(keeper.release(&mut store).is_err());
    assert!(keeper.is_engaged());
    assert!(store.content.is_empty());
    store.fail_write = false;
    keeper.release(&mut store).unwrap();
    assert_eq!(store.content, b"student");
    assert!(!keeper.is_engaged());
    let clears = store.clears;
    keeper.release(&mut store).unwrap();
    assert_eq!(store.clears, clears);
}

#[test]
fn failed_engage_keeps_original_and_retries_clear_without_rereading_exam_content() {
    let mut store = Store {
        content: b"student".to_vec(),
        fail_clear: true,
        ..Default::default()
    };
    let mut keeper = ClipboardKeeper::default();
    assert!(keeper.engage(&mut store).is_err());
    assert!(keeper.is_engaged());
    store.content = b"intervening".to_vec();
    store.fail_clear = false;
    keeper.engage(&mut store).unwrap();
    assert_eq!(store.reads, 1);
    keeper.release(&mut store).unwrap();
    assert_eq!(store.content, b"student");
}

#[test]
fn unreadable_clipboard_is_not_destroyed_and_empty_saved_content_still_requires_clear() {
    let mut store = Store {
        fail_read: true,
        ..Default::default()
    };
    let mut keeper = ClipboardKeeper::default();
    assert!(keeper.engage(&mut store).is_err());
    assert!(!keeper.is_engaged());
    assert_eq!(store.clears, 0);
    store.fail_read = false;
    keeper.engage(&mut store).unwrap();
    store.content = b"exam".to_vec();
    store.fail_clear = true;
    assert!(keeper.release(&mut store).is_err());
    assert!(keeper.is_engaged());
    store.fail_clear = false;
    keeper.release(&mut store).unwrap();
    assert!(store.content.is_empty());
    assert_eq!(store.writes, 0);
}

#[test]
fn dku_discard_forgets_student_data_without_restoring_or_touching_live_clipboard() {
    let mut store = Store {
        content: b"student".to_vec(),
        ..Default::default()
    };
    let mut keeper = ClipboardKeeper::default();
    keeper.engage(&mut store).unwrap();
    store.content = b"exam".to_vec();
    keeper.discard();
    keeper.release(&mut store).unwrap();
    assert_eq!(store.content, b"exam");
    assert_eq!(store.writes, 0);
    assert!(!keeper.is_engaged());
}

#[test]
fn sequence_guard_accepts_post_clear_token_and_allows_legitimate_copies() {
    let mut store = Store {
        sequence: u32::MAX,
        ..Default::default()
    };
    let mut guard = ClipboardGuard::default();
    assert_eq!(guard.clear_now(&mut store, 0), PollResult::Cleared);
    assert_eq!(store.sequence, 0);
    assert_eq!(guard.poll(&mut store, false, 1), PollResult::Unchanged);
    store.content = b"allowed".to_vec();
    store.sequence = 1;
    assert_eq!(guard.poll(&mut store, true, 2), PollResult::Allowed);
    assert_eq!(store.content, b"allowed");
    assert_eq!(guard.poll(&mut store, false, 3), PollResult::Unchanged);
    store.sequence = 2;
    assert_eq!(guard.poll(&mut store, false, 4), PollResult::Cleared);
    assert!(store.content.is_empty());
    assert_eq!(guard.poll(&mut store, false, 5), PollResult::Unchanged);
}

#[test]
fn wipe_failure_retries_same_sequence_and_reports_at_five_second_intervals() {
    let mut store = Store {
        sequence: 1,
        fail_clear: true,
        ..Default::default()
    };
    let mut guard = ClipboardGuard::default();
    for (now, report) in [
        (0, false),
        (4999, false),
        (5000, true),
        (9999, false),
        (10000, true),
        (9000, false),
    ] {
        assert_eq!(
            guard.poll(&mut store, false, now),
            PollResult::Failed { report }
        );
    }
    assert_eq!(store.clears, 6);
    store.fail_clear = false;
    assert_eq!(guard.poll(&mut store, false, 10_001), PollResult::Cleared);
    store.fail_sequence = true;
    assert_eq!(
        guard.poll(&mut store, false, 15_000),
        PollResult::Failed { report: true }
    );
}

#[test]
fn snapshot_limits_reject_duplicate_and_unbounded_formats_and_tab_separation_is_directional() {
    assert!(ClipboardFormat::new(0, vec![1]).is_err());
    assert!(ClipboardFormat::new(13, vec![]).is_err());
    assert!(ClipboardFormat::new(13, vec![0; MAX_FORMAT_BYTES + 1]).is_err());
    assert!(
        ClipboardSnapshot::new(
            vec![
                ClipboardFormat::new(1, vec![1]).unwrap(),
                ClipboardFormat::new(1, vec![2]).unwrap()
            ],
            vec![]
        )
        .is_err()
    );
    assert!(ClipboardSnapshot::new(vec![], vec![2, 2]).is_err());
    assert!(
        ClipboardSnapshot::new(vec![ClipboardFormat::new(1, vec![1]).unwrap()], vec![1]).is_err()
    );
    assert!(
        ClipboardSnapshot::new(
            (1..=33)
                .map(|id| ClipboardFormat::new(id, vec![1]).unwrap())
                .collect(),
            vec![]
        )
        .is_err()
    );
    assert!(
        ClipboardSnapshot::new(
            (1..=5)
                .map(|id| ClipboardFormat::new(id, vec![0; MAX_FORMAT_BYTES]).unwrap())
                .collect(),
            vec![]
        )
        .is_err()
    );
    for from in -1..4 {
        for to in -1..4 {
            assert_eq!(should_clear_between_tabs(from, to), from == 0 && to > 0);
        }
    }
}

#[test]
fn foreign_write_after_atomic_clear_is_not_adopted_as_the_guards_own_sequence() {
    let mut store = Store {
        sequence: 10,
        foreign_after_clear: true,
        ..Default::default()
    };
    let mut guard = ClipboardGuard::default();
    assert_eq!(guard.clear_now(&mut store, 0), PollResult::Cleared);
    assert_eq!(store.sequence, 12);
    assert!(!store.content.is_empty());
    assert_eq!(guard.poll(&mut store, false, 1), PollResult::Cleared);
    assert!(store.content.is_empty());
    assert_eq!(guard.poll(&mut store, false, 2), PollResult::Unchanged);
}
