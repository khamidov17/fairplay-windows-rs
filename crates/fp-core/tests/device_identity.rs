use fp_core::crypto::device;
use fp_core::device_identity::*;
use p256::{SecretKey, pkcs8::EncodePublicKey};

#[derive(Default)]
struct Memory {
    id: Option<String>,
    stamp: bool,
    writes: usize,
    fail_id: bool,
    fail_stamp: bool,
    lie: bool,
    change_then_fail: bool,
}

impl LegacyStore for Memory {
    fn read_id(&mut self) -> Result<Option<String>, IdentityError> {
        Ok(self.id.clone())
    }
    fn has_bound_stamp(&mut self) -> Result<bool, IdentityError> {
        Ok(self.stamp)
    }
    fn persist_id(&mut self, id: &str) -> Result<(), IdentityError> {
        self.writes += 1;
        if self.change_then_fail {
            self.id = Some(id.into());
            return Err(IdentityError::NotDurable);
        }
        if self.fail_id {
            return Err(IdentityError::NotDurable);
        }
        if !self.lie {
            self.id = Some(id.into());
        }
        Ok(())
    }
    fn persist_stamp(&mut self) -> Result<(), IdentityError> {
        if self.fail_stamp {
            return Err(IdentityError::NotDurable);
        }
        self.stamp = true;
        Ok(())
    }
}

fn derived() -> String {
    derive_v2(&(0..32).collect::<Vec<_>>(), "machine-1").unwrap()
}

fn public(byte: u8) -> Vec<u8> {
    let secret = SecretKey::from_slice(&[byte; 32]).unwrap();
    secret
        .public_key()
        .to_public_key_der()
        .unwrap()
        .as_bytes()
        .to_vec()
}

#[test]
fn v2_hmac_is_exact_utf8_domain_and_first_sixteen_bytes() {
    let secret: Vec<_> = (0..32).collect();
    assert_eq!(derived(), "22e430bc1d511244e889a63e82052fe3");
    assert_eq!(
        derive_v2(&secret, "机房-1").unwrap(),
        "b3b923cc938de9d11dccdfe05e23abb5"
    );
    assert_ne!(derive_v2(&[3; 32], "machine-1").unwrap(), derived());
    assert_ne!(derive_v2(&secret, "machine-2").unwrap(), derived());
    assert!(derive_v2(&[0; 31], "machine").is_err());
    assert!(derive_v2(&secret, "").is_err());
    assert_eq!(LEGACY_UNTIL_UNIX, 1_801_353_600);
}

#[test]
fn legacy_id_codec_accepts_csharp_bom_trim_and_refuses_corruption() {
    assert_eq!(
        parse_legacy_id("\u{feff}  legacy-device-id-01\r\n".as_bytes()).unwrap(),
        "legacy-device-id-01"
    );
    for invalid in [
        b"".as_slice(),
        b"short",
        b"bad|id|01",
        &[0xff, 0xfe],
        &[b'x'; 1025],
    ] {
        assert_eq!(parse_legacy_id(invalid), Err(IdentityError::Corrupt));
    }
}

#[test]
fn migration_occurs_immediately_and_stamped_identity_is_stable_across_cutoff() {
    let mut store = Memory {
        id: Some("legacy-device-id-01".into()),
        ..Default::default()
    };
    let value = derived();
    let first = resolve_legacy(&mut store, Some(&value), "", LEGACY_UNTIL_UNIX - 1).unwrap();
    assert_eq!(first.id, value);
    assert_eq!(first.origin, Origin::MachineBound);
    assert!(store.stamp);
    let writes = store.writes;
    assert_eq!(
        resolve_legacy(&mut store, Some(&value), "", LEGACY_UNTIL_UNIX + 1).unwrap(),
        first
    );
    assert_eq!(store.writes, writes);
}

#[test]
fn failed_migration_preserves_legacy_only_before_cutoff_and_only_if_readback_unchanged() {
    let mut store = Memory {
        id: Some("legacy-device-id-01".into()),
        fail_id: true,
        ..Default::default()
    };
    let value = derived();
    let result = resolve_legacy(&mut store, Some(&value), "", LEGACY_UNTIL_UNIX - 1).unwrap();
    assert_eq!(result.id, "legacy-device-id-01");
    assert!(result.legacy_fallback);
    assert_eq!(
        resolve_legacy(&mut store, Some(&value), "", LEGACY_UNTIL_UNIX),
        Err(IdentityError::NotDurable)
    );
    store.stamp = true;
    assert_eq!(
        resolve_legacy(&mut store, Some(&value), "", LEGACY_UNTIL_UNIX - 1),
        Err(IdentityError::NotDurable)
    );
    store.stamp = false;
    store.change_then_fail = true;
    assert_eq!(
        resolve_legacy(&mut store, Some(&value), "", LEGACY_UNTIL_UNIX - 1),
        Err(IdentityError::NotDurable)
    );
}

#[test]
fn unstamped_success_remains_stable_but_unreadable_or_unsaved_identity_is_never_reported_durable() {
    let value = derived();
    let mut store = Memory {
        fail_stamp: true,
        ..Default::default()
    };
    assert_eq!(
        resolve_legacy(&mut store, Some(&value), "", 0).unwrap().id,
        value
    );
    assert!(!store.stamp);
    assert_eq!(
        resolve_legacy(&mut store, Some(&value), "", 0).unwrap().id,
        value
    );
    let mut store = Memory {
        lie: true,
        ..Default::default()
    };
    assert_eq!(
        resolve_legacy(&mut store, Some(&value), "", 0),
        Err(IdentityError::NotDurable)
    );
    assert_eq!(
        resolve_legacy(&mut store, None, "plain-new-id-01", 0),
        Err(IdentityError::NotDurable)
    );
}

#[test]
fn optional_plain_fallback_preserves_existing_id_and_requires_persisted_new_id() {
    let mut store = Memory::default();
    assert_eq!(
        resolve_legacy(&mut store, None, "plain-new-id-01", 0)
            .unwrap()
            .id,
        "plain-new-id-01"
    );
    assert_eq!(
        resolve_legacy(&mut store, None, "different-id-02", 0)
            .unwrap()
            .id,
        "plain-new-id-01"
    );
    assert_eq!(store.writes, 1);
    store.id = Some("bad|id|01".into());
    assert_eq!(
        resolve_legacy(&mut store, Some(&derived()), "", 0),
        Err(IdentityError::Corrupt)
    );
}

#[test]
fn public_key_records_and_legacy_key_upgrade_are_bound_without_replacing_identity() {
    let key = public(1);
    let id = device::derive_id(&key).unwrap();
    let record = IdentityRecord::new(id.clone(), Origin::PublicKey, Some(id)).unwrap();
    assert_eq!(
        IdentityRecord::decode(&record.encode().unwrap()).unwrap(),
        record
    );
    let mut legacy = IdentityRecord::new(derived(), Origin::MachineBound, None).unwrap();
    assert!(!format!("{record:?}").contains(record.id()));
    assert!(!format!("{legacy:?}").contains(legacy.id()));
    legacy.bind_public_key(&key).unwrap();
    assert_eq!(legacy.id(), derived());
    let before = legacy.clone();
    assert_eq!(
        legacy.bind_public_key(&public(2)),
        Err(IdentityError::Mismatch)
    );
    assert_eq!(legacy, before);
}

#[test]
fn identity_record_refuses_invalid_origins_keys_versions_and_unknown_fields() {
    assert!(IdentityRecord::new("legacy-device-id-01".into(), Origin::PublicKey, None).is_err());
    assert!(IdentityRecord::new("legacy-device-id-01".into(), Origin::MachineBound, None).is_err());
    assert!(IdentityRecord::decode(b"{}").is_err());
    assert!(IdentityRecord::decode(&vec![b' '; MAX_RECORD_BYTES + 1]).is_err());
    let record = IdentityRecord::new(derived(), Origin::MachineBound, None).unwrap();
    let mut value: serde_json::Value = serde_json::from_slice(&record.encode().unwrap()).unwrap();
    value["extra"] = true.into();
    assert!(IdentityRecord::decode(&serde_json::to_vec(&value).unwrap()).is_err());
    value.as_object_mut().unwrap().remove("extra");
    value["version"] = 2.into();
    assert!(IdentityRecord::decode(&serde_json::to_vec(&value).unwrap()).is_err());
}
