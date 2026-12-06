use fp_core::proxy::{ProxyConfigError, ProxyRoute, resolved_route, static_route, target};

fn via(host: &str, port: u16) -> ProxyRoute {
    ProxyRoute::HttpConnect {
        host: host.to_owned(),
        port,
    }
}

#[test]
fn static_system_proxy_selects_protocol_without_direct_fallback() {
    let url = target("https://exam.example/api?x=1").unwrap();
    assert_eq!(
        static_route(&url, "http=web:80;https=secure:8080", "").unwrap(),
        via("secure", 8080)
    );
    assert_eq!(
        static_route(&url, "HTTPS=secure:8080", "").unwrap(),
        via("secure", 8080)
    );
    assert_eq!(
        static_route(&url, "https=secure:8080 http=web:80", "").unwrap(),
        via("secure", 8080)
    );
    assert_eq!(
        static_route(&url, "http=web:80", ""),
        Err(ProxyConfigError::UnsupportedProxy)
    );
    assert!(static_route(&url, "https=a;https=b", "").is_err());
    assert!(static_route(&url, "https=a;other", "").is_err());
}

#[test]
fn explicit_bypass_is_case_insensitive_and_host_port_bound() {
    let url = target("https://Exam.Example:8443/api").unwrap();
    for bypass in [
        "*.EXAMPLE",
        "exam.example:8443",
        "unrelated;exam.example",
        "*",
    ] {
        assert_eq!(
            static_route(&url, "proxy:8080", bypass).unwrap(),
            ProxyRoute::Direct
        );
    }
    for bypass in [
        "example",
        "evil.exam.example",
        "exam.example:443",
        "<local>",
    ] {
        assert_eq!(
            static_route(&url, "proxy:8080", bypass).unwrap(),
            via("proxy", 8080)
        );
    }
    assert!(static_route(&url, "proxy:8080", "exam.example;https://evil").is_err());
}

#[test]
fn local_bypass_and_ipv6_are_explicit() {
    assert_eq!(
        static_route(&target("https://intranet/").unwrap(), "proxy", "<local>").unwrap(),
        ProxyRoute::Direct
    );
    assert_eq!(
        static_route(&target("https://127.0.0.1/").unwrap(), "proxy", "<local>").unwrap(),
        via("proxy", 80)
    );
    let url = target("https://[::1]:8443/").unwrap();
    assert_eq!(
        static_route(&url, "proxy", "[::1]:8443").unwrap(),
        ProxyRoute::Direct
    );
    assert_eq!(resolved_route("[::1]:3128").unwrap(), via("::1", 3128));
}

#[test]
fn proxy_list_uses_first_without_unsafe_failover() {
    assert_eq!(
        resolved_route("proxy:8080;second:3128").unwrap(),
        via("proxy", 8080)
    );
    assert_eq!(
        resolved_route("http://Proxy.Example:8080").unwrap(),
        via("proxy.example", 8080)
    );
    for bad in [
        "",
        "https://proxy",
        "socks://proxy:1080",
        "user:pass@proxy",
        "proxy/path",
        "proxy?secret",
        "proxy#fragment",
        "proxy:0",
        "proxy:",
        "proxy\r\nHeader:x",
        "proxy\\other",
        "PROXY proxy:8080",
        "DIRECT",
    ] {
        assert!(resolved_route(bad).is_err(), "accepted {bad}");
    }
}

#[test]
fn target_validation_precedes_system_discovery() {
    for bad in [
        "https:///exam.example",
        "https://@exam.example",
        "https://user:pass@exam.example",
        "file:///secret",
        "https://exam.example/#fragment",
        "https://exam.example:0",
        "https://exam.example/\n",
        "https://exam.example/\\evil",
    ] {
        assert!(target(bad).is_err(), "accepted {bad}");
    }
    assert!(target("http://127.0.0.1:8000/api?q=a%2Bb").is_ok());
    assert!(target(&format!("https://example.test/{}", "x".repeat(4096))).is_err());
}

#[test]
fn missing_static_proxy_is_direct_but_malformed_config_fails() {
    let url = target("https://exam.example/").unwrap();
    assert_eq!(static_route(&url, "", "").unwrap(), ProxyRoute::Direct);
    assert!(static_route(&url, &"p".repeat(32_769), "").is_err());
    assert!(static_route(&url, "proxy", "bad\nentry").is_err());
}
