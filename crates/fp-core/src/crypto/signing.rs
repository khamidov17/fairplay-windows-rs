use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

pub fn sign(key: &[u8], message: &str) -> String {
    hex::encode(hmac_bytes(key, message.as_bytes()))
}

pub fn verify_hmac(key: &[u8], message: &str, signature: &str) -> bool {
    if signature.len() != 64
        || !signature
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return false;
    }
    let Ok(raw) = hex::decode(signature) else {
        return false;
    };
    let mut mac =
        <Hmac<Sha256> as Mac>::new_from_slice(key).expect("HMAC accepts every key length");
    mac.update(message.as_bytes());
    mac.verify_slice(&raw).is_ok()
}

pub fn constant_time_equals(left: &[u8], right: &[u8]) -> bool {
    bool::from(left.ct_eq(right))
}

pub fn sha256_hex(input: &[u8]) -> String {
    hex::encode(Sha256::digest(input))
}

pub fn is_safe_token(input: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&input.len())
        && input
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn start_message(nonce: &str, device: &str) -> String {
    format!("start|{nonce}|{device}")
}

pub fn beat_message(
    attempt: &str,
    session: &str,
    device: &str,
    timestamp_ms: i64,
    locked: bool,
    checks: &str,
) -> String {
    format!(
        "beat|{attempt}|{session}|{device}|{timestamp_ms}|{}|{checks}",
        u8::from(locked)
    )
}

pub fn offline_key_message(
    attempt: &str,
    session: &str,
    device: &str,
    timestamp_ms: i64,
) -> String {
    format!("offkey|{attempt}|{session}|{device}|{timestamp_ms}")
}

pub fn hand_in_message(attempt: &str, session: &str, status: &str, nonce: &str) -> String {
    format!("handin|{attempt}|{session}|{status}|{nonce}")
}

pub fn exit_verdict_message(attempt: &str, session: &str, ok: bool, nonce: &str) -> String {
    format!("exit-verdict|{attempt}|{session}|{}|{nonce}", u8::from(ok))
}

pub fn offline_key_response_message(
    attempt: &str,
    session: &str,
    key_hex: &str,
    timestamp_ms: i64,
) -> String {
    format!("offkey-resp|{attempt}|{session}|{key_hex}|{timestamp_ms}")
}

pub fn offline_exit_code(key: &[u8], challenge: &str) -> String {
    let mac = hmac_bytes(key, format!("offline-exit|{challenge}").as_bytes());
    let number = u32::from_be_bytes(mac[..4].try_into().expect("SHA-256 has 32 bytes"));
    format!("{:08}", number % 100_000_000)
}

pub(crate) fn hmac_bytes(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut mac =
        <Hmac<Sha256> as Mac>::new_from_slice(key).expect("HMAC accepts every key length");
    mac.update(message);
    mac.finalize().into_bytes().into()
}
