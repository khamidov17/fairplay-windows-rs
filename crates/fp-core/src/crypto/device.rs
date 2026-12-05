use base64::{
    Engine,
    engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD},
};
use p256::{
    ecdsa::{Signature, VerifyingKey, signature::Verifier},
    pkcs8::DecodePublicKey,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::CryptoError;

pub const DOMAIN: &str = "fp-device-v1|";

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DeviceKeyFields {
    pub device_pub: String,
    pub device_sig: String,
}

pub trait DeviceKey {
    fn public_key_der(&self) -> Result<Vec<u8>, CryptoError>;
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, CryptoError>;
}

pub fn derive_id(spki_der: &[u8]) -> Result<String, CryptoError> {
    VerifyingKey::from_public_key_der(spki_der).map_err(|_| CryptoError::InvalidKey)?;
    Ok(hex::encode(&Sha256::digest(spki_der)[..20]))
}

pub fn signed_bytes(message: &str) -> Vec<u8> {
    format!("{DOMAIN}{message}").into_bytes()
}

pub fn prove(key: &dyn DeviceKey, message: &str) -> Result<DeviceKeyFields, CryptoError> {
    let public = key.public_key_der()?;
    derive_id(&public)?;
    let signature = key.sign(&signed_bytes(message))?;
    let fields = DeviceKeyFields {
        device_pub: URL_SAFE_NO_PAD.encode(public),
        device_sig: URL_SAFE_NO_PAD.encode(signature),
    };
    if !verify(&fields, message) {
        return Err(CryptoError::InvalidSignature);
    }
    Ok(fields)
}

pub fn verify(fields: &DeviceKeyFields, message: &str) -> bool {
    if fields.device_pub.len() > 200 || fields.device_sig.len() > 200 {
        return false;
    }
    let decode = |s: &str| URL_SAFE_NO_PAD.decode(s).or_else(|_| URL_SAFE.decode(s));
    let (Ok(public), Ok(signature)) = (decode(&fields.device_pub), decode(&fields.device_sig))
    else {
        return false;
    };
    let Ok(key) = VerifyingKey::from_public_key_der(&public) else {
        return false;
    };
    let signature = if signature.len() == 64 {
        Signature::from_slice(&signature)
    } else {
        Signature::from_der(&signature)
    };
    signature.is_ok_and(|sig| key.verify(&signed_bytes(message), &sig).is_ok())
}
