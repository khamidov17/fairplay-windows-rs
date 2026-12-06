#![forbid(unsafe_code)]

use std::{
    collections::BTreeMap,
    io::{self, BufRead, Read, Write},
    process::ExitCode,
    sync::{Arc, Mutex},
    time::Duration,
};

use fp_core::connect::{
    exit::ExitDecision,
    session::{
        Confirmation, ConnectSession, LeaveOutcome, PendingLeaveStore, Release, Request,
        RequestKind, SessionError, StoreError, TicketOutcome,
    },
    wire::PendingLeave,
};
use serde::Deserialize;
use serde_json::{Value, json};
use zeroize::Zeroize;

const MAX_LINE: u64 = 128 * 1024;
const MAX_REQUESTS: usize = 64;

#[derive(Default)]
struct Memory {
    pending: Vec<PendingLeave>,
    fail_writes: bool,
}

#[derive(Clone, Default)]
struct MemoryStore(Arc<Mutex<Memory>>);

impl PendingLeaveStore for MemoryStore {
    fn load(&mut self) -> Result<Vec<PendingLeave>, StoreError> {
        self.0
            .lock()
            .map(|m| m.pending.clone())
            .map_err(|_| StoreError::Unavailable)
    }
    fn compare_and_store(
        &mut self,
        expected: &[PendingLeave],
        replacement: &[PendingLeave],
    ) -> Result<(), StoreError> {
        let mut memory = self.0.lock().map_err(|_| StoreError::Unavailable)?;
        if memory.fail_writes {
            return Err(StoreError::Unavailable);
        }
        if memory.pending != expected {
            return Err(StoreError::Conflict);
        }
        memory.pending = replacement.to_vec();
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(tag = "command", rename_all = "kebab-case", deny_unknown_fields)]
enum Command {
    Init {
        device_id: String,
        key: String,
        #[serde(default)]
        pending: Vec<PendingLeave>,
    },
    Create {
        page: String,
        challenge: String,
        wall_ms: i64,
        now_ms: u64,
    },
    Lock {
        now_ms: u64,
    },
    Poll {
        wall_ms: i64,
        now_ms: u64,
    },
    Ticket {
        wall_ms: i64,
        now_ms: u64,
    },
    Reopen,
    Confirm {
        now_ms: u64,
    },
    Cancel,
    Leave {
        wall_ms: i64,
        now_ms: u64,
    },
    Reply {
        id: u64,
        status: Option<u16>,
        #[serde(default)]
        body: Value,
        #[serde(default)]
        wall_seconds: i64,
        now_ms: u64,
    },
    Evaluate {
        now_ms: u64,
    },
    Released,
    Pending {
        wall_ms: i64,
        now_ms: u64,
    },
    Inspect {
        now_ms: u64,
    },
    StoreFailure {
        enabled: bool,
    },
    /// The pending leave records exactly as the coordinator holds them, for a harness that persists them across a
    /// simulated restart and hands them back through `init`.
    ExportPending,
    Abandon {
        wall_seconds: i64,
        now_ms: u64,
    },
}

enum DriverReply {
    Value(Value),
    Release(Option<Release>),
}

#[derive(Default)]
struct Driver {
    session: Option<ConnectSession<MemoryStore>>,
    store: MemoryStore,
    requests: BTreeMap<u64, Request>,
    next_id: u64,
    confirmation: Option<Confirmation>,
    release: Option<Release>,
}

impl Driver {
    fn request(&mut self, request: Request) -> Result<Value, SessionError> {
        if self.requests.len() >= MAX_REQUESTS {
            return Err(SessionError::Capacity);
        }
        self.next_id = self.next_id.checked_add(1).ok_or(SessionError::Capacity)?;
        let result = json!({"request":{"id":self.next_id,"kind":format!("{:?}",request.kind()),
            "method":request.method(),"path":request.path(),"bearer":request.bearer(),"device_id":request.device_id(),
            "beat":request.beat(),"body":request.body(),"nonce":request.nonce(),"timeout_ms":request.timeout().as_millis()}});
        self.requests.insert(self.next_id, request);
        Ok(result)
    }
    fn release(&mut self, release: Option<Release>) -> Value {
        if let Some(release) = release {
            let value = json!({"release":{"generation":release.generation(),"attempt_id":release.attempt_id(),"reason":format!("{:?}",release.reason())}});
            self.release = Some(release);
            value
        } else {
            json!({"release":null})
        }
    }
    fn execute(&mut self, command: Command) -> Result<Value, SessionError> {
        if let Command::Init {
            device_id,
            mut key,
            pending,
        } = command
        {
            if self.session.is_some() || key.is_empty() || key.len() > 8192 || pending.len() > 20 {
                key.zeroize();
                return Err(SessionError::InvalidInput);
            }
            self.store
                .0
                .lock()
                .map_err(|_| SessionError::Store(StoreError::Unavailable))?
                .pending = pending;
            let secret = key.as_bytes().to_vec();
            key.zeroize();
            self.session = Some(ConnectSession::new(self.store.clone(), device_id, secret)?);
            return Ok(json!({"initialized":true,"persistence":"simulated-memory-only"}));
        }
        if matches!(
            &command,
            Command::Create { .. }
                | Command::Poll { .. }
                | Command::Ticket { .. }
                | Command::Leave { .. }
                | Command::Pending { .. }
        ) && (self.requests.len() >= MAX_REQUESTS || self.next_id == u64::MAX)
        {
            return Err(SessionError::Capacity);
        }
        let session = self.session.as_mut().ok_or(SessionError::InvalidInput)?;
        match command {
            Command::Create {
                page,
                challenge,
                wall_ms,
                now_ms,
            } => {
                let request = session.begin_create(
                    &page,
                    &challenge,
                    wall_ms,
                    Duration::from_millis(now_ms),
                )?;
                self.request(request)
            }
            Command::Lock { now_ms } => {
                let release = session
                    .lock_established(session.generation(), Duration::from_millis(now_ms))?;
                Ok(self.release(release))
            }
            Command::Poll { wall_ms, now_ms } => {
                let request = session.begin_poll(wall_ms, Duration::from_millis(now_ms))?;
                self.request(request)
            }
            Command::Ticket { wall_ms, now_ms } => {
                let request = session.begin_ticket(wall_ms, Duration::from_millis(now_ms))?;
                self.request(request)
            }
            Command::Reopen => {
                session.reopen_ticket()?;
                Ok(json!({"reopened":true}))
            }
            Command::Confirm { now_ms } => {
                let confirmation = session.begin_confirmation(Duration::from_millis(now_ms))?;
                let value = json!({"earliest_ms":confirmation.earliest().as_millis()});
                self.confirmation = Some(confirmation);
                Ok(value)
            }
            Command::Cancel => {
                session.cancel_confirmation();
                self.confirmation = None;
                Ok(json!({"cancelled":true}))
            }
            Command::Leave { wall_ms, now_ms } => {
                let confirmation = self
                    .confirmation
                    .as_ref()
                    .ok_or(SessionError::InvalidInput)?;
                let request =
                    session.begin_leave(confirmation, wall_ms, Duration::from_millis(now_ms))?;
                self.confirmation = None;
                self.request(request)
            }
            Command::Reply {
                id,
                status,
                body,
                wall_seconds,
                now_ms,
            } => {
                let request = self.requests.remove(&id).ok_or(SessionError::Stale)?;
                let body = serde_json::to_vec(&body).map_err(|_| SessionError::InvalidInput)?;
                let now = Duration::from_millis(now_ms);
                let result = match request.kind() {
                    RequestKind::Create => session
                        .complete_create(&request, status, &body, now)
                        .map(|_| DriverReply::Value(json!({"created":true}))),
                    RequestKind::State => session
                        .complete_poll(&request, status, &body, now)
                        .map(DriverReply::Release),
                    RequestKind::Ticket => session
                        .complete_ticket(&request, status, &body, now)
                        .map(|outcome| {
                            DriverReply::Value(match outcome {
                                TicketOutcome::Load(url) => json!({"load":url.as_str()}),
                                TicketOutcome::RetryAt(at) => json!({"retry_at_ms":at.as_millis()}),
                                TicketOutcome::Failed => json!({"ticket_failed":true}),
                            })
                        }),
                    RequestKind::Leave(_) => session
                        .complete_leave(&request, status, &body, wall_seconds, now)
                        .map(|outcome| match outcome {
                            LeaveOutcome::Released(release) => DriverReply::Release(Some(release)),
                            LeaveOutcome::Refused => DriverReply::Value(json!({"leave":"refused"})),
                            LeaveOutcome::Busy => DriverReply::Value(json!({"leave":"busy"})),
                            LeaveOutcome::Unreachable => {
                                DriverReply::Value(json!({"leave":"unreachable"}))
                            }
                        }),
                    RequestKind::PendingLeave => session
                        .complete_pending_delivery(&request, status, now)
                        .map(|_| DriverReply::Value(json!({"delivery_complete":true}))),
                };
                if matches!(result, Err(SessionError::Clock)) {
                    self.requests.insert(id, request);
                }
                match result? {
                    DriverReply::Value(value) => Ok(value),
                    DriverReply::Release(release) => Ok(self.release(release)),
                }
            }

            Command::Evaluate { now_ms } => {
                let release = session.evaluate(Duration::from_millis(now_ms))?;
                Ok(self.release(release))
            }
            Command::Released => {
                let release = self.release.as_ref().ok_or(SessionError::InvalidInput)?;
                session.confirm_released(release)?;
                self.release = None;
                self.confirmation = None;
                self.requests.clear();
                Ok(json!({"released":true,"lockdown":"simulated"}))
            }
            Command::Pending { wall_ms, now_ms } => {
                match session.begin_pending_delivery(wall_ms, Duration::from_millis(now_ms))? {
                    Some(request) => self.request(request),
                    None => Ok(json!({"request":null})),
                }
            }
            Command::Inspect { now_ms } => {
                let decision = match session.decision(Duration::from_millis(now_ms)) {
                    Ok(decision) => Some(decision),
                    Err(SessionError::NotLocked) => None,
                    Err(error) => return Err(error),
                }
                .map(|decision| match decision {
                    ExitDecision::ConfirmThenLeave { seconds } => {
                        json!({"kind":"confirm","seconds":seconds})
                    }
                    ExitDecision::Refuse(message) => {
                        json!({"kind":"refuse","message":message})
                    }
                    ExitDecision::Unlock(reason) => {
                        json!({"kind":"unlock","reason":format!("{reason:?}")})
                    }
                    ExitDecision::LeaveOffline => json!({"kind":"offline"}),
                });
                let count = self
                    .store
                    .0
                    .lock()
                    .map_err(|_| SessionError::Store(StoreError::Unavailable))?
                    .pending
                    .len();
                Ok(
                    json!({"phase":format!("{:?}",session.phase()),"generation":session.generation(),"decision":decision,"allowed":session.allowed(),"reentry":session.reentry(),"pending_count":count}),
                )
            }
            Command::ExportPending => {
                let pending = self
                    .store
                    .0
                    .lock()
                    .map_err(|_| SessionError::Store(StoreError::Unavailable))?
                    .pending
                    .clone();
                Ok(json!({"pending":pending}))
            }
            Command::StoreFailure { enabled } => {
                self.store
                    .0
                    .lock()
                    .map_err(|_| SessionError::Store(StoreError::Unavailable))?
                    .fail_writes = enabled;
                Ok(json!({"simulated_store_failure":enabled}))
            }
            Command::Abandon {
                wall_seconds,
                now_ms,
            } => {
                session.abandon_before_lock(wall_seconds, Duration::from_millis(now_ms))?;
                Ok(json!({"abandoned":true}))
            }
            Command::Init { .. } => Err(SessionError::InvalidInput),
        }
    }
}

fn run() -> Result<(), ()> {
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let stdout = io::stdout();
    let mut writer = stdout.lock();
    let mut driver = Driver::default();
    for _ in 0..4096 {
        let mut line = Vec::new();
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
        let command = serde_json::from_slice::<Command>(&line);
        line.zeroize();
        let result = match command {
            Ok(command) => match driver.execute(command) {
                Ok(value) => value,
                Err(error) => json!({"error":format!("{error:?}")}),
            },
            Err(_) => json!({"error":"invalid-input"}),
        };
        serde_json::to_writer(&mut writer, &result).map_err(|_| ())?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacity_error_does_not_consume_coordinator_creation() {
        let mut driver = Driver::default();
        driver
            .execute(Command::Init {
                device_id: "device_0123456789".into(),
                key: "test-key".into(),
                pending: vec![],
            })
            .unwrap();
        let challenge = format!(
            "fpx1.eyJvIjoiaHR0cHM6Ly9leGFtLmV4YW1wbGUifQ.{}",
            "a".repeat(64)
        );
        for _ in 0..MAX_REQUESTS {
            let mut other = ConnectSession::new(
                MemoryStore::default(),
                "device_0123456789".into(),
                b"test-key".to_vec(),
            )
            .unwrap();
            let request = other
                .begin_create(
                    "https://exam.example",
                    &challenge,
                    1_000_000_000_000,
                    Duration::ZERO,
                )
                .unwrap();
            driver.request(request).unwrap();
        }
        let command = || Command::Create {
            page: "https://exam.example".into(),
            challenge: challenge.clone(),
            wall_ms: 1_000_000_000_000,
            now_ms: 0,
        };
        assert_eq!(driver.execute(command()), Err(SessionError::Capacity));
        assert_eq!(
            driver.execute(Command::Inspect { now_ms: 0 }).unwrap()["phase"],
            "Idle"
        );
        driver.requests.remove(&1);
        assert!(driver.execute(command()).unwrap()["request"].is_object());
        assert_eq!(
            driver.execute(Command::Inspect { now_ms: 0 }).unwrap()["phase"],
            "Creating"
        );
    }
}
