use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;
use zeroize::{Zeroize, Zeroizing};

mod migration;
pub use migration::LegacySource;

pub const MAX_ENTRIES: usize = 500;
pub const MAX_BATCH: usize = 20;
pub const MAX_AUTH_ATTEMPTS: u8 = 5;
pub const MAX_ENTRY_BYTES: usize = 8192;
pub const MAX_JSON_BYTES: usize = 4 * 1024 * 1024;
pub const COALESCE_MILLIS: i64 = 10_000;
const BLOCKED_SHORTCUT: &str = "blocked_shortcut";
const MAX_TIME: i64 = 253_402_300_799_999;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub attempt_id: String,
    pub token: String,
    pub session: Option<String>,
    pub kind: String,
    pub detail: String,
    pub client_time: String,
}

impl Drop for Event {
    fn drop(&mut self) {
        self.token.zeroize();
        if let Some(session) = &mut self.session {
            session.zeroize();
        }
    }
}

impl fmt::Debug for Event {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Event")
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl Event {
    pub(crate) fn valid(&self) -> bool {
        safe(&self.attempt_id, 128)
            && self
                .attempt_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
            && safe(&self.token, 3999)
            && self.session.as_deref().is_none_or(|value| safe(value, 256))
            && safe(&self.kind, 64)
            && self.detail.len() <= 2048
            && self.client_time.len() <= 64
    }
}

fn safe(value: &str, limit: usize) -> bool {
    !value.is_empty()
        && value.len() <= limit
        && value.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: u64,
    event: Event,
    count: u32,
    due: i64,
    auth: u8,
    #[serde(default, skip_serializing_if = "is_false")]
    legacy_kill: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    watchdog: Option<crate::watchdog_report::NoticeId>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    version: u8,
    next_id: u64,
    retry_not_before: i64,
    entries: Vec<Entry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    imports: Vec<migration::Import>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_watchdog_owner: Option<crate::recovery::Owner>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_watchdog_missing: Option<crate::watchdog_report::NoticeId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_recovered_marker: Option<[u8; 32]>,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            version: 1,
            next_id: 1,
            retry_not_before: 0,
            entries: Vec::new(),
            imports: Vec::new(),
            last_watchdog_owner: None,
            last_watchdog_missing: None,
            last_recovered_marker: None,
        }
    }
}

impl Snapshot {
    pub fn pending(&self) -> usize {
        self.entries.len()
    }

    pub fn encode(&self) -> Result<Zeroizing<Vec<u8>>, Error> {
        self.validate()?;
        let bytes = Zeroizing::new(serde_json::to_vec(self).map_err(|_| Error::InvalidData)?);
        if bytes.len() > MAX_JSON_BYTES {
            return Err(Error::InvalidData);
        }
        Ok(bytes)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() > MAX_JSON_BYTES {
            return Err(Error::InvalidData);
        }
        let snapshot: Self = serde_json::from_slice(bytes).map_err(|_| Error::InvalidData)?;
        snapshot.validate()?;
        Ok(snapshot)
    }

    fn validate(&self) -> Result<(), Error> {
        if self.version != 1
            || self.next_id == 0
            || !(0..=MAX_TIME).contains(&self.retry_not_before)
            || self.entries.len() > MAX_ENTRIES
            || !migration::valid_imports(&self.imports)
            || self
                .last_watchdog_missing
                .is_some_and(|id| !id.valid() || id.episode == 0)
            || self.last_watchdog_owner.is_some_and(|owner| {
                owner.pid == 0 || owner.creation_filetime == 0 || owner.generation == 0
            })
        {
            return Err(Error::InvalidData);
        }
        let mut previous = 0;
        let mut notices = Vec::new();
        for entry in &self.entries {
            if entry.id <= previous
                || entry.id >= self.next_id
                || !entry.event.valid()
                || entry.watchdog.is_some_and(|id| {
                    !id.valid() || id.kind() != entry.event.kind || !entry.legacy_kill
                })
                || entry.count == 0
                || entry.auth >= MAX_AUTH_ATTEMPTS
                || !(0..=MAX_TIME).contains(&entry.due)
                || Zeroizing::new(serde_json::to_vec(entry).map_err(|_| Error::InvalidData)?).len()
                    > MAX_ENTRY_BYTES
            {
                return Err(Error::InvalidData);
            }
            if let Some(id) = entry.watchdog {
                if notices.contains(&id) {
                    return Err(Error::InvalidData);
                }
                notices.push(id);
            }
            previous = entry.id;
        }
        Ok(())
    }

    pub fn record_watchdog(
        &self,
        owner: crate::recovery::Owner,
        event: Event,
    ) -> Result<Self, Error> {
        self.record_watchdog_notice(crate::watchdog_report::NoticeId::killed(owner), event, 0)
    }

    pub fn watchdog_missing_episode(&self, owner: crate::recovery::Owner) -> u64 {
        self.last_watchdog_missing
            .filter(|id| id.owner == owner)
            .map_or(0, |id| id.episode)
    }

    pub fn watchdog_event(&self, id: crate::watchdog_report::NoticeId) -> Option<Event> {
        self.entries
            .iter()
            .find(|entry| entry.watchdog == Some(id))
            .map(|entry| entry.event.clone())
    }

    pub fn record_watchdog_notice(
        &self,
        id: crate::watchdog_report::NoticeId,
        event: Event,
        due: i64,
    ) -> Result<Self, Error> {
        self.validate()?;
        if !id.valid()
            || event.kind != id.kind()
            || !event.valid()
            || !(0..=MAX_TIME).contains(&due)
        {
            return Err(Error::InvalidData);
        }
        if (id.episode == 0 && self.last_watchdog_owner == Some(id.owner))
            || (id.episode != 0 && self.watchdog_missing_episode(id.owner) >= id.episode)
        {
            if id.episode != 0
                && self
                    .watchdog_event(id)
                    .is_some_and(|existing| existing != event)
            {
                return Err(Error::Conflict);
            }
            return Ok(self.clone());
        }
        if self.entries.len() == MAX_ENTRIES {
            return Err(Error::Busy);
        }
        let mut replacement = self.clone();
        let entry_id = replacement.next_id;
        replacement.next_id = entry_id.checked_add(1).ok_or(Error::InvalidData)?;
        replacement.entries.push(Entry {
            id: entry_id,
            event,
            count: 1,
            due,
            auth: 0,
            legacy_kill: true,
            watchdog: Some(id),
        });
        if id.episode == 0 {
            replacement.last_watchdog_owner = Some(id.owner);
        } else {
            replacement.last_watchdog_missing = Some(id);
        }
        replacement.validate()?;
        Ok(replacement)
    }

    pub fn finish_watchdog_notice(
        &self,
        id: crate::watchdog_report::NoticeId,
        event: &Event,
        delivered: bool,
        now: i64,
    ) -> Result<Self, Error> {
        self.validate()?;
        if !id.valid() || !(0..=MAX_TIME).contains(&now) {
            return Err(Error::InvalidData);
        }
        let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.watchdog == Some(id))
        else {
            return Ok(self.clone());
        };
        if self.entries[index].event != *event {
            return Err(Error::Conflict);
        }
        let mut replacement = self.clone();
        if delivered {
            replacement.entries.remove(index);
        } else {
            replacement.entries[index].due = now;
        }
        replacement.validate()?;
        Ok(replacement)
    }
}

impl Snapshot {
    pub fn record_recovered_marker(
        &self,
        digest: [u8; 32],
        event: Event,
        now: i64,
    ) -> Result<Self, Error> {
        self.validate()?;
        if event.kind != "previous_run_killed" || !event.valid() || !(0..=MAX_TIME).contains(&now) {
            return Err(Error::InvalidData);
        }
        if self.last_recovered_marker == Some(digest) {
            return Ok(self.clone());
        }
        if self.entries.len() == MAX_ENTRIES {
            return Err(Error::Busy);
        }
        let mut replacement = self.clone();
        let id = replacement.next_id;
        replacement.next_id = id.checked_add(1).ok_or(Error::InvalidData)?;
        replacement.entries.push(Entry {
            id,
            event,
            count: 1,
            due: now,
            auth: 0,
            legacy_kill: false,
            watchdog: None,
        });
        replacement.last_recovered_marker = Some(digest);
        replacement.validate()?;
        Ok(replacement)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidData,
    Unavailable,
    Conflict,
    NotDurable,
    Busy,
    Stale,
    ReloadRequired,
}

pub trait Store {
    fn load(&mut self) -> Result<Snapshot, Error>;
    fn compare_and_store(
        &mut self,
        expected: &Snapshot,
        replacement: &Snapshot,
    ) -> Result<(), Error>;
}

pub struct Request {
    owner: Arc<()>,
    serial: u64,
    entries: Vec<Entry>,
    single: bool,
}

impl Request {
    pub fn attempt_id(&self) -> &str {
        &self.entries[0].event.attempt_id
    }
    pub fn token(&self) -> &str {
        &self.entries[0].event.token
    }
    pub fn session(&self) -> Option<&str> {
        self.entries[0].event.session.as_deref()
    }
    pub fn count(&self) -> usize {
        self.entries.len()
    }
    pub fn body(&self) -> Zeroizing<Vec<u8>> {
        #[derive(Serialize)]
        struct WireEvent<'a> {
            r#type: &'a str,
            detail: String,
            client_time: &'a str,
        }
        #[derive(Serialize)]
        struct Body<'a> {
            events: Vec<WireEvent<'a>>,
        }
        let events = self
            .entries
            .iter()
            .map(|entry| WireEvent {
                r#type: &entry.event.kind,
                detail: if entry.count > 1 {
                    format!("{} (x{} in 10 s)", entry.event.detail, entry.count)
                } else {
                    entry.event.detail.clone()
                },
                client_time: &entry.event.client_time,
            })
            .collect();
        Zeroizing::new(
            serde_json::to_vec(&Body { events }).expect("event body contains only strings"),
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    pub delivered: usize,
    pub discarded: usize,
    pub refreshed: bool,
    pub retry_at: Option<i64>,
}

pub struct Outbox<S> {
    store: S,
    snapshot: Snapshot,
    owner: Arc<()>,
    serial: u64,
    flight: Option<(u64, Vec<u64>)>,
    split: VecDeque<u64>,
    uncertain: bool,
}

impl<S: Store> Outbox<S> {
    pub fn record_recovered_marker(
        &mut self,
        digest: [u8; 32],
        event: Event,
        now: i64,
    ) -> Result<(), Error> {
        self.ready(now)?;
        let replacement = self.snapshot.record_recovered_marker(digest, event, now)?;
        if replacement != self.snapshot {
            self.save(replacement)?;
        }
        Ok(())
    }

    pub fn open(mut store: S) -> Result<Self, Error> {
        let snapshot = store.load()?;
        snapshot.validate()?;
        Ok(Self {
            store,
            snapshot,
            owner: Arc::new(()),
            serial: 0,
            flight: None,
            split: VecDeque::new(),
            uncertain: false,
        })
    }

    pub fn pending(&self) -> usize {
        self.snapshot.pending()
    }

    pub fn reload(&mut self) -> Result<(), Error> {
        let snapshot = self.store.load()?;
        snapshot.validate()?;
        self.snapshot = snapshot;
        self.flight = None;
        self.split.clear();
        self.uncertain = false;
        Ok(())
    }

    pub fn refresh(&mut self) -> Result<(), Error> {
        let snapshot = self.store.load()?;
        snapshot.validate()?;
        if let Some((_, ids)) = &self.flight {
            for id in ids {
                let previous = self.snapshot.entries.iter().find(|entry| entry.id == *id);
                let current = snapshot.entries.iter().find(|entry| entry.id == *id);
                if previous.is_none() || previous != current {
                    self.uncertain = true;
                    return Err(Error::Conflict);
                }
            }
        }
        self.split
            .retain(|id| snapshot.entries.iter().any(|entry| entry.id == *id));
        self.snapshot = snapshot;
        self.uncertain = false;
        Ok(())
    }

    fn ready(&self, now: i64) -> Result<(), Error> {
        if self.uncertain {
            return Err(Error::ReloadRequired);
        }
        if !(0..=MAX_TIME - COALESCE_MILLIS).contains(&now) {
            return Err(Error::InvalidData);
        }
        Ok(())
    }

    fn save(&mut self, replacement: Snapshot) -> Result<(), Error> {
        replacement.validate()?;
        if let Err(error) = self.store.compare_and_store(&self.snapshot, &replacement) {
            self.uncertain = true;
            return Err(error);
        }
        match self.store.load() {
            Ok(actual) if actual == replacement => {
                self.snapshot = replacement;
                Ok(())
            }
            _ => {
                self.uncertain = true;
                Err(Error::NotDurable)
            }
        }
    }

    pub fn enqueue(&mut self, event: Event, now: i64) -> Result<usize, Error> {
        self.ready(now)?;
        if !event.valid() {
            return Err(Error::InvalidData);
        }
        let in_flight = |id| {
            self.flight
                .as_ref()
                .is_some_and(|(_, ids)| ids.contains(&id))
        };
        let mut replacement = self.snapshot.clone();
        if event.kind == BLOCKED_SHORTCUT
            && let Some(open) = replacement.entries.iter_mut().rev().find(|entry| {
                entry.event.kind == BLOCKED_SHORTCUT
                    && !entry.legacy_kill
                    && entry.event.attempt_id == event.attempt_id
                    && entry.event.session == event.session
                    && now < entry.due
                    && !in_flight(entry.id)
            })
        {
            open.count = open.count.checked_add(1).ok_or(Error::InvalidData)?;
            open.event.detail = event.detail.clone();
            self.save(replacement)?;
            return Ok(0);
        }
        let due = now
            + if event.kind == BLOCKED_SHORTCUT {
                COALESCE_MILLIS
            } else {
                0
            };
        let id = replacement.next_id;
        replacement.next_id = id.checked_add(1).ok_or(Error::InvalidData)?;
        replacement.entries.push(Entry {
            id,
            event,
            count: 1,
            due,
            auth: 0,
            legacy_kill: false,
            watchdog: None,
        });
        let mut discarded = 0;
        if replacement.entries.len() > MAX_ENTRIES {
            let victim = replacement
                .entries
                .iter()
                .position(|entry| entry.event.kind == BLOCKED_SHORTCUT && !in_flight(entry.id))
                .or_else(|| {
                    replacement
                        .entries
                        .iter()
                        .position(|entry| entry.watchdog.is_none() && !in_flight(entry.id))
                })
                .ok_or(Error::Busy)?;
            replacement.entries.remove(victim);
            discarded = 1;
        }
        self.save(replacement)?;
        Ok(discarded)
    }

    pub fn next_request(&mut self, now: i64) -> Result<Option<Request>, Error> {
        self.ready(now)?;
        if self.flight.is_some() {
            return Err(Error::Busy);
        }
        if now < self.snapshot.retry_not_before {
            return Ok(None);
        }
        let mut entries = Vec::new();
        while let Some(id) = self.split.pop_front() {
            if let Some(entry) = self
                .snapshot
                .entries
                .iter()
                .find(|entry| entry.id == id && entry.due <= now)
            {
                entries.push(entry.clone());
                break;
            }
        }
        let single = !entries.is_empty();
        if !single {
            for entry in &self.snapshot.entries {
                if entry.due > now {
                    continue;
                }
                if let Some(first) = entries.first()
                    && (first.event.attempt_id != entry.event.attempt_id
                        || first.event.token != entry.event.token
                        || first.event.session != entry.event.session
                        || entry.legacy_kill)
                {
                    break;
                }
                entries.push(entry.clone());
                if entry.legacy_kill || entries.len() == MAX_BATCH {
                    break;
                }
            }
        }
        if entries.is_empty() {
            return Ok(None);
        }
        self.serial = self.serial.checked_add(1).ok_or(Error::InvalidData)?;
        self.flight = Some((self.serial, entries.iter().map(|entry| entry.id).collect()));
        Ok(Some(Request {
            owner: self.owner.clone(),
            serial: self.serial,
            entries,
            single,
        }))
    }

    pub fn complete(
        &mut self,
        request: Request,
        status: Option<u16>,
        retry_after: Option<u32>,
        now: i64,
        mut current_token: impl FnMut(&str) -> Option<String>,
    ) -> Result<Outcome, Error> {
        self.refresh()?;
        self.ready(now)?;
        if !Arc::ptr_eq(&self.owner, &request.owner)
            || self
                .flight
                .as_ref()
                .is_none_or(|(serial, _)| *serial != request.serial)
        {
            return Err(Error::Stale);
        }
        let mut replacement = self.snapshot.clone();
        if request
            .entries
            .iter()
            .any(|entry| !replacement.entries.contains(entry))
        {
            return Err(Error::Conflict);
        }
        let mut outcome = Outcome::default();
        let success = status.is_some_and(|status| (200..300).contains(&status));
        let legacy_kill = request.entries[0].legacy_kill;
        let permanent = status.is_some_and(|status| {
            (400..500).contains(&status)
                && ![408, 429].contains(&status)
                && (status != 401 || legacy_kill)
        });
        if permanent && request.entries.len() > 1 {
            self.split = request.entries.iter().map(|entry| entry.id).collect();
            self.flight = None;
            return Ok(outcome);
        }
        if success || permanent {
            replacement
                .entries
                .retain(|entry| !request.entries.iter().any(|sent| sent.id == entry.id));
            if success {
                outcome.delivered = request.entries.len();
            } else {
                outcome.discarded = request.entries.len();
            }
        } else if status == Some(401) {
            let fresh = current_token(request.attempt_id())
                .map(Zeroizing::new)
                .filter(|token| safe(token, 3999) && token.as_str() != request.token());
            for entry in &mut replacement.entries {
                if !request.entries.iter().any(|sent| sent.id == entry.id) {
                    continue;
                }
                if let Some(fresh) = &fresh {
                    entry.event.token.zeroize();
                    entry.event.token = fresh.to_string();
                    entry.auth = 0;
                    outcome.refreshed = true;
                } else {
                    entry.auth += 1;
                }
            }
            let before = replacement.entries.len();
            replacement
                .entries
                .retain(|entry| entry.auth < MAX_AUTH_ATTEMPTS);
            outcome.discarded = before - replacement.entries.len();
            if !outcome.refreshed {
                outcome.retry_at = Some(now + 5000);
            }
        } else {
            let seconds = if status == Some(429) {
                retry_after.unwrap_or(5).clamp(1, 3600)
            } else {
                5
            };
            let retry = now
                .checked_add(i64::from(seconds) * 1000)
                .filter(|time| *time <= MAX_TIME)
                .ok_or(Error::InvalidData)?;
            if legacy_kill && status.is_some_and(|status| status != 429) {
                for entry in &mut replacement.entries {
                    if request.entries.iter().any(|sent| sent.id == entry.id) {
                        entry.due = retry;
                    }
                }
            } else {
                outcome.retry_at = Some(retry);
            }
        }
        if let Some(retry) = outcome.retry_at {
            replacement.retry_not_before = retry;
        }
        self.save(replacement)?;
        self.flight = None;
        if outcome.retry_at.is_some() {
            self.split.clear();
        }
        if request.single && outcome.refreshed {
            self.split.push_front(request.entries[0].id);
        }
        Ok(outcome)
    }
}
