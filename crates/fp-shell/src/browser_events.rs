use serde_json::Value;

pub const MAX_BRIDGE_BYTES: usize = 1024 * 1024;

pub fn bridge_message(raw: &str) -> Option<String> {
    if raw.len() > MAX_BRIDGE_BYTES {
        return None;
    }
    match serde_json::from_str::<Value>(raw).ok()? {
        Value::Object(_) => Some(raw.into()),
        Value::String(inner)
            if inner.len() <= MAX_BRIDGE_BYTES
                && serde_json::from_str::<Value>(&inner).is_ok_and(|value| value.is_object()) =>
        {
            Some(inner)
        }
        _ => None,
    }
}

pub fn navigation_method<'a>(headers: impl IntoIterator<Item = &'a str>) -> &'static str {
    if headers.into_iter().any(|name| {
        name.eq_ignore_ascii_case("content-type") || name.eq_ignore_ascii_case("origin")
    }) {
        "POST"
    } else {
        "GET"
    }
}

#[derive(Default)]
pub struct StartPageReadiness {
    ready: bool,
    loaded: bool,
    reported: bool,
}

impl StartPageReadiness {
    #[cfg(all(test, windows))]
    pub(crate) fn reported(&self) -> bool {
        self.reported
    }

    pub fn script_ready(&mut self, source: &str) -> bool {
        if source == "about:blank" {
            self.ready = true;
        }
        self.report()
    }

    pub fn navigation_completed(&mut self, success: bool, url: &str, title: &str) -> bool {
        if success && url == "about:blank" && title == "FairPlay" {
            self.loaded = true;
        }
        self.report()
    }

    fn report(&mut self) -> bool {
        if self.ready && self.loaded && !self.reported {
            self.reported = true;
            true
        } else {
            false
        }
    }
}

pub fn popup_binding_matches(
    expected_generation: u64,
    current_generation: u64,
    opener_alive: bool,
    expected_uri: &str,
    current_uri: &str,
) -> bool {
    opener_alive
        && expected_generation == current_generation
        && expected_uri == current_uri
        && url::Url::parse(current_uri).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
}

pub fn resource_kind(
    url: &str,
    document: bool,
    main_target: Option<&str>,
) -> fp_app::api::ResourceKind {
    if !document {
        return fp_app::api::ResourceKind::Subresource;
    }
    let same_document = main_target.is_some_and(|target| {
        let normalize = |raw: &str| {
            let mut url = url::Url::parse(raw).ok()?;
            url.set_fragment(None);
            Some(url)
        };
        normalize(url)
            .zip(normalize(target))
            .is_some_and(|(url, target)| url == target)
    });
    if same_document {
        fp_app::api::ResourceKind::Document
    } else {
        fp_app::api::ResourceKind::Frame
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popup_binding_rejects_stale_closed_retargeted_and_non_web_openers() {
        let url = "https://sso.example/login";
        assert!(popup_binding_matches(4, 4, true, url, url));
        assert!(!popup_binding_matches(4, 5, true, url, url));
        assert!(!popup_binding_matches(4, 4, false, url, url));
        assert!(!popup_binding_matches(
            4,
            4,
            true,
            url,
            "https://sso.example/other"
        ));
        assert!(!popup_binding_matches(
            4,
            4,
            true,
            "file:///c:/file",
            "file:///c:/file"
        ));
    }

    #[test]
    fn start_page_health_needs_both_trusted_script_and_successful_local_load() {
        let mut script_first = StartPageReadiness::default();
        assert!(!script_first.script_ready("about:blank"));
        assert!(!script_first.navigation_completed(true, "about:blank", ""));
        assert!(!script_first.navigation_completed(false, "about:blank", "FairPlay"));
        assert!(!script_first.navigation_completed(true, "https://exam.test/", "FairPlay"));
        assert!(script_first.navigation_completed(true, "about:blank", "FairPlay"));
        assert!(!script_first.navigation_completed(true, "about:blank", "FairPlay"));
        assert!(!script_first.script_ready("about:blank"));
        let mut load_first = StartPageReadiness::default();
        assert!(!load_first.navigation_completed(true, "about:blank", "FairPlay"));
        assert!(!load_first.script_ready("https://exam.test/"));
        assert!(load_first.script_ready("about:blank"));
    }

    #[test]
    fn resource_context_distinguishes_admitted_main_navigation_from_frames() {
        use fp_app::api::ResourceKind::{Document, Frame, Subresource};
        let main = Some("https://exam.test/student?attempt=1");
        assert_eq!(
            resource_kind("https://exam.test/student?attempt=1#answer", true, main),
            Document
        );
        assert_eq!(
            resource_kind("https://exam.test/student?attempt=2", true, main),
            Frame
        );
        assert_eq!(resource_kind("https://sso.test/", true, main), Frame);
        assert_eq!(
            resource_kind("https://exam.test/student?attempt=1", false, main),
            Subresource
        );
        assert_eq!(
            resource_kind("https://exam.test/student?attempt=1", true, None),
            Frame
        );
        assert_eq!(resource_kind("malformed", true, Some("malformed")), Frame);
    }

    #[test]
    fn object_bridge_and_embedded_page_string_messages_are_supported() {
        let object = r#"{"action":"lock","attempt_id":"123"}"#;
        assert_eq!(bridge_message(object).as_deref(), Some(object));
        assert_eq!(
            bridge_message(&serde_json::to_string(object).unwrap()).as_deref(),
            Some(object)
        );
        assert_eq!(
            bridge_message(r#"{"t":"ready"}"#).as_deref(),
            Some(r#"{"t":"ready"}"#)
        );
    }

    #[test]
    fn nested_encodings_non_objects_and_oversized_bridge_messages_are_refused() {
        for value in ["null", "[]", "true", "23", r#""bad""#, r#""[]""#, r#"{"#] {
            assert!(bridge_message(value).is_none());
        }
        let object = r#"{"action":"unlock"}"#;
        let encoded = serde_json::to_string(&serde_json::to_string(object).unwrap()).unwrap();
        assert!(bridge_message(&encoded).is_none());
        assert!(
            bridge_message(&format!("{{\"x\":\"{}\"}}", "x".repeat(MAX_BRIDGE_BYTES))).is_none()
        );
    }

    #[test]
    fn sign_in_posts_are_inferred_from_the_current_navigation_headers() {
        assert_eq!(navigation_method(["Accept", "Origin"]), "POST");
        assert_eq!(navigation_method(["content-TYPE"]), "POST");
        assert_eq!(navigation_method(["Accept", "X-Origin"]), "GET");
        assert_eq!(navigation_method([]), "GET");
    }
}

pub fn certificate_der(pem: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    let maximum = fp_core::transport_policy::MAX_CERTIFICATE_BYTES;
    if pem.len() > maximum * 2 {
        return None;
    }
    let body = pem
        .trim()
        .strip_prefix("-----BEGIN CERTIFICATE-----")?
        .strip_suffix("-----END CERTIFICATE-----")?;
    let compact: String = body
        .chars()
        .filter(|character| !character.is_ascii_whitespace())
        .collect();
    let der = base64::engine::general_purpose::STANDARD
        .decode(compact)
        .ok()?;
    (!der.is_empty() && der.len() <= maximum).then_some(der)
}

#[cfg(test)]
mod certificate_tests {
    use super::*;
    #[test]
    fn certificate_decoder_refuses_extra_blocks_wrong_labels_invalid_or_oversized_input() {
        let cert = "-----BEGIN CERTIFICATE-----\r\nAQID\r\n-----END CERTIFICATE-----";
        assert_eq!(certificate_der(cert), Some(vec![1, 2, 3]));
        for invalid in [
            format!("{cert}{cert}"),
            cert.replace("CERTIFICATE", "PRIVATE KEY"),
            cert.replace("AQID", "!invalid"),
            cert.replace("AQID", ""),
            "x".repeat(fp_core::transport_policy::MAX_CERTIFICATE_BYTES * 2 + 1),
        ] {
            assert!(certificate_der(&invalid).is_none());
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelfTestFailure {
    Engine,
    Lifecycle,
    FallbackProfile,
    Profile,
    StartupTimeout,
}

impl SelfTestFailure {
    pub fn exit_code(self, self_test: bool) -> i32 {
        if !self_test {
            return 1;
        }
        match self {
            Self::Engine => 20,
            Self::Lifecycle => 21,
            Self::FallbackProfile => 22,
            Self::Profile => 23,
            Self::StartupTimeout => 24,
        }
    }
}

#[cfg(test)]
mod self_test_failure_tests {
    use super::SelfTestFailure;

    #[test]
    fn self_test_failures_identify_phase_without_changing_normal_app_failure() {
        for (failure, expected) in [
            (SelfTestFailure::Engine, 20),
            (SelfTestFailure::Lifecycle, 21),
            (SelfTestFailure::FallbackProfile, 22),
            (SelfTestFailure::Profile, 23),
            (SelfTestFailure::StartupTimeout, 24),
        ] {
            assert_eq!(failure.exit_code(true), expected);
            assert_eq!(failure.exit_code(false), 1);
            assert_ne!(failure.exit_code(true), 0);
        }
    }
}
