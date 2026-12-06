use fp_core::accessibility::*;
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Default)]
struct Memory {
    record: Option<Snapshot>,
    fail_write: bool,
    lie_write: bool,
    write_then_fail: bool,
    writes: usize,
    history: Rc<RefCell<Vec<&'static str>>>,
}
impl Store for Memory {
    fn load(&mut self) -> Result<Option<Snapshot>, Error> {
        Ok(self.record.clone())
    }
    fn compare_and_store(
        &mut self,
        expected: Option<&Snapshot>,
        next: Option<&Snapshot>,
    ) -> Result<(), Error> {
        assert_eq!(self.record.as_ref(), expected);
        self.writes += 1;
        self.history.borrow_mut().push("journal");
        if self.fail_write {
            return Err(Error::NotDurable);
        }
        if !self.lie_write {
            self.record = next.cloned();
        }
        if self.write_then_fail {
            return Err(Error::NotDurable);
        }
        Ok(())
    }
}
struct Backend {
    flags: [u32; 3],
    fail: Option<Feature>,
    lie: bool,
    read_fail: bool,
    sets: usize,
    history: Rc<RefCell<Vec<&'static str>>>,
}
impl Hotkeys for Backend {
    fn read(&mut self, feature: Feature) -> Result<bool, Error> {
        if self.read_fail {
            return Err(Error::Effect);
        }
        Ok(self.flags[feature as usize] & HOTKEY_ACTIVE != 0)
    }
    fn set(&mut self, feature: Feature, active: bool) -> Result<(), Error> {
        self.sets += 1;
        self.history.borrow_mut().push("effect");
        if self.fail == Some(feature) {
            return Err(Error::Effect);
        }
        if !self.lie {
            self.flags[feature as usize] = merge_hotkey(self.flags[feature as usize], active);
        }
        Ok(())
    }
}
fn fixture() -> (Memory, Backend) {
    let store = Memory::default();
    let backend = Backend {
        flags: [0x105, 0x102, 0x204],
        fail: None,
        lie: false,
        read_fail: false,
        sets: 0,
        history: store.history.clone(),
    };
    (store, backend)
}
fn owner() -> Binding {
    Binding::new(42, 500, 1).unwrap()
}

#[test]
fn durable_snapshot_precedes_every_effect_and_relock_keeps_true_originals() {
    let (mut store, mut backend) = fixture();
    let original = backend.flags;
    disable(&mut store, &mut backend, owner()).unwrap();
    assert_eq!(store.history.borrow()[0], "journal");
    assert_eq!(backend.flags, [0x101, 0x102, 0x200]);
    disable(&mut store, &mut backend, owner()).unwrap();
    backend.flags[0] |= 0x8000;
    restore(&mut store, &mut backend, owner()).unwrap();
    assert_eq!(
        backend.flags,
        [original[0] | 0x8000, original[1], original[2]]
    );
    assert!(store.record.is_none());
}

#[test]
fn failed_or_lying_snapshot_never_changes_accessibility() {
    for kind in 0..3 {
        let (mut store, mut backend) = fixture();
        store.fail_write = kind == 0;
        store.lie_write = kind == 1;
        store.write_then_fail = kind == 2;
        assert_eq!(
            disable(&mut store, &mut backend, owner()),
            Err(Error::NotDurable)
        );
        assert_eq!(backend.sets, 0);
    }
}

#[test]
fn partial_disable_and_restore_retain_only_failed_pending_work() {
    let (mut store, mut backend) = fixture();
    backend.fail = Some(Feature::Filter);
    assert_eq!(
        disable(&mut store, &mut backend, owner()),
        Err(Error::Effect)
    );
    assert_eq!(store.record.as_ref().unwrap().pending(), [true; 3]);
    assert_eq!(
        restore(&mut store, &mut backend, owner()),
        Err(Error::Effect)
    );
    assert_eq!(
        store.record.as_ref().unwrap().pending(),
        [false, true, false]
    );
    backend.fail = None;
    let before = backend.sets;
    restore(&mut store, &mut backend, owner()).unwrap();
    assert_eq!(backend.sets, before + 1);
    assert!(store.record.is_none());
}

#[test]
fn uncertain_restore_commit_is_retryable_and_never_discards_other_pending_bits() {
    let (mut store, mut backend) = fixture();
    disable(&mut store, &mut backend, owner()).unwrap();
    store.write_then_fail = true;
    assert_eq!(
        restore(&mut store, &mut backend, owner()),
        Err(Error::NotDurable)
    );
    assert_eq!(
        store.record.as_ref().unwrap().pending(),
        [false, true, true]
    );
    store.write_then_fail = false;
    restore(&mut store, &mut backend, owner()).unwrap();
    assert!(store.record.is_none());
    assert_eq!(backend.flags, [0x105, 0x102, 0x204]);
}

#[test]
fn relock_after_partial_restore_rearms_without_overwriting_original() {
    let (mut store, mut backend) = fixture();
    disable(&mut store, &mut backend, owner()).unwrap();
    backend.fail = Some(Feature::Toggle);
    assert_eq!(
        restore(&mut store, &mut backend, owner()),
        Err(Error::Effect)
    );
    backend.fail = None;
    disable(&mut store, &mut backend, owner()).unwrap();
    assert_eq!(store.record.as_ref().unwrap().pending(), [true; 3]);
    restore(&mut store, &mut backend, owner()).unwrap();
    assert_eq!(backend.flags, [0x105, 0x102, 0x204]);
}

#[test]
fn crash_reload_owner_generation_mismatch_and_lying_effect_are_safe() {
    let (mut store, mut backend) = fixture();
    disable(&mut store, &mut backend, owner()).unwrap();
    let bytes = Snapshot::encode(store.record.as_ref()).unwrap();
    store.record = Snapshot::decode(&bytes).unwrap();
    let before = backend.sets;
    for other in [
        Binding::new(43, 500, 1).unwrap(),
        Binding::new(42, 501, 1).unwrap(),
        Binding::new(42, 500, 2).unwrap(),
    ] {
        assert_eq!(
            disable(&mut store, &mut backend, other),
            Err(Error::Conflict)
        );
        assert_eq!(
            restore(&mut store, &mut backend, other),
            Err(Error::Conflict)
        );
    }
    assert_eq!(backend.sets, before);
    backend.lie = true;
    assert_eq!(
        restore(&mut store, &mut backend, owner()),
        Err(Error::Effect)
    );
    assert_eq!(
        store.record.as_ref().unwrap().pending(),
        [true, false, true]
    );
    backend.lie = false;
    restore(&mut store, &mut backend, owner()).unwrap();
}

#[test]
fn codec_rejects_unknown_fields_invalid_binding_and_oversized_records() {
    assert!(Binding::new(0, 1, 1).is_err());
    assert!(Binding::new(1, 0, 1).is_err());
    assert!(Binding::new(1, 1, 0).is_err());
    assert_eq!(Snapshot::decode(b"null").unwrap(), None);
    assert!(Snapshot::decode(b"{}").is_err());
    assert!(Snapshot::decode(&vec![b' '; 4097]).is_err());
    let (mut store, mut backend) = fixture();
    disable(&mut store, &mut backend, owner()).unwrap();
    let mut value: serde_json::Value =
        serde_json::from_slice(&Snapshot::encode(store.record.as_ref()).unwrap()).unwrap();
    value["version"] = 2.into();
    assert!(Snapshot::decode(&serde_json::to_vec(&value).unwrap()).is_err());
    value["version"] = 1.into();
    value["extra"] = true.into();
    assert!(Snapshot::decode(&serde_json::to_vec(&value).unwrap()).is_err());
    assert_eq!(merge_hotkey(u32::MAX, false), !4u32);
    assert_eq!(merge_hotkey(1, true), 5);
}

#[test]
fn initial_read_failure_and_final_tombstone_failure_do_not_erase_recovery() {
    let (mut store, mut backend) = fixture();
    backend.read_fail = true;
    assert_eq!(
        disable(&mut store, &mut backend, owner()),
        Err(Error::Effect)
    );
    assert_eq!(backend.sets, 0);
    assert_eq!(store.writes, 0);
    backend.read_fail = false;
    disable(&mut store, &mut backend, owner()).unwrap();
    store.write_then_fail = true;
    for _ in 0..3 {
        assert_eq!(
            restore(&mut store, &mut backend, owner()),
            Err(Error::NotDurable)
        );
    }
    assert_eq!(store.record.as_ref().unwrap().pending(), [false; 3]);
    store.write_then_fail = false;
    store.fail_write = true;
    let before = backend.sets;
    assert_eq!(
        restore(&mut store, &mut backend, owner()),
        Err(Error::NotDurable)
    );
    assert!(store.record.is_some());
    assert_eq!(backend.sets, before);
    store.fail_write = false;
    restore(&mut store, &mut backend, owner()).unwrap();
    assert!(store.record.is_none());
    assert_eq!(backend.sets, before);
}

#[test]
fn csharp_journal_is_read_as_the_original_hotkey_bits_and_anything_else_is_refused() {
    assert_eq!(
        legacy_hotkeys(br#"{"Sticky":5,"Filter":2,"Toggle":4}"#),
        Some([true, false, true])
    );
    for bad in [
        &b"{ nope"[..],
        br#"{"Sticky":1}"#,
        br#"{"Sticky":-1,"Filter":0,"Toggle":0}"#,
        br#"null"#,
        &[b' '; 5000][..],
    ] {
        assert_eq!(legacy_hotkeys(bad), None);
    }
}
