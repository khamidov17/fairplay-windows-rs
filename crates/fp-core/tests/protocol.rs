use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use ed25519_dalek::{Signer, SigningKey as EdSigningKey};
use fp_core::crypto::{
    self, CryptoError,
    device::{self, DeviceKey, DeviceKeyFields},
    native_exit::{self, SignedVerifierReply, Verifier},
    sealed::{SealInput, SealedAnswers},
    signing,
};
use p256::{
    ecdsa::{Signature, SigningKey, signature::Verifier as _},
    pkcs8::EncodePublicKey,
};
use serde_json::{Value, json};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

fn vector(name: &str) -> Value {
    serde_json::from_str(match name {
        "protocol" => include_str!("fixtures/protocol.json"),
        "native" => include_str!("fixtures/native-exit-vectors.json"),
        "server" => include_str!("fixtures/native-exit-server.json"),
        _ => panic!("unknown fixture"),
    })
    .unwrap()
}

fn s(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn bytes<const N: usize>(value: &Value) -> [u8; N] {
    hex::decode(s(value)).unwrap().try_into().unwrap()
}

#[test]
fn hmac_matches_every_shared_protocol_signature_and_rejects_tampering() {
    let fixture = vector("protocol");
    let key = s(&fixture["app_key"]).as_bytes();
    for row in fixture["signatures"].as_array().unwrap() {
        let message = s(&row["message"]);
        let signature = s(&row["hex"]);
        assert_eq!(crypto::sign(key, message), signature);
        assert!(crypto::verify_hmac(key, message, signature));
        assert!(!crypto::verify_hmac(key, &format!("{message}x"), signature));
        assert!(!crypto::verify_hmac(b"wrong-key", message, signature));
        assert!(!crypto::verify_hmac(
            key,
            message,
            &signature.to_uppercase()
        ));
        assert!(!crypto::verify_hmac(key, message, &signature[..62]));
    }
    assert!(!crypto::verify_hmac(key, "", &"z".repeat(64)));
}

#[test]
fn message_builders_match_shared_vector_text() {
    let fixture = vector("protocol");
    let rows = fixture["signatures"].as_array().unwrap();
    assert_eq!(
        signing::start_message("abc12345", "dev-device-01"),
        s(&rows[0]["message"])
    );
    assert_eq!(
        signing::beat_message(
            "a1",
            "sess12345",
            "dev-device-01",
            1700000000000,
            true,
            "vm=0,disp=1"
        ),
        s(&rows[1]["message"])
    );
    assert_eq!(
        signing::offline_key_message("a1", "sess12345", "dev-device-01", 1700000000000),
        s(&rows[2]["message"])
    );
    assert_eq!(
        signing::hand_in_message("a1", "sess12345", "submitted", "nonce0001"),
        s(&rows[3]["message"])
    );
    assert_eq!(
        signing::beat_message("a", "s", "d", 12, false, "vm=0"),
        "beat|a|s|d|12|0|vm=0"
    );
    assert_eq!(
        signing::exit_verdict_message("a", "s", true, "n"),
        "exit-verdict|a|s|1|n"
    );
    assert_eq!(
        signing::exit_verdict_message("a", "s", false, "n"),
        "exit-verdict|a|s|0|n"
    );
    assert_eq!(
        signing::offline_key_response_message("a", "s", "aa", 12),
        "offkey-resp|a|s|aa|12"
    );
}

#[test]
fn offline_codes_keep_leading_zero_and_match_protocol_and_server_vectors() {
    let fixture = vector("protocol");
    for row in fixture["offline_exit"].as_array().unwrap() {
        let key = if row["key_is_app_key"] == true {
            s(&fixture["app_key"]).as_bytes().to_vec()
        } else {
            hex::decode(s(&row["key_hex"])).unwrap()
        };
        assert_eq!(
            signing::offline_exit_code(&key, s(&row["mac_code"])),
            s(&row["code"])
        );
    }
    let server = vector("server");
    let row = &server["offline_8digit"];
    assert_eq!(
        signing::offline_exit_code(
            &hex::decode(s(&row["key_hex"])).unwrap(),
            s(&row["mac_code"])
        ),
        s(&row["code"])
    );
}

#[test]
fn safe_tokens_and_constant_time_comparison_preserve_exact_bytes() {
    assert!(crypto::is_safe_token("abc_123-XYZ", 3, 32));
    for invalid in ["", "ab", "a|b", "abcé", "abcd\n", "a b"] {
        assert!(!crypto::is_safe_token(invalid, 3, 32));
    }
    assert!(!crypto::is_safe_token("abc", 4, 3));
    assert!(crypto::constant_time_equals(b"abc", b"abc"));
    assert!(!crypto::constant_time_equals(b"abc", b"abcd"));
    assert!(!crypto::constant_time_equals(b"abc", b"Abc"));
}

#[test]
fn native_codes_and_display_match_both_sources() {
    let fixture = vector("native");
    let key = bytes(&fixture["k_hex"]);
    for row in fixture["codes"].as_array().unwrap() {
        let lock = s(&row["lock_id"]);
        assert_eq!(native_exit::code(&key, lock).unwrap(), s(&row["code"]));
        assert_eq!(
            native_exit::display_lock_id(lock).unwrap(),
            s(&row["display"])
        );
    }
    let fixture = vector("server");
    let key = bytes(&fixture["key_hex"]);
    for (lock, code) in fixture["codes"].as_object().unwrap() {
        assert_eq!(native_exit::code(&key, lock).unwrap(), s(code));
    }
    assert_eq!(
        native_exit::parse_lock_id("k7qm-3xpa"),
        Some("K7QM3XPA".to_owned())
    );
    for invalid in [
        "IOIOIOIO",
        "K7QM 3XPA",
        "K7QM_3XPA",
        "K7QM3XP",
        "K7QM3XP0",
        "Ｋ7QM3XPA",
    ] {
        assert!(native_exit::parse_lock_id(invalid).is_none());
    }
    for _ in 0..100 {
        assert!(native_exit::is_lock_id(
            &native_exit::new_lock_id().unwrap()
        ));
    }
}

#[test]
fn native_seal_matches_exact_external_vector_and_authenticates_lock_id() {
    let fixture = vector("native");
    let row = &fixture["sealed"];
    let blob = native_exit::seal_with_entropy(
        &bytes(&row["k_hex"]),
        s(&row["lock_id"]),
        &bytes(&row["server_public_hex"]),
        &bytes(&row["ephemeral_private_hex"]),
        &bytes(&row["nonce_hex"]),
    )
    .unwrap();
    assert_eq!(blob, s(&row["blob_base64"]));
    let private = bytes(&row["server_private_hex"]);
    assert_eq!(
        *native_exit::open(&blob, s(&row["lock_id"]), &private).unwrap(),
        bytes::<32>(&row["k_hex"])
    );
    assert!(native_exit::open(&blob, s(&fixture["negative"]["wrong_lock_id"]), &private).is_err());
    assert!(
        native_exit::open(
            s(&fixture["negative"]["flipped_blob_base64"]),
            s(&row["lock_id"]),
            &private
        )
        .is_err()
    );
    assert!(native_exit::open(&blob, s(&row["lock_id"]), &[3; 32]).is_err());
    assert!(native_exit::open(&blob[..120], s(&row["lock_id"]), &private).is_err());
    assert!(native_exit::seal(&[0; 32], "K7QM3XPA", &[0; 32]).is_err());
    let random1 = native_exit::seal(
        &bytes(&row["k_hex"]),
        s(&row["lock_id"]),
        &bytes(&row["server_public_hex"]),
    )
    .unwrap();
    let random2 = native_exit::seal(
        &bytes(&row["k_hex"]),
        s(&row["lock_id"]),
        &bytes(&row["server_public_hex"]),
    )
    .unwrap();
    assert_ne!(random1, random2);
    assert_eq!(
        *native_exit::open(&random1, s(&row["lock_id"]), &private).unwrap(),
        bytes::<32>(&row["k_hex"])
    );
}

#[test]
fn pbkdf2_matches_the_server_at_the_required_work_factor() {
    let fixture = vector("server");
    let row = &fixture["verifier"];
    let salt: [u8; 16] = STANDARD
        .decode(s(&row["salt_b64"]))
        .unwrap()
        .try_into()
        .unwrap();
    let derived =
        native_exit::derive_verifier(s(&row["code"]), s(&row["lock_id"]), &salt, 600_000).unwrap();
    assert_eq!(STANDARD.encode(*derived), s(&row["hash_b64"]));
    assert!(native_exit::derive_verifier("123456", "K7QM3XPA", &salt, 0).is_err());
    assert!(native_exit::derive_verifier("123456", "K7QM3XPA", &salt, 20_000_001).is_err());
    let verifier = Verifier {
        salt,
        iterations: 600_000,
        hash: *derived,
    };
    assert!(verifier.verifies("183993", "K7QM3XPA"));
    assert!(!verifier.verifies("000000", "K7QM3XPA"));
    assert!(!verifier.verifies("183993", "K7QM3XPB"));
    assert!(!verifier.verifies(" 183993", "K7QM3XPA"));
}

fn signed_verifier() -> (SignedVerifierReply, EdSigningKey) {
    let fixture = vector("server");
    let row = &fixture["verifier"];
    let key = EdSigningKey::from_bytes(&[0x17; 32]);
    let mut reply = SignedVerifierReply {
        created: 1800000000,
        verifier: Verifier {
            salt: STANDARD
                .decode(s(&row["salt_b64"]))
                .unwrap()
                .try_into()
                .unwrap(),
            iterations: 600_000,
            hash: STANDARD
                .decode(s(&row["hash_b64"]))
                .unwrap()
                .try_into()
                .unwrap(),
        },
        signature: [0; 64],
    };
    assert_eq!(
        reply.message("K7QM3XPA", "dev-0123456789"),
        s(&fixture["message_v2"])
    );
    reply.signature = key
        .sign(reply.message("K7QM3XPA", "dev-0123456789").as_bytes())
        .to_bytes();
    (reply, key)
}

#[test]
fn server_verifier_requires_signature_device_lock_time_and_exact_parameters() {
    let (reply, key) = signed_verifier();
    let pubkey = key.verifying_key().to_bytes();
    let valid =
        |r: &SignedVerifierReply| r.verifies_signature(&pubkey, "K7QM3XPA", "dev-0123456789");
    assert!(valid(&reply));
    assert!(!reply.verifies_signature(&pubkey, "K7QM3XPB", "dev-0123456789"));
    assert!(!reply.verifies_signature(&pubkey, "K7QM3XPA", "dev-0123456780"));
    let mut modified = reply.clone();
    modified.created += 1;
    assert!(!valid(&modified));
    modified = reply.clone();
    modified.verifier.hash[0] ^= 1;
    assert!(!valid(&modified));
    modified = reply.clone();
    modified.verifier.salt[0] ^= 1;
    assert!(!valid(&modified));
    modified = reply.clone();
    modified.verifier.iterations = 1;
    modified.signature = key
        .sign(modified.message("K7QM3XPA", "dev-0123456789").as_bytes())
        .to_bytes();
    assert!(!valid(&modified));
    modified = reply.clone();
    modified.signature[0] ^= 1;
    assert!(!valid(&modified));
    assert!(!reply.verifies_signature(&[0; 32], "K7QM3XPA", "dev-0123456789"));
}

#[test]
fn verifier_reply_parser_rejects_malformed_or_expensive_input_before_derivation() {
    let (reply, _) = signed_verifier();
    let wire = json!({"ok": true, "verifier_created": reply.created, "verifier_salt": STANDARD.encode(reply.verifier.salt), "verifier_iterations": 600000, "verifier_hash": STANDARD.encode(reply.verifier.hash), "verifier_signature": STANDARD.encode(reply.signature)});
    assert_eq!(
        SignedVerifierReply::parse(&wire.to_string()).unwrap(),
        reply
    );
    for (field, value) in [
        ("ok", json!(false)),
        ("verifier_created", json!(0)),
        ("verifier_iterations", json!(600001)),
        ("verifier_iterations", json!(600000.0)),
        ("verifier_salt", json!("AA==")),
        ("verifier_hash", json!("bad")),
        ("verifier_signature", json!("AA==")),
    ] {
        let mut modified = wire.clone();
        modified[field] = value;
        assert!(
            SignedVerifierReply::parse(&modified.to_string()).is_err(),
            "accepted {field}"
        );
    }
    assert!(SignedVerifierReply::parse(&" ".repeat(4097)).is_err());
    assert!(SignedVerifierReply::parse("{}").is_err());
    assert!(SignedVerifierReply::parse("[]").is_err());
}

#[test]
fn verifier_age_policy_has_minimum_grace_and_hard_ceiling() {
    let reference = 1800000000;
    assert_eq!(
        native_exit::allowed_verifier_age(reference, None),
        72 * 3600
    );
    assert_eq!(
        native_exit::allowed_verifier_age(reference, Some(reference - 1)),
        72 * 3600
    );
    assert_eq!(
        native_exit::allowed_verifier_age(reference, Some(reference + 4 * 86400)),
        4 * 86400 + 12 * 3600
    );
    assert_eq!(
        native_exit::allowed_verifier_age(reference, Some(reference + 90 * 86400)),
        14 * 86400
    );
    assert_eq!(
        native_exit::allowed_verifier_age(reference, Some(i64::MAX)),
        72 * 3600
    );
}

struct SoftwareTestKey {
    key: SigningKey,
    raw: bool,
}

impl DeviceKey for SoftwareTestKey {
    fn public_key_der(&self) -> Result<Vec<u8>, CryptoError> {
        Ok(self
            .key
            .verifying_key()
            .to_public_key_der()
            .unwrap()
            .as_bytes()
            .to_vec())
    }
    fn sign(&self, bytes: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let signature: Signature = self.key.sign(bytes);
        Ok(if self.raw {
            signature.to_bytes().to_vec()
        } else {
            signature.to_der().as_bytes().to_vec()
        })
    }
}

#[test]
fn device_proof_uses_spki_sha256_identity_and_domain_separated_der_or_raw_signature() {
    let mut key = SoftwareTestKey {
        key: SigningKey::from_slice(&[1; 32]).unwrap(),
        raw: false,
    };
    let der = key.public_key_der().unwrap();
    assert_eq!(der.len(), 91);
    let id = device::derive_id(&der).unwrap();
    assert_eq!(id, crypto::sha256_hex(&der)[..40]);
    let message = signing::start_message("nonce12345", &id);
    for raw in [false, true] {
        key.raw = raw;
        let proof = device::prove(&key, &message).unwrap();
        assert!(device::verify(&proof, &message));
        assert!(!device::verify(&proof, &format!("{message}x")));
        assert!(!proof.device_sig.contains(['=', '+', '/']));
        let sig = URL_SAFE_NO_PAD.decode(&proof.device_sig).unwrap();
        let signature = if raw {
            assert_eq!(sig.len(), 64);
            Signature::from_slice(&sig).unwrap()
        } else {
            Signature::from_der(&sig).unwrap()
        };
        assert!(
            key.key
                .verifying_key()
                .verify(message.as_bytes(), &signature)
                .is_err()
        );
        assert!(
            key.key
                .verifying_key()
                .verify(&device::signed_bytes(&message), &signature)
                .is_ok()
        );
    }
    assert!(device::derive_id(&[0; 91]).is_err());
    assert!(!device::verify(
        &DeviceKeyFields {
            device_pub: "bad".to_owned(),
            device_sig: "bad".to_owned()
        },
        &message
    ));
}

#[test]
fn server_secret_registration_sends_no_local_secret_and_checks_optional_proof() {
    let key = SoftwareTestKey {
        key: SigningKey::from_slice(&[1; 32]).unwrap(),
        raw: false,
    };
    let message = native_exit::lock_message("K7QM3XPA", "dev-0123456789");
    let proof = device::prove(&key, &message).unwrap();
    let request = native_exit::ServerSecretRequest::new(
        b"app-key",
        "K7QM3XPA",
        "dev-0123456789",
        Some(proof.clone()),
    )
    .unwrap();
    let body = serde_json::to_value(request).unwrap();
    assert_eq!(body["server_secret"], true);
    assert_eq!(body["device_pub"], proof.device_pub);
    assert_eq!(body["device_sig"], proof.device_sig);
    assert_eq!(body["signature"], crypto::sign(b"app-key", &message));
    assert!(body.get("blob").is_none());
    assert!(body.get("verifier_hash").is_none());
    let no_proof = serde_json::to_value(
        native_exit::ServerSecretRequest::new(b"app-key", "K7QM3XPA", "dev-0123456789", None)
            .unwrap(),
    )
    .unwrap();
    assert!(no_proof.get("device_pub").is_none());
    assert!(no_proof.get("device_sig").is_none());
    assert!(
        native_exit::ServerSecretRequest::new(
            b"app-key",
            "K7QM3XPB",
            "dev-0123456789",
            Some(proof)
        )
        .is_err()
    );
}

fn seal_input(answers: &str) -> SealInput<'_> {
    SealInput {
        attempt: "att001",
        token: "secret-token",
        session: "session_123",
        device: "device_123",
        client_seq: 7,
        answers_json: answers,
        sealed_at: OffsetDateTime::parse("2026-12-06T12:05:06.007+08:00", &Rfc3339).unwrap(),
        clock_from_server: true,
    }
}

#[test]
fn sealed_answers_preserve_original_json_and_server_wire_contract() {
    let answers = "{\"q1\":\"答え\",\"q2\":[1,2]}";
    let offline_key = std::array::from_fn(|i| i as u8);
    let seal = SealedAnswers::create(seal_input(answers), &offline_key).unwrap();
    assert!(seal.verify(&offline_key));
    assert!(!seal.verify(&[7; 32]));
    let upload = serde_json::to_value(seal.upload_body()).unwrap();
    assert_eq!(upload["answers_json"], answers);
    assert_eq!(upload["sealed_at"], "2026-12-06T04:05:06.007Z");
    assert_eq!(upload["client_seq"], 7);
    assert_eq!(
        upload["payload"],
        "att001|session_123|device_123|7|2026-12-06T04:05:06.007Z|489ac4b39b6eb95ec23a97e616b0a3f13800737173d2f09b1f1563a1f10979b3"
    );
    assert_eq!(
        upload["proof"],
        "12f5b4057e6c73d11b7b71dec2a5e39ea388d49018653d2a5ee9beacccfa8bd8"
    );
    assert_eq!(upload.as_object().unwrap().len(), 5);
    assert!(!s(&upload["payload"]).contains("server"));
    let mut local_input = seal_input(answers);
    local_input.clock_from_server = false;
    let local = SealedAnswers::create(local_input, &offline_key).unwrap();
    assert_eq!(serde_json::to_value(local.upload_body()).unwrap(), upload);
    let reordered =
        SealedAnswers::create(seal_input("{\"q2\":[1,2],\"q1\":\"答え\"}"), &offline_key).unwrap();
    assert_ne!(
        serde_json::to_value(reordered.upload_body()).unwrap()["proof"],
        upload["proof"]
    );
    assert_eq!(serde_json::to_value(&seal).unwrap()["Clock"], "server");
}

#[test]
fn sealed_answers_reject_unsafe_ids_bad_json_and_byte_limits() {
    let mut input = seal_input("{}");
    input.attempt = "../evil";
    assert!(SealedAnswers::create(input, &[0; 32]).is_err());
    let mut input = seal_input("{}");
    input.session = "bad|session";
    assert!(SealedAnswers::create(input, &[0; 32]).is_err());
    let mut input = seal_input("{}");
    input.client_seq = -1;
    assert!(SealedAnswers::create(input, &[0; 32]).is_err());
    assert!(SealedAnswers::create(seal_input("not JSON"), &[0; 32]).is_err());
    let oversized = format!("\"{}\"", "界".repeat(700000));
    assert!(SealedAnswers::create(seal_input(&oversized), &[0; 32]).is_err());
}

struct FailingDeviceKey {
    public: Result<Vec<u8>, CryptoError>,
    signature: Result<Vec<u8>, CryptoError>,
}

impl DeviceKey for FailingDeviceKey {
    fn public_key_der(&self) -> Result<Vec<u8>, CryptoError> {
        self.public.clone()
    }
    fn sign(&self, _: &[u8]) -> Result<Vec<u8>, CryptoError> {
        self.signature.clone()
    }
}

#[test]
fn device_provider_failures_never_return_partial_or_invalid_proof() {
    let key = SoftwareTestKey {
        key: SigningKey::from_slice(&[1; 32]).unwrap(),
        raw: false,
    };
    let other = SoftwareTestKey {
        key: SigningKey::from_slice(&[2; 32]).unwrap(),
        raw: false,
    };
    let message = "start|nonce12345|device_12345";
    for provider in [
        FailingDeviceKey {
            public: Err(CryptoError::InvalidKey),
            signature: Ok(vec![0; 64]),
        },
        FailingDeviceKey {
            public: Ok(key.public_key_der().unwrap()),
            signature: Err(CryptoError::InvalidKey),
        },
        FailingDeviceKey {
            public: Ok(key.public_key_der().unwrap()),
            signature: Ok(vec![0; 64]),
        },
        FailingDeviceKey {
            public: Ok(key.public_key_der().unwrap()),
            signature: Ok(other.sign(&device::signed_bytes(message)).unwrap()),
        },
    ] {
        assert!(device::prove(&provider, message).is_err());
    }
}
