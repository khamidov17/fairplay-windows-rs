use super::{Entry, Error, Event, MAX_ENTRY_BYTES, MAX_JSON_BYTES, MAX_TIME, Snapshot};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LegacySource {
    Events,
    Kills,
}

impl LegacySource {
    pub fn filename(self) -> &'static str {
        match self {
            Self::Events => "event-outbox.jsonl",
            Self::Kills => "kill-outbox.jsonl",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Import {
    source: LegacySource,
    identity: String,
    bytes: usize,
    digest: [u8; 32],
}

fn valid_identity(identity: &str) -> bool {
    !identity.is_empty()
        && identity.len() <= 128
        && identity
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b':')
}

pub(super) fn valid_imports(imports: &[Import]) -> bool {
    imports.len() <= 2
        && imports.iter().enumerate().all(|(index, entry)| {
            valid_identity(&entry.identity)
                && entry.bytes <= MAX_JSON_BYTES
                && imports[..index]
                    .iter()
                    .all(|prior| prior.source != entry.source)
        })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyEvent {
    aid: String,
    token: String,
    #[serde(default)]
    session: Option<String>,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    detail: String,
    #[serde(default)]
    time: String,
    #[serde(default = "one")]
    count: u32,
    #[serde(default)]
    due: i64,
    #[serde(default)]
    auth: u8,
}

fn one() -> u32 {
    1
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyKill {
    attempt_id: String,
    token: String,
    #[serde(default)]
    session: Option<String>,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    detail: String,
    #[serde(default)]
    client_time: String,
}

impl Snapshot {
    pub fn import_legacy(
        &self,
        source: LegacySource,
        identity: &str,
        bytes: &[u8],
        now: i64,
    ) -> Result<Self, Error> {
        self.validate()?;
        if !valid_identity(identity)
            || bytes.len() > MAX_JSON_BYTES
            || !(0..=MAX_TIME).contains(&now)
        {
            return Err(Error::InvalidData);
        }
        let prior = self
            .imports
            .iter()
            .find(|entry| entry.source == source && entry.identity == identity);
        let start = if let Some(prior) = prior {
            if bytes.len() < prior.bytes
                || Sha256::digest(&bytes[..prior.bytes]).as_slice() != prior.digest
            {
                return Err(Error::Conflict);
            }
            if bytes.len() > prior.bytes && prior.bytes != 0 && bytes[prior.bytes - 1] != b'\n' {
                return Err(Error::Conflict);
            }
            prior.bytes
        } else {
            0
        };
        let mut replacement = self.clone();
        let body = if start == 0 {
            bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)
        } else {
            &bytes[start..]
        };
        for line in body.split(|byte| *byte == b'\n') {
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            if line.len() > MAX_ENTRY_BYTES {
                return Err(Error::InvalidData);
            }
            let mut entry = match source {
                LegacySource::Events => {
                    let legacy: LegacyEvent =
                        serde_json::from_slice(line).map_err(|_| Error::InvalidData)?;
                    Entry {
                        id: 0,
                        event: Event {
                            attempt_id: legacy.aid,
                            token: legacy.token,
                            session: legacy.session,
                            kind: legacy.kind,
                            detail: legacy.detail,
                            client_time: legacy.time,
                        },
                        count: legacy.count,
                        due: legacy.due,
                        auth: legacy.auth,
                        legacy_kill: false,
                        watchdog: None,
                    }
                }
                LegacySource::Kills => {
                    let legacy: LegacyKill =
                        serde_json::from_slice(line).map_err(|_| Error::InvalidData)?;
                    let time = if legacy.client_time.is_empty() {
                        time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(now) * 1_000_000)
                            .map_err(|_| Error::InvalidData)?
                            .format(&time::format_description::well_known::Rfc3339)
                            .map_err(|_| Error::InvalidData)?
                    } else {
                        legacy.client_time
                    };
                    Entry {
                        id: 0,
                        event: Event {
                            attempt_id: legacy.attempt_id,
                            token: legacy.token,
                            session: legacy.session.filter(|session| !session.is_empty()),
                            kind: legacy.kind,
                            detail: legacy.detail,
                            client_time: time,
                        },
                        count: 1,
                        due: 0,
                        auth: 0,
                        legacy_kill: true,
                        watchdog: None,
                    }
                }
            };
            entry.id = replacement.next_id;
            replacement.next_id = replacement
                .next_id
                .checked_add(1)
                .ok_or(Error::InvalidData)?;
            replacement.entries.push(entry);
            if replacement.entries.len() > super::MAX_ENTRIES {
                return Err(Error::InvalidData);
            }
        }
        replacement.imports.retain(|entry| entry.source != source);
        replacement.imports.push(Import {
            source,
            identity: identity.to_owned(),
            bytes: bytes.len(),
            digest: Sha256::digest(bytes).into(),
        });
        replacement.validate()?;
        Ok(replacement)
    }

    pub fn finish_legacy_import(&self, source: LegacySource) -> Result<Self, Error> {
        self.validate()?;
        let mut replacement = self.clone();
        replacement.imports.retain(|entry| entry.source != source);
        Ok(replacement)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outbox::{MAX_ENTRIES, Outbox, Store};

    const EVENT: &str = "{\"aid\":\"attempt-one\",\"token\":\"private-token\",\"session\":\"session-one\",\"type\":\"blocked_shortcut\",\"detail\":\"Alt+Tab\",\"time\":\"2026-12-06T00:00:00Z\",\"count\":3,\"due\":1000,\"auth\":4}\n";
    const KILL: &str = "{\"attempt_id\":\"attempt-one\",\"token\":\"private-token\",\"session\":\"session-one\",\"type\":\"watchdog_app_killed\",\"detail\":\"crash\",\"client_time\":\"2026-12-06T00:00:00Z\"}\n";

    struct Memory(Snapshot);
    impl Store for Memory {
        fn load(&mut self) -> Result<Snapshot, Error> {
            Ok(self.0.clone())
        }
        fn compare_and_store(
            &mut self,
            expected: &Snapshot,
            replacement: &Snapshot,
        ) -> Result<(), Error> {
            if &self.0 != expected {
                return Err(Error::Conflict);
            }
            self.0 = replacement.clone();
            Ok(())
        }
    }

    #[test]
    fn exact_source_fields_and_duplicate_lines_survive_without_recoalescing() {
        let raw = EVENT.repeat(2);
        let snapshot = Snapshot::default()
            .import_legacy(LegacySource::Events, "1:2", raw.as_bytes(), 0)
            .unwrap();
        assert_eq!(snapshot.pending(), 2);
        assert_ne!(snapshot.entries[0].id, snapshot.entries[1].id);
        assert_eq!(snapshot.entries[0].event, snapshot.entries[1].event);
        assert_eq!(
            (
                snapshot.entries[0].count,
                snapshot.entries[0].due,
                snapshot.entries[0].auth
            ),
            (3, 1000, 4)
        );
        let mut outbox = Outbox::open(Memory(snapshot)).unwrap();
        assert!(outbox.next_request(999).unwrap().is_none());
        let request = outbox.next_request(1000).unwrap().unwrap();
        assert_eq!(request.count(), 2);
        assert_eq!(request.token(), "private-token");
        assert_eq!(request.session(), Some("session-one"));
        let body: serde_json::Value = serde_json::from_slice(&request.body()).unwrap();
        assert_eq!(body["events"][0]["detail"], "Alt+Tab (x3 in 10 s)");
        assert_eq!(body["events"][0]["client_time"], "2026-12-06T00:00:00Z");
        assert_eq!(
            outbox
                .complete(request, Some(401), None, 1000, |_| None)
                .unwrap()
                .discarded,
            2
        );
    }

    #[test]
    fn import_receipt_survives_restart_and_retains_new_identical_events_by_file_identity() {
        let original = Snapshot::default()
            .import_legacy(LegacySource::Events, "1:2", EVENT.as_bytes(), 0)
            .unwrap();
        let restarted = Snapshot::decode(&original.encode().unwrap()).unwrap();
        assert_eq!(
            restarted
                .import_legacy(LegacySource::Events, "1:2", EVENT.as_bytes(), 0)
                .unwrap(),
            original
        );
        let appended = restarted
            .import_legacy(LegacySource::Events, "1:2", EVENT.repeat(2).as_bytes(), 0)
            .unwrap();
        assert_eq!(appended.pending(), 2);
        assert_eq!(
            restarted.import_legacy(LegacySource::Events, "1:2", KILL.as_bytes(), 0),
            Err(Error::Conflict)
        );
        let distinct_file = restarted
            .import_legacy(LegacySource::Events, "1:3", EVENT.as_bytes(), 0)
            .unwrap();
        assert_eq!(distinct_file.pending(), 2);
        let completed = restarted
            .finish_legacy_import(LegacySource::Events)
            .unwrap();
        assert_eq!(
            completed
                .import_legacy(LegacySource::Events, "1:2", EVENT.as_bytes(), 0)
                .unwrap()
                .pending(),
            2
        );
        let mut delivered = restarted;
        delivered.entries.clear();
        assert_eq!(
            delivered
                .import_legacy(LegacySource::Events, "1:2", EVENT.as_bytes(), 0)
                .unwrap()
                .pending(),
            0
        );
    }

    #[test]
    fn corrupt_or_full_migration_refuses_without_dropping_any_record() {
        let base = Snapshot::default();
        for bad in [
            format!("{EVENT}invalid\n"),
            EVENT.replace("\"count\":3", "\"count\":0"),
            EVENT.replace("\"auth\":4", "\"auth\":5"),
            EVENT.replace("\"due\":1000", "\"due\":-1"),
        ] {
            assert!(
                base.import_legacy(LegacySource::Events, "1:2", bad.as_bytes(), 0)
                    .is_err()
            );
        }
        assert_eq!(base.pending(), 0);
        let full = base
            .import_legacy(
                LegacySource::Events,
                "1:2",
                EVENT.repeat(MAX_ENTRIES).as_bytes(),
                0,
            )
            .unwrap();
        assert!(
            full.import_legacy(LegacySource::Kills, "1:3", KILL.as_bytes(), 0)
                .is_err()
        );
        assert_eq!(full.pending(), MAX_ENTRIES);
    }

    #[test]
    fn kill_events_remain_single_and_preserve_source_auth_and_transient_rules() {
        let snapshot = Snapshot::default()
            .import_legacy(LegacySource::Kills, "1:2", KILL.repeat(2).as_bytes(), 0)
            .unwrap();
        let mut outbox = Outbox::open(Memory(snapshot)).unwrap();
        let first = outbox.next_request(0).unwrap().unwrap();
        assert_eq!(first.count(), 1);
        let transient = outbox
            .complete(first, Some(503), None, 0, |_| None)
            .unwrap();
        assert_eq!(transient.retry_at, None);
        let second = outbox.next_request(0).unwrap().unwrap();
        let denied = outbox
            .complete(second, Some(401), None, 0, |_| {
                panic!("kill source never refreshes auth")
            })
            .unwrap();
        assert_eq!(denied.discarded, 1);
        assert!(outbox.next_request(4999).unwrap().is_none());
        let retry = outbox.next_request(5000).unwrap().unwrap();
        assert_eq!(
            outbox
                .complete(retry, Some(200), None, 5000, |_| None)
                .unwrap()
                .delivered,
            1
        );
        assert_eq!(outbox.pending(), 0);
    }
}
