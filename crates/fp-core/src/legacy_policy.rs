use crate::recovery::{MAX_JOURNAL_BYTES, Policy, RecoveryError, RegistryValue};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use std::collections::BTreeSet;

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Entry {
    sub_key: String,
    name: String,
    existed: bool,
    prior_kind: i32,
    prior_value: Option<String>,
}

fn invalid() -> RecoveryError {
    RecoveryError::InvalidJournal
}
fn utf16(value: &str, multi: bool) -> Result<Vec<u8>, RecoveryError> {
    if value.contains('\0') {
        return Err(invalid());
    }
    let mut units: Vec<u16> = if multi {
        value
            .split('\n')
            .flat_map(|s| s.encode_utf16().chain(Some(0)))
            .collect()
    } else {
        value.encode_utf16().collect()
    };
    units.push(0);
    Ok(units.into_iter().flat_map(u16::to_le_bytes).collect())
}

pub fn decode(bytes: &[u8]) -> Result<Vec<(Policy, Option<RegistryValue>)>, RecoveryError> {
    if bytes.len() > MAX_JOURNAL_BYTES {
        return Err(invalid());
    }
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    let entries: Vec<Entry> = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    if entries.len() > Policy::ALL.len() {
        return Err(invalid());
    }
    let mut seen = BTreeSet::new();
    let mut result = Vec::new();
    for entry in entries {
        let policy = Policy::ALL
            .into_iter()
            .find(|p| {
                let (key, name) = p.location();
                key.eq_ignore_ascii_case(&entry.sub_key) && name.eq_ignore_ascii_case(&entry.name)
            })
            .ok_or_else(invalid)?;
        if !seen.insert(policy) {
            return Err(invalid());
        }
        let prior = if !entry.existed {
            None
        } else {
            let value = entry.prior_value.ok_or_else(invalid)?;
            let bytes = match entry.prior_kind {
                1 | 2 => utf16(&value, false)?,
                3 => STANDARD.decode(value).map_err(|_| invalid())?,
                4 => value
                    .trim()
                    .parse::<i32>()
                    .map_err(|_| invalid())?
                    .to_le_bytes()
                    .to_vec(),
                7 => utf16(&value, true)?,
                11 => value
                    .trim()
                    .parse::<i64>()
                    .map_err(|_| invalid())?
                    .to_le_bytes()
                    .to_vec(),
                _ => return Err(invalid()),
            };
            Some(RegistryValue::new(entry.prior_kind as u32, bytes)?)
        };
        result.push((policy, prior));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn entry(policy: Policy, kind: i32, value: serde_json::Value) -> serde_json::Value {
        let (key, name) = policy.location();
        serde_json::json!({"SubKey":key,"Name":name,"Existed":true,"PriorKind":kind,"PriorValue":value})
    }
    #[test]
    fn exact_source_registry_types_and_absence_are_preserved() {
        let policies = Policy::ALL;
        let mut rows = vec![
            entry(policies[0], 1, "plain学生".into()),
            entry(policies[1], 2, "%PATH%".into()),
            entry(policies[2], 3, "AAH/".into()),
            entry(policies[3], 4, "-2147483648".into()),
            entry(policies[4], 7, "first\nsecond\n".into()),
            entry(policies[5], 11, "-9223372036854775808".into()),
        ];
        let mut absent = entry(policies[6], 0, serde_json::Value::Null);
        absent["Existed"] = false.into();
        rows.push(absent);
        let got = decode(&serde_json::to_vec(&rows).unwrap()).unwrap();
        assert_eq!(
            got[0].1.as_ref().unwrap().bytes(),
            utf16("plain学生", false).unwrap()
        );
        assert_eq!(got[1].1.as_ref().unwrap().kind(), 2);
        assert_eq!(got[2].1.as_ref().unwrap().bytes(), [0, 1, 255]);
        assert_eq!(got[3].1.as_ref().unwrap().bytes(), i32::MIN.to_le_bytes());
        assert_eq!(
            got[4].1.as_ref().unwrap().bytes(),
            utf16("first\nsecond\n", true).unwrap()
        );
        assert_eq!(got[5].1.as_ref().unwrap().bytes(), i64::MIN.to_le_bytes());
        assert_eq!(got[6].1, None);
    }
    #[test]
    fn unknown_targets_duplicates_bad_types_and_size_are_refused_before_effects() {
        let mut row = entry(Policy::DisableTaskManager, 4, "1".into());
        row["SubKey"] = "Software\\OtherApp".into();
        assert!(decode(&serde_json::to_vec(&vec![row]).unwrap()).is_err());
        let row = entry(Policy::DisableTaskManager, 4, "1".into());
        assert!(decode(&serde_json::to_vec(&vec![row.clone(), row]).unwrap()).is_err());
        for (kind, value) in [
            (4, "overflow"),
            (11, "9223372036854775808"),
            (3, "bad="),
            (0, "unknown"),
            (1, "a\0b"),
        ] {
            assert!(
                decode(
                    &serde_json::to_vec(&vec![entry(
                        Policy::DisableTaskManager,
                        kind,
                        value.into()
                    )])
                    .unwrap()
                )
                .is_err()
            );
        }
        assert!(decode(&vec![b' '; MAX_JOURNAL_BYTES + 1]).is_err());
    }
}
