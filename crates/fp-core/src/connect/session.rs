use std::{collections::VecDeque, sync::Arc, time::Duration};

use rand_core::{OsRng, RngCore};
use serde_json::{Value, json};
use url::Url;
use zeroize::Zeroizing;

use super::{
    exit::{EndReason, ExamRun, ExitDecision, LeaveDecision, LeaveReply, StateReply},
    urls::{challenge_origin_matches, ticket_address, web_url},
    wire::{
        LeaveReason, PendingLeave, RequestClock, VerifiedStatus, attempt_message, beat_header,
        leave_message, ticket_message, verified_attempt_status, verified_status,
    },
};
use crate::crypto::{is_safe_token, sign};

pub const MAX_RESPONSE_BYTES: usize = 65_536;
pub const MAX_PENDING_LEAVES: usize = 20;
pub const POLL_INTERVAL: Duration = Duration::from_secs(5);
pub const STATE_TIMEOUT: Duration = Duration::from_secs(8);
pub const TICKET_TIMEOUT: Duration = Duration::from_secs(10);
pub const TICKET_RETRY_DELAY: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreError {
    Unavailable,
    InvalidData,
    Conflict,
    NotDurable,
}

pub trait PendingLeaveStore {
    fn load(&mut self) -> Result<Vec<PendingLeave>, StoreError>;
    fn compare_and_store(
        &mut self,
        expected: &[PendingLeave],
        replacement: &[PendingLeave],
    ) -> Result<(), StoreError>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionError {
    InvalidInput,
    InvalidReply,
    Busy,
    PendingLeaves,
    Capacity,
    Stale,
    NotLocked,
    NotReady,
    Refused,
    Clock,
    Entropy,
    Store(StoreError),
}

impl From<StoreError> for SessionError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestKind {
    Create,
    Ticket,
    State,
    Leave(LeaveReason),
    PendingLeave,
}

pub struct Request {
    owner: Arc<()>,
    serial: u64,
    generation: u64,
    kind: RequestKind,
    path: String,
    bearer: Zeroizing<String>,
    device_id: String,
    beat: Option<String>,
    nonce: String,
    body: Option<Value>,
    sent_at: Duration,
    timeout: Duration,
}

impl Request {
    pub fn kind(&self) -> RequestKind {
        self.kind
    }
    pub fn method(&self) -> &'static str {
        if self.kind == RequestKind::State {
            "GET"
        } else {
            "POST"
        }
    }
    pub fn path(&self) -> &str {
        &self.path
    }
    pub fn bearer(&self) -> &str {
        &self.bearer
    }
    pub fn device_id(&self) -> &str {
        &self.device_id
    }
    pub fn beat(&self) -> Option<&str> {
        self.beat.as_deref()
    }
    pub fn body(&self) -> Option<&Value> {
        self.body.as_ref()
    }
    pub fn timeout(&self) -> Duration {
        self.timeout
    }
    pub fn nonce(&self) -> &str {
        &self.nonce
    }
    fn on_time(&self, now: Duration) -> bool {
        now.checked_sub(self.sent_at)
            .is_some_and(|elapsed| elapsed < self.timeout)
    }
}

pub struct PendingQueue<S> {
    store: S,
    owner: Arc<()>,
    serial: u64,
    clock: RequestClock,
    batch: Option<VecDeque<PendingLeave>>,
    in_flight: Option<(u64, PendingLeave)>,
}

impl<S: PendingLeaveStore> PendingQueue<S> {
    pub fn new(store: S) -> Result<Self, SessionError> {
        let mut queue = Self {
            store,
            owner: Arc::new(()),
            serial: 0,
            clock: RequestClock::default(),
            batch: None,
            in_flight: None,
        };
        queue.records()?;
        Ok(queue)
    }
    fn records(&mut self) -> Result<Vec<PendingLeave>, SessionError> {
        let list = self.store.load()?;
        if list.len() > MAX_PENDING_LEAVES
            || list.iter().enumerate().any(|(i, record)| {
                !record.is_valid()
                    || list[..i]
                        .iter()
                        .any(|old| old.attempt_id == record.attempt_id)
            })
        {
            return Err(StoreError::InvalidData.into());
        }
        Ok(list)
    }
    fn replace(
        &mut self,
        expected: &[PendingLeave],
        replacement: &[PendingLeave],
    ) -> Result<(), SessionError> {
        self.store.compare_and_store(expected, replacement)?;
        if self.records()? != replacement {
            return Err(StoreError::NotDurable.into());
        }
        Ok(())
    }
    pub fn can_start(&mut self) -> Result<bool, SessionError> {
        Ok(self.batch.is_none() && self.in_flight.is_none() && self.records()?.is_empty())
    }
    pub fn persist(&mut self, record: PendingLeave) -> Result<(), SessionError> {
        if !record.is_valid() {
            return Err(SessionError::InvalidInput);
        }
        let old = self.records()?;
        let mut next: Vec<_> = old
            .iter()
            .filter(|r| r.attempt_id != record.attempt_id)
            .cloned()
            .collect();
        if next.len() >= MAX_PENDING_LEAVES {
            return Err(SessionError::Capacity);
        }
        next.push(record);
        self.replace(&old, &next)
    }
    pub fn begin_delivery(
        &mut self,
        device_id: &str,
        key: &[u8],
        wall_ms: i64,
        now: Duration,
    ) -> Result<Option<Request>, SessionError> {
        if self.in_flight.is_some() {
            return Err(SessionError::Busy);
        }
        if !is_safe_token(device_id, 8, 128) || key.is_empty() || wall_ms < 0 {
            return Err(SessionError::InvalidInput);
        }
        if self.batch.is_none() {
            self.batch = Some(self.records()?.into());
        }
        let Some(record) = self.batch.as_ref().and_then(|batch| batch.front()).cloned() else {
            self.batch = None;
            return Ok(None);
        };
        let serial = self.serial.checked_add(1).ok_or(SessionError::Clock)?;
        let nonce = random_nonce()?;
        let ts = self
            .clock
            .next_timestamp(wall_ms)
            .ok_or(SessionError::Clock)?;
        let body = record
            .signed_body(device_id, &nonce, ts, key)
            .ok_or(SessionError::InvalidInput)?;
        self.serial = serial;
        self.in_flight = Some((serial, record.clone()));
        Ok(Some(Request {
            owner: self.owner.clone(),
            serial,
            generation: 0,
            kind: RequestKind::PendingLeave,
            path: format!("api/device/attempts/{}/leave", record.attempt_id),
            bearer: Zeroizing::new(record.attempt_token),
            device_id: device_id.into(),
            beat: None,
            nonce,
            body: Some(body),
            sent_at: now,
            timeout: TICKET_TIMEOUT,
        }))
    }
    pub fn complete_delivery(
        &mut self,
        request: &Request,
        status: Option<u16>,
        now: Duration,
    ) -> Result<(), SessionError> {
        if !Arc::ptr_eq(&request.owner, &self.owner)
            || request.kind != RequestKind::PendingLeave
            || self.in_flight.as_ref().map(|(serial, _)| *serial) != Some(request.serial)
        {
            return Err(SessionError::Stale);
        }
        if now < request.sent_at {
            return Err(SessionError::Clock);
        }
        let (_, record) = self.in_flight.take().ok_or(SessionError::Stale)?;
        if let Some(batch) = &mut self.batch {
            batch.pop_front();
            if batch.is_empty() {
                self.batch = None;
            }
        }
        if PendingLeave::acknowledged(status) && request.on_time(now) {
            let old = self.records()?;
            let next: Vec<_> = old.iter().filter(|r| **r != record).cloned().collect();
            if next != old {
                self.replace(&old, &next)?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Creating,
    AwaitingLock,
    Locked,
    Releasing,
}

pub struct Confirmation {
    owner: Arc<()>,
    generation: u64,
    serial: u64,
    reason: LeaveReason,
    earliest: Duration,
}

impl Confirmation {
    pub fn earliest(&self) -> Duration {
        self.earliest
    }
}

pub struct Release {
    owner: Arc<()>,
    generation: u64,
    attempt_id: String,
    reason: EndReason,
}

impl Release {
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn attempt_id(&self) -> &str {
        &self.attempt_id
    }
    pub fn reason(&self) -> EndReason {
        self.reason
    }
}

pub enum LeaveOutcome {
    Released(Release),
    Refused,
    Busy,
    Unreachable,
}

#[derive(Debug, PartialEq, Eq)]
pub enum TicketOutcome {
    Load(Url),
    RetryAt(Duration),
    Failed,
}

struct Creation {
    serial: u64,
    ts: i64,
    page: Url,
    challenge: String,
}

struct Active {
    id: String,
    token: Zeroizing<String>,
    page: Url,
    challenge: String,
    reentry: bool,
    run: ExamRun,
    poll: Option<u64>,
    next_poll: Duration,
    leave: Option<u64>,
    ticket: Option<u64>,
    ticket_tries: u8,
    next_ticket: Duration,
    confirmation: Option<u64>,
}

pub struct ConnectSession<S> {
    pending: PendingQueue<S>,
    owner: Arc<()>,
    device_id: String,
    key: Zeroizing<Vec<u8>>,
    clock: RequestClock,
    last_time: Duration,
    serial: u64,
    generation: u64,
    phase: Phase,
    creation: Option<Creation>,
    active: Option<Active>,
}

impl<S: PendingLeaveStore> ConnectSession<S> {
    pub fn new(store: S, device_id: String, key: Vec<u8>) -> Result<Self, SessionError> {
        if !is_safe_token(&device_id, 8, 128) || key.is_empty() {
            return Err(SessionError::InvalidInput);
        }
        Ok(Self {
            pending: PendingQueue::new(store)?,
            owner: Arc::new(()),
            device_id,
            key: Zeroizing::new(key),
            clock: RequestClock::default(),
            last_time: Duration::ZERO,
            serial: 0,
            generation: 0,
            phase: Phase::Idle,
            creation: None,
            active: None,
        })
    }
    pub fn phase(&self) -> Phase {
        self.phase
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn reentry(&self) -> bool {
        self.active.as_ref().is_some_and(|active| active.reentry)
    }
    pub fn status(&self) -> Option<&VerifiedStatus> {
        self.active.as_ref().and_then(|active| active.run.status())
    }
    pub fn status_received_at(&self) -> Option<Duration> {
        self.active
            .as_ref()
            .and_then(|active| active.run.status_received_at())
    }
    pub fn allowed(&self) -> &[String] {
        self.active
            .as_ref()
            .and_then(|active| active.run.status())
            .map(VerifiedStatus::allowed)
            .unwrap_or(&[])
    }
    fn touch(&mut self, now: Duration) -> Result<(), SessionError> {
        if now < self.last_time {
            return Err(SessionError::Clock);
        }
        self.last_time = now;
        Ok(())
    }
    fn next_serial(&mut self) -> Result<u64, SessionError> {
        self.serial = self.serial.checked_add(1).ok_or(SessionError::Clock)?;
        Ok(self.serial)
    }
    fn timestamp(&mut self, wall_ms: i64) -> Result<i64, SessionError> {
        if wall_ms < 0 {
            return Err(SessionError::Clock);
        }
        self.clock
            .next_timestamp(wall_ms)
            .ok_or(SessionError::Clock)
    }
    fn matches(&self, request: &Request, serial: Option<u64>, kind: RequestKind) -> bool {
        Arc::ptr_eq(&request.owner, &self.owner)
            && request.generation == self.generation
            && request.kind == kind
            && serial == Some(request.serial)
    }
    pub fn begin_pending_delivery(
        &mut self,
        wall_ms: i64,
        now: Duration,
    ) -> Result<Option<Request>, SessionError> {
        self.touch(now)?;
        if self.phase != Phase::Idle {
            return Err(SessionError::Busy);
        }
        let ts = self.timestamp(wall_ms)?;
        self.pending
            .begin_delivery(&self.device_id, &self.key, ts, now)
    }
    pub fn complete_pending_delivery(
        &mut self,
        request: &Request,
        status: Option<u16>,
        now: Duration,
    ) -> Result<(), SessionError> {
        self.touch(now)?;
        self.pending.complete_delivery(request, status, now)
    }
    pub fn begin_create(
        &mut self,
        page: &str,
        challenge: &str,
        wall_ms: i64,
        now: Duration,
    ) -> Result<Request, SessionError> {
        self.touch(now)?;
        if self.phase != Phase::Idle {
            return Err(SessionError::Busy);
        }
        if !self.pending.can_start()? {
            return Err(SessionError::PendingLeaves);
        }
        let page = web_url(page).ok_or(SessionError::InvalidInput)?;
        if !challenge_origin_matches(challenge, &page) {
            return Err(SessionError::InvalidInput);
        }
        let ts = self.timestamp(wall_ms)?;
        let serial = self.next_serial()?;
        self.generation = self.generation.checked_add(1).ok_or(SessionError::Clock)?;
        let body = json!({"challenge": challenge, "device_id": self.device_id, "ts": ts,
            "signature": sign(&self.key, &attempt_message(challenge, &self.device_id, ts))});
        self.creation = Some(Creation {
            serial,
            ts,
            page,
            challenge: challenge.into(),
        });
        self.phase = Phase::Creating;
        Ok(Request {
            owner: self.owner.clone(),
            serial,
            generation: self.generation,
            kind: RequestKind::Create,
            path: "api/device/attempts".into(),
            bearer: Zeroizing::new(String::new()),
            device_id: self.device_id.clone(),
            beat: None,
            nonce: ts.to_string(),
            body: Some(body),
            sent_at: now,
            timeout: TICKET_TIMEOUT,
        })
    }
    pub fn complete_create(
        &mut self,
        request: &Request,
        status: Option<u16>,
        body: &[u8],
        now: Duration,
    ) -> Result<(), SessionError> {
        self.touch(now)?;
        if self.phase != Phase::Creating
            || !self.matches(
                request,
                self.creation.as_ref().map(|c| c.serial),
                RequestKind::Create,
            )
        {
            return Err(SessionError::Stale);
        }
        let creation = self.creation.take().ok_or(SessionError::Stale)?;
        self.phase = Phase::Idle;
        if !request.on_time(now) || !matches!(status, Some(200 | 201)) {
            return Err(SessionError::InvalidReply);
        }
        let json = bounded_json(body).ok_or(SessionError::InvalidReply)?;
        let id = json
            .get("attempt_id")
            .and_then(Value::as_str)
            .filter(|s| is_safe_token(s, 8, 128))
            .ok_or(SessionError::InvalidReply)?;
        let token = json
            .get("attempt_token")
            .and_then(Value::as_str)
            .filter(|s| is_safe_token(s, 16, 256))
            .ok_or(SessionError::InvalidReply)?;
        let verified = verified_attempt_status(&json, id, creation.ts, &self.key)
            .ok_or(SessionError::InvalidReply)?;
        self.active = Some(Active {
            id: id.into(),
            token: Zeroizing::new(token.into()),
            page: creation.page,
            challenge: creation.challenge,
            reentry: json
                .get("reentry")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            run: ExamRun::new(now, Some((verified, now))),
            poll: None,
            next_poll: now,
            leave: None,
            ticket: None,
            ticket_tries: 0,
            next_ticket: now,
            confirmation: None,
        });
        self.phase = Phase::AwaitingLock;
        Ok(())
    }
    pub fn abandon_before_lock(
        &mut self,
        wall_seconds: i64,
        now: Duration,
    ) -> Result<(), SessionError> {
        self.touch(now)?;
        if self.phase != Phase::AwaitingLock {
            return Err(SessionError::Busy);
        }
        let active = self.active.as_ref().ok_or(SessionError::NotLocked)?;
        self.pending.persist(PendingLeave {
            attempt_id: active.id.clone(),
            attempt_token: active.token.to_string(),
            reason: LeaveReason::BeforeAnswering,
            at: wall_seconds,
        })?;
        self.active = None;
        self.phase = Phase::Idle;
        Ok(())
    }
    pub fn lock_established(
        &mut self,
        generation: u64,
        now: Duration,
    ) -> Result<Option<Release>, SessionError> {
        self.touch(now)?;
        if generation != self.generation || self.phase != Phase::AwaitingLock {
            return Err(SessionError::Stale);
        }
        self.phase = Phase::Locked;
        self.evaluate(now)
    }
    pub fn decision(&self, now: Duration) -> Result<ExitDecision, SessionError> {
        if now < self.last_time {
            return Err(SessionError::Clock);
        }
        if self.phase != Phase::Locked {
            return Err(SessionError::NotLocked);
        }
        Ok(self
            .active
            .as_ref()
            .ok_or(SessionError::NotLocked)?
            .run
            .decision(now))
    }
    fn release(&mut self, reason: EndReason) -> Result<Release, SessionError> {
        let active = self.active.as_ref().ok_or(SessionError::NotLocked)?;
        self.phase = Phase::Releasing;
        Ok(Release {
            owner: self.owner.clone(),
            generation: self.generation,
            attempt_id: active.id.clone(),
            reason,
        })
    }
    pub fn evaluate(&mut self, now: Duration) -> Result<Option<Release>, SessionError> {
        self.touch(now)?;
        if self.phase != Phase::Locked {
            return Ok(None);
        }
        match self.decision(now)? {
            ExitDecision::Unlock(reason) => self.release(reason).map(Some),
            _ => Ok(None),
        }
    }
    pub fn is_current_release(&self, release: &Release) -> bool {
        self.phase == Phase::Releasing
            && release.generation == self.generation
            && Arc::ptr_eq(&release.owner, &self.owner)
            && self
                .active
                .as_ref()
                .is_some_and(|active| active.id == release.attempt_id)
    }
    pub fn confirm_released(&mut self, release: &Release) -> Result<(), SessionError> {
        if !self.is_current_release(release) {
            return Err(SessionError::Stale);
        }
        self.active = None;
        self.phase = Phase::Idle;
        Ok(())
    }
    fn active_request(
        &mut self,
        kind: RequestKind,
        wall_ms: i64,
        now: Duration,
    ) -> Result<Request, SessionError> {
        let ts = self.timestamp(wall_ms)?;
        let serial = self.next_serial()?;
        let nonce = random_nonce()?;
        let active = self.active.as_ref().ok_or(SessionError::NotLocked)?;
        let (suffix, body, beat, timeout) = match kind {
            RequestKind::State => (
                format!("state?nonce={nonce}"),
                None,
                Some(beat_header(&self.key, &active.id, &self.device_id, ts)),
                STATE_TIMEOUT,
            ),
            RequestKind::Ticket => (
                "ticket".into(),
                Some(
                    json!({"device_id": self.device_id, "ts": ts, "locked": true,
                "signature": sign(&self.key, &ticket_message(&active.id, &self.device_id, ts))}),
                ),
                None,
                TICKET_TIMEOUT,
            ),
            RequestKind::Leave(reason) => (
                "leave".into(),
                Some(
                    json!({"device_id": self.device_id, "ts": ts, "nonce": nonce, "reason": reason,
                "signature": sign(&self.key, &leave_message(&active.id, &self.device_id, ts, reason))}),
                ),
                None,
                STATE_TIMEOUT,
            ),
            _ => return Err(SessionError::InvalidInput),
        };
        Ok(Request {
            owner: self.owner.clone(),
            serial,
            generation: self.generation,
            kind,
            path: format!("api/device/attempts/{}/{suffix}", active.id),
            bearer: Zeroizing::new(active.token.to_string()),
            device_id: self.device_id.clone(),
            beat,
            nonce,
            body,
            sent_at: now,
            timeout,
        })
    }
    pub fn begin_poll(&mut self, wall_ms: i64, now: Duration) -> Result<Request, SessionError> {
        self.touch(now)?;
        self.decision(now)?;
        let active = self.active.as_ref().ok_or(SessionError::NotLocked)?;
        if active.poll.is_some() || active.leave.is_some() {
            return Err(SessionError::Busy);
        }
        if now < active.next_poll {
            return Err(SessionError::NotReady);
        }
        let request = self.active_request(RequestKind::State, wall_ms, now)?;
        self.active.as_mut().ok_or(SessionError::NotLocked)?.poll = Some(request.serial);
        Ok(request)
    }
    fn response_status(&self, request: &Request, body: &[u8]) -> Option<VerifiedStatus> {
        let json = bounded_json(body)?;
        if json.get("nonce").and_then(Value::as_str) != Some(request.nonce.as_str()) {
            return None;
        }
        verified_status(&json, &self.active.as_ref()?.id, &request.nonce, &self.key)
    }
    pub fn complete_poll(
        &mut self,
        request: &Request,
        status: Option<u16>,
        body: &[u8],
        now: Duration,
    ) -> Result<Option<Release>, SessionError> {
        self.touch(now)?;
        if self.phase != Phase::Locked
            || !self.matches(
                request,
                self.active.as_ref().and_then(|a| a.poll),
                RequestKind::State,
            )
        {
            return Err(SessionError::Stale);
        }
        let status = request.on_time(now).then_some(status).flatten();
        let reply = match status {
            Some(429) => StateReply::Busy,
            Some(200) => self
                .response_status(request, body)
                .map(StateReply::Signed)
                .unwrap_or(StateReply::Unreachable),
            _ => StateReply::Unreachable,
        };
        let active = self.active.as_mut().ok_or(SessionError::NotLocked)?;
        active.poll = None;
        active.next_poll = now.checked_add(POLL_INTERVAL).ok_or(SessionError::Clock)?;
        active.run.receive(reply, now);
        self.evaluate(now)
    }
    pub fn begin_confirmation(&mut self, now: Duration) -> Result<Confirmation, SessionError> {
        self.touch(now)?;
        let (reason, wait) = match self.decision(now)? {
            ExitDecision::ConfirmThenLeave { seconds } => {
                (LeaveReason::BeforeAnswering, Duration::from_secs(seconds))
            }
            ExitDecision::LeaveOffline => (LeaveReason::Offline, Duration::ZERO),
            _ => return Err(SessionError::Refused),
        };
        let serial = self.next_serial()?;
        self.active
            .as_mut()
            .ok_or(SessionError::NotLocked)?
            .confirmation = Some(serial);
        Ok(Confirmation {
            owner: self.owner.clone(),
            generation: self.generation,
            serial,
            reason,
            earliest: now.checked_add(wait).ok_or(SessionError::Clock)?,
        })
    }
    pub fn cancel_confirmation(&mut self) {
        if let Some(active) = &mut self.active {
            active.confirmation = None;
        }
    }
    pub fn begin_leave(
        &mut self,
        confirmation: &Confirmation,
        wall_ms: i64,
        now: Duration,
    ) -> Result<Request, SessionError> {
        self.touch(now)?;
        if !Arc::ptr_eq(&confirmation.owner, &self.owner)
            || confirmation.generation != self.generation
            || self.active.as_ref().and_then(|a| a.confirmation) != Some(confirmation.serial)
        {
            return Err(SessionError::Stale);
        }
        if now < confirmation.earliest {
            return Err(SessionError::NotReady);
        }
        let reason = match self.decision(now)? {
            ExitDecision::ConfirmThenLeave { .. }
                if confirmation.reason == LeaveReason::BeforeAnswering =>
            {
                LeaveReason::BeforeAnswering
            }
            ExitDecision::LeaveOffline => LeaveReason::Offline,
            _ => return Err(SessionError::Refused),
        };
        if self.active.as_ref().is_some_and(|a| a.leave.is_some()) {
            return Err(SessionError::Busy);
        }
        let request = self.active_request(RequestKind::Leave(reason), wall_ms, now)?;
        let active = self.active.as_mut().ok_or(SessionError::NotLocked)?;
        active.leave = Some(request.serial);
        active.poll = None;
        active.confirmation = None;
        Ok(request)
    }
    pub fn complete_leave(
        &mut self,
        request: &Request,
        status: Option<u16>,
        body: &[u8],
        wall_seconds: i64,
        now: Duration,
    ) -> Result<LeaveOutcome, SessionError> {
        self.touch(now)?;
        let RequestKind::Leave(reason) = request.kind else {
            return Err(SessionError::Stale);
        };
        if self.phase != Phase::Locked
            || !self.matches(
                request,
                self.active.as_ref().and_then(|a| a.leave),
                request.kind,
            )
        {
            return Err(SessionError::Stale);
        }
        let status = request.on_time(now).then_some(status).flatten();
        let reply = match status {
            Some(409) => LeaveReply::Conflict,
            Some(429) => LeaveReply::Busy,
            Some(200) => self
                .response_status(request, body)
                .map(LeaveReply::Signed)
                .unwrap_or(LeaveReply::Unreachable),
            _ => LeaveReply::Unreachable,
        };
        let active = self.active.as_mut().ok_or(SessionError::NotLocked)?;
        active.leave = None;
        let decision = active.run.receive_leave(reason, reply, now);
        match decision {
            LeaveDecision::Refused => Ok(LeaveOutcome::Refused),
            LeaveDecision::Busy => Ok(LeaveOutcome::Busy),
            LeaveDecision::Unreachable => Ok(LeaveOutcome::Unreachable),
            LeaveDecision::Left => {
                if !active.run.leave_recorded() {
                    let record = PendingLeave {
                        attempt_id: active.id.clone(),
                        attempt_token: active.token.to_string(),
                        reason,
                        at: wall_seconds,
                    };
                    self.pending.persist(record)?;
                }
                let end = match reason {
                    LeaveReason::BeforeAnswering => EndReason::LeftBeforeAnswering,
                    LeaveReason::Offline => EndReason::LeftOffline,
                };
                self.release(end).map(LeaveOutcome::Released)
            }
        }
    }
    pub fn begin_ticket(&mut self, wall_ms: i64, now: Duration) -> Result<Request, SessionError> {
        self.touch(now)?;
        self.decision(now)?;
        let active = self.active.as_ref().ok_or(SessionError::NotLocked)?;
        if active.ticket.is_some() {
            return Err(SessionError::Busy);
        }
        if now < active.next_ticket || active.ticket_tries >= 3 {
            return Err(SessionError::NotReady);
        }
        let request = self.active_request(RequestKind::Ticket, wall_ms, now)?;
        let active = self.active.as_mut().ok_or(SessionError::NotLocked)?;
        active.ticket = Some(request.serial);
        active.ticket_tries += 1;
        Ok(request)
    }
    pub fn reopen_ticket(&mut self) -> Result<(), SessionError> {
        if self.phase != Phase::Locked {
            return Err(SessionError::NotLocked);
        }
        let active = self.active.as_mut().ok_or(SessionError::NotLocked)?;
        if active.ticket.is_some() {
            return Err(SessionError::Busy);
        }
        active.ticket_tries = 0;
        active.next_ticket = self.last_time;
        Ok(())
    }
    pub fn complete_ticket(
        &mut self,
        request: &Request,
        status: Option<u16>,
        body: &[u8],
        now: Duration,
    ) -> Result<TicketOutcome, SessionError> {
        self.touch(now)?;
        if self.phase != Phase::Locked
            || !self.matches(
                request,
                self.active.as_ref().and_then(|a| a.ticket),
                RequestKind::Ticket,
            )
        {
            return Err(SessionError::Stale);
        }
        let active = self.active.as_mut().ok_or(SessionError::NotLocked)?;
        active.ticket = None;
        let status = request.on_time(now).then_some(status).flatten();
        if status == Some(200)
            && let Some(json) = bounded_json(body)
            && let Some(url) = ticket_address(
                &active.page,
                Some(&active.challenge),
                json.get("ticket").and_then(Value::as_str),
                json.get("ticket_url").and_then(Value::as_str),
            )
        {
            active.ticket_tries = 3;
            return Ok(TicketOutcome::Load(url));
        }
        if matches!(status, None | Some(429 | 500..=599)) && active.ticket_tries < 3 {
            active.next_ticket = now
                .checked_add(TICKET_RETRY_DELAY)
                .ok_or(SessionError::Clock)?;
            return Ok(TicketOutcome::RetryAt(active.next_ticket));
        }
        active.ticket_tries = 3;
        Ok(TicketOutcome::Failed)
    }
}

fn bounded_json(bytes: &[u8]) -> Option<Value> {
    if bytes.len() > MAX_RESPONSE_BYTES {
        return None;
    }
    let value: Value = serde_json::from_slice(bytes).ok()?;
    value.is_object().then_some(value)
}

fn random_nonce() -> Result<String, SessionError> {
    let mut bytes = [0_u8; 16];
    OsRng
        .try_fill_bytes(&mut bytes)
        .map_err(|_| SessionError::Entropy)?;
    Ok(hex::encode(bytes))
}
