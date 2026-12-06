use base64::{Engine, engine::general_purpose::STANDARD};
use fp_core::config::{
    CertificatePins, ConfigError, DEV_APP_KEY, DevelopmentConfig, MAX_CONFIG_BYTES, MAX_PINS,
    ReleaseConfig, parse_sha256_hex,
};
use fp_core::transport_policy::{
    BUNDLED_ROOTS, CertificateEvidence, MAX_CERTIFICATE_BYTES, MAX_CHAIN_CERTIFICATES,
    RebuiltChainEvidence, TlsDecision, TlsRefusal, certificate_digest, pinned_anchors,
    pinned_tls_decision,
};
use serde_json::{Value, json};
use url::Url;

const APP_KEY: &str = "test-only-app-key-01234567890123456789";
const ROOT_PIN: &str = "lrzsBiZJdvN0YHeazyjFp8/oo8Cq4RqP/O4FwL3fCMY=";

fn build() -> Value {
    json!({"ServerUrl":"https://exam.example", "AppKey": APP_KEY, "Pins":[ROOT_PIN]})
}

fn load(value: Value) -> Result<ReleaseConfig, ConfigError> {
    ReleaseConfig::from_embedded_json(Some(&value.to_string()))
}

fn pins(der: &[u8]) -> CertificatePins {
    CertificatePins::parse(&[STANDARD.encode(certificate_digest(der))]).unwrap()
}

#[test]
fn release_defaults_are_signed_https_and_have_no_safety_release() {
    let cfg = load(build()).unwrap();
    assert!(cfg.require_signed_verdicts());
    assert!(!cfg.require_separate_desktop());
    assert_eq!(cfg.safety_unlock_minutes(), 0);
    assert_eq!(cfg.server().url().as_str(), "https://exam.example/");
    assert_eq!(
        cfg.server().student_url().as_str(),
        "https://exam.example/student"
    );
    assert_eq!(cfg.app_key(), APP_KEY.as_bytes());
    assert_eq!(cfg.pins().encoded(), vec![ROOT_PIN]);
    assert_eq!(cfg.native_trust(), Err(ConfigError::NativeTrust));
}

#[test]
fn release_legacy_unsigned_flag_is_explicit_and_environment_fields_have_no_authority() {
    let mut value = build();
    value["RequireSignedVerdicts"] = false.into();
    value["RequireSeparateDesktop"] = true.into();
    value["SafetyUnlockMinutes"] = 1.into();
    value["IsDevBuild"] = true.into();
    value["FAIRPLAY_SERVER"] = "http://attacker.example".into();
    let cfg = load(value).unwrap();
    assert!(!cfg.require_signed_verdicts());
    assert!(cfg.require_separate_desktop());
    assert_eq!(cfg.safety_unlock_minutes(), 0);
    assert_eq!(cfg.server().url().scheme(), "https");
}

#[test]
fn missing_bad_duplicate_and_oversized_release_config_cannot_fall_back_to_development() {
    assert_eq!(
        ReleaseConfig::from_embedded_json(None).unwrap_err(),
        ConfigError::Missing
    );
    assert_eq!(
        ReleaseConfig::from_embedded_json(Some("")).unwrap_err(),
        ConfigError::Missing
    );
    for raw in [
        "{",
        "null",
        "[]",
        "{}",
        "{\"ServerUrl\":\"https://a.example\",\"ServerUrl\":\"https://b.example\"}",
    ] {
        assert_eq!(
            ReleaseConfig::from_embedded_json(Some(raw)).unwrap_err(),
            ConfigError::InvalidJson
        );
    }
    assert_eq!(
        ReleaseConfig::from_embedded_json(Some(&" ".repeat(MAX_CONFIG_BYTES + 1))).unwrap_err(),
        ConfigError::TooLarge
    );
    let raw = build().to_string();
    let duplicate = raw.replacen('{', "{\"AppKey\":\"attacker\",", 1);
    assert_eq!(
        ReleaseConfig::from_embedded_json(Some(&duplicate)).unwrap_err(),
        ConfigError::InvalidJson
    );
    let duplicate = raw.replacen('{', "{\"Pins\":[],", 1);
    assert_eq!(
        ReleaseConfig::from_embedded_json(Some(&duplicate)).unwrap_err(),
        ConfigError::InvalidJson
    );
}

#[test]
fn release_key_meets_build_script_requirements_and_diagnostics_redact_it() {
    for bad in [
        "".to_owned(),
        DEV_APP_KEY.to_owned(),
        "k".repeat(31),
        " ".repeat(40),
        "k".repeat(4097),
        format!("{}\n", "k".repeat(32)),
    ] {
        let mut value = build();
        value["AppKey"] = bad.into();
        assert_eq!(load(value).unwrap_err(), ConfigError::AppKey);
    }
    let cfg = load(build()).unwrap();
    assert!(!format!("{cfg:?}").contains(APP_KEY));
    for error in [
        ConfigError::Missing,
        ConfigError::TooLarge,
        ConfigError::InvalidJson,
        ConfigError::AppKey,
        ConfigError::Server,
        ConfigError::Pins,
        ConfigError::NativeTrust,
        ConfigError::RequestTarget,
    ] {
        assert!(!error.to_string().contains(APP_KEY));
    }
}

#[test]
fn release_refuses_ambiguous_non_https_or_credentialed_server_addresses() {
    for bad in [
        "http://exam.example",
        "file:///exam.example",
        "https:exam.example",
        "https:///exam.example",
        "https:////exam.example",
        "https://",
        "https://user:password@exam.example",
        "https://@exam.example",
        "https://exam.example?key=secret",
        "https://exam.example#x",
        "https://exam.example:0",
        " https://exam.example",
        "https://exam.example\\@evil.example",
        "https://exam.example/a/../b",
        "https://exam.example/%2e%2e/b",
        "https://exam.example/a%2fb",
        "https://exam.example/%252e%252e",
        "https://exam.example/%zz",
        "https://exam.example/\npath",
        "https://exam.example/\u{a0}path",
        "https://exam.example/\u{2003}path",
    ] {
        let mut value = build();
        value["ServerUrl"] = bad.into();
        assert_eq!(load(value).unwrap_err(), ConfigError::Server, "{bad}");
    }
}

#[test]
fn server_path_prefix_and_request_query_bytes_are_preserved() {
    let mut value = build();
    value["ServerUrl"] = "https://EXAM.example:443/fairplay///  ".into();
    let cfg = load(value).unwrap();
    assert_eq!(
        cfg.server().url().as_str(),
        "https://exam.example/fairplay/"
    );
    assert_eq!(
        cfg.server().student_url().as_str(),
        "https://exam.example/fairplay/student"
    );
    assert_eq!(
        cfg.server()
            .request_url("api/check?a=x%2Fy&b=hello+world&c=1&c=2")
            .unwrap()
            .as_str(),
        "https://exam.example/fairplay/api/check?a=x%2Fy&b=hello+world&c=1&c=2"
    );
}

#[test]
fn api_request_targets_cannot_redirect_credentials_or_escape_base() {
    let cfg = load(build()).unwrap();
    for bad in [
        "",
        "?x=1",
        "/api/check",
        "//evil.example/check",
        "https://evil.example/check",
        "http://exam.example/check",
        "../api/check",
        "api/./check",
        "api/%2E%2E/check",
        "api/%2f..%2fcheck",
        "api/%5ccheck",
        "api/%250a",
        "api/%00",
        "api/check#fragment",
        "api\\check",
        "api/check\r\nX: y",
        "api/a b",
        "api/a\u{a0}b",
        "api/%",
        "api/%ZZ",
    ] {
        assert_eq!(
            cfg.server().request_url(bad),
            Err(ConfigError::RequestTarget),
            "{bad}"
        );
    }
    assert!(
        cfg.server()
            .request_url("api/check?return=https://elsewhere.example/a")
            .is_ok()
    );
    assert!(
        cfg.server()
            .same_origin(&Url::parse("https://EXAM.example:443/other").unwrap())
    );
    assert!(
        !cfg.server()
            .same_origin(&Url::parse("https://exam.example:444/other").unwrap())
    );
    assert!(
        !cfg.server()
            .same_origin(&Url::parse("https://user@exam.example/other").unwrap())
    );
    assert!(
        !cfg.server()
            .same_origin(&Url::parse("http://exam.example/other").unwrap())
    );
    assert!(
        cfg.server()
            .is_pinned_host(&Url::parse("https://exam.example:444/other").unwrap())
    );
    assert!(
        !cfg.server()
            .is_pinned_host(&Url::parse("https://exam.example.evil/other").unwrap())
    );
}

#[test]
fn pins_are_bounded_full_sha256_digests_with_canonical_encoding() {
    for values in [
        vec![],
        vec!["garbage".into()],
        vec![STANDARD.encode([0; 16])],
        vec![STANDARD.encode([0; 33])],
        vec![ROOT_PIN.into(), "bad".into()],
        vec![" ".repeat(257)],
        vec![ROOT_PIN.into(); MAX_PINS + 1],
    ] {
        assert_eq!(CertificatePins::parse(&values), Err(ConfigError::Pins));
    }
    let parsed = CertificatePins::parse(&[ROOT_PIN.into(), format!(" \t{ROOT_PIN}\r\n")]).unwrap();
    assert_eq!(parsed.len(), 1);
    assert!(!parsed.is_empty());
    assert_eq!(parsed.encoded(), vec![ROOT_PIN]);
    for pins in [
        json!([]),
        json!([ROOT_PIN, "invalid"]),
        json!([null]),
        Value::Null,
    ] {
        let mut value = build();
        value["Pins"] = pins;
        assert!(load(value).is_err());
    }
}

#[test]
fn native_lock_trust_requires_both_keys_and_native_helper_hash() {
    let mut value = build();
    value["NativeExitPublicKey"] = STANDARD.encode([1; 32]).into();
    value["NativeLockSigningPublicKey"] = STANDARD.encode([2; 32]).into();
    value["WatchdogSha256"] = "AB".repeat(32).into();
    value["WatchdogDllSha256"] = "cd".repeat(32).into();
    let cfg = load(value.clone()).unwrap();
    let trust = cfg.native_trust().unwrap();
    assert_eq!(trust.exit_public_key, &[1; 32]);
    assert_eq!(trust.signing_public_key, &[2; 32]);
    assert_eq!(trust.watchdog_sha256, &[0xab; 32]);
    assert_eq!(cfg.legacy_watchdog_dll_sha256(), Some(&[0xcd; 32]));
    for field in [
        "NativeExitPublicKey",
        "NativeLockSigningPublicKey",
        "WatchdogSha256",
    ] {
        let mut changed = value.clone();
        changed[field] = "invalid".into();
        assert_eq!(
            load(changed).unwrap().native_trust(),
            Err(ConfigError::NativeTrust)
        );
    }
    value["WatchdogDllSha256"] = Value::Null;
    assert!(load(value).unwrap().native_trust().is_ok());
    assert_eq!(parse_sha256_hex(&"AB".repeat(32)), Some([0xab; 32]));
    assert_eq!(parse_sha256_hex(&"AB".repeat(33)), None);
    assert_eq!(parse_sha256_hex(&format!(" {}", "ab".repeat(32))), None);
    assert_eq!(parse_sha256_hex(&"zz".repeat(32)), None);
}

#[test]
fn development_configuration_is_explicit_and_keeps_legacy_defaults() {
    let cfg = DevelopmentConfig::from_environment(|_| None).unwrap();
    assert_eq!(cfg.server().url().as_str(), "http://127.0.0.1:8000/");
    assert_eq!(cfg.app_key(), DEV_APP_KEY.as_bytes());
    assert_eq!(cfg.safety_unlock_minutes(), 180);
    assert!(!cfg.require_separate_desktop());
    assert!(!cfg.require_signed_verdicts());
    let cfg = DevelopmentConfig::from_environment(|key| {
        Some(
            match key {
                "FAIRPLAY_SERVER" => "http://[::1]:18080/test",
                "FAIRPLAY_APP_KEY" => APP_KEY,
                "FAIRPLAY_SAFETY_MINUTES" => " 0 ",
                "FAIRPLAY_REQUIRE_SEPARATE_DESKTOP" => "1",
                _ => panic!("unexpected environment lookup"),
            }
            .to_owned(),
        )
    })
    .unwrap();
    assert_eq!(cfg.server().url().as_str(), "http://[::1]:18080/test/");
    assert_eq!(cfg.safety_unlock_minutes(), 0);
    assert!(cfg.require_separate_desktop());
    assert!(!format!("{cfg:?}").contains(APP_KEY));
}

#[test]
fn development_config_validates_inputs_and_invalid_safety_uses_legacy_default() {
    for safety in ["not-a-number", "2147483648", ""] {
        let cfg = DevelopmentConfig::from_environment(|key| {
            (key == "FAIRPLAY_SAFETY_MINUTES").then(|| safety.to_owned())
        })
        .unwrap();
        assert_eq!(cfg.safety_unlock_minutes(), 180);
    }
    assert_eq!(
        DevelopmentConfig::from_environment(
            |key| (key == "FAIRPLAY_SERVER").then(|| "file:///etc/hosts".to_owned())
        )
        .unwrap_err(),
        ConfigError::Server
    );
}

#[test]
fn bundled_certificates_match_all_six_unchanged_csharp_der_pins() {
    let expected = [
        "lvVS9i2PYsmXkR/U/VqDDJW5+zaAbJmrg3stDr9YL9c=",
        ROOT_PIN,
        "aXKbjhWobvwXelevtxcd/GSt0owvyozxUH40RTzLFHA=",
        "2UdDKr3nt/qQ/C5rWRAbEoDg4cfk5A+jxoh//1en9M8=",
        "NNinPuII2bzbDZVlIJNLTkDmlIJZbotvc8hCawEKb0g=",
        "NJ36QFjF4mMSOzmK55VXPE4TE8g/5o+TVWzV6AMbPH0=",
    ];
    assert_eq!(BUNDLED_ROOTS.len(), expected.len());
    for (root, expected) in BUNDLED_ROOTS.iter().zip(expected) {
        assert_eq!(
            STANDARD.encode(certificate_digest(root.der)),
            expected,
            "{}",
            root.name
        );
        let anchors = pinned_anchors(
            &CertificatePins::parse(&[expected.to_owned()]).unwrap(),
            BUNDLED_ROOTS,
        );
        assert_eq!(anchors.len(), 1);
        assert_eq!(anchors[0].der, root.der);
    }
    assert!(pinned_anchors(&pins(b"not-a-shipped-certificate"), BUNDLED_ROOTS).is_empty());
}

#[test]
fn valid_platform_chain_requires_a_pinned_full_certificate() {
    let leaf = b"synthetic leaf DER".as_slice();
    let root = b"synthetic root DER".as_slice();
    let chain = [leaf, root];
    let mut evidence = CertificateEvidence {
        leaf_der: Some(leaf),
        hostname_matches: true,
        platform_trusted: true,
        platform_chain_der: &chain,
        rebuilt_chain: None,
    };
    assert_eq!(
        pinned_tls_decision(&pins(root), &evidence, &[]),
        TlsDecision::AcceptPlatformPinnedChain
    );
    assert_eq!(
        pinned_tls_decision(&pins(leaf), &evidence, &[]),
        TlsDecision::AcceptPlatformPinnedChain
    );
    assert_eq!(
        pinned_tls_decision(&pins(b"root SPKI"), &evidence, &[]),
        TlsDecision::Reject(TlsRefusal::NoPinnedAnchor)
    );
    evidence.platform_trusted = false;
    assert_eq!(
        pinned_tls_decision(&pins(root), &evidence, &[]),
        TlsDecision::Reject(TlsRefusal::NoPinnedAnchor)
    );
}

#[test]
fn wrong_hostname_or_missing_leaf_never_gets_a_pin_exception() {
    let leaf = b"leaf".as_slice();
    let chain = [leaf];
    let mut evidence = CertificateEvidence {
        leaf_der: Some(leaf),
        hostname_matches: false,
        platform_trusted: true,
        platform_chain_der: &chain,
        rebuilt_chain: Some(RebuiltChainEvidence {
            valid_for_server_auth: true,
            chain_der: &chain,
        }),
    };
    assert_eq!(
        pinned_tls_decision(&pins(leaf), &evidence, &chain),
        TlsDecision::Reject(TlsRefusal::HostnameMismatch)
    );
    evidence.leaf_der = None;
    evidence.hostname_matches = true;
    assert_eq!(
        pinned_tls_decision(&pins(leaf), &evidence, &chain),
        TlsDecision::Reject(TlsRefusal::MissingCertificate)
    );
}

#[test]
fn cross_signed_platform_path_can_rebuild_only_to_an_explicit_pinned_anchor() {
    let leaf = b"leaf".as_slice();
    let root = b"pinned self-signed root".as_slice();
    let platform = [
        leaf,
        b"cross-signed root".as_slice(),
        b"unrelated root".as_slice(),
    ];
    let rebuilt = [leaf, root];
    let mut evidence = CertificateEvidence {
        leaf_der: Some(leaf),
        hostname_matches: true,
        platform_trusted: true,
        platform_chain_der: &platform,
        rebuilt_chain: Some(RebuiltChainEvidence {
            valid_for_server_auth: true,
            chain_der: &rebuilt,
        }),
    };
    assert_eq!(
        pinned_tls_decision(&pins(root), &evidence, &[root]),
        TlsDecision::AcceptRebuiltPinnedChain
    );
    evidence.platform_trusted = false;
    assert_eq!(
        pinned_tls_decision(&pins(root), &evidence, &[root]),
        TlsDecision::AcceptRebuiltPinnedChain
    );
    assert_eq!(
        pinned_tls_decision(&pins(root), &evidence, &[]),
        TlsDecision::Reject(TlsRefusal::NoPinnedAnchor)
    );
    evidence
        .rebuilt_chain
        .as_mut()
        .unwrap()
        .valid_for_server_auth = false;
    assert_eq!(
        pinned_tls_decision(&pins(root), &evidence, &[root]),
        TlsDecision::Reject(TlsRefusal::UntrustedChain)
    );
}

#[test]
fn rebuilding_cannot_accept_an_unpinned_anchor_or_merely_a_pinned_intermediate() {
    let leaf = b"leaf".as_slice();
    let intermediate = b"pinned intermediate".as_slice();
    let root = b"unpinned root".as_slice();
    let rebuilt = [leaf, intermediate, root];
    let evidence = CertificateEvidence {
        leaf_der: Some(leaf),
        hostname_matches: true,
        platform_trusted: false,
        platform_chain_der: &[],
        rebuilt_chain: Some(RebuiltChainEvidence {
            valid_for_server_auth: true,
            chain_der: &rebuilt,
        }),
    };
    assert_eq!(
        pinned_tls_decision(&pins(intermediate), &evidence, &[intermediate, root]),
        TlsDecision::Reject(TlsRefusal::UnpinnedRoot)
    );
    assert_eq!(
        pinned_tls_decision(&pins(root), &evidence, &[intermediate]),
        TlsDecision::Reject(TlsRefusal::NoPinnedAnchor)
    );
    let both = CertificatePins::parse(&[
        STANDARD.encode(certificate_digest(intermediate)),
        STANDARD.encode(certificate_digest(root)),
    ])
    .unwrap();
    assert_eq!(
        pinned_tls_decision(&both, &evidence, &[intermediate]),
        TlsDecision::Reject(TlsRefusal::UnpinnedRoot)
    );
}

#[test]
fn certificate_evidence_rejects_wrong_leaf_empty_and_oversized_chains() {
    let leaf = b"leaf".as_slice();
    let root = b"root".as_slice();
    let oversized = vec![0; MAX_CERTIFICATE_BYTES + 1];
    for chain in [
        vec![root],
        vec![leaf, &[]],
        vec![leaf; MAX_CHAIN_CERTIFICATES + 1],
        vec![leaf, oversized.as_slice()],
    ] {
        let evidence = CertificateEvidence {
            leaf_der: Some(leaf),
            hostname_matches: true,
            platform_trusted: true,
            platform_chain_der: &chain,
            rebuilt_chain: None,
        };
        assert_eq!(
            pinned_tls_decision(&pins(leaf), &evidence, &[]),
            TlsDecision::Reject(TlsRefusal::InvalidChainEvidence)
        );
    }
    for chain in [
        vec![],
        vec![root],
        vec![leaf, &[]],
        vec![leaf; MAX_CHAIN_CERTIFICATES + 1],
        vec![leaf, oversized.as_slice()],
    ] {
        let evidence = CertificateEvidence {
            leaf_der: Some(leaf),
            hostname_matches: true,
            platform_trusted: false,
            platform_chain_der: &[],
            rebuilt_chain: Some(RebuiltChainEvidence {
                valid_for_server_auth: true,
                chain_der: &chain,
            }),
        };
        assert_eq!(
            pinned_tls_decision(&pins(root), &evidence, &[root]),
            TlsDecision::Reject(TlsRefusal::InvalidChainEvidence)
        );
    }
}

#[test]
fn embedded_release_configuration_is_either_absent_or_valid() {
    match fp_core::config::embedded_release_json() {
        None => assert_eq!(
            ReleaseConfig::embedded().unwrap_err(),
            fp_core::config::ConfigError::Missing
        ),
        Some(raw) => {
            let config = ReleaseConfig::embedded().expect("the embedded release config must parse");
            assert!(config.server().url().scheme() == "https");
            assert!(raw.len() <= fp_core::config::MAX_CONFIG_BYTES);
        }
    }
}

#[test]
fn trusted_watchdog_pin_comes_only_from_the_release_configuration() {
    let mut value = build();
    let without = load(value.clone()).unwrap();
    assert!(without.trusted_watchdog_sha256().is_err());
    value["WatchdogSha256"] = "ab".repeat(32).into();
    let with = load(value.clone()).unwrap();
    assert_eq!(with.trusted_watchdog_sha256().unwrap(), &[0xab; 32]);
    value["WatchdogSha256"] = "zz".repeat(32).into();
    let malformed = load(value.clone()).unwrap();
    assert!(malformed.trusted_watchdog_sha256().is_err());
}
