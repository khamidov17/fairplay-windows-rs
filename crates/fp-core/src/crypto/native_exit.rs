use base64::{Engine, engine::general_purpose::STANDARD};
use chacha20poly1305::{
    ChaCha20Poly1305, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use ed25519_dalek::{Signature, VerifyingKey};
use hkdf::Hkdf;
use pbkdf2::pbkdf2_hmac;
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

use super::{
    CryptoError, constant_time_equals, device::DeviceKeyFields, is_safe_token, sign,
    signing::hmac_bytes,
};

pub const ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
pub const LOCK_ID_LENGTH: usize = 8;
pub const BLOB_BYTES: usize = 92;
pub const SERVER_ITERATIONS: u32 = 600_000;
pub const ITERATION_CEILING: u32 = 20_000_000;
pub const VERIFIER_MAX_AGE_SECONDS: i64 = 72 * 60 * 60;
pub const EXAM_GRACE_SECONDS: i64 = 12 * 60 * 60;
pub const VERIFIER_HARD_MAX_SECONDS: i64 = 14 * 24 * 60 * 60;

pub fn is_lock_id(value: &str) -> bool {
    value.len() == LOCK_ID_LENGTH && value.bytes().all(|b| ALPHABET.contains(&b))
}

pub fn parse_lock_id(value: &str) -> Option<String> {
    let normalized = value.to_ascii_uppercase().replace('-', "");
    is_lock_id(&normalized).then_some(normalized)
}

pub fn display_lock_id(value: &str) -> Result<String, CryptoError> {
    if !is_lock_id(value) {
        return Err(CryptoError::InvalidInput);
    }
    Ok(format!("{}-{}", &value[..4], &value[4..]))
}

pub fn new_lock_id() -> Result<String, CryptoError> {
    let mut bytes = Vec::with_capacity(LOCK_ID_LENGTH);
    let limit = 256 - 256 % ALPHABET.len();
    while bytes.len() < LOCK_ID_LENGTH {
        let mut random = [0; 16];
        OsRng
            .try_fill_bytes(&mut random)
            .map_err(|_| CryptoError::RandomnessUnavailable)?;
        for b in random {
            if usize::from(b) < limit {
                bytes.push(ALPHABET[usize::from(b) % ALPHABET.len()]);
                if bytes.len() == LOCK_ID_LENGTH {
                    break;
                }
            }
        }
    }
    String::from_utf8(bytes).map_err(|_| CryptoError::InvalidInput)
}

pub fn code(key: &[u8; 32], lock_id: &str) -> Result<String, CryptoError> {
    if !is_lock_id(lock_id) {
        return Err(CryptoError::InvalidInput);
    }
    let mac = hmac_bytes(key, format!("fairplay-native-exit|v1|{lock_id}").as_bytes());
    let number =
        u32::from_be_bytes(mac[..4].try_into().expect("SHA-256 has 32 bytes")) & 0x7fff_ffff;
    Ok(format!("{:06}", number % 1_000_000))
}

pub fn seal(
    key: &[u8; 32],
    lock_id: &str,
    server_public: &[u8; 32],
) -> Result<String, CryptoError> {
    let mut secret = Zeroizing::new([0; 32]);
    let mut nonce = [0; 12];
    OsRng
        .try_fill_bytes(secret.as_mut())
        .map_err(|_| CryptoError::RandomnessUnavailable)?;
    OsRng
        .try_fill_bytes(&mut nonce)
        .map_err(|_| CryptoError::RandomnessUnavailable)?;
    seal_with_entropy(key, lock_id, server_public, &secret, &nonce)
}

pub fn seal_with_entropy(
    key: &[u8; 32],
    lock_id: &str,
    server_public: &[u8; 32],
    ephemeral_private: &[u8; 32],
    nonce: &[u8; 12],
) -> Result<String, CryptoError> {
    if !is_lock_id(lock_id) {
        return Err(CryptoError::InvalidInput);
    }
    let ephemeral = StaticSecret::from(*ephemeral_private);
    let public = PublicKey::from(&ephemeral);
    let peer = PublicKey::from(*server_public);
    let aead = aead_key(&ephemeral, &peer, lock_id)?;
    let cipher =
        ChaCha20Poly1305::new_from_slice(aead.as_ref()).map_err(|_| CryptoError::InvalidKey)?;
    let encrypted = cipher
        .encrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: key,
                aad: lock_id.as_bytes(),
            },
        )
        .map_err(|_| CryptoError::AuthenticationFailed)?;
    let mut blob = Vec::with_capacity(BLOB_BYTES);
    blob.extend_from_slice(public.as_bytes());
    blob.extend_from_slice(nonce);
    blob.extend_from_slice(&encrypted);
    Ok(STANDARD.encode(blob))
}

pub fn open(
    blob: &str,
    lock_id: &str,
    server_private: &[u8; 32],
) -> Result<Zeroizing<[u8; 32]>, CryptoError> {
    if !is_lock_id(lock_id) || blob.len() != 124 {
        return Err(CryptoError::InvalidInput);
    }
    let raw = STANDARD
        .decode(blob)
        .map_err(|_| CryptoError::InvalidEncoding)?;
    if raw.len() != BLOB_BYTES {
        return Err(CryptoError::InvalidInput);
    }
    let private = StaticSecret::from(*server_private);
    let peer =
        PublicKey::from(<[u8; 32]>::try_from(&raw[..32]).map_err(|_| CryptoError::InvalidKey)?);
    let aead = aead_key(&private, &peer, lock_id)?;
    let cipher =
        ChaCha20Poly1305::new_from_slice(aead.as_ref()).map_err(|_| CryptoError::InvalidKey)?;
    let decrypted = Zeroizing::new(
        cipher
            .decrypt(
                Nonce::from_slice(&raw[32..44]),
                Payload {
                    msg: &raw[44..],
                    aad: lock_id.as_bytes(),
                },
            )
            .map_err(|_| CryptoError::AuthenticationFailed)?,
    );
    let key = <[u8; 32]>::try_from(decrypted.as_slice()).map_err(|_| CryptoError::InvalidInput)?;
    Ok(Zeroizing::new(key))
}

fn aead_key(
    private: &StaticSecret,
    peer: &PublicKey,
    lock_id: &str,
) -> Result<Zeroizing<[u8; 32]>, CryptoError> {
    let shared = private.diffie_hellman(peer);
    if !shared.was_contributory() {
        return Err(CryptoError::InvalidKey);
    }
    let hkdf = Hkdf::<Sha256>::new(Some(lock_id.as_bytes()), shared.as_bytes());
    let mut derived = Zeroizing::new([0; 32]);
    hkdf.expand(b"fairplay-native-exit-seal|v1", derived.as_mut())
        .map_err(|_| CryptoError::InvalidKey)?;
    Ok(derived)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Verifier {
    pub salt: [u8; 16],
    pub iterations: u32,
    pub hash: [u8; 32],
}

pub fn derive_verifier(
    code: &str,
    lock_id: &str,
    salt: &[u8; 16],
    iterations: u32,
) -> Result<Zeroizing<[u8; 32]>, CryptoError> {
    if !is_lock_id(lock_id) || !(1..=ITERATION_CEILING).contains(&iterations) {
        return Err(CryptoError::InvalidInput);
    }
    let mut info = format!("fairplay-native-exit-verifier|v1|{lock_id}").into_bytes();
    info.extend_from_slice(salt);
    let mut output = Zeroizing::new([0; 32]);
    pbkdf2_hmac::<Sha256>(code.as_bytes(), &info, iterations, output.as_mut());
    Ok(output)
}

impl Verifier {
    pub fn verifies(&self, typed: &str, lock_id: &str) -> bool {
        if typed.len() != 6 || !typed.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        derive_verifier(typed, lock_id, &self.salt, self.iterations)
            .is_ok_and(|actual| constant_time_equals(actual.as_ref(), &self.hash))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SignedVerifierReply {
    pub created: i64,
    pub verifier: Verifier,
    pub signature: [u8; 64],
}

#[derive(Deserialize)]
struct VerifierWire {
    ok: bool,
    verifier_created: i64,
    verifier_iterations: u32,
    verifier_salt: String,
    verifier_hash: String,
    verifier_signature: String,
}

impl SignedVerifierReply {
    pub fn parse(body: &str) -> Result<Self, CryptoError> {
        if body.len() > 4096 {
            return Err(CryptoError::InvalidInput);
        }
        let wire: VerifierWire =
            serde_json::from_str(body).map_err(|_| CryptoError::InvalidInput)?;
        if !wire.ok || wire.verifier_created <= 0 || wire.verifier_iterations != SERVER_ITERATIONS {
            return Err(CryptoError::InvalidInput);
        }
        fn decode<const N: usize>(s: &str) -> Result<[u8; N], CryptoError> {
            STANDARD
                .decode(s)
                .map_err(|_| CryptoError::InvalidEncoding)?
                .try_into()
                .map_err(|_| CryptoError::InvalidInput)
        }
        Ok(Self {
            created: wire.verifier_created,
            verifier: Verifier {
                salt: decode(&wire.verifier_salt)?,
                iterations: wire.verifier_iterations,
                hash: decode(&wire.verifier_hash)?,
            },
            signature: decode(&wire.verifier_signature)?,
        })
    }

    pub fn verifies_signature(&self, public_key: &[u8; 32], lock_id: &str, device: &str) -> bool {
        if self.created <= 0
            || self.verifier.iterations != SERVER_ITERATIONS
            || !is_lock_id(lock_id)
            || !is_safe_token(device, 8, 64)
        {
            return false;
        }
        let Ok(key) = VerifyingKey::from_bytes(public_key) else {
            return false;
        };
        key.verify_strict(
            self.message(lock_id, device).as_bytes(),
            &Signature::from_bytes(&self.signature),
        )
        .is_ok()
    }

    pub fn message(&self, lock_id: &str, device: &str) -> String {
        format!(
            "fairplay-native-verifier|v2|{lock_id}|{device}|{}|{}|{}|{}",
            self.created,
            STANDARD.encode(self.verifier.salt),
            self.verifier.iterations,
            STANDARD.encode(self.verifier.hash)
        )
    }
}

pub fn allowed_verifier_age(reference_seconds: i64, signed_deadline: Option<i64>) -> i64 {
    let from_deadline = signed_deadline
        .filter(|d| (1..100_000_000_000).contains(d))
        .map(|d| {
            d.saturating_add(EXAM_GRACE_SECONDS)
                .saturating_sub(reference_seconds)
        })
        .unwrap_or(0);
    from_deadline.clamp(VERIFIER_MAX_AGE_SECONDS, VERIFIER_HARD_MAX_SECONDS)
}

pub fn lock_message(lock_id: &str, device: &str) -> String {
    format!("nativelock|{lock_id}|{device}")
}

#[derive(Clone, Debug, Serialize)]
pub struct ServerSecretRequest {
    lock_id: String,
    device: String,
    signature: String,
    server_secret: bool,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    proof: Option<DeviceKeyFields>,
}

impl ServerSecretRequest {
    pub fn new(
        app_key: &[u8],
        lock_id: &str,
        device: &str,
        proof: Option<DeviceKeyFields>,
    ) -> Result<Self, CryptoError> {
        if !is_lock_id(lock_id) || !is_safe_token(device, 8, 64) {
            return Err(CryptoError::InvalidInput);
        }
        let message = lock_message(lock_id, device);
        if proof
            .as_ref()
            .is_some_and(|p| !super::device::verify(p, &message))
        {
            return Err(CryptoError::InvalidSignature);
        }
        Ok(Self {
            lock_id: lock_id.to_owned(),
            device: device.to_owned(),
            signature: sign(app_key, &message),
            server_secret: true,
            proof,
        })
    }
}
