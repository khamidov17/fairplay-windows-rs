#![forbid(unsafe_code)]

use std::io::{self, Read, Write};
use std::process::ExitCode;
use std::time::Duration;

use fp_core::connect::exit::{EndReason, ExamRun, ExitDecision, StateReply};
use fp_core::connect::urls::{challenge_header, web_url};
use fp_core::connect::wire::{
    LeaveReason, VerifiedStatus, attempt_message, beat_header, beat_message, leave_message,
    ticket_message, verified_attempt_status, verified_status,
};
use fp_core::crypto::{is_safe_token, sha256_hex, sign};
use fp_core::update::{UpdateAnswer, is_newer};
use serde::Deserialize;
use serde_json::{Value, json};
use zeroize::Zeroize;

const MAX_INPUT: u64 = 256 * 1024;

#[derive(Deserialize)]
#[serde(transparent)]
struct SecretKey(String);

impl SecretKey {
    fn bytes(&self) -> Result<&[u8], Failure> {
        if self.0.is_empty() || self.0.len() > 8192 {
            return Err(Failure::InvalidInput);
        }
        Ok(self.0.as_bytes())
    }
}

impl Drop for SecretKey {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

#[derive(Deserialize)]
#[serde(tag = "command", rename_all = "kebab-case", deny_unknown_fields)]
enum Command {
    SignConnectRequest {
        key: SecretKey,
        request: SignRequest,
    },
    VerifyConnectState {
        aid: String,
        nonce: String,
        response: Value,
        key: SecretKey,
    },
    VerifyConnectAttempt {
        aid: String,
        ts: i64,
        response: Value,
        key: SecretKey,
    },
    InspectUpdate {
        server: String,
        current: String,
        response: Value,
    },
    EvaluateExit {
        locked_at_ms: u64,
        now_ms: u64,
        signed: Option<SignedInput>,
        busy_at_ms: Option<u64>,
    },
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum SignRequest {
    Attempt {
        challenge: String,
        device_id: String,
        ts: i64,
    },
    Ticket {
        aid: String,
        device_id: String,
        ts: i64,
    },
    Leave {
        aid: String,
        device_id: String,
        ts: i64,
        reason: LeaveReason,
    },
    Beat {
        aid: String,
        device_id: String,
        ts: i64,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SignedInput {
    aid: String,
    nonce: String,
    response: Value,
    key: SecretKey,
    received_at_ms: u64,
}

#[derive(Clone, Copy)]
enum Failure {
    InputTooLarge,
    InvalidJson,
    InvalidInput,
    InvalidProof,
    InvalidUpdate,
    Io,
}

impl Failure {
    fn code(self) -> &'static str {
        match self {
            Self::InputTooLarge => "input_too_large",
            Self::InvalidJson => "invalid_json",
            Self::InvalidInput => "invalid_input",
            Self::InvalidProof => "invalid_proof",
            Self::InvalidUpdate => "invalid_update",
            Self::Io => "io_error",
        }
    }
}

fn main() -> ExitCode {
    let result = read_command().and_then(execute);
    let (output, status) = match result {
        Ok(output) => (output, ExitCode::SUCCESS),
        Err(error) => (
            json!({"ok": false, "error": error.code()}),
            ExitCode::from(2),
        ),
    };
    let stdout = io::stdout();
    let mut writer = stdout.lock();
    if serde_json::to_writer(&mut writer, &output).is_err()
        || writer.write_all(b"\n").is_err()
        || writer.flush().is_err()
    {
        return ExitCode::from(3);
    }
    status
}

fn read_command() -> Result<Command, Failure> {
    let mut input = Vec::new();
    let read = io::stdin()
        .lock()
        .take(MAX_INPUT + 1)
        .read_to_end(&mut input);
    let result = match read {
        Err(_) => Err(Failure::Io),
        Ok(_) if input.len() as u64 > MAX_INPUT => Err(Failure::InputTooLarge),
        Ok(_) => serde_json::from_slice(&input).map_err(|_| Failure::InvalidJson),
    };
    input.zeroize();
    result
}

fn execute(command: Command) -> Result<Value, Failure> {
    match command {
        Command::SignConnectRequest { key, request } => sign_request(key.bytes()?, request),
        Command::VerifyConnectState {
            aid,
            nonce,
            response,
            key,
        } => {
            let status = verified_status(&response, &aid, &nonce, key.bytes()?)
                .ok_or(Failure::InvalidProof)?;
            Ok(status_output(&status))
        }
        Command::VerifyConnectAttempt {
            aid,
            ts,
            response,
            key,
        } => {
            let status = verified_attempt_status(&response, &aid, ts, key.bytes()?)
                .ok_or(Failure::InvalidProof)?;
            Ok(status_output(&status))
        }
        Command::InspectUpdate {
            server,
            current,
            response,
        } => inspect_update(&server, &current, &response),
        Command::EvaluateExit {
            locked_at_ms,
            now_ms,
            signed,
            busy_at_ms,
        } => evaluate_exit(locked_at_ms, now_ms, signed, busy_at_ms),
    }
}

fn request_fields(aid: Option<&str>, device_id: &str, ts: i64) -> Result<(), Failure> {
    if ts < 0
        || !is_safe_token(device_id, 8, 128)
        || aid.is_some_and(|aid| !is_safe_token(aid, 8, 128))
    {
        return Err(Failure::InvalidInput);
    }
    Ok(())
}

fn sign_request(key: &[u8], request: SignRequest) -> Result<Value, Failure> {
    let (message, header) = match request {
        SignRequest::Attempt {
            challenge,
            device_id,
            ts,
        } => {
            request_fields(None, &device_id, ts)?;
            if challenge_header(&challenge) != Some(challenge.as_str()) {
                return Err(Failure::InvalidInput);
            }
            (attempt_message(&challenge, &device_id, ts), None)
        }
        SignRequest::Ticket { aid, device_id, ts } => {
            request_fields(Some(&aid), &device_id, ts)?;
            (ticket_message(&aid, &device_id, ts), None)
        }
        SignRequest::Leave {
            aid,
            device_id,
            ts,
            reason,
        } => {
            request_fields(Some(&aid), &device_id, ts)?;
            (leave_message(&aid, &device_id, ts, reason), None)
        }
        SignRequest::Beat { aid, device_id, ts } => {
            request_fields(Some(&aid), &device_id, ts)?;
            (
                beat_message(&aid, &device_id, ts),
                Some(beat_header(key, &aid, &device_id, ts)),
            )
        }
    };
    Ok(json!({
        "ok": true,
        "signature": sign(key, &message),
        "message_sha256": sha256_hex(message.as_bytes()),
        "beat_header": header,
    }))
}

fn status_output(status: &VerifiedStatus) -> Value {
    json!({
        "ok": true,
        "verified": true,
        "state": status.state().as_str(),
        "reason": status.reason(),
        "deadline": status.deadline(),
        "server_time": status.server_time(),
        "allowed": status.allowed(),
    })
}

fn inspect_update(server: &str, current: &str, response: &Value) -> Result<Value, Failure> {
    let server = web_url(server).ok_or(Failure::InvalidInput)?;
    if server.query().is_some()
        || server.fragment().is_some()
        || current.len() > 128
        || !(is_newer(current, "0.0.0") || is_newer("0.0.1", current))
    {
        return Err(Failure::InvalidInput);
    }
    let answer = UpdateAnswer::parse(response, &server).ok_or(Failure::InvalidUpdate)?;
    Ok(json!({
        "ok": true,
        "latest": answer.latest,
        "minimum": answer.minimum,
        "feed_url": answer.feed_url.as_ref().map(|u| u.as_str()),
        "setup_url": answer.setup_url.as_ref().map(|u| u.as_str()),
        "setup_sha256": answer.setup_sha256,
        "package_sha256": answer.package_sha256,
        "mandatory": answer.below_minimum(current),
        "newer_available": answer.newer_available(current),
    }))
}

fn evaluate_exit(
    locked_at_ms: u64,
    now_ms: u64,
    signed: Option<SignedInput>,
    busy_at_ms: Option<u64>,
) -> Result<Value, Failure> {
    if locked_at_ms > now_ms || busy_at_ms.is_some_and(|time| time > now_ms) {
        return Err(Failure::InvalidInput);
    }
    let initial = match signed {
        None => None,
        Some(signed) => {
            if signed.received_at_ms > now_ms {
                return Err(Failure::InvalidInput);
            }
            let status = verified_status(
                &signed.response,
                &signed.aid,
                &signed.nonce,
                signed.key.bytes()?,
            )
            .ok_or(Failure::InvalidProof)?;
            Some((status, Duration::from_millis(signed.received_at_ms)))
        }
    };
    let mut run = ExamRun::new(Duration::from_millis(locked_at_ms), initial);
    if let Some(busy) = busy_at_ms {
        run.receive(StateReply::Busy, Duration::from_millis(busy));
    }
    Ok(match run.decision(Duration::from_millis(now_ms)) {
        ExitDecision::ConfirmThenLeave { seconds } => {
            json!({"ok": true, "decision": "confirm_then_leave", "seconds": seconds})
        }
        ExitDecision::Refuse(message) => {
            json!({"ok": true, "decision": "refuse", "message": message})
        }
        ExitDecision::Unlock(reason) => {
            let reason = match reason {
                EndReason::Submitted => "submitted",
                EndReason::Ended => "ended",
                EndReason::TimeLimit => "time_limit",
                EndReason::LeftBeforeAnswering => "left_before_answering",
                EndReason::LeftOffline => "left_offline",
            };
            json!({"ok": true, "decision": "unlock", "reason": reason})
        }
        ExitDecision::LeaveOffline => json!({"ok": true, "decision": "leave_offline"}),
    })
}
