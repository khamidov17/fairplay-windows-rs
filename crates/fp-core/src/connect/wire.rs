use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::allowed;
use crate::crypto::{is_safe_token, sha256_hex, sign, verify_hmac};

pub const MAX_ALLOWED: usize = 32;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExamState {
    Started,
    Progress,
    Submitted,
    Ended,
}

impl ExamState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::Progress => "progress",
            Self::Submitted => "submitted",
            Self::Ended => "ended",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedStatus {
    state: ExamState,
    reason: Option<String>,
    deadline: i64,
    server_time: i64,
    allowed: Vec<String>,
}

impl VerifiedStatus {
    pub fn state(&self) -> ExamState {
        self.state
    }
    pub fn reason(&self) -> Option<&str> {
        self.reason.as_deref()
    }
    pub fn deadline(&self) -> i64 {
        self.deadline
    }
    pub fn server_time(&self) -> i64 {
        self.server_time
    }
    pub fn allowed(&self) -> &[String] {
        &self.allowed
    }
}

pub fn attempt_message(challenge: &str, device_id: &str, ts: i64) -> String {
    format!("connect-attempt|{challenge}|{device_id}|{ts}")
}
pub fn ticket_message(aid: &str, device_id: &str, ts: i64) -> String {
    format!("devticket|{aid}|{device_id}|{ts}|locked")
}
pub fn leave_message(aid: &str, device_id: &str, ts: i64, reason: LeaveReason) -> String {
    format!("devleave|{aid}|{device_id}|{ts}|{}", reason.as_str())
}
pub fn beat_message(aid: &str, device_id: &str, ts: i64) -> String {
    format!("devbeat|{aid}|{device_id}|{ts}|1")
}
pub fn beat_header(key: &[u8], aid: &str, device_id: &str, ts: i64) -> String {
    format!("{ts}.{}", sign(key, &beat_message(aid, device_id, ts)))
}

pub fn allowed_hash(allowed: &[String]) -> String {
    let entries: BTreeSet<_> = allowed.iter().map(|s| s.to_lowercase()).collect();
    sha256_hex(entries.into_iter().collect::<Vec<_>>().join(",").as_bytes())
}

pub struct StateMessage<'a> {
    pub attempt_id: &'a str,
    pub state: ExamState,
    pub reason: Option<&'a str>,
    pub deadline: i64,
    pub server_time: i64,
    pub nonce: &'a str,
    pub allowed: &'a [String],
}

impl StateMessage<'_> {
    pub fn message(&self) -> String {
        format!(
            "devstate|{}|{}|{}|{}|{}|{}|{}",
            self.attempt_id,
            self.state.as_str(),
            self.reason.unwrap_or("-"),
            self.deadline,
            self.server_time,
            self.nonce,
            allowed_hash(self.allowed)
        )
    }
}

pub fn verified_status(json: &Value, aid: &str, nonce: &str, key: &[u8]) -> Option<VerifiedStatus> {
    if !is_safe_token(aid, 8, 128) || !is_safe_token(nonce, 8, 128) {
        return None;
    }
    let state: ExamState = serde_json::from_value(json.get("state")?.clone()).ok()?;
    let reason = match json.get("reason") {
        None | Some(Value::Null) => None,
        Some(Value::String(reason)) if !reason.contains('|') => Some(reason.as_str()),
        _ => return None,
    };
    let deadline = json.get("deadline")?.as_i64()?;
    let server_time = json.get("server_time")?.as_i64()?;
    if deadline < 0 || server_time < 0 {
        return None;
    }
    let raw_allowed: Vec<String> = match json.get("allowed") {
        None | Some(Value::Null) => Vec::new(),
        Some(value) => serde_json::from_value(value.clone()).ok()?,
    };
    if raw_allowed.len() > MAX_ALLOWED {
        return None;
    }
    let proofs = json.get("proofs")?.as_array()?;
    if !proofs.iter().all(Value::is_string) {
        return None;
    }
    let message = StateMessage {
        attempt_id: aid,
        state,
        reason,
        deadline,
        server_time,
        nonce,
        allowed: &raw_allowed,
    }
    .message();
    if !proofs.iter().any(|p| {
        p.as_str()
            .is_some_and(|proof| verify_hmac(key, &message, proof))
    }) {
        return None;
    }
    Some(VerifiedStatus {
        state,
        reason: reason.map(str::to_owned),
        deadline,
        server_time,
        allowed: allowed::parse(&raw_allowed),
    })
}

pub fn verified_attempt_status(
    json: &Value,
    aid: &str,
    request_ts: i64,
    key: &[u8],
) -> Option<VerifiedStatus> {
    let nonce = request_ts.to_string();
    if json.get("attempt_id")?.as_str()? != aid || json.get("nonce")?.as_str()? != nonce {
        return None;
    }
    verified_status(json, aid, &nonce, key)
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LeaveReason {
    BeforeAnswering,
    Offline,
}

impl LeaveReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BeforeAnswering => "before_answering",
            Self::Offline => "offline",
        }
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PendingLeave {
    pub attempt_id: String,
    pub attempt_token: String,
    pub reason: LeaveReason,
    pub at: i64,
}

impl PendingLeave {
    pub fn is_valid(&self) -> bool {
        is_safe_token(&self.attempt_id, 8, 128) && is_safe_token(&self.attempt_token, 16, 256)
    }
    pub fn acknowledged(status: Option<u16>) -> bool {
        matches!(status, Some(200 | 409))
    }
    pub fn signed_body(
        &self,
        device_id: &str,
        nonce: &str,
        sent_at_ms: i64,
        key: &[u8],
    ) -> Option<Value> {
        if !self.is_valid() || !is_safe_token(device_id, 8, 128) || !is_safe_token(nonce, 8, 128) {
            return None;
        }
        Some(
            serde_json::json!({ "device_id": device_id, "nonce": nonce, "reason": self.reason, "ts": sent_at_ms,
            "signature": sign(key, &leave_message(&self.attempt_id, device_id, sent_at_ms, self.reason)) }),
        )
    }
}

#[derive(Default)]
pub struct RequestClock {
    last: Option<i64>,
}

impl RequestClock {
    pub fn next_timestamp(&mut self, wall_time_ms: i64) -> Option<i64> {
        let ts = match self.last {
            Some(last) if wall_time_ms <= last => last.checked_add(1)?,
            _ => wall_time_ms,
        };
        self.last = Some(ts);
        Some(ts)
    }
}
