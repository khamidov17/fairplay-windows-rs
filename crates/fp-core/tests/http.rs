use fp_core::config::DevelopmentConfig;
use fp_core::http::{ApiRequest, MAX_HEADER_BYTES, Method, read_connect_response, read_response};
use fp_core::transport_policy::MAX_RESPONSE_BYTES;
use std::io::{BufReader, Cursor};

fn parse(raw: &[u8]) -> std::io::Result<fp_core::http::ApiResponse> {
    read_response(&mut BufReader::with_capacity(3, Cursor::new(raw)), false)
}

#[test]
fn request_preserves_query_and_only_permits_known_headers() {
    let config = DevelopmentConfig::from_environment(|key| {
        (key == "FAIRPLAY_SERVER").then(|| "http://127.0.0.1:8000/deploy/".to_owned())
    })
    .unwrap();
    let mut request = ApiRequest::new(Method::Post, "api/exam?b=%2f&a=1&a=2", "0.9.0");
    request.bearer.push_str("secret");
    request.session.push_str("session");
    request
        .extra_headers
        .push(("X-FairPlay-Device".into(), "device".to_owned().into()));
    request.body.extend_from_slice(b"{}");
    let encoded = request.encode(config.server()).unwrap();
    let wire = std::str::from_utf8(&encoded).unwrap();
    assert!(
        wire.starts_with(
            "POST /deploy/api/exam?b=%2f&a=1&a=2 HTTP/1.1\r\nHost: 127.0.0.1:8000\r\n"
        )
    );
    assert!(wire.contains("Authorization: Bearer secret\r\n"));
    assert!(wire.contains("X-FairPlay-Session: session\r\n"));
    assert!(wire.ends_with("Content-Length: 2\r\n\r\n{}"));
    for header in [
        "Host",
        "Content-Length",
        "Transfer-Encoding",
        "Authorization",
        "Proxy-Authorization",
        "X-FairPlay-Version",
    ] {
        request.extra_headers = vec![(header.to_owned(), "evil".to_owned().into())];
        assert!(request.encode(config.server()).is_err());
    }
}

#[test]
fn request_refuses_injection_origin_escape_duplicates_and_oversize() {
    let config = DevelopmentConfig::from_environment(|_| None).unwrap();
    let mut request = ApiRequest::new(Method::Get, "api/health", "0.9.0");
    request.bearer.push_str("ok\r\nHost: attacker");
    assert!(request.encode(config.server()).is_err());
    request.bearer.clear();
    request.endpoint = "https://attacker.test/".into();
    assert!(request.encode(config.server()).is_err());
    request.endpoint = "api/health".into();
    request.extra_headers = vec![
        ("X-FairPlay-Device".into(), "a".to_owned().into()),
        ("x-fairplay-device".into(), "b".to_owned().into()),
    ];
    assert!(request.encode(config.server()).is_err());
    request.extra_headers.clear();
    request.body.resize(MAX_RESPONSE_BYTES + 1, 0);
    assert!(request.encode(config.server()).is_err());
}

#[test]
fn fixed_length_chunked_and_close_delimited_bodies_match() {
    for raw in [
        b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\n{\"x\":1}".as_slice(),
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\n{\"x\r\n4;safe=yes\r\n\":1}\r\n0\r\nX-Trailer: ignored\r\n\r\n",
        b"HTTP/1.0 200 OK\r\n\r\n{\"x\":1}",
    ] {
        let response = parse(raw).unwrap();
        assert!(response.ok());
        assert_eq!(response.json().unwrap()["x"], 1);
    }
}

#[test]
fn redirect_is_returned_without_interpreting_location_and_error_json_is_preserved() {
    let response =
        parse(b"HTTP/1.1 302 Found\r\nLocation: https://evil.test/\r\nContent-Length: 0\r\n\r\n")
            .unwrap();
    assert_eq!(response.status, 302);
    assert!(!response.ok());
    let response = parse(b"HTTP/1.1 426 Upgrade Required\r\nDate: Sun, 06 Dec 2026 00:00:00 GMT\r\nRetry-After: 30\r\nETag: \"a\"\r\nContent-Length: 27\r\n\r\n{\"min_app_version\":\"0.9.0\"}").unwrap();
    assert_eq!(response.json().unwrap()["min_app_version"], "0.9.0");
    assert!(response.date.is_some());
    assert_eq!(response.retry_after.as_deref(), Some("30"));
    assert_eq!(response.etag.as_deref(), Some("\"a\""));
}

#[test]
fn ambiguous_malformed_and_truncated_framing_is_refused() {
    for raw in [
        "HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 1\r\n\r\na",
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 1\r\n\r\na",
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip, chunked\r\n\r\n0\r\n\r\n",
        "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: 0\r\n\r\n",
        "HTTP/1.1 200 OK\r\nContent-Length: +1\r\n\r\na",
        "HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\na",
        "HTTP/1.1 200 OK\nContent-Length: 1\n\na",
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\na",
        "HTTP/1.1 101 Switching Protocols\r\n\r\n",
        "HTTP/1.1 204 No Content\r\nContent-Length: 2\r\n\r\nab",
        "HTTP/1.1 200 OK\r\nDate: invalid\r\nContent-Length: 0\r\n\r\n",
    ] {
        assert!(parse(raw.as_bytes()).is_err(), "accepted {raw:?}");
    }
}

#[test]
fn body_and_total_metadata_are_bounded_in_every_framing_mode() {
    let mut raw = b"HTTP/1.1 200 OK\r\n\r\n".to_vec();
    raw.resize(raw.len() + MAX_RESPONSE_BYTES + 1, b'x');
    assert!(parse(&raw).is_err());
    assert!(
        parse(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                MAX_RESPONSE_BYTES + 1
            )
            .as_bytes()
        )
        .is_err()
    );
    assert!(
        parse(
            format!(
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n",
                MAX_RESPONSE_BYTES + 1
            )
            .as_bytes()
        )
        .is_err()
    );
    let raw = format!(
        "HTTP/1.1 200 OK\r\nX-Large: {}\r\n\r\n",
        "x".repeat(MAX_HEADER_BYTES)
    );
    assert!(parse(raw.as_bytes()).is_err());
    let raw = format!(
        "{}HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n",
        "HTTP/1.1 100 Continue\r\n\r\n".repeat(1500)
    );
    assert!(parse(raw.as_bytes()).is_err());
}

#[test]
fn interim_responses_no_content_head_and_connect_have_distinct_rules() {
    let response = parse(b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 204 No Content\r\n\r\n").unwrap();
    assert_eq!(response.status, 204);
    let mut reader = Cursor::new(b"HTTP/1.1 200 OK\r\nContent-Length: 9000000\r\n\r\n");
    assert!(read_response(&mut reader, true).unwrap().body.is_empty());
    let mut reader =
        Cursor::new(b"HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 200\r\n\r\n");
    assert_eq!(read_connect_response(&mut reader).unwrap(), 407);
}

#[test]
fn chunk_extensions_and_trailers_reject_invalid_field_syntax_and_controls() {
    for metadata in [
        "1;bad=\0value\r\na\r\n0\r\n\r\n",
        "1;bad name=value\r\na\r\n0\r\n\r\n",
        "1;bad=\r\na\r\n0\r\n\r\n",
        "1;\r\na\r\n0\r\n\r\n",
        "1;bad=\"unsupported quoted value\"\r\na\r\n0\r\n\r\n",
        "1\r\na\r\n0\r\nBad Name: value\r\n\r\n",
        "1\r\na\r\n0\r\n: value\r\n\r\n",
        "1\r\na\r\n0\r\nX-Bad: \0value\r\n\r\n",
        "1\r\na\r\n0\r\nX-Bad: value\u{7f}\r\n\r\n",
        "1\r\na\r\n0\r\nX-Bad: value\rhidden\r\n\r\n",
    ] {
        let raw = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{metadata}");
        assert!(parse(raw.as_bytes()).is_err(), "accepted {metadata:?}");
    }
    let response = parse(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1;flag;valid-name=token\r\na\r\n0\r\nX-Trailer: \tvalid printable value\r\nDate: Sun, 06 Dec 2026 00:00:00 GMT\r\n\r\n").unwrap();
    assert_eq!(response.body.as_slice(), b"a");
    assert!(response.date.is_none());
}

#[test]
fn retry_after_delta_and_date_match_server_client_clamping_without_wall_clock_reads() {
    let now = httpdate::parse_http_date("Sun, 06 Dec 2026 00:00:00 GMT").unwrap();
    for (value, expected) in [
        ("90", Some(90)),
        ("0", Some(0)),
        ("777600", Some(86_400)),
        ("Sun, 06 Dec 2026 00:00:30 GMT", Some(30)),
        ("Sat, 05 Dec 2026 23:59:59 GMT", Some(0)),
        ("Mon, 07 Dec 2026 00:00:01 GMT", Some(86_400)),
        ("-1", None),
        ("+1", None),
        ("NaN", None),
        ("1.5", None),
        ("18446744073709551616", None),
        ("", None),
    ] {
        let raw = format!(
            "HTTP/1.1 429 Too Many Requests\r\nRetry-After: {value}\r\nContent-Length: 0\r\n\r\n"
        );
        assert_eq!(
            parse(raw.as_bytes()).unwrap().retry_after_seconds(now),
            expected,
            "{value}"
        );
    }
    assert_eq!(
        parse(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
            .unwrap()
            .retry_after_seconds(now),
        None
    );
    let response = parse(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: Sun, 06 Dec 2026 00:00:30 GMT\r\nContent-Length: 0\r\n\r\n").unwrap();
    assert_eq!(
        response.retry_after_seconds(now + std::time::Duration::from_millis(500)),
        Some(29)
    );
}

#[test]
fn non_http_unicode_whitespace_cannot_disguise_framing_or_backoff_values() {
    for field in [
        "Content-Length: \u{a0}0",
        "Transfer-Encoding: \u{a0}chunked",
        "Date: \u{a0}Sun, 06 Dec 2026 00:00:00 GMT",
    ] {
        assert!(
            parse(format!("HTTP/1.1 200 OK\r\n{field}\r\n\r\n").as_bytes()).is_err(),
            "{field}"
        );
    }
    let raw =
        "HTTP/1.1 429 Too Many Requests\r\nRetry-After: \u{a0}10\r\nContent-Length: 0\r\n\r\n";
    assert_eq!(
        parse(raw.as_bytes())
            .unwrap()
            .retry_after_seconds(std::time::SystemTime::UNIX_EPOCH),
        None
    );
}

#[test]
fn connect_interim_responses_are_bounded_and_never_consume_tunnel_bytes() {
    let raw = b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 201 Connection Established\r\nContent-Length: 999\r\n\r\nTLS bytes";
    let mut reader = Cursor::new(raw);
    assert_eq!(read_connect_response(&mut reader).unwrap(), 201);
    assert_eq!(&raw[reader.position() as usize..], b"TLS bytes");
    assert!(
        read_connect_response(&mut Cursor::new(
            b"HTTP/1.1 101 Switching Protocols\r\n\r\n"
        ))
        .is_err()
    );
    let raw = "HTTP/1.1 100 Continue\r\n\r\n".repeat(1500);
    assert!(read_connect_response(&mut Cursor::new(raw)).is_err());
}

#[test]
fn caller_body_limit_applies_before_all_body_framing_allocations() {
    use fp_core::http::read_response_limited;
    use std::io::Cursor;
    for raw in [
        b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n12345".as_slice(),
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\n12345\r\n0\r\n\r\n".as_slice(),
        b"HTTP/1.1 200 OK\r\n\r\n12345".as_slice(),
    ] {
        assert!(read_response_limited(&mut Cursor::new(raw), false, 4).is_err());
        assert_eq!(
            read_response_limited(&mut Cursor::new(raw), false, 5)
                .unwrap()
                .body
                .as_slice(),
            b"12345"
        );
    }
    assert!(read_response_limited(&mut Cursor::new(b""), false, usize::MAX).is_err());
    assert_eq!(
        read_response_limited(
            &mut Cursor::new(b"HTTP/1.1 200 OK\r\nContent-Length: 10000\r\n\r\n"),
            true,
            4
        )
        .unwrap()
        .body
        .len(),
        0
    );
}
