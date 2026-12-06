use fp_core::recovery::*;
use std::collections::BTreeMap;

const OWNER: Owner = Owner {
    pid: 7,
    creation_filetime: 10,
    generation: 3,
};

struct Backend {
    journal: Option<Journal>,
    values: BTreeMap<Policy, RegistryValue>,
    state: OwnerState,
    save_fail: bool,
    readback_fail: bool,
    read_fail: Option<Policy>,
    write_fail: Option<Policy>,
    writes: usize,
    lose_owner_after: Option<usize>,
}

impl Default for Backend {
    fn default() -> Self {
        Self {
            journal: None,
            values: BTreeMap::new(),
            state: OwnerState::CurrentProcess,
            save_fail: false,
            readback_fail: false,
            read_fail: None,
            write_fail: None,
            writes: 0,
            lose_owner_after: None,
        }
    }
}

impl RecoveryBackend for Backend {
    fn load(&mut self) -> Result<Option<Journal>, RecoveryError> {
        if self.readback_fail && self.journal.is_some() {
            return Err(RecoveryError::Unavailable);
        }
        Ok(self.journal.clone())
    }
    fn save(&mut self, journal: &Journal) -> Result<(), RecoveryError> {
        if self.save_fail {
            return Err(RecoveryError::NotDurable);
        }
        self.journal = Some(Journal::decode(&journal.encode()?)?);
        Ok(())
    }
    fn owner_state(&mut self, _: Owner) -> OwnerState {
        if self.lose_owner_after.is_some_and(|n| self.writes >= n) {
            OwnerState::Unknown
        } else {
            self.state
        }
    }
    fn read_value(&mut self, policy: Policy) -> Result<Option<RegistryValue>, RecoveryError> {
        if self.read_fail == Some(policy) {
            return Err(RecoveryError::Unavailable);
        }
        Ok(self.values.get(&policy).cloned())
    }
    fn write_value(
        &mut self,
        policy: Policy,
        value: Option<&RegistryValue>,
    ) -> Result<(), RecoveryError> {
        assert!(self.journal.as_ref().is_some_and(|j| j.pending_count() > 0));
        self.writes += 1;
        if self.write_fail == Some(policy) {
            return Err(RecoveryError::Unavailable);
        }
        if let Some(value) = value {
            self.values.insert(policy, value.clone());
        } else {
            self.values.remove(&policy);
        }
        Ok(())
    }
}

#[test]
fn snapshots_all_original_types_and_absence_before_first_effect() {
    let mut backend = Backend::default();
    for (i, policy) in Policy::ALL.iter().take(12).enumerate() {
        backend.values.insert(
            *policy,
            RegistryValue::new(i as u32, vec![0, 255, i as u8, 0]).unwrap(),
        );
    }
    let before = backend.values.clone();
    let report = apply(&mut backend, OWNER, &Policy::ALL).unwrap();
    assert_eq!(
        report,
        ApplyReport {
            applied: 15,
            failed: 0
        }
    );
    assert_eq!(backend.journal.as_ref().unwrap().pending_count(), 15);
    assert_eq!(
        restore(&mut backend, OWNER).unwrap(),
        RestoreReport {
            restored: 15,
            remaining: 0
        }
    );
    assert_eq!(backend.values, before);
    assert_eq!(restore(&mut backend, OWNER).unwrap().restored, 0);
}

#[test]
fn snapshot_read_save_and_readback_errors_prevent_any_registry_writes() {
    for mode in 0..3 {
        let mut backend = Backend {
            save_fail: mode == 0,
            readback_fail: mode == 1,
            read_fail: (mode == 2).then_some(Policy::DisableGameDvr),
            ..Default::default()
        };
        assert!(apply(&mut backend, OWNER, &Policy::ALL).is_err());
        assert_eq!(backend.writes, 0);
        assert!(backend.values.is_empty());
    }
}

#[test]
fn pending_journal_cannot_be_overwritten_by_reapply() {
    let mut backend = Backend::default();
    apply(&mut backend, OWNER, &Policy::ALL).unwrap();
    let original = backend.journal.clone();
    assert_eq!(
        apply(
            &mut backend,
            Owner {
                generation: 4,
                ..OWNER
            },
            &Policy::ALL
        ),
        Err(RecoveryError::PendingRecovery)
    );
    assert_eq!(backend.journal, original);
    restore(&mut backend, OWNER).unwrap();
    apply(
        &mut backend,
        Owner {
            generation: 4,
            ..OWNER
        },
        &Policy::ALL,
    )
    .unwrap();
    assert_eq!(backend.journal.unwrap().owner().generation, 4);
}

#[test]
fn partial_apply_and_restore_keep_failed_entries_for_retry() {
    let mut backend = Backend {
        write_fail: Some(Policy::DisableTaskManager),
        ..Default::default()
    };
    assert_eq!(
        apply(&mut backend, OWNER, &Policy::ALL).unwrap(),
        ApplyReport {
            applied: 14,
            failed: 1
        }
    );
    assert_eq!(
        restore(&mut backend, OWNER).unwrap(),
        RestoreReport {
            restored: 14,
            remaining: 1
        }
    );
    assert_eq!(backend.journal.as_ref().unwrap().pending_count(), 1);
    backend.write_fail = None;
    assert_eq!(
        restore(&mut backend, OWNER).unwrap(),
        RestoreReport {
            restored: 1,
            remaining: 0
        }
    );
    assert!(backend.values.is_empty());
}

#[test]
fn failed_final_persistence_retains_original_recovery_authority() {
    let mut backend = Backend::default();
    apply(&mut backend, OWNER, &Policy::ALL).unwrap();
    backend.save_fail = true;
    assert_eq!(restore(&mut backend, OWNER), Err(RecoveryError::NotDurable));
    assert_eq!(backend.journal.as_ref().unwrap().pending_count(), 15);
    assert!(backend.values.is_empty());
    backend.save_fail = false;
    assert_eq!(restore(&mut backend, OWNER).unwrap().restored, 15);
}

#[test]
fn stale_owner_and_unknown_liveness_never_authorize_effects() {
    for state in [
        OwnerState::Dead,
        OwnerState::OtherLiveProcess,
        OwnerState::Unknown,
    ] {
        let mut backend = Backend {
            state,
            ..Default::default()
        };
        assert_eq!(
            apply(&mut backend, OWNER, &Policy::ALL),
            Err(RecoveryError::OwnerNotAuthorized)
        );
        assert_eq!(backend.writes, 0);
    }
    let mut backend = Backend::default();
    apply(&mut backend, OWNER, &Policy::ALL).unwrap();
    let writes = backend.writes;
    for owner in [
        Owner { pid: 8, ..OWNER },
        Owner {
            creation_filetime: 11,
            ..OWNER
        },
        Owner {
            generation: 4,
            ..OWNER
        },
    ] {
        assert_eq!(
            restore(&mut backend, owner),
            Err(RecoveryError::OwnerMismatch)
        );
    }
    for state in [OwnerState::OtherLiveProcess, OwnerState::Unknown] {
        backend.state = state;
        assert_eq!(
            restore(&mut backend, OWNER),
            Err(RecoveryError::OwnerNotAuthorized)
        );
    }
    assert_eq!(backend.writes, writes);
    backend.state = OwnerState::Dead;
    assert_eq!(restore(&mut backend, OWNER).unwrap().restored, 15);
}

#[test]
fn ownership_is_rechecked_before_each_effect_and_snapshot_survives_interruption() {
    let mut backend = Backend {
        lose_owner_after: Some(3),
        ..Default::default()
    };
    assert_eq!(
        apply(&mut backend, OWNER, &Policy::ALL),
        Err(RecoveryError::OwnerNotAuthorized)
    );
    assert_eq!(backend.writes, 3);
    assert_eq!(backend.journal.as_ref().unwrap().pending_count(), 15);
    backend.lose_owner_after = None;
    backend.state = OwnerState::Dead;
    assert_eq!(restore(&mut backend, OWNER).unwrap().restored, 15);
    assert!(backend.values.is_empty());
}

#[test]
fn bounds_versions_unknown_policies_and_duplicate_records_are_refused() {
    let mut backend = Backend::default();
    for policies in [vec![], vec![Policy::DisableTaskManager; 2]] {
        assert_eq!(
            apply(&mut backend, OWNER, &policies),
            Err(RecoveryError::InvalidJournal)
        );
    }
    assert!(RegistryValue::new(12, vec![]).is_err());
    assert!(RegistryValue::new(4, vec![0; MAX_VALUE_BYTES + 1]).is_err());
    apply(&mut backend, OWNER, &[Policy::DisableTaskManager]).unwrap();
    let encoded = backend.journal.as_ref().unwrap().encode().unwrap();
    let valid: serde_json::Value = serde_json::from_slice(&encoded).unwrap();
    for mode in 0..7 {
        let mut bad = valid.clone();
        match mode {
            0 => bad["version"] = 2.into(),
            1 => bad["owner"]["pid"] = 0.into(),
            2 => bad["entries"][0]["policy"] = "arbitrary_key".into(),
            3 => {
                let entry = bad["entries"][0].clone();
                bad["entries"].as_array_mut().unwrap().push(entry);
            }
            4 => bad["unexpected"] = true.into(),
            5 => bad["entries"][0]["prior"] = serde_json::json!({"kind":12,"bytes":[]}),
            _ => bad["owner"]["creation_filetime"] = 0.into(),
        }
        assert!(Journal::decode(&serde_json::to_vec(&bad).unwrap()).is_err());
    }
    assert!(Journal::decode(&vec![b' '; MAX_JOURNAL_BYTES + 1]).is_err());
    assert!(Journal::decode(b"broken").is_err());
    assert_eq!(backend.writes, 1);
}

#[test]
fn default_policy_locations_and_values_match_baseline() {
    let locations: Vec<_> = Policy::ALL.map(Policy::location).into_iter().collect();
    assert_eq!(locations.len(), 15);
    for (index, policy) in Policy::ALL.iter().enumerate() {
        assert!(!locations[..index].contains(&policy.location()));
        assert_eq!(policy.applied_value().kind(), 4);
        assert_eq!(
            policy.applied_value().bytes(),
            if index < 6 {
                &[1, 0, 0, 0]
            } else {
                &[0, 0, 0, 0]
            }
        );
    }
    assert_eq!(
        Policy::DisableTaskManager.location(),
        (
            "Software\\Microsoft\\Windows\\CurrentVersion\\Policies\\System",
            "DisableTaskMgr"
        )
    );
    assert_eq!(
        Policy::DisableFourFingerTap.location(),
        (
            "Software\\Microsoft\\Windows\\CurrentVersion\\PrecisionTouchPad",
            "FourFingerTapEnabled"
        )
    );
}

#[test]
fn restore_readback_failure_keeps_entry_even_when_write_succeeds() {
    let mut backend = Backend::default();
    apply(&mut backend, OWNER, &Policy::ALL).unwrap();
    backend.read_fail = Some(Policy::DisableTaskManager);
    assert_eq!(
        restore(&mut backend, OWNER).unwrap(),
        RestoreReport {
            restored: 14,
            remaining: 1
        }
    );
    assert!(backend.values.is_empty());
    backend.read_fail = None;
    assert_eq!(
        restore(&mut backend, OWNER).unwrap(),
        RestoreReport {
            restored: 1,
            remaining: 0
        }
    );
}

#[test]
fn total_encoded_snapshot_bound_refuses_before_policy_mutation() {
    let mut backend = Backend::default();
    for policy in Policy::ALL {
        backend.values.insert(
            policy,
            RegistryValue::new(3, vec![255; MAX_VALUE_BYTES]).unwrap(),
        );
    }
    let before = backend.values.clone();
    assert_eq!(
        apply(&mut backend, OWNER, &Policy::ALL),
        Err(RecoveryError::InvalidJournal)
    );
    assert_eq!(backend.writes, 0);
    assert_eq!(backend.values, before);
}

#[test]
fn save_readback_must_match_complete_snapshot_before_effects() {
    struct Truncated(Backend);
    impl RecoveryBackend for Truncated {
        fn load(&mut self) -> Result<Option<Journal>, RecoveryError> {
            Ok(None)
        }
        fn save(&mut self, journal: &Journal) -> Result<(), RecoveryError> {
            self.0.save(journal)
        }
        fn owner_state(&mut self, owner: Owner) -> OwnerState {
            self.0.owner_state(owner)
        }
        fn read_value(&mut self, policy: Policy) -> Result<Option<RegistryValue>, RecoveryError> {
            self.0.read_value(policy)
        }
        fn write_value(
            &mut self,
            policy: Policy,
            value: Option<&RegistryValue>,
        ) -> Result<(), RecoveryError> {
            self.0.write_value(policy, value)
        }
    }
    let mut backend = Truncated(Backend::default());
    assert_eq!(
        apply(&mut backend, OWNER, &Policy::ALL),
        Err(RecoveryError::NotDurable)
    );
    assert_eq!(backend.0.writes, 0);
}

#[test]
fn completed_journal_generation_cannot_be_reused_for_a_new_lock() {
    let mut backend = Backend::default();
    apply(&mut backend, OWNER, &Policy::ALL).unwrap();
    restore(&mut backend, OWNER).unwrap();
    let writes = backend.writes;
    for generation in [1, OWNER.generation] {
        assert_eq!(
            apply(
                &mut backend,
                Owner {
                    generation,
                    ..OWNER
                },
                &Policy::ALL
            ),
            Err(RecoveryError::StaleGeneration)
        );
    }
    assert_eq!(backend.writes, writes);
    let next = Owner {
        generation: OWNER.generation + 1,
        ..OWNER
    };
    apply(&mut backend, next, &Policy::ALL).unwrap();
    assert_eq!(
        restore(&mut backend, OWNER),
        Err(RecoveryError::OwnerMismatch)
    );
    assert_eq!(backend.journal.as_ref().unwrap().owner(), next);
    restore(&mut backend, next).unwrap();
}
