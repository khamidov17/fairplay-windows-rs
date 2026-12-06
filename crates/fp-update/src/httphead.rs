//! HTTP/1.1 pieces of the package download that do not depend on Windows: the request text, the response head
//! (status, length, range, encoding) and a chunked-body reader. The Windows transport (`win::transport`) feeds
//! them from a pinned TLS stream.

use std::io::{self, BufRead, Read};
use url::Url;

pub const MAX_HEAD_BYTES: usize = 32 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Head {
    pub status: u16,
    pub content_length: Option<u64>,
    pub content_range: Option<(u64, u64, u64)>,
    pub chunked: bool,
    pub location: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum HeadError {
    Malformed,
    /// Content-Encoding other than identity, duplicate framing headers, upgrade, ...
    Refused,
}

/// The GET request. `start > 0` adds `Range: bytes=<start>-`. Only origin-form targets on the URL's own host.
pub fn build_get(url: &Url, start: u64) -> Option<String> {
    let host = url.host_str()?;
    let mut host_header = host.to_owned();
    if host.contains(':') && !host.starts_with('[') {
        host_header = format!("[{host}]");
    }
    if let Some(port) = url.port() {
        host_header.push_str(&format!(":{port}"));
    }
    let mut target = url.path().to_owned();
    if let Some(query) = url.query() {
        target.push('?');
        target.push_str(query);
    }
    if target.is_empty()
        || !target.starts_with('/')
        || target.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let mut text = format!(
        "GET {target} HTTP/1.1\r\nHost: {host_header}\r\nAccept: */*\r\nAccept-Encoding: identity\r\nConnection: close\r\nUser-Agent: FairPlay-Updater\r\n"
    );
    if start > 0 {
        text.push_str(&format!("Range: bytes={start}-\r\n"));
    }
    text.push_str("\r\n");
    Some(text)
}

fn parse_range(value: &str) -> Option<(u64, u64, u64)> {
    let rest = value.trim().strip_prefix("bytes ")?;
    let (span, total) = rest.split_once('/')?;
    let (start, end) = span.split_once('-')?;
    let digits = |s: &str| {
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse::<u64>().ok())
            .flatten()
    };
    let (start, end, total) = (digits(start)?, digits(end)?, digits(total)?);
    (start <= end && end < total).then_some((start, end, total))
}

/// Parse one complete head (`\r\n\r\n`-terminated). 1xx heads are the caller's business (skip them).
pub fn parse_head(raw: &[u8]) -> Result<Head, HeadError> {
    let mut slots = [httparse::EMPTY_HEADER; 64];
    let mut response = httparse::Response::new(&mut slots);
    match response.parse(raw) {
        Ok(httparse::Status::Complete(n)) if n == raw.len() => {}
        _ => return Err(HeadError::Malformed),
    }
    let status = response.code.ok_or(HeadError::Malformed)?;
    let mut content_length = None;
    let mut content_range = None;
    let mut chunked = false;
    let mut location = None;
    for header in response.headers.iter() {
        let value = std::str::from_utf8(header.value)
            .map_err(|_| HeadError::Malformed)?
            .trim();
        match header.name.to_ascii_lowercase().as_str() {
            "location" => {
                if location.is_some()
                    || value.is_empty()
                    || value.len() > 8192
                    || value.bytes().any(|b| b.is_ascii_control())
                {
                    return Err(HeadError::Refused);
                }
                location = Some(value.to_owned());
            }
            "content-length" => {
                if content_length.is_some()
                    || value.is_empty()
                    || !value.bytes().all(|b| b.is_ascii_digit())
                {
                    return Err(HeadError::Refused);
                }
                content_length = Some(value.parse().map_err(|_| HeadError::Refused)?);
            }
            "content-range" => {
                if content_range.is_some() {
                    return Err(HeadError::Refused);
                }
                content_range = Some(parse_range(value).ok_or(HeadError::Refused)?);
            }
            "transfer-encoding" => {
                if chunked || !value.eq_ignore_ascii_case("chunked") {
                    return Err(HeadError::Refused);
                }
                chunked = true;
            }
            "content-encoding" if !value.eq_ignore_ascii_case("identity") => {
                return Err(HeadError::Refused);
            }
            _ => {}
        }
    }
    if chunked && content_length.is_some() {
        return Err(HeadError::Refused);
    }
    Ok(Head {
        status,
        content_length,
        content_range,
        chunked,
        location,
    })
}

/// Read a head from `reader` (byte-exact up to the blank line, at most [`MAX_HEAD_BYTES`]), skipping `1xx` heads.
pub fn read_head(reader: &mut impl BufRead) -> Result<Head, HeadError> {
    let mut total = 0;
    let mut interim = 0;
    loop {
        let mut raw = Vec::new();
        loop {
            let mut line = Vec::new();
            let n = reader
                .take(MAX_HEAD_BYTES as u64 + 1)
                .read_until(b'\n', &mut line)
                .map_err(|_| HeadError::Malformed)?;
            total += n;
            if n == 0 || total > MAX_HEAD_BYTES {
                return Err(HeadError::Malformed);
            }
            let end = line == b"\r\n";
            raw.extend_from_slice(&line);
            if end {
                break;
            }
        }
        let head = parse_head(&raw)?;
        if (100..200).contains(&head.status) {
            interim += 1;
            if head.status == 101 || interim > 8 {
                return Err(HeadError::Refused);
            }
            continue;
        }
        return Ok(head);
    }
}

/// Decodes a chunked body. Chunk-size lines are bounded; trailers are skipped.
pub struct ChunkedReader<R> {
    inner: R,
    left: u64,
    done: bool,
}

impl<R: BufRead> ChunkedReader<R> {
    pub fn new(inner: R) -> Self {
        Self {
            inner,
            left: 0,
            done: false,
        }
    }

    fn line(&mut self) -> io::Result<String> {
        let mut raw = Vec::new();
        let n = (&mut self.inner).take(80).read_until(b'\n', &mut raw)?;
        if n == 0 || !raw.ends_with(b"\r\n") {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "bad chunk line"));
        }
        raw.truncate(raw.len() - 2);
        String::from_utf8(raw)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad chunk line"))
    }
}

impl<R: BufRead> Read for ChunkedReader<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.done || out.is_empty() {
            return Ok(0);
        }
        if self.left == 0 {
            let line = self.line()?;
            let size = line.split(';').next().unwrap_or("").trim();
            if size.is_empty() || size.len() > 12 || !size.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "bad chunk size"));
            }
            self.left = u64::from_str_radix(size, 16)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad chunk size"))?;
            if self.left == 0 {
                for _ in 0..32 {
                    if self.line()?.is_empty() {
                        self.done = true;
                        return Ok(0);
                    }
                }
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "too many trailers",
                ));
            }
        }
        let want = out.len().min(self.left.min(usize::MAX as u64) as usize);
        let n = self.inner.read(&mut out[..want])?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "chunk cut short",
            ));
        }
        self.left -= n as u64;
        if self.left == 0 && !self.line()?.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "missing chunk terminator",
            ));
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn request_text_is_origin_form_with_optional_range() {
        let r = build_get(
            &u("https://dku.speakupai.uz/app/windows/releases.win.json"),
            0,
        )
        .unwrap();
        assert!(r.starts_with(
            "GET /app/windows/releases.win.json HTTP/1.1\r\nHost: dku.speakupai.uz\r\n"
        ));
        assert!(r.contains("Accept-Encoding: identity\r\n") && r.contains("Connection: close\r\n"));
        assert!(!r.contains("Range") && r.ends_with("\r\n\r\n"));
        let r = build_get(&u("http://127.0.0.1:8080/a?b=1"), 1000).unwrap();
        assert!(r.starts_with("GET /a?b=1 HTTP/1.1\r\nHost: 127.0.0.1:8080\r\n"));
        assert!(r.contains("Range: bytes=1000-\r\n"));
        // no credentials or cookies are ever sent
        assert!(
            !r.to_lowercase().contains("authorization") && !r.to_lowercase().contains("cookie")
        );
        assert!(
            build_get(&u("https://[::1]/x"), 0)
                .unwrap()
                .contains("Host: [::1]\r\n")
        );
    }

    #[test]
    fn parses_full_and_partial_heads() {
        let h = parse_head(b"HTTP/1.1 200 OK\r\nContent-Length: 123\r\nETag: x\r\n\r\n").unwrap();
        assert_eq!(
            (h.status, h.content_length, h.content_range, h.chunked),
            (200, Some(123), None, false)
        );
        let h = parse_head(b"HTTP/1.1 206 Partial Content\r\nContent-Length: 50\r\nContent-Range: bytes 50-99/100\r\n\r\n").unwrap();
        assert_eq!(h.content_range, Some((50, 99, 100)));
        let h = parse_head(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n").unwrap();
        assert!(h.chunked);
    }

    #[test]
    fn refuses_ambiguous_or_encoded_heads() {
        for bad in [
            &b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 1\r\n\r\n"[..],
            b"HTTP/1.1 200 OK\r\nContent-Length: -1\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\n\r\n",
            b"HTTP/1.1 206 X\r\nContent-Range: bytes 5-2/10\r\n\r\n",
            b"HTTP/1.1 206 X\r\nContent-Range: bytes 0-10/10\r\n\r\n",
            b"HTTP/1.1 206 X\r\nContent-Range: items 0-1/2\r\n\r\n",
        ] {
            assert_eq!(
                parse_head(bad),
                Err(HeadError::Refused),
                "{}",
                String::from_utf8_lossy(bad)
            );
        }
        assert_eq!(parse_head(b"garbage"), Err(HeadError::Malformed));
        assert!(parse_head(b"HTTP/1.1 200 OK\r\nContent-Encoding: identity\r\n\r\n").is_ok());
    }

    #[test]
    fn read_head_skips_100_continue_and_stops_exactly_at_the_body() {
        let mut c = Cursor::new(
            b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabc"
                .to_vec(),
        );
        let h = read_head(&mut c).unwrap();
        assert_eq!(h.status, 200);
        let mut rest = String::new();
        c.read_to_string(&mut rest).unwrap();
        assert_eq!(rest, "abc");
        assert_eq!(
            read_head(&mut Cursor::new(b"HTTP/1.1 101 Switching\r\n\r\n".to_vec())),
            Err(HeadError::Refused)
        );
        // a never-ending head is cut off
        let huge = [
            b"HTTP/1.1 200 OK\r\n".as_slice(),
            &vec![b'a'; MAX_HEAD_BYTES * 2],
        ]
        .concat();
        assert_eq!(read_head(&mut Cursor::new(huge)), Err(HeadError::Malformed));
        assert_eq!(
            read_head(&mut Cursor::new(Vec::new())),
            Err(HeadError::Malformed)
        );
    }

    #[test]
    fn informational_responses_share_a_count_and_byte_budget() {
        let final_head = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n";
        let interim = "HTTP/1.1 103 Early Hints\r\n\r\n";
        assert!(
            read_head(&mut Cursor::new(format!(
                "{}{final_head}",
                interim.repeat(8)
            )))
            .is_ok()
        );
        assert_eq!(
            read_head(&mut Cursor::new(format!(
                "{}{final_head}",
                interim.repeat(9)
            ))),
            Err(HeadError::Refused)
        );
        let padded = format!(
            "HTTP/1.1 103 Early Hints\r\nX-Pad: {}\r\n\r\n",
            "a".repeat(MAX_HEAD_BYTES / 2)
        );
        assert_eq!(
            read_head(&mut Cursor::new(format!("{padded}{padded}{final_head}"))),
            Err(HeadError::Malformed)
        );
    }

    #[test]
    fn decodes_chunked_bodies() {
        let body = b"4\r\nWiki\r\n5;ext=1\r\npedia\r\n0\r\nTrailer: x\r\n\r\n".to_vec();
        let mut out = String::new();
        ChunkedReader::new(Cursor::new(body))
            .read_to_string(&mut out)
            .unwrap();
        assert_eq!(out, "Wikipedia");
    }

    #[test]
    fn broken_chunked_bodies_error() {
        for bad in [
            &b"zz\r\nabc\r\n"[..],
            b"3\r\nabcXX0\r\n\r\n",
            b"10\r\nabc",
            b"\r\n",
            b"3\r\nabc\r\n",
        ] {
            let mut out = Vec::new();
            assert!(
                ChunkedReader::new(Cursor::new(bad.to_vec()))
                    .read_to_end(&mut out)
                    .is_err(),
                "{}",
                String::from_utf8_lossy(bad)
            );
        }
        let huge = format!("{}\r\n", "f".repeat(30));
        assert!(
            ChunkedReader::new(Cursor::new(huge.into_bytes()))
                .read_to_end(&mut Vec::new())
                .is_err()
        );
    }
}
