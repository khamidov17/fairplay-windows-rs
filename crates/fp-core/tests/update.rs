use fp_core::update::*;
use serde_json::json;
use url::Url;

#[test]
fn parses_server_contract_and_enforces_advertised_hashes() {
    let hash = "a".repeat(64);
    let answer = UpdateAnswer::parse(
        &json!({
            "platform": "windows", "latest_version": "0.8.8", "min_version": "0.8.8",
            "feed_url": "/app/windows", "setup_url": "https://exam.example/app/FairPlay-Windows-Setup.exe",
            "setup_sha256": hash.to_uppercase(),
            "package_sha256": {"FairPlay.Exam-0.8.8-full.nupkg": hash, "../evil": hash}
        }),
        &Url::parse("https://exam.example").unwrap(),
    ).unwrap();
    assert_eq!(
        answer.feed_url.as_ref().unwrap().as_str(),
        "https://exam.example/app/windows/"
    );
    assert_eq!(answer.setup_sha256.as_deref(), Some(hash.as_str()));
    assert_eq!(answer.package_sha256.len(), 1);
    assert!(answer.below_minimum("0.8.7"));
    assert!(!answer.below_minimum("0.8.8"));
    assert!(!answer.newer_available("0.9.0"));
    let package = full_package_name("0.8.8");
    assert_eq!(package, "FairPlay.Exam-0.8.8-full.nupkg");
    assert!(answer.advertised_package_matches(&package.to_uppercase(), Some(&hash.to_uppercase())));
    assert!(!answer.advertised_package_matches(&package, Some(&"b".repeat(64))));
    assert!(!answer.advertised_package_matches(&package, None));
    assert!(answer.advertised_package_matches("unannounced.nupkg", None));
}

#[test]
fn rejects_untrusted_update_locations() {
    let server = Url::parse("https://exam.example").unwrap();
    for value in [
        "https://attacker.example/app/",
        "https://exam.example.attacker.example/app/",
        "http://exam.example/app/",
        "https://u:p@exam.example/app/",
        "https://exam.example/app/#part",
        "//exam.example/app/",
        "app/windows",
        " https://exam.example/app/",
        "https://exam.example/a\nb",
        "https://exam.example/app?redirect=https://attacker.example/",
        "https://exam.example\\@attacker.example/",
        "file:///app/windows",
        "javascript:alert(1)",
    ] {
        assert_eq!(resolve_url(value, &server, true), None, "{value}");
    }
    assert!(resolve_url("https://EXAM.example:8443/app", &server, true).is_some());
    let dev = Url::parse("http://127.0.0.1:8000").unwrap();
    assert_eq!(
        resolve_url("/app/windows", &dev, true).unwrap().as_str(),
        "http://127.0.0.1:8000/app/windows/"
    );
    assert!(resolve_url("https://127.0.0.1/app", &dev, true).is_some());
}

#[test]
fn aliases_empty_answers_and_invalid_hashes_follow_contract() {
    let server = Url::parse("https://exam.example").unwrap();
    let answer = UpdateAnswer::parse(
        &json!({"min_app_version":"0.8.5", "latest_app_version":"v0.8.8"}),
        &server,
    )
    .unwrap();
    assert_eq!(answer.minimum.as_deref(), Some("0.8.5"));
    assert_eq!(answer.latest.as_deref(), Some("0.8.8"));
    for value in [
        json!({}),
        json!([]),
        json!(null),
        json!({"latest_version":"banana", "min_version":"1"}),
        json!({"setup_sha256":"a".repeat(64)}),
    ] {
        assert!(UpdateAnswer::parse(&value, &server).is_none());
    }
    assert!(normalize_sha256(&"a".repeat(63)).is_none());
    assert!(normalize_sha256(&"g".repeat(64)).is_none());
}

#[test]
fn version_order_matches_windows_four_part_and_prerelease_rules() {
    for (new, old) in [
        ("0.8.10", "0.8.9"),
        ("1.2.3.1", "1.2.3"),
        ("v1.2.3", "1.2.3-rc.1"),
        ("1.2.3-beta.10", "1.2.3-beta.2"),
        ("1.2.3-beta", "1.2.3-1"),
        ("1.2.3-beta.1", "1.2.3-beta"),
        ("  V2.0.0+build ", "1.0.0"),
    ] {
        assert!(is_newer(new, old), "{new} > {old}");
        assert!(!is_newer(old, new));
    }
    for (a, b) in [
        ("1.2.3.0", "1.2.3"),
        ("1.2.3+a", "1.2.3+b"),
        ("1.2.3-01", "1.2.3-1"),
    ] {
        assert!(!is_newer(a, b));
        assert!(!is_newer(b, a));
    }
    for invalid in [
        "",
        "1",
        "1.2",
        "1.2.3.4.5",
        "1.2.-3",
        "1.2.3-",
        "1.2.3-a..b",
        "2147483648.0.0",
        "1.2.٣",
    ] {
        assert!(!is_newer(invalid, "0.0.0"), "{invalid}");
        assert!(!is_newer("9.0.0", invalid));
    }
}

#[test]
fn exam_lock_bound_attempt_and_preview_each_block_updates() {
    for installed in [false, true] {
        for locked in [false, true] {
            for exam_bound in [false, true] {
                for device_preview in [false, true] {
                    let context = UpdateContext {
                        installed,
                        locked,
                        exam_bound,
                        device_preview,
                    };
                    if locked || exam_bound || device_preview {
                        assert!(!context.may_check());
                        assert_eq!(context.may_install(), Err(Refusal::Locked));
                    } else {
                        assert!(context.may_check());
                        assert_eq!(
                            context.may_install(),
                            if installed {
                                Ok(())
                            } else {
                                Err(Refusal::NotInstalled)
                            }
                        );
                    }
                }
            }
        }
    }
    assert_eq!(Refusal::Locked.wire_reason(), "locked");
    assert_eq!(Refusal::NotInstalled.wire_reason(), "not_installed");
}

#[test]
fn request_encoding_and_jitter_boundaries() {
    assert_eq!(
        request_path("0.8.7"),
        "api/app/update?platform=windows&version=0.8.7"
    );
    assert_eq!(
        request_path("1.2.3+a b&x=2"),
        "api/app/update?platform=windows&version=1.2.3%2Ba%20b%26x%3D2"
    );
    assert_eq!(jitter(-1.0, 20.0).as_secs(), 0);
    assert_eq!(jitter(2.0, 20.0).as_secs(), 20);
    assert_eq!(jitter(0.5, 20.0).as_secs(), 10);
    assert_eq!(jitter(f64::NAN, 20.0).as_secs(), 0);
    assert_eq!(jitter(0.5, -20.0).as_secs(), 0);
}
