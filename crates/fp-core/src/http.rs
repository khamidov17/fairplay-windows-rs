use crate::config::{ConfigError, ServerAddress};
use crate::transport_policy::MAX_RESPONSE_BYTES;
use std::io::{self, BufRead, Read};
use std::time::{Instant, SystemTime};
use zeroize::Zeroizing;

pub const MAX_HEADER_BYTES: usize = 32_768;
pub const MAX_REQUEST_BODY_BYTES: usize = 1_048_576;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Head,
    Post,
    Put,
    Patch,
    Delete,
}

impl Method {
    fn wire(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Head => "HEAD",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
        }
    }
}

pub struct ApiRequest {
    pub method: Method,
    pub endpoint: String,
    pub bearer: Zeroizing<String>,
    pub session: Zeroizing<String>,
    pub version: String,
    pub extra_headers: Vec<(String, Zeroizing<String>)>,
    pub body: Zeroizing<Vec<u8>>,
}

impl ApiRequest {
    pub fn new(method: Method, endpoint: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            method,
            endpoint: endpoint.into(),
            bearer: Zeroizing::new(String::new()),
            session: Zeroizing::new(String::new()),
            version: version.into(),
            extra_headers: Vec::new(),
            body: Zeroizing::new(Vec::new()),
        }
    }

    pub fn encode(&self, server: &ServerAddress) -> Result<Zeroizing<Vec<u8>>, ConfigError> {
        let url = server.request_url(&self.endpoint)?;
        if self.body.len() > MAX_REQUEST_BODY_BYTES || self.extra_headers.len() > 32 {
            return Err(ConfigError::RequestTarget);
        }
        let mut target = url.path().to_owned();
        if let Some(query) = url.query() {
            target.push('?');
            target.push_str(query);
        }
        let mut host = url.host_str().ok_or(ConfigError::RequestTarget)?.to_owned();
        if let Some(port) = url.port() {
            host.push_str(&format!(":{port}"));
        }
        let mut wire = Zeroizing::new(format!(
            "{} {target} HTTP/1.1\r\nHost: {host}\r\nAccept: application/json\r\nAccept-Encoding: identity\r\nConnection: close\r\nX-FairPlay-Platform: windows\r\n",
            self.method.wire()
        ));
        append_header(&mut wire, "X-FairPlay-Version", &self.version)?;
        if !self.bearer.is_empty() {
            validate_value(&self.bearer)?;
            wire.push_str("Authorization: Bearer ");
            wire.push_str(&self.bearer);
            wire.push_str("\r\n");
        }
        if !self.session.is_empty() {
            append_header(&mut wire, "X-FairPlay-Session", &self.session)?;
        }
        let mut names = Vec::new();
        for (name, value) in &self.extra_headers {
            if name.len() > 64 {
                return Err(ConfigError::RequestTarget);
            }
            let lower = name.to_ascii_lowercase();
            if !matches!(
                lower.as_str(),
                "x-fairplay-device" | "x-fairplay-beat" | "if-none-match"
            ) || names.contains(&lower)
            {
                return Err(ConfigError::RequestTarget);
            }
            names.push(lower);
            append_header(&mut wire, name, value)?;
        }
        if !self.body.is_empty() {
            wire.push_str("Content-Type: application/json\r\n");
        }
        wire.push_str(&format!("Content-Length: {}\r\n\r\n", self.body.len()));
        if wire.len() > MAX_HEADER_BYTES {
            return Err(ConfigError::RequestTarget);
        }
        let mut bytes = Zeroizing::new(wire.as_bytes().to_vec());
        bytes.extend_from_slice(&self.body);
        Ok(bytes)
    }
}

fn validate_value(value: &str) -> Result<(), ConfigError> {
    if value.len() > 8192 || !value.bytes().all(|byte| (0x20..=0x7e).contains(&byte)) {
        Err(ConfigError::RequestTarget)
    } else {
        Ok(())
    }
}

fn append_header(wire: &mut String, name: &str, value: &str) -> Result<(), ConfigError> {
    validate_value(value)?;
    wire.push_str(name);
    wire.push_str(": ");
    wire.push_str(value);
    wire.push_str("\r\n");
    Ok(())
}

pub struct ApiResponse {
    pub status: u16,
    pub body: Zeroizing<Vec<u8>>,
    pub date: Option<SystemTime>,
    pub received_tick: Instant,
    pub received_local_time: SystemTime,
    pub retry_after: Option<String>,
    pub etag: Option<String>,
}

impl ApiResponse {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn json(&self) -> Option<serde_json::Value> {
        serde_json::from_slice(&self.body).ok()
    }

    pub fn retry_after_seconds(&self, now: SystemTime) -> Option<u32> {
        let value = self.retry_after.as_deref()?;
        if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
            return value
                .parse::<u64>()
                .ok()
                .map(|seconds| seconds.min(86_400) as u32);
        }
        let at = httpdate::parse_http_date(value).ok()?;
        Some(
            at.duration_since(now)
                .unwrap_or_default()
                .as_secs()
                .min(86_400) as u32,
        )
    }
}

pub fn read_response(reader: &mut impl BufRead, head: bool) -> io::Result<ApiResponse> {
    read_response_limited(reader, head, MAX_RESPONSE_BYTES)
}

pub fn read_response_limited(
    reader: &mut impl BufRead,
    head: bool,
    maximum_body: usize,
) -> io::Result<ApiResponse> {
    if maximum_body > MAX_RESPONSE_BYTES {
        return Err(invalid());
    }
    let mut total_headers = 0;
    let (status, headers) = loop {
        let raw = read_header_block(reader, &mut total_headers)?;
        let (status, headers) = parse_headers(&raw)?;
        if (100..200).contains(&status) {
            if status == 101 {
                return Err(invalid());
            }
            continue;
        }
        break (status, headers);
    };
    let received_tick = Instant::now();
    let received_local_time = SystemTime::now();
    let mut length = None;
    let mut chunked = false;
    let mut date = None;
    let mut retry_after = None;
    let mut etag = None;
    for (name, value) in &headers {
        match name.as_str() {
            "content-length" => {
                if length.is_some()
                    || value.is_empty()
                    || !value.bytes().all(|b| b.is_ascii_digit())
                {
                    return Err(invalid());
                }
                let count: usize = value.parse().map_err(|_| invalid())?;
                if !head && status != 304 && count > maximum_body {
                    return Err(invalid());
                }
                length = Some(count);
            }
            "transfer-encoding" => {
                if chunked || !value.eq_ignore_ascii_case("chunked") {
                    return Err(invalid());
                }
                chunked = true;
            }
            "content-encoding" if !value.eq_ignore_ascii_case("identity") => return Err(invalid()),
            "date" => {
                if date.is_some() {
                    return Err(invalid());
                }
                date = Some(httpdate::parse_http_date(value).map_err(|_| invalid())?);
            }
            "retry-after" => set_once(&mut retry_after, value)?,
            "etag" => set_once(&mut etag, value)?,
            _ => {}
        }
    }
    if chunked && length.is_some() || status == 204 && (chunked || length.is_some_and(|n| n != 0)) {
        return Err(invalid());
    }
    let mut body = Zeroizing::new(Vec::new());
    if !head && status != 204 && status != 304 {
        if chunked {
            read_chunked(reader, &mut body, maximum_body)?;
        } else if let Some(length) = length {
            body.resize(length, 0);
            reader.read_exact(&mut body)?;
        } else {
            reader
                .take((maximum_body + 1) as u64)
                .read_to_end(&mut body)?;
            if body.len() > maximum_body {
                return Err(invalid());
            }
        }
    }
    Ok(ApiResponse {
        status,
        body,
        date,
        received_tick,
        received_local_time,
        retry_after,
        etag,
    })
}

pub fn read_connect_response(reader: &mut impl BufRead) -> io::Result<u16> {
    let mut total = 0;
    loop {
        let raw = read_header_block(reader, &mut total)?;
        let (status, _) = parse_headers(&raw)?;
        if status == 101 {
            return Err(invalid());
        }
        if !(100..200).contains(&status) {
            return Ok(status);
        }
    }
}

/// One answer to a `CONNECT`: the status, every `Proxy-Authenticate` challenge and whether the
/// connection is still usable for another request (its body was small and fully consumed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectReply {
    pub status: u16,
    pub challenges: Vec<String>,
    pub reusable: bool,
}

const MAX_CHALLENGE_BODY: usize = 8192;

/// Like [`read_connect_response`], but keeps the proxy's challenges and drains a small `407` body so
/// a connection-bound scheme (NTLM, Negotiate) can continue on the same connection.
pub fn read_connect_reply(reader: &mut impl BufRead) -> io::Result<ConnectReply> {
    let mut total = 0;
    loop {
        let raw = read_header_block(reader, &mut total)?;
        let (status, headers) = parse_headers(&raw)?;
        if status == 101 {
            return Err(invalid());
        }
        if (100..200).contains(&status) {
            continue;
        }
        let challenges = headers
            .iter()
            .filter(|(name, _)| name == "proxy-authenticate")
            .map(|(_, value)| value.clone())
            .collect();
        let mut reusable = status == 407;
        if reusable {
            let mut length = None;
            for (name, value) in &headers {
                match name.as_str() {
                    "transfer-encoding" => reusable = false,
                    "connection" | "proxy-connection"
                        if value.to_ascii_lowercase().contains("close") =>
                    {
                        reusable = false;
                    }
                    "content-length" => {
                        if length.is_some() {
                            return Err(invalid());
                        }
                        length = Some(value.parse::<usize>().map_err(|_| invalid())?);
                    }
                    _ => {}
                }
            }
            match length {
                Some(length) if reusable && length <= MAX_CHALLENGE_BODY => {
                    let mut body = vec![0; length];
                    reader.read_exact(&mut body)?;
                }
                _ => reusable = false,
            }
        }
        return Ok(ConnectReply {
            status,
            challenges,
            reusable,
        });
    }
}

fn set_once(slot: &mut Option<String>, value: &str) -> io::Result<()> {
    if slot.is_some() {
        return Err(invalid());
    }
    *slot = Some(value.to_owned());
    Ok(())
}

fn parse_headers(raw: &[u8]) -> io::Result<(u16, Vec<(String, String)>)> {
    let mut slots = [httparse::EMPTY_HEADER; 64];
    let mut response = httparse::Response::new(&mut slots);
    if response.parse(raw).map_err(|_| invalid())? != httparse::Status::Complete(raw.len()) {
        return Err(invalid());
    }
    let status = response.code.ok_or_else(invalid)?;
    if !(100..600).contains(&status) {
        return Err(invalid());
    }
    let mut headers = Vec::with_capacity(response.headers.len());
    for header in response.headers {
        let value = std::str::from_utf8(header.value).map_err(|_| invalid())?;
        if value.bytes().any(|b| b < 0x20 && b != b'\t' || b == 0x7f) {
            return Err(invalid());
        }
        headers.push((
            header.name.to_ascii_lowercase(),
            value.trim_matches([' ', '\t']).to_owned(),
        ));
    }
    Ok((status, headers))
}

fn read_header_block(reader: &mut impl BufRead, total: &mut usize) -> io::Result<Vec<u8>> {
    let mut raw = Vec::new();
    loop {
        let line = read_line(reader, total)?;
        let done = line == b"\r\n";
        raw.extend_from_slice(&line);
        if done {
            return Ok(raw);
        }
    }
}

fn read_line(reader: &mut impl BufRead, total: &mut usize) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let take = available
            .iter()
            .position(|&b| b == b'\n')
            .map_or(available.len(), |n| n + 1);
        *total = total.checked_add(take).ok_or_else(invalid)?;
        if *total > MAX_HEADER_BYTES {
            return Err(invalid());
        }
        line.extend_from_slice(&available[..take]);
        reader.consume(take);
        if line.ends_with(b"\n") {
            if !line.ends_with(b"\r\n") {
                return Err(invalid());
            }
            return Ok(line);
        }
    }
}

fn read_chunked(
    reader: &mut impl BufRead,
    body: &mut Vec<u8>,
    maximum_body: usize,
) -> io::Result<()> {
    let mut metadata = 0;
    loop {
        let line = read_line(reader, &mut metadata)?;
        let mut parts = line[..line.len() - 2].split(|&byte| byte == b';');
        let size = parts.next().ok_or_else(invalid)?;
        for extension in parts {
            let mut fields = extension.splitn(2, |&byte| byte == b'=');
            if !http_token(fields.next().ok_or_else(invalid)?)
                || fields.next().is_some_and(|value| !http_token(value))
            {
                return Err(invalid());
            }
        }
        if size.is_empty() || size.len() > 16 || !size.iter().all(u8::is_ascii_hexdigit) {
            return Err(invalid());
        }
        let size = usize::from_str_radix(std::str::from_utf8(size).map_err(|_| invalid())?, 16)
            .map_err(|_| invalid())?;
        if size == 0 {
            loop {
                let trailer = read_line(reader, &mut metadata)?;
                if trailer == b"\r\n" {
                    return Ok(());
                }
                let field = &trailer[..trailer.len() - 2];
                let colon = field
                    .iter()
                    .position(|&byte| byte == b':')
                    .ok_or_else(invalid)?;
                if !http_token(&field[..colon])
                    || !field[colon + 1..]
                        .iter()
                        .all(|&byte| byte == b'\t' || (0x20..=0x7e).contains(&byte))
                {
                    return Err(invalid());
                }
            }
        }
        let next = body.len().checked_add(size).ok_or_else(invalid)?;
        if next > maximum_body {
            return Err(invalid());
        }
        let old = body.len();
        body.resize(next, 0);
        reader.read_exact(&mut body[old..])?;
        let mut end = [0; 2];
        reader.read_exact(&mut end)?;
        if end != *b"\r\n" {
            return Err(invalid());
        }
    }
}

fn http_token(value: &[u8]) -> bool {
    !value.is_empty()
        && value
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(byte))
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "HTTP response refused")
}
