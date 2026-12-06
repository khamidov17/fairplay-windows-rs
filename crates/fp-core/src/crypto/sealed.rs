use serde::Serialize;
use time::{OffsetDateTime, UtcOffset};
use zeroize::Zeroize;

use super::{CryptoError, is_safe_token, sha256_hex, sign, verify_hmac};

pub const MAX_ANSWERS_BYTES: usize = 2 * 1024 * 1024;
pub const RETRY_SECONDS: i64 = 14 * 24 * 60 * 60;

pub struct SealInput<'a> {
    pub attempt: &'a str,
    pub token: &'a str,
    pub session: &'a str,
    pub device: &'a str,
    pub client_seq: i64,
    pub answers_json: &'a str,
    pub sealed_at: OffsetDateTime,
    pub clock_from_server: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct SealedAnswers {
    attempt_id: String,
    token: String,
    session: String,
    device_id: String,
    client_seq: i64,
    sealed_at: String,
    clock: String,
    answers_json: String,
    payload: String,
    proof: String,
}

impl Drop for SealedAnswers {
    fn drop(&mut self) {
        self.token.zeroize();
        self.session.zeroize();
        self.answers_json.zeroize();
        self.payload.zeroize();
        self.proof.zeroize();
    }
}

#[derive(Serialize)]
pub struct SealedUpload<'a> {
    pub payload: &'a str,
    pub proof: &'a str,
    pub answers_json: &'a str,
    pub client_seq: i64,
    pub sealed_at: &'a str,
}

pub fn build_payload(
    attempt: &str,
    session: &str,
    device: &str,
    client_seq: i64,
    sealed_at: &str,
    answers_json: &str,
) -> String {
    format!(
        "{attempt}|{session}|{device}|{client_seq}|{sealed_at}|{}",
        sha256_hex(answers_json.as_bytes())
    )
}

impl SealedAnswers {
    pub fn create(input: SealInput<'_>, offline_key: &[u8; 32]) -> Result<Self, CryptoError> {
        if !is_safe_token(input.attempt, 3, 32)
            || !is_safe_token(input.session, 8, 64)
            || !is_safe_token(input.device, 8, 64)
            || input.client_seq < 0
            || input.answers_json.len() > MAX_ANSWERS_BYTES
        {
            return Err(CryptoError::InvalidInput);
        }
        serde_json::from_str::<serde_json::Value>(input.answers_json)
            .map_err(|_| CryptoError::InvalidInput)?;
        let at = input.sealed_at.to_offset(UtcOffset::UTC);
        if !(1..=9999).contains(&at.year()) {
            return Err(CryptoError::InvalidInput);
        }
        let sealed_at = format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
            at.year(),
            u8::from(at.month()),
            at.day(),
            at.hour(),
            at.minute(),
            at.second(),
            at.millisecond()
        );
        let payload = build_payload(
            input.attempt,
            input.session,
            input.device,
            input.client_seq,
            &sealed_at,
            input.answers_json,
        );
        let proof = sign(offline_key, &payload);
        Ok(Self {
            attempt_id: input.attempt.to_owned(),
            token: input.token.to_owned(),
            session: input.session.to_owned(),
            device_id: input.device.to_owned(),
            client_seq: input.client_seq,
            sealed_at,
            clock: if input.clock_from_server {
                "server"
            } else {
                "local"
            }
            .to_owned(),
            answers_json: input.answers_json.to_owned(),
            payload,
            proof,
        })
    }

    pub fn upload_body(&self) -> SealedUpload<'_> {
        SealedUpload {
            payload: &self.payload,
            proof: &self.proof,
            answers_json: &self.answers_json,
            client_seq: self.client_seq,
            sealed_at: &self.sealed_at,
        }
    }

    pub fn verify(&self, offline_key: &[u8; 32]) -> bool {
        self.payload
            == build_payload(
                &self.attempt_id,
                &self.session,
                &self.device_id,
                self.client_seq,
                &self.sealed_at,
                &self.answers_json,
            )
            && verify_hmac(offline_key, &self.payload, &self.proof)
    }
}
