#![forbid(unsafe_code)]

use fp_core::{
    config::ReleaseConfig,
    crypto::sealed::{SealInput, SealedAnswers},
    managed_session::{
        ExitResult, HandInResult, ManagedRequest, ManagedSession, ReleasePermit, RequestId,
        RequestKind, SessionError,
    },
    outbox::{self, Outbox, Snapshot, Store},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{self, BufRead, Read, Write},
    process::ExitCode,
};
use zeroize::{Zeroize, Zeroizing};

const MAX_LINE: u64 = 128 * 1024;
const MAX_REQUESTS: usize = 64;

#[derive(Deserialize)]
#[serde(tag = "command", rename_all = "kebab-case", deny_unknown_fields)]
enum Command {
    Init {
        key: String,
        device_id: String,
    },
    Attest {
        nonce: String,
    },
    Bind {
        attempt: String,
        token: String,
        session: String,
        now_ms: u64,
    },
    Lock,
    Beat {
        now_ms: u64,
        server_ms: i64,
        real_locked: bool,
        checks: String,
    },
    OfflineKey {
        now_ms: u64,
        server_ms: i64,
    },
    HandIn {
        now_ms: u64,
    },
    ExitCode {
        now_ms: u64,
        code: String,
    },
    Reply {
        id: u64,
        now_ms: u64,
        status: Option<u16>,
        #[serde(default)]
        body: Value,
        #[serde(default)]
        retry_after: Option<u32>,
    },
    Expire {
        now_ms: u64,
    },
    Release,
    Inspect,
    Seal {
        answers_json: String,
        client_seq: i64,
        sealed_at_ms: i64,
        clock_from_server: bool,
    },
    SealUpload {
        attempt: String,
    },
    SealReply {
        id: u64,
        status: Option<u16>,
    },
    Event {
        kind: String,
        detail: String,
        client_time: String,
        now_ms: u64,
    },
    EventNext {
        now_ms: u64,
    },
    EventReply {
        id: u64,
        status: Option<u16>,
        retry_after: Option<u32>,
        now_ms: u64,
    },
    Clear,
}

impl Command {
    fn wipe_secrets(&mut self) {
        match self {
            Self::Init { key, .. } => key.zeroize(),
            Self::Bind { token, session, .. } => {
                token.zeroize();
                session.zeroize();
            }
            Self::ExitCode { code, .. } => code.zeroize(),
            Self::Reply { body, .. } => wipe(body),
            Self::Seal { answers_json, .. } => answers_json.zeroize(),
            _ => {}
        }
    }
}

struct Pending {
    id: RequestId,
    kind: RequestKind,
    started: u64,
}

struct Binding {
    attempt: String,
    token: Zeroizing<String>,
    session: Zeroizing<String>,
}

struct QueuedSeal {
    generation: u64,
    seq: i64,
    token: Zeroizing<String>,
    session: Zeroizing<String>,
    body: Zeroizing<String>,
}

#[derive(Default)]
struct EventMemory(Snapshot);

impl Store for EventMemory {
    fn load(&mut self) -> Result<Snapshot, outbox::Error> {
        Ok(self.0.clone())
    }
    fn compare_and_store(
        &mut self,
        expected: &Snapshot,
        replacement: &Snapshot,
    ) -> Result<(), outbox::Error> {
        if &self.0 != expected {
            return Err(outbox::Error::Conflict);
        }
        self.0 = replacement.clone();
        Ok(())
    }
}

fn event_error(error: outbox::Error) -> SessionError {
    match error {
        outbox::Error::Busy => SessionError::Busy,
        outbox::Error::Stale => SessionError::Stale,
        _ => SessionError::Invalid,
    }
}

#[derive(Default)]
struct Driver {
    session: Option<ManagedSession>,
    requests: BTreeMap<u64, Pending>,
    next_id: u64,
    now: u64,
    permit: Option<ReleasePermit>,
    simulated_locked: bool,
    device: String,
    binding: Option<Binding>,
    sealed: BTreeMap<String, QueuedSeal>,
    uploads: BTreeMap<u64, (String, u64)>,
    seal_generation: u64,
    events: Option<Outbox<EventMemory>>,
    event_requests: BTreeMap<u64, outbox::Request>,
}

impl Driver {
    fn execute(&mut self, mut command: Command) -> Result<Value, SessionError> {
        if let Command::Init { mut key, device_id } = command {
            if self.session.is_some() {
                key.zeroize();
                return Err(SessionError::Invalid);
            }
            let mut config_value = json!({"ServerUrl":"https://127.0.0.1", "AppKey":key,
                "Pins":["AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="], "RequireSignedVerdicts":true});
            key.zeroize();
            let raw = Zeroizing::new(config_value.to_string());
            wipe(&mut config_value);
            let config =
                ReleaseConfig::from_embedded_json(Some(&raw)).map_err(|_| SessionError::Invalid)?;
            self.session = Some(ManagedSession::from_release(&config, &device_id, "0.9.0")?);
            self.device = device_id;
            self.events = Some(Outbox::open(EventMemory::default()).map_err(event_error)?);
            return Ok(
                json!({"initialized":true, "lockdown":"simulated", "transport":"external-fixture-only", "signed_verdicts":true}),
            );
        }
        let now = match &command {
            Command::Bind { now_ms, .. }
            | Command::Beat { now_ms, .. }
            | Command::OfflineKey { now_ms, .. }
            | Command::HandIn { now_ms }
            | Command::ExitCode { now_ms, .. }
            | Command::Reply { now_ms, .. }
            | Command::Expire { now_ms }
            | Command::Event { now_ms, .. }
            | Command::EventNext { now_ms }
            | Command::EventReply { now_ms, .. } => Some(*now_ms),
            _ => None,
        };
        if let Some(now) = now {
            if now < self.now {
                command.wipe_secrets();
                return Err(SessionError::Clock);
            }
            self.now = now;
        }
        if matches!(
            command,
            Command::Beat { .. }
                | Command::OfflineKey { .. }
                | Command::HandIn { .. }
                | Command::ExitCode { .. }
        ) && (self.requests.len() >= MAX_REQUESTS || self.next_id == u64::MAX)
        {
            command.wipe_secrets();
            return Err(SessionError::Busy);
        }
        let Some(session) = self.session.as_mut() else {
            command.wipe_secrets();
            return Err(SessionError::Invalid);
        };
        match command {
            Command::Attest { nonce } => {
                Ok(json!({"attestation":session.attestation(&nonce, "dev", None)?}))
            }
            Command::Bind {
                attempt,
                mut token,
                session: mut binding,
                now_ms,
            } => {
                let result = session.set_exam(&attempt, &token, &binding, now_ms);
                if result.is_ok() {
                    self.binding = Some(Binding {
                        attempt,
                        token: Zeroizing::new(token.clone()),
                        session: Zeroizing::new(binding.clone()),
                    });
                }
                token.zeroize();
                binding.zeroize();
                result?;
                Ok(json!({"bound":true}))
            }
            Command::Lock => {
                session.begin_lock()?;
                self.simulated_locked = true;
                Ok(json!({"lockdown":"simulated", "locked":true}))
            }
            Command::Beat {
                now_ms,
                server_ms,
                real_locked,
                checks,
            } => {
                let request = session.begin_beat(now_ms, server_ms, real_locked, &checks)?;
                self.request(request, RequestKind::Beat)
            }
            Command::OfflineKey { now_ms, server_ms } => {
                let request = session.begin_offline_key(now_ms, server_ms)?;
                self.request(request, RequestKind::OfflineKey)
            }
            Command::HandIn { now_ms } => {
                let request = session.begin_hand_in(now_ms)?;
                self.request(request, RequestKind::HandIn)
            }
            Command::ExitCode { now_ms, mut code } => {
                let result = session.begin_exit_code(now_ms, &code);
                code.zeroize();
                self.request(result?, RequestKind::ExitCode)
            }
            Command::Reply {
                id,
                now_ms,
                status,
                mut body,
                retry_after,
            } => {
                let result = (|| {
                    if status.is_some_and(|code| !(100..=599).contains(&code)) {
                        return Err(SessionError::Invalid);
                    }
                    let pending = self.requests.remove(&id).ok_or(SessionError::Stale)?;
                    match pending.kind {
                        RequestKind::Beat => {
                            let answer =
                                session.complete_beat(pending.id, now_ms, status, &body)?;
                            Ok(
                                json!({"status":answer.status, "approval":answer.approval, "check_hand_in":answer.should_check_hand_in}),
                            )
                        }
                        RequestKind::OfflineKey => Ok(
                            json!({"offline_key_accepted":session.complete_offline_key(pending.id, now_ms, status, &body)?}),
                        ),
                        RequestKind::HandIn => {
                            match session.complete_hand_in(pending.id, now_ms, status, &body)? {
                                HandInResult::Confirmed(permit) => {
                                    let result = json!({"hand_in":"confirmed", "release":format!("{:?}",permit.reason())});
                                    self.permit = Some(permit);
                                    Ok(result)
                                }
                                HandInResult::NotYet => Ok(json!({"hand_in":"not-yet"})),
                                HandInResult::Unreachable => Ok(json!({"hand_in":"unreachable"})),
                            }
                        }
                        RequestKind::ExitCode => match session.complete_exit_code(
                            pending.id,
                            now_ms,
                            status,
                            &body,
                            retry_after,
                        )? {
                            ExitResult::Accepted(permit) => {
                                let result = json!({"exit":"accepted", "release":format!("{:?}",permit.reason())});
                                self.permit = Some(permit);
                                Ok(result)
                            }
                            ExitResult::Wrong => Ok(json!({"exit":"wrong"})),
                            ExitResult::TooMany(seconds) => {
                                Ok(json!({"exit":"too-many", "retry_after":seconds}))
                            }
                            ExitResult::Unreachable => Ok(json!({"exit":"unreachable"})),
                            ExitResult::ServerError => Ok(json!({"exit":"server-error"})),
                        },
                    }
                })();
                wipe(&mut body);
                result
            }
            Command::Release => {
                let permit = self.permit.take().ok_or(SessionError::Invalid)?;
                if !session.accepts_release(&permit) {
                    return Err(SessionError::Stale);
                }
                session.end_lock();
                self.simulated_locked = false;
                self.requests.clear();
                Ok(json!({"released":true,"lockdown":"simulated"}))
            }
            Command::Inspect => Ok(
                json!({"locked":self.simulated_locked, "locked_attempt":session.locked_attempt(),
                "offline_key_present":session.offline_key().is_some(), "release_permit_current":self.permit.as_ref().is_some_and(|permit| session.accepts_release(permit)), "pending_requests":self.requests.len(), "sealed_queued":self.sealed.len(), "pending_uploads":self.uploads.len(), "events_queued":self.events.as_ref().map_or(0, Outbox::pending)}),
            ),
            Command::Expire { now_ms } => {
                session.expire(now_ms);
                self.requests
                    .retain(|_, pending| now_ms.saturating_sub(pending.started) < 20_000);
                Ok(json!({"expired":true}))
            }
            Command::Seal {
                mut answers_json,
                client_seq,
                sealed_at_ms,
                clock_from_server,
            } => {
                let result = (|| {
                    let bound = self.binding.as_ref().ok_or(SessionError::Invalid)?;
                    if !self.simulated_locked
                        || session.locked_attempt() != Some(bound.attempt.as_str())
                        || answers_json.len() > 32 * 1024
                    {
                        return Err(SessionError::Invalid);
                    }
                    if self
                        .sealed
                        .get(&bound.attempt)
                        .is_some_and(|old| old.seq > client_seq)
                    {
                        return Err(SessionError::Stale);
                    }
                    if !self.sealed.contains_key(&bound.attempt) && self.sealed.len() >= 8 {
                        return Err(SessionError::Busy);
                    }
                    let generation = self
                        .seal_generation
                        .checked_add(1)
                        .ok_or(SessionError::Invalid)?;
                    let key = session.offline_key().ok_or(SessionError::Invalid)?;
                    let sealed_at = time::OffsetDateTime::from_unix_timestamp_nanos(
                        i128::from(sealed_at_ms) * 1_000_000,
                    )
                    .map_err(|_| SessionError::Invalid)?;
                    let sealed = SealedAnswers::create(
                        SealInput {
                            attempt: &bound.attempt,
                            token: &bound.token,
                            session: &bound.session,
                            device: &self.device,
                            client_seq,
                            answers_json: &answers_json,
                            sealed_at,
                            clock_from_server,
                        },
                        key,
                    )
                    .map_err(|_| SessionError::Invalid)?;
                    let body = Zeroizing::new(
                        serde_json::to_string(&sealed.upload_body())
                            .map_err(|_| SessionError::Invalid)?,
                    );
                    self.sealed.insert(
                        bound.attempt.clone(),
                        QueuedSeal {
                            generation,
                            seq: client_seq,
                            token: bound.token.clone(),
                            session: bound.session.clone(),
                            body,
                        },
                    );
                    self.seal_generation = generation;
                    Ok(
                        json!({"sealed":true, "storage":"simulated-in-memory", "client_seq":client_seq}),
                    )
                })();
                answers_json.zeroize();
                result
            }
            Command::SealUpload { attempt } => {
                if self.uploads.len() >= MAX_REQUESTS {
                    return Err(SessionError::Busy);
                }
                let queued = self.sealed.get(&attempt).ok_or(SessionError::Invalid)?;
                self.next_id = self.next_id.checked_add(1).ok_or(SessionError::Invalid)?;
                let result = json!({"request":{"id":self.next_id,"method":"POST",
                    "path":format!("/api/student/attempts/{attempt}/sealed-submit"),
                    "headers":{"Authorization":format!("Bearer {}",queued.token.as_str()),
                        "X-FairPlay-Session":queued.session.as_str(),"X-FairPlay-Platform":"windows","X-FairPlay-Version":"0.9.0"},
                    "body":queued.body.as_str()}});
                self.uploads
                    .insert(self.next_id, (attempt, queued.generation));
                Ok(result)
            }
            Command::SealReply { id, status } => {
                if status.is_some_and(|code| !(100..=599).contains(&code)) {
                    return Err(SessionError::Invalid);
                }
                let (attempt, generation) = self.uploads.remove(&id).ok_or(SessionError::Stale)?;
                let remove = status == Some(200)
                    && self
                        .sealed
                        .get(&attempt)
                        .is_some_and(|seal| seal.generation == generation);
                if remove {
                    self.sealed.remove(&attempt);
                }
                Ok(
                    json!({"removed":remove,"sealed_queued":self.sealed.len(), "storage":"simulated-in-memory"}),
                )
            }
            Command::Event {
                kind,
                detail,
                client_time,
                now_ms,
            } => {
                let binding = self.binding.as_ref().ok_or(SessionError::Invalid)?;
                let event = outbox::Event {
                    attempt_id: binding.attempt.clone(),
                    token: binding.token.to_string(),
                    session: Some(binding.session.to_string()),
                    kind,
                    detail,
                    client_time,
                };
                let events = self.events.as_mut().ok_or(SessionError::Invalid)?;
                let dropped = events
                    .enqueue(
                        event,
                        i64::try_from(now_ms).map_err(|_| SessionError::Invalid)?,
                    )
                    .map_err(event_error)?;
                Ok(
                    json!({"events_queued":events.pending(), "dropped":dropped, "storage":"simulated-in-memory"}),
                )
            }
            Command::EventNext { now_ms } => {
                let next_id = self.next_id.checked_add(1).ok_or(SessionError::Busy)?;
                let events = self.events.as_mut().ok_or(SessionError::Invalid)?;
                let request = events
                    .next_request(i64::try_from(now_ms).map_err(|_| SessionError::Invalid)?)
                    .map_err(event_error)?;
                let Some(request) = request else {
                    return Ok(json!({"request":null}));
                };
                let body = request.body();
                let result = json!({"request":{"id":next_id,"method":"POST",
                    "path":format!("/api/student/attempts/{}/events",request.attempt_id()),
                    "headers":{"Authorization":format!("Bearer {}",request.token()),
                        "X-FairPlay-Session":request.session().ok_or(SessionError::Invalid)?,
                        "X-FairPlay-Platform":"windows","X-FairPlay-Version":"0.9.0"},
                    "body":std::str::from_utf8(&body).map_err(|_| SessionError::Invalid)?}});
                self.next_id = next_id;
                self.event_requests.insert(next_id, request);
                Ok(result)
            }
            Command::EventReply {
                id,
                status,
                retry_after,
                now_ms,
            } => {
                if status.is_some_and(|code| !(100..=599).contains(&code)) {
                    return Err(SessionError::Invalid);
                }
                let now = i64::try_from(now_ms).map_err(|_| SessionError::Invalid)?;
                let request = self.event_requests.remove(&id).ok_or(SessionError::Stale)?;
                let current = self.binding.as_ref();
                let events = self.events.as_mut().ok_or(SessionError::Invalid)?;
                let outcome = events
                    .complete(request, status, retry_after, now, |attempt| {
                        current
                            .filter(|binding| binding.attempt == attempt)
                            .map(|binding| binding.token.to_string())
                    })
                    .map_err(event_error)?;
                Ok(
                    json!({"delivered":outcome.delivered,"discarded":outcome.discarded,
                    "refreshed":outcome.refreshed,"retry_at":outcome.retry_at,
                    "events_queued":events.pending(),"storage":"simulated-in-memory"}),
                )
            }
            Command::Clear => {
                session.clear_exam();
                self.binding = None;
                self.requests.clear();
                self.permit = None;
                self.simulated_locked = false;
                Ok(json!({"cleared":true,"lockdown":"simulated"}))
            }
            Command::Init { .. } => Err(SessionError::Invalid),
        }
    }

    fn request(
        &mut self,
        request: ManagedRequest,
        kind: RequestKind,
    ) -> Result<Value, SessionError> {
        self.next_id = self.next_id.checked_add(1).ok_or(SessionError::Invalid)?;
        let body = std::str::from_utf8(&request.request.body).map_err(|_| SessionError::Invalid)?;
        let result = json!({"request":{"id":self.next_id,"kind":format!("{kind:?}"),
            "method":format!("{:?}", request.request.method).to_ascii_uppercase(),"path":format!("/{}",request.request.endpoint),
            "headers":{"Authorization":format!("Bearer {}",request.request.bearer.as_str()),
                "X-FairPlay-Session":request.request.session.as_str(), "X-FairPlay-Platform":"windows", "X-FairPlay-Version":request.request.version},
            "body":body}});
        self.requests.insert(
            self.next_id,
            Pending {
                id: request.id,
                kind,
                started: self.now,
            },
        );
        Ok(result)
    }
}

fn wipe(value: &mut Value) {
    match value {
        Value::String(s) => s.zeroize(),
        Value::Array(values) => values.iter_mut().for_each(wipe),
        Value::Object(values) => values.values_mut().for_each(wipe),
        _ => {}
    }
}

fn run() -> Result<(), ()> {
    if std::env::args_os().len() != 1 {
        return Err(());
    }
    let mut reader = io::stdin().lock();
    let mut writer = io::stdout().lock();
    let mut driver = Driver::default();
    for _ in 0..4096 {
        let mut line = Zeroizing::new(Vec::new());
        let length = (&mut reader)
            .take(MAX_LINE + 1)
            .read_until(b'\n', &mut line)
            .map_err(|_| ())?;
        if length == 0 {
            return Ok(());
        }
        if length as u64 > MAX_LINE {
            writeln!(writer, "{{\"error\":\"input-too-large\"}}").map_err(|_| ())?;
            return Err(());
        }
        let mut result = match serde_json::from_slice::<Command>(&line) {
            Ok(command) => match driver.execute(command) {
                Ok(value) => value,
                Err(error) => json!({"error":format!("{error:?}")}),
            },
            Err(_) => json!({"error":"invalid-input"}),
        };
        let encoded = Zeroizing::new(serde_json::to_vec(&result).map_err(|_| ())?);
        wipe(&mut result);
        writer.write_all(&encoded).map_err(|_| ())?;
        writeln!(writer).map_err(|_| ())?;
        writer.flush().map_err(|_| ())?;
    }
    Err(())
}

fn main() -> ExitCode {
    if run().is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
