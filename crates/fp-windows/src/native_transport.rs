use crate::native_identity::NativeIdentity;
use crate::transport::{
    Cancellation, TlsPolicy, TransportError, TransportResponse, WireOperation, execute_wire,
};
use fp_core::native_profile::NativeProfile;
use fp_core::transport_policy::REQUEST_TIMEOUT;
use std::sync::{Arc, atomic::AtomicBool};
use std::time::Duration;
use url::Url;
use zeroize::Zeroizing;

pub struct NativeTransport {
    profile: Arc<NativeProfile>,
    gateway_busy: Arc<AtomicBool>,
    enrollment_busy: Arc<AtomicBool>,
}

pub struct BrowserCredentials {
    pub cookies: Zeroizing<String>,
    pub csrf: Zeroizing<String>,
}

impl NativeTransport {
    pub fn new(profile: Arc<NativeProfile>) -> Self {
        Self {
            profile,
            gateway_busy: Arc::new(AtomicBool::new(false)),
            enrollment_busy: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn gateway_url(&self, path: &str, post: bool) -> Result<Url, TransportError> {
        gateway_url(&self.profile, path, post)
    }

    pub fn gateway(
        &self,
        path: &str,
        post: bool,
        body: Option<&str>,
        browser: BrowserCredentials,
        identity: &NativeIdentity,
        cancel: &Cancellation,
    ) -> Result<TransportResponse, TransportError> {
        self.gateway_with_timeout(path, post, body, browser, identity, cancel, REQUEST_TIMEOUT)
    }

    pub fn abort(
        &self,
        path: &str,
        body: &str,
        browser: BrowserCredentials,
        identity: &NativeIdentity,
    ) -> Result<TransportResponse, TransportError> {
        if !path.ends_with("/abort") {
            return Err(TransportError::InvalidRequest);
        }
        self.gateway_with_timeout(
            path,
            true,
            Some(body),
            browser,
            identity,
            &Cancellation::default(),
            Duration::from_secs(6),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn gateway_with_timeout(
        &self,
        path: &str,
        post: bool,
        body: Option<&str>,
        browser: BrowserCredentials,
        identity: &NativeIdentity,
        cancel: &Cancellation,
        timeout: Duration,
    ) -> Result<TransportResponse, TransportError> {
        let url = self.gateway_url(path, post)?;
        if post != body.is_some() {
            return Err(TransportError::InvalidRequest);
        }
        let headers = [
            ("Cookie", browser.cookies.as_str()),
            ("X-CSRFToken", browser.csrf.as_str()),
            ("Referer", self.profile.gateway()),
        ];
        let wire = encode(
            &url,
            post,
            body.unwrap_or_default().as_bytes(),
            &headers,
            "application/x-www-form-urlencoded",
        )?;
        execute_wire(
            WireOperation {
                url,
                wire,
                head: false,
                policy: Some(TlsPolicy::Native(self.profile.clone())),
                certificate: Some(
                    identity
                        .schannel_certificate()
                        .map_err(|_| TransportError::Tls)?,
                ),
                maximum_body: 24_000,
            },
            self.gateway_busy.clone(),
            cancel,
            timeout,
            None,
        )
    }

    pub fn probe(
        &self,
        identity: &NativeIdentity,
        cancel: &Cancellation,
    ) -> Result<TransportResponse, TransportError> {
        let url = Url::parse(self.profile.gateway())
            .map_err(|_| TransportError::InvalidRequest)?
            .join("accounts/login/")
            .map_err(|_| TransportError::InvalidRequest)?;
        let wire = encode(&url, false, &[], &[], "application/json")?;
        execute_wire(
            WireOperation {
                url,
                wire,
                head: true,
                policy: Some(TlsPolicy::Native(self.profile.clone())),
                certificate: Some(
                    identity
                        .schannel_certificate()
                        .map_err(|_| TransportError::Tls)?,
                ),
                maximum_body: 20_000,
            },
            self.gateway_busy.clone(),
            cancel,
            REQUEST_TIMEOUT,
            None,
        )
    }

    pub fn enrollment(
        &self,
        action: &str,
        body: &[u8],
        cancel: &Cancellation,
    ) -> Result<TransportResponse, TransportError> {
        if !matches!(action, "challenge" | "certificate") || body.len() > 20_000 {
            return Err(TransportError::InvalidRequest);
        }
        let base =
            Url::parse(self.profile.enrollment()).map_err(|_| TransportError::InvalidRequest)?;
        let url = base
            .join(action)
            .map_err(|_| TransportError::InvalidRequest)?;
        let wire = encode(&url, true, body, &[], "application/json")?;
        execute_wire(
            WireOperation {
                url,
                wire,
                head: false,
                policy: Some(TlsPolicy::Platform),
                certificate: None,
                maximum_body: 20_000,
            },
            self.enrollment_busy.clone(),
            cancel,
            REQUEST_TIMEOUT,
            None,
        )
    }
}

fn gateway_url(profile: &NativeProfile, path: &str, post: bool) -> Result<Url, TransportError> {
    if path.len() > 1_024
        || !path.is_ascii()
        || path
            .bytes()
            .any(|b| b.is_ascii_control() || b == b'%' || b == b'\\' || b == b'#')
    {
        return Err(TransportError::InvalidRequest);
    }
    let suffix = path
        .strip_prefix("api/fairplay/native/")
        .ok_or(TransportError::InvalidRequest)?;
    let (route, query) = suffix
        .split_once('?')
        .map_or((suffix, None), |(a, b)| (a, Some(b)));
    let fields: Vec<_> = route.split('/').collect();
    let identifier = |s: &str| {
        !s.is_empty()
            && s.len() <= 128
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    let valid = match fields.as_slice() {
        ["claim" | "recover", id] => post && query.is_none() && identifier(id),
        ["session", id, "renew" | "abort"] => post && query.is_none() && identifier(id),
        ["session", id] => {
            !post
                && identifier(id)
                && query
                    .and_then(|q| q.strip_prefix("nonce="))
                    .is_some_and(identifier)
        }
        _ => false,
    };
    if !valid {
        return Err(TransportError::InvalidRequest);
    }
    let base = Url::parse(profile.gateway()).map_err(|_| TransportError::InvalidRequest)?;
    let url = base
        .join(path)
        .map_err(|_| TransportError::InvalidRequest)?;
    if url.origin() != base.origin() || url.scheme() != "https" {
        return Err(TransportError::InvalidRequest);
    }
    Ok(url)
}

fn encode(
    url: &Url,
    post: bool,
    body: &[u8],
    headers: &[(&str, &str)],
    content_type: &str,
) -> Result<Zeroizing<Vec<u8>>, TransportError> {
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || body.len() > 20_000
        || (!post && !body.is_empty())
    {
        return Err(TransportError::InvalidRequest);
    }
    let host = url.host_str().ok_or(TransportError::InvalidRequest)?;
    let host = match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    };
    let target = match url.query() {
        Some(query) => format!("{}?{query}", url.path()),
        None => url.path().to_owned(),
    };
    let method = if post { "POST" } else { "GET" };
    let mut wire = Zeroizing::new(format!(
        "{method} {target} HTTP/1.1\r\nHost: {host}\r\nAccept: application/json\r\nAccept-Encoding: identity\r\nConnection: close\r\n"
    ));
    for (name, value) in headers {
        if !matches!(*name, "Cookie" | "X-CSRFToken" | "Referer")
            || value.len() > 16_384
            || !value.bytes().all(|b| (0x20..=0x7e).contains(&b))
        {
            return Err(TransportError::InvalidRequest);
        }
        if !value.is_empty() {
            wire.push_str(name);
            wire.push_str(": ");
            wire.push_str(value);
            wire.push_str("\r\n");
        }
    }
    if post {
        wire.push_str(&format!("Content-Type: {content_type}\r\n"));
    }
    wire.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
    if wire.len() > 32_768 {
        return Err(TransportError::InvalidRequest);
    }
    let mut encoded = Zeroizing::new(wire.as_bytes().to_vec());
    encoded.extend_from_slice(body);
    Ok(encoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_scope_refuses_redirects_encoded_paths_and_method_changes() {
        let profile = NativeProfile::bundled().unwrap();
        for path in [
            "api/fairplay/native/claim/42",
            "api/fairplay/native/recover/42",
            "api/fairplay/native/session/a-b/renew",
        ] {
            assert!(gateway_url(&profile, path, true).is_ok());
            assert!(gateway_url(&profile, path, false).is_err());
        }
        assert!(
            gateway_url(
                &profile,
                "api/fairplay/native/session/a-b?nonce=1234-abcd",
                false
            )
            .is_ok()
        );
        for path in [
            "https://attacker.test/",
            "//attacker.test/",
            "api/fairplay/native/../claim/42",
            "api/fairplay/native/claim/%32",
            "api/fairplay/native/claim/42?redirect=1",
            "api/fairplay/native/session/a-b?nonce=abc&x=1",
            "api/fairplay/native/session/a-b?nonce=abc#x",
            "api/fairplay/native/session/a-b",
        ] {
            assert!(gateway_url(&profile, path, true).is_err());
            assert!(gateway_url(&profile, path, false).is_err());
        }
    }

    #[test]
    fn cookies_and_form_are_exact_bounded_and_never_accept_header_injection() {
        let url = Url::parse("https://10.200.31.64:8443/api/fairplay/native/claim/42").unwrap();
        let bytes = encode(
            &url,
            true,
            b"nonce=a%2Fb",
            &[
                ("Cookie", "sessionid=abc; csrftoken=def"),
                ("X-CSRFToken", "def"),
            ],
            "application/x-www-form-urlencoded",
        )
        .unwrap();
        let wire = std::str::from_utf8(&bytes).unwrap();
        assert!(wire.starts_with(
            "POST /api/fairplay/native/claim/42 HTTP/1.1\r\nHost: 10.200.31.64:8443\r\n"
        ));
        assert!(wire.contains("Cookie: sessionid=abc; csrftoken=def\r\nX-CSRFToken: def\r\n"));
        assert!(wire.ends_with("Content-Length: 11\r\n\r\nnonce=a%2Fb"));
        assert!(
            encode(
                &url,
                true,
                b"",
                &[("Cookie", "x\r\nAuthorization: stolen")],
                "application/json"
            )
            .is_err()
        );
        assert!(encode(&url, true, &vec![0; 20_001], &[], "application/json").is_err());
        assert!(encode(&url, false, b"secret", &[], "application/json").is_err());
    }
}
