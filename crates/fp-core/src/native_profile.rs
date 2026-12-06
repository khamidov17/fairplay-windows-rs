use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use sha2::{Digest, Sha256};

pub const GATEWAY: &str = "https://10.200.31.64:8443/";
pub const ENROLLMENT: &str = "https://dku.speakupai.uz/api/native-browser/enrollment/";
pub const KEY_NAME: &str = "FairPlay DKU native browser key";
pub const KEY_PROVIDER: &str = "Microsoft Software Key Storage Provider";
pub const FRIENDLY_NAME: &str = "FairPlay DKU native identity";
pub const SUBJECT: &str = "CN=FairPlay native device";
pub const PREPARE_RENEW_BEFORE: i64 = 24 * 3600;
pub const SESSION_RENEW_BEFORE: i64 = 6 * 3600;
pub const MAX_RESPONSE_BYTES: usize = 20_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileError;
impl std::fmt::Display for ProfileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Invalid native browser profile or enrollment response")
    }
}
impl std::error::Error for ProfileError {}

#[derive(Clone)]
pub struct NativeProfile {
    authority: Vec<u8>,
    policy_key: [u8; 32],
}
impl NativeProfile {
    pub fn bundled() -> Result<Self, ProfileError> {
        Self::parse(include_bytes!(
            "../../../config/native-browser-profile.json"
        ))
    }
    pub fn parse(bytes: &[u8]) -> Result<Self, ProfileError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            gateway: String,
            enrollment: String,
            authority: String,
            #[serde(rename = "policyKey")]
            policy_key: String,
        }
        if bytes.len() > MAX_RESPONSE_BYTES {
            return Err(ProfileError);
        }
        let value: Wire = serde_json::from_slice(bytes).map_err(|_| ProfileError)?;
        let authority = STANDARD
            .decode(&value.authority)
            .map_err(|_| ProfileError)?;
        let policy_key: [u8; 32] = STANDARD
            .decode(value.policy_key)
            .map_err(|_| ProfileError)?
            .try_into()
            .map_err(|_| ProfileError)?;
        if value.gateway != GATEWAY
            || value.enrollment != ENROLLMENT
            || authority.is_empty()
            || authority.len() > 8192
        {
            return Err(ProfileError);
        }
        ed25519_dalek::VerifyingKey::from_bytes(&policy_key).map_err(|_| ProfileError)?;
        Ok(Self {
            authority,
            policy_key,
        })
    }
    pub fn gateway(&self) -> &'static str {
        GATEWAY
    }
    pub fn enrollment(&self) -> &'static str {
        ENROLLMENT
    }
    pub fn authority_der(&self) -> &[u8] {
        &self.authority
    }
    pub fn policy_key(&self) -> &[u8; 32] {
        &self.policy_key
    }
}

pub struct EnrollmentRequest {
    csr: Vec<u8>,
    digest: String,
}
impl EnrollmentRequest {
    pub fn new(csr_der: &[u8]) -> Result<Self, ProfileError> {
        if csr_der.is_empty() || csr_der.len() > 4096 {
            return Err(ProfileError);
        }
        Ok(Self {
            csr: csr_der.to_vec(),
            digest: hex::encode(Sha256::digest(csr_der)),
        })
    }
    pub fn challenge_body(&self) -> serde_json::Value {
        serde_json::json!({"csr_sha256":self.digest})
    }
    pub fn signing_message(&self, nonce: &str) -> Result<String, ProfileError> {
        if !lower_hex(nonce) {
            return Err(ProfileError);
        }
        Ok(format!("native-browser-enroll-v1|{nonce}|{}", self.digest))
    }
    pub fn certificate_body(
        &self,
        nonce: &str,
        signature: &str,
    ) -> Result<serde_json::Value, ProfileError> {
        self.signing_message(nonce)?;
        if !lower_hex(signature) {
            return Err(ProfileError);
        }
        Ok(
            serde_json::json!({"nonce":nonce,"csr":STANDARD.encode(&self.csr),"signature":signature}),
        )
    }
    pub fn parse_challenge(bytes: &[u8]) -> Result<String, ProfileError> {
        #[derive(Deserialize)]
        struct Response {
            nonce: String,
        }
        if bytes.len() > MAX_RESPONSE_BYTES {
            return Err(ProfileError);
        }
        let response: Response = serde_json::from_slice(bytes).map_err(|_| ProfileError)?;
        if !lower_hex(&response.nonce) {
            return Err(ProfileError);
        }
        Ok(response.nonce)
    }
    pub fn parse_certificate(bytes: &[u8]) -> Result<Vec<u8>, ProfileError> {
        #[derive(Deserialize)]
        struct Response {
            certificate: String,
        }
        if bytes.len() > MAX_RESPONSE_BYTES {
            return Err(ProfileError);
        }
        let response: Response = serde_json::from_slice(bytes).map_err(|_| ProfileError)?;
        let cert = STANDARD
            .decode(response.certificate)
            .map_err(|_| ProfileError)?;
        if cert.is_empty() || cert.len() > 8192 {
            return Err(ProfileError);
        }
        Ok(cert)
    }
}
fn lower_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
pub fn renewal_due(expires: i64, now: i64, threshold: i64) -> bool {
    i128::from(expires) - i128::from(now) < i128::from(threshold)
}
pub fn is_own(friendly: &str, subject: &str, issuer: &str) -> bool {
    friendly == FRIENDLY_NAME && subject == SUBJECT && issuer.starts_with("CN=FairPlay")
}

#[derive(Clone, Debug)]
pub struct Candidate {
    pub thumbprint: String,
    pub not_before: i64,
    pub not_after: i64,
    pub friendly_name: String,
    pub subject: String,
    pub issuer: String,
    pub has_private_key: bool,
    pub valid_for_profile: bool,
}
impl Candidate {
    pub fn is_own(&self) -> bool {
        is_own(&self.friendly_name, &self.subject, &self.issuer)
    }
}
pub fn select(candidates: &[Candidate], now: i64) -> Option<&Candidate> {
    candidates
        .iter()
        .filter(|c| {
            c.is_own()
                && c.has_private_key
                && c.valid_for_profile
                && c.not_before <= now
                && c.not_after > now
        })
        .min_by(|a, b| {
            b.not_before
                .cmp(&a.not_before)
                .then_with(|| a.thumbprint.cmp(&b.thumbprint))
        })
}
pub fn superseded<'a>(candidates: &'a [Candidate], keep: &str) -> Vec<&'a Candidate> {
    candidates
        .iter()
        .filter(|c| c.is_own() && !c.thumbprint.eq_ignore_ascii_case(keep))
        .collect()
}

pub fn csr_request_info(spki: &[u8]) -> Result<Vec<u8>, ProfileError> {
    use p256::pkcs8::DecodePublicKey;
    p256::PublicKey::from_public_key_der(spki).map_err(|_| ProfileError)?;
    let subject = der(
        0x30,
        &der(
            0x31,
            &der(
                0x30,
                &[
                    &[0x06, 0x03, 0x55, 0x04, 0x03][..],
                    &der(0x0c, b"FairPlay native device"),
                ]
                .concat(),
            ),
        ),
    );
    Ok(der(
        0x30,
        &[&[0x02, 0x01, 0x00][..], &subject, spki, &[0xa0, 0x00]].concat(),
    ))
}
pub fn signed_csr(info: &[u8], signature_der: &[u8]) -> Result<Vec<u8>, ProfileError> {
    p256::ecdsa::Signature::from_der(signature_der).map_err(|_| ProfileError)?;
    if info.len() > 1024 {
        return Err(ProfileError);
    }
    let algorithm = [
        0x30, 0x0a, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02,
    ];
    Ok(der(
        0x30,
        &[
            info,
            &algorithm,
            &der(0x03, &[&[0][..], signature_der].concat()),
        ]
        .concat(),
    ))
}
fn der(tag: u8, value: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    match value.len() {
        n if n < 128 => out.push(n as u8),
        n if n <= 255 => out.extend([0x81, n as u8]),
        n => out.extend([0x82, (n >> 8) as u8, n as u8]),
    }
    out.extend(value);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bundled_profile_and_strict_bounds() {
        let p = NativeProfile::bundled().unwrap();
        assert_eq!(p.gateway(), GATEWAY);
        assert_eq!(p.policy_key().len(), 32);
        let bytes = include_str!("../../../config/native-browser-profile.json");
        assert!(
            NativeProfile::parse(bytes.replace("10.200.31.64", "10.200.31.65").as_bytes()).is_err()
        );
        assert!(NativeProfile::parse(&vec![b' '; MAX_RESPONSE_BYTES + 1]).is_err());
    }
    #[test]
    fn enrollment_wire_has_bound_challenge_and_exact_proof_domain() {
        let r = EnrollmentRequest::new(b"csr").unwrap();
        let nonce = "ab".repeat(32);
        assert_eq!(
            r.signing_message(&nonce).unwrap(),
            format!(
                "native-browser-enroll-v1|{nonce}|{}",
                hex::encode(Sha256::digest(b"csr"))
            )
        );
        assert_eq!(
            r.certificate_body(&nonce, &"cd".repeat(32)).unwrap()["csr"],
            "Y3Ny"
        );
        for nonce in ["".into(), "AB".repeat(32), "a".repeat(65), "x".repeat(64)] {
            assert!(r.signing_message(&nonce).is_err());
        }
        assert!(EnrollmentRequest::parse_certificate(br#"{"certificate":"%%%"}"#).is_err());
        assert!(EnrollmentRequest::parse_challenge(&vec![b' '; MAX_RESPONSE_BYTES + 1]).is_err());
    }
    #[test]
    fn own_selection_and_pruning_are_deterministic_and_preserve_other_certificates() {
        let c = Candidate {
            thumbprint: "B".into(),
            not_before: 100,
            not_after: 1000,
            friendly_name: FRIENDLY_NAME.into(),
            subject: SUBJECT.into(),
            issuer: "CN=FairPlay test".into(),
            has_private_key: true,
            valid_for_profile: true,
        };
        let mut rows = vec![c.clone(), c.clone(), c.clone(), c.clone()];
        rows[1].thumbprint = "A".into();
        rows[2].friendly_name = "Other".into();
        rows[3].not_before = 501;
        assert_eq!(select(&rows, 500).unwrap().thumbprint, "A");
        assert_eq!(superseded(&rows, "a").len(), 2);
        assert!(!renewal_due(
            100 + PREPARE_RENEW_BEFORE,
            100,
            PREPARE_RENEW_BEFORE
        ));
        assert!(renewal_due(
            100 + PREPARE_RENEW_BEFORE - 1,
            100,
            PREPARE_RENEW_BEFORE
        ));
    }
    #[test]
    fn csr_is_a_signed_p256_pkcs10_request_with_fixed_subject() {
        use p256::{
            ecdsa::{
                SigningKey,
                signature::{Signer, Verifier},
            },
            pkcs8::EncodePublicKey,
        };
        let key = SigningKey::from_slice(&[7; 32]).unwrap();
        let spki = key.verifying_key().to_public_key_der().unwrap();
        let info = csr_request_info(spki.as_bytes()).unwrap();
        assert_eq!(
            info,
            include_bytes!("../tests/fixtures/native-csr-info.der")
        );
        let signature: p256::ecdsa::Signature = key.sign(&info);
        assert!(key.verifying_key().verify(&info, &signature).is_ok());
        let csr = signed_csr(&info, signature.to_der().as_bytes()).unwrap();
        assert!(csr.len() < 4096);
        assert!(
            csr.windows(b"FairPlay native device".len())
                .any(|w| w == b"FairPlay native device")
        );
        assert!(csr_request_info(b"invalid").is_err());
    }
}
