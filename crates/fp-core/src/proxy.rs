use std::fmt;
use url::Url;

const MAX_PROXY_CONFIG: usize = 32_768;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyRoute {
    Direct,
    HttpConnect { host: String, port: u16 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyConfigError {
    InvalidTarget,
    InvalidConfiguration,
    UnsupportedProxy,
}

impl fmt::Display for ProxyConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidTarget => "proxy destination is invalid",
            Self::InvalidConfiguration => "system proxy configuration is invalid",
            Self::UnsupportedProxy => "system proxy configuration is unsupported",
        })
    }
}

impl std::error::Error for ProxyConfigError {}

pub fn target(raw: &str) -> Result<Url, ProxyConfigError> {
    if raw.len() > 4096
        || raw
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return Err(ProxyConfigError::InvalidTarget);
    }
    let url = Url::parse(raw).map_err(|_| ProxyConfigError::InvalidTarget)?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.port() == Some(0)
        || raw.split_once("://").is_none_or(|(_, rest)| {
            rest.split('/')
                .next()
                .is_none_or(|authority| authority.is_empty() || authority.contains('@'))
        })
    {
        return Err(ProxyConfigError::InvalidTarget);
    }
    Ok(url)
}

pub fn static_route(url: &Url, proxy: &str, bypass: &str) -> Result<ProxyRoute, ProxyConfigError> {
    validate_config(proxy)?;
    validate_config(bypass)?;
    if proxy.trim().is_empty() {
        return Ok(ProxyRoute::Direct);
    }
    if bypass_matches(url, bypass)? {
        return Ok(ProxyRoute::Direct);
    }
    let entries: Vec<_> = proxy.split([';', ' ']).filter(|s| !s.is_empty()).collect();
    if entries.iter().any(|entry| entry.contains('=')) {
        let mut selected = None;
        for entry in entries {
            let (scheme, address) = entry
                .split_once('=')
                .ok_or(ProxyConfigError::InvalidConfiguration)?;
            let scheme = scheme.to_ascii_lowercase();
            if !matches!(scheme.as_str(), "http" | "https" | "ftp" | "socks") || address.is_empty()
            {
                return Err(ProxyConfigError::InvalidConfiguration);
            }
            if scheme == url.scheme() {
                if selected.is_some() {
                    return Err(ProxyConfigError::InvalidConfiguration);
                }
                selected = Some(address);
            }
        }
        return endpoint(selected.ok_or(ProxyConfigError::UnsupportedProxy)?);
    }
    endpoint(
        entries
            .first()
            .ok_or(ProxyConfigError::InvalidConfiguration)?,
    )
}

/// Loopback destinations never go through a proxy (WinHTTP and the C# handler both bypass them).
pub fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(name)) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            name == "localhost" || name.ends_with(".localhost")
        }
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// Route to use when automatic proxy discovery (WPAD or PAC) failed. Like the C# HttpClient and WinHTTP,
/// a failed discovery is not fatal: use the statically configured proxy if there is a usable one,
/// otherwise connect directly.
pub fn route_after_failed_discovery(url: &Url, proxy: &str, bypass: &str) -> ProxyRoute {
    static_route(url, proxy, bypass).unwrap_or(ProxyRoute::Direct)
}

pub fn resolved_route(proxy: &str) -> Result<ProxyRoute, ProxyConfigError> {
    validate_config(proxy)?;
    let first = proxy
        .split([';', ' '])
        .find(|s| !s.is_empty())
        .ok_or(ProxyConfigError::InvalidConfiguration)?;
    if matches!(
        first.to_ascii_uppercase().as_str(),
        "DIRECT" | "PROXY" | "SOCKS" | "SOCKS4" | "SOCKS5" | "HTTPS"
    ) {
        return Err(ProxyConfigError::UnsupportedProxy);
    }
    endpoint(first)
}

fn endpoint(raw: &str) -> Result<ProxyRoute, ProxyConfigError> {
    if raw.contains(['@', '?', '#', '\\', '=']) {
        return Err(ProxyConfigError::InvalidConfiguration);
    }
    let (scheme, authority) = raw.split_once("://").unwrap_or(("http", raw));
    if !scheme.eq_ignore_ascii_case("http") {
        return Err(ProxyConfigError::UnsupportedProxy);
    }
    if authority.is_empty() || authority.contains('/') || authority.ends_with(':') {
        return Err(ProxyConfigError::InvalidConfiguration);
    }
    let parsed = Url::parse(&format!("http://{authority}"))
        .map_err(|_| ProxyConfigError::InvalidConfiguration)?;
    let host = parsed
        .host_str()
        .ok_or(ProxyConfigError::InvalidConfiguration)?;
    let port = parsed
        .port_or_known_default()
        .ok_or(ProxyConfigError::InvalidConfiguration)?;
    if port == 0 || !host.is_ascii() || host.contains('*') {
        return Err(ProxyConfigError::InvalidConfiguration);
    }
    Ok(ProxyRoute::HttpConnect {
        host: host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_owned(),
        port,
    })
}

fn validate_config(value: &str) -> Result<(), ProxyConfigError> {
    if value.len() > MAX_PROXY_CONFIG || value.chars().any(|c| c.is_control() || (!c.is_ascii())) {
        Err(ProxyConfigError::InvalidConfiguration)
    } else {
        Ok(())
    }
}

fn bypass_matches(url: &Url, bypass: &str) -> Result<bool, ProxyConfigError> {
    let host = url
        .host_str()
        .ok_or(ProxyConfigError::InvalidTarget)?
        .to_ascii_lowercase();
    let authority = format!(
        "{}:{}",
        host,
        url.port_or_known_default()
            .ok_or(ProxyConfigError::InvalidTarget)?
    );
    let mut matched = false;
    for item in bypass.split([';', ' ']).filter(|s| !s.is_empty()) {
        let pattern = item.to_ascii_lowercase();
        if pattern == "<local>" {
            matched |= !host.contains(['.', ':']) && host != "localhost.";
            continue;
        }
        if pattern
            .bytes()
            .any(|c| !c.is_ascii_alphanumeric() && !b"-._*[]:".contains(&c))
        {
            return Err(ProxyConfigError::InvalidConfiguration);
        }
        let with_port = if pattern.starts_with('[') {
            pattern
                .rsplit_once(']')
                .is_some_and(|(_, tail)| tail.starts_with(':'))
        } else {
            pattern.contains(':')
        };
        matched |= wildcard(&pattern, if with_port { &authority } else { &host });
    }
    Ok(matched)
}

fn wildcard(pattern: &str, text: &str) -> bool {
    let (p, t) = (pattern.as_bytes(), text.as_bytes());
    let (mut pi, mut ti, mut star, mut retry) = (0, 0, None, 0);
    while ti < t.len() {
        if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star = Some(pi);
            pi += 1;
            retry = ti;
        } else if let Some(index) = star {
            retry += 1;
            ti = retry;
            pi = index + 1;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod fallback_tests {
    use super::*;

    fn url(raw: &str) -> Url {
        target(raw).unwrap()
    }

    #[test]
    fn loopback_hosts_are_detected() {
        for raw in [
            "https://127.0.0.1:18444/x",
            "https://127.5.6.7/",
            "https://[::1]:8443/",
            "https://localhost/",
            "https://LOCALHOST./",
            "https://app.localhost/",
        ] {
            assert!(is_loopback(&url(raw)), "{raw}");
        }
        for raw in [
            "https://example.test/",
            "https://notlocalhost/",
            "https://10.0.0.1/",
            "https://localhost.example.test/",
        ] {
            assert!(!is_loopback(&url(raw)), "{raw}");
        }
    }

    #[test]
    fn failed_discovery_without_static_proxy_is_direct() {
        let u = url("https://api.example.test/");
        assert_eq!(route_after_failed_discovery(&u, "", ""), ProxyRoute::Direct);
    }

    #[test]
    fn failed_discovery_with_garbage_static_proxy_is_direct() {
        let u = url("https://api.example.test/");
        assert_eq!(
            route_after_failed_discovery(&u, "socks=bad:1", ""),
            ProxyRoute::Direct
        );
    }

    #[test]
    fn failed_discovery_keeps_explicit_static_proxy() {
        let u = url("https://api.example.test/");
        let expected = ProxyRoute::HttpConnect {
            host: "proxy.example.test".into(),
            port: 3128,
        };
        assert_eq!(
            route_after_failed_discovery(&u, "proxy.example.test:3128", ""),
            expected
        );
        assert_eq!(
            route_after_failed_discovery(&u, "proxy.example.test:3128", "*.example.test"),
            ProxyRoute::Direct
        );
    }
}
