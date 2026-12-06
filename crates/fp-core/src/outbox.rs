use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;
use zeroize::{Zeroize, Zeroizing};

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
    fn valid(&self) -> bool {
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
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    version: u8,
    next_id: u64,
    retry_not_before: i64,
    entries: Vec<Entry>,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            version: 1,
            next_id: 1,
            retry_not_before: 0,
            entries: Vec::new(),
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
        {
            return Err(Error::InvalidData);
        }
        let mut previous = 0;
        for entry in &self.entries {
            if entry.id <= previous
                || entry.id >= self.next_id
                || !entry.event.valid()
                || entry.count == 0
                || entry.auth >= MAX_AUTH_ATTEMPTS
                || !(0..=MAX_TIME).contains(&entry.due)
                || Zeroizing::new(serde_json::to_vec(entry).map_err(|_| Error::InvalidData)?).len()
                    > MAX_ENTRY_BYTES
            {
                return Err(Error::InvalidData);
            }
            previous = entry.id;
        }
        Ok(())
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
                        .position(|entry| !in_flight(entry.id))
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
                        || first.event.session != entry.event.session)
                {
                    break;
                }
                entries.push(entry.clone());
                if entries.len() == MAX_BATCH {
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
        let permanent = status.is_some_and(|status| {
            (400..500).contains(&status) && ![401, 408, 429].contains(&status)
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
            outcome.retry_at = Some(
                now.checked_add(i64::from(seconds) * 1000)
                    .filter(|time| *time <= MAX_TIME)
                    .ok_or(Error::InvalidData)?,
            );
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
