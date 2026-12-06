use url::Url;

pub const MAX_COOKIES: usize = 512;
pub const MAX_COOKIE_BYTES: usize = 32 * 1024;

pub fn target_allowed(target: &str) -> bool {
    let Ok(url) = Url::parse(target) else {
        return false;
    };
    url.scheme() == "https"
        && url.host_str() == Some("10.200.31.64")
        && url.port_or_known_default() == Some(8443)
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && url.path().starts_with("/api/fairplay/native/")
        && !url.path().contains('%')
        && !url.path().contains('\\')
}

pub fn certificate_target(host: &str, port: i32, proxy: bool) -> bool {
    !proxy && host == "10.200.31.64" && port == 8443
}

pub fn cookie_allowed(name: &str, value: &str) -> bool {
    !name.is_empty()
        && name.len() <= 256
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
        && value
            .bytes()
            .all(|byte| (0x21..=0x7e).contains(&byte) && !b"\";,\\".contains(&byte))
        && value.len() <= MAX_COOKIE_BYTES
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn session_secrets_are_scoped_to_exact_https_native_endpoints() {
        assert!(target_allowed(
            "https://10.200.31.64:8443/api/fairplay/native/session/x/state?nonce=123"
        ));
        for target in [
            "http://10.200.31.64:8443/api/fairplay/native/claim/x",
            "https://10.200.31.64/api/fairplay/native/claim/x",
            "https://10.200.31.64.evil:8443/api/fairplay/native/claim/x",
            "https://user@10.200.31.64:8443/api/fairplay/native/claim/x",
            "https://10.200.31.64:8443/api/fairplay/native/claim/%2fsecret",
            "https://10.200.31.64:8443/api/fairplay/native/../secret",
            "https://10.200.31.64:8443/api/fairplay/native/claim/x#secret",
        ] {
            assert!(!target_allowed(target), "{target}");
        }
        assert!(certificate_target("10.200.31.64", 8443, false));
        assert!(!certificate_target("10.200.31.64", 8443, true));
        assert!(!certificate_target("10.200.31.64", 443, false));
        assert!(!certificate_target("example.com", 8443, false));
    }
    #[test]
    fn cookie_header_rejects_injection_and_bounds_untrusted_values() {
        assert!(cookie_allowed("csrftoken", "abcABC012_-"));
        assert!(cookie_allowed("sessionid", ""));
        for (name, value) in [
            ("a\r\nX-Foo", "b"),
            ("a", "b\r\nX-Foo: secret"),
            ("a", "b; injected=1"),
            ("a", "two words"),
            ("", "value"),
            ("a=bad", "value"),
            ("a", "非ASCII"),
        ] {
            assert!(!cookie_allowed(name, value));
        }
        assert!(!cookie_allowed("a", &"a".repeat(MAX_COOKIE_BYTES + 1)));
    }
}
