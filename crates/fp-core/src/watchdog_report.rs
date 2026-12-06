use crate::outbox::Event;
use crate::recovery::Owner;
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

pub const MARKER_FILE: &str = "locked.marker";
pub const MAX_MARKER_BYTES: usize = 16 * 1024;
pub const KILLED_KIND: &str = "watchdog_app_killed";
pub const MISSING_KIND: &str = "win_watchdog_missing";
pub const MISSING_DETAIL: &str = "lock marker removed while locked";
pub const DIRECT_DELIVERY_RESERVATION_MS: i64 = 15_000;
pub const KILLED_DETAIL: &str = "FairPlay was force-quit while locked";
const DOTNET_FILETIME_EPOCH: i64 = 504_911_232_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoticeId {
    pub owner: Owner,
    pub episode: u64,
}

impl NoticeId {
    pub fn killed(owner: Owner) -> Self {
        Self { owner, episode: 0 }
    }

    pub fn valid(self) -> bool {
        self.owner.pid != 0 && self.owner.creation_filetime != 0 && self.owner.generation != 0
    }

    pub fn kind(self) -> &'static str {
        if self.episode == 0 {
            KILLED_KIND
        } else {
            MISSING_KIND
        }
    }
}

pub fn request(event: &Event, version: &str) -> Option<crate::http::ApiRequest> {
    if !event.valid() || !matches!(event.kind.as_str(), KILLED_KIND | MISSING_KIND) {
        return None;
    }
    let mut request = crate::http::ApiRequest::new(
        crate::http::Method::Post,
        format!("api/student/attempts/{}/events", event.attempt_id),
        version,
    );
    request.bearer = zeroize::Zeroizing::new(event.token.clone());
    request.session = zeroize::Zeroizing::new(event.session.clone().unwrap_or_default());
    request.body = zeroize::Zeroizing::new(serde_json::to_vec(&serde_json::json!({
        "events": [{"type": event.kind, "detail": event.detail, "client_time": event.client_time}]
    })).ok()?);
    Some(request)
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Marker {
    attempt_id: String,
    token: String,
    #[serde(default)]
    session: String,
    owner_pid: u32,
    owner_start_ticks: i64,
    #[serde(default)]
    lock_generation: u64,
}

impl Drop for Marker {
    fn drop(&mut self) {
        self.token.zeroize();
        self.session.zeroize();
    }
}

#[derive(Clone)]
pub struct ManagedReport {
    owner: Owner,
    event: Event,
}

impl ManagedReport {
    pub fn from_marker(owner: Owner, bytes: &[u8]) -> Option<Self> {
        if bytes.len() > MAX_MARKER_BYTES
            || owner.pid == 0
            || owner.creation_filetime == 0
            || owner.generation == 0
        {
            return None;
        }
        let mut marker: Marker = serde_json::from_slice(bytes).ok()?;
        let creation = marker
            .owner_start_ticks
            .checked_sub(DOTNET_FILETIME_EPOCH)
            .and_then(|value| u64::try_from(value).ok())?;
        if marker.owner_pid != owner.pid
            || creation != owner.creation_filetime
            || marker.lock_generation != owner.generation
        {
            return None;
        }
        let event = Event {
            attempt_id: std::mem::take(&mut marker.attempt_id),
            token: std::mem::take(&mut marker.token),
            session: (!marker.session.is_empty()).then(|| std::mem::take(&mut marker.session)),
            kind: KILLED_KIND.to_owned(),
            detail: KILLED_DETAIL.to_owned(),
            client_time: String::new(),
        };
        event.valid().then_some(Self { owner, event })
    }

    pub fn owner(&self) -> Owner {
        self.owner
    }

    pub fn event(&self, client_time: &str) -> Option<Event> {
        let mut event = self.event.clone();
        event.client_time = client_time.to_owned();
        event.valid().then_some(event)
    }

    pub fn missing_at(&self, now_ms: i64) -> Option<Event> {
        let mut event = self.event_at(now_ms)?;
        event.kind = MISSING_KIND.to_owned();
        event.detail = MISSING_DETAIL.to_owned();
        Some(event)
    }

    pub fn event_at(&self, now_ms: i64) -> Option<Event> {
        let time = time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(now_ms) * 1_000_000)
            .ok()?
            .format(&time::format_description::well_known::Rfc3339)
            .ok()?;
        self.event(&time)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outbox::{MAX_ENTRIES, Snapshot};

    fn owner() -> Owner {
        Owner {
            pid: 123,
            creation_filetime: 9876,
            generation: 7,
        }
    }
    fn marker() -> serde_json::Value {
        serde_json::json!({"ServerUrl":"https://untrusted.invalid/", "AttemptId":"attempt-one", "Token":"private-token", "Session":"session-one", "OwnerPid":123, "OwnerStartTicks":DOTNET_FILETIME_EPOCH + 9876, "LockGeneration":7})
    }

    #[test]
    fn network_request_uses_only_bound_attempt_and_fixed_event_fields() {
        let report =
            ManagedReport::from_marker(owner(), &serde_json::to_vec(&marker()).unwrap()).unwrap();
        for event in [
            report.event_at(1_800_000_000_000).unwrap(),
            report.missing_at(1_800_000_000_000).unwrap(),
        ] {
            let request = request(&event, "0.9.0").unwrap();
            assert_eq!(request.endpoint, "api/student/attempts/attempt-one/events");
            assert_eq!(request.bearer.as_str(), "private-token");
            assert_eq!(request.session.as_str(), "session-one");
            let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
            assert_eq!(body["events"][0]["type"], event.kind);
            assert_eq!(body["events"][0]["detail"], event.detail);
            assert!(
                !String::from_utf8(request.body.to_vec())
                    .unwrap()
                    .contains("untrusted.invalid")
            );
        }
        let mut invalid = report.event_at(0).unwrap();
        invalid.attempt_id = "../elsewhere".to_owned();
        assert!(request(&invalid, "0.9.0").is_none());
    }

    #[test]
    fn marker_credentials_bind_to_exact_process_lifetime_and_lock_generation() {
        let report =
            ManagedReport::from_marker(owner(), &serde_json::to_vec(&marker()).unwrap()).unwrap();
        let event = report.event("2026-12-06T00:00:00Z").unwrap();
        assert_eq!(event.attempt_id, "attempt-one");
        assert_eq!(event.token, "private-token");
        assert_eq!(event.session.as_deref(), Some("session-one"));
        assert_eq!(event.kind, KILLED_KIND);
        assert_eq!(event.detail, KILLED_DETAIL);
        for (field, invalid) in [
            ("OwnerPid", serde_json::json!(124)),
            (
                "OwnerStartTicks",
                serde_json::json!(DOTNET_FILETIME_EPOCH + 9877),
            ),
            ("OwnerStartTicks", serde_json::json!(i64::MIN)),
            ("OwnerStartTicks", serde_json::json!(0)),
            ("LockGeneration", serde_json::json!(6)),
            ("AttemptId", serde_json::json!("../wrong")),
            ("Token", serde_json::json!("")),
        ] {
            let mut changed = marker();
            changed[field] = invalid;
            assert!(
                ManagedReport::from_marker(owner(), &serde_json::to_vec(&changed).unwrap())
                    .is_none()
            );
        }
        let mut legacy = marker();
        legacy.as_object_mut().unwrap().remove("LockGeneration");
        assert!(
            ManagedReport::from_marker(owner(), &serde_json::to_vec(&legacy).unwrap()).is_none()
        );
        assert!(ManagedReport::from_marker(owner(), &vec![0; MAX_MARKER_BYTES + 1]).is_none());
    }

    #[test]
    fn durable_owner_receipt_prevents_duplicate_report_without_deduplicating_other_events() {
        let report =
            ManagedReport::from_marker(owner(), &serde_json::to_vec(&marker()).unwrap()).unwrap();
        let first = Snapshot::default()
            .record_watchdog(owner(), report.event("first").unwrap())
            .unwrap();
        let restarted = Snapshot::decode(&first.encode().unwrap()).unwrap();
        assert_eq!(
            restarted
                .record_watchdog(owner(), report.event("later retry").unwrap())
                .unwrap(),
            first
        );
        let next_owner = Owner {
            generation: 8,
            ..owner()
        };
        assert_eq!(
            first
                .record_watchdog(next_owner, report.event("other generation").unwrap())
                .unwrap()
                .pending(),
            2
        );
        let legacy = "{\"aid\":\"attempt-one\",\"token\":\"token\",\"type\":\"event\"}\n"
            .repeat(MAX_ENTRIES);
        let full = Snapshot::default()
            .import_legacy(
                crate::outbox::LegacySource::Events,
                "1:2",
                legacy.as_bytes(),
                0,
            )
            .unwrap();
        assert_eq!(
            full.record_watchdog(owner(), report.event("time").unwrap()),
            Err(crate::outbox::Error::Busy)
        );
        assert_eq!(full.pending(), MAX_ENTRIES);
    }

    #[test]
    fn watchdog_and_previous_run_receipts_are_independent_and_survive_serialization() {
        let report =
            ManagedReport::from_marker(owner(), &serde_json::to_vec(&marker()).unwrap()).unwrap();
        let first = Snapshot::default()
            .record_watchdog(owner(), report.event("first").unwrap())
            .unwrap();
        let mut previous = report.event("second").unwrap();
        previous.kind = "previous_run_killed".to_owned();
        previous.detail = "FairPlay ended while locked last time".to_owned();
        let both = first
            .record_recovered_marker([7; 32], previous.clone(), 0)
            .unwrap();
        assert_eq!(both.pending(), 2);
        let reloaded = Snapshot::decode(&both.encode().unwrap()).unwrap();
        assert_eq!(
            reloaded
                .record_recovered_marker([7; 32], previous.clone(), 100)
                .unwrap(),
            both
        );
        assert_eq!(
            reloaded
                .record_watchdog(owner(), report.event("later").unwrap())
                .unwrap(),
            both
        );
        assert_eq!(
            reloaded
                .record_recovered_marker([8; 32], previous, 100)
                .unwrap()
                .pending(),
            3
        );
    }
}
