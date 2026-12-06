//! Small URL and text helpers shared by the policies. They mirror what the C# code gets from `System.Uri`.

use url::Url;

/// Parses an absolute URL the way the C# policies use `Uri.TryCreate(value, UriKind.Absolute, ...)`, but
/// fails closed on spellings the WHATWG parser would silently repair: control characters, whitespace and
/// backslashes anywhere in the text, and user info (`user@`, `:@`) in the authority. Every policy in this
/// crate refuses user info, so refusing it at the parser loses nothing.
pub(crate) fn parse_url(raw: &str) -> Option<Url> {
    if raw.is_empty()
        || raw
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return None;
    }
    if authority_has_user_info(raw) {
        return None;
    }
    Url::parse(raw).ok()
}

fn authority_has_user_info(raw: &str) -> bool {
    let Some(rest) = raw.split_once("://").map(|(_, rest)| rest) else {
        return false;
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    rest[..end].contains('@')
}

pub(crate) fn has_user_info(url: &Url) -> bool {
    !url.username().is_empty() || url.password().is_some()
}

/// `Uri.IdnHost`: the ASCII (punycode) host, without the brackets of an IPv6 literal.
pub(crate) fn idn_host(url: &Url) -> String {
    let host = url.host_str().unwrap_or("");
    host.strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host)
        .to_owned()
}

/// `Uri.Port`: the explicit port, or the scheme default.
pub(crate) fn port(url: &Url) -> Option<u16> {
    url.port_or_known_default()
}

/// `Uri.UnescapeDataString`: `%XX` sequences are decoded as UTF-8; a sequence that is not valid stays as written.
pub(crate) fn unescape(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push(h * 16 + l);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// The path of a URL as the policies compare it: percent-decoded.
pub(crate) fn decoded_path(url: &Url) -> String {
    unescape(url.path())
}

/// A plain lowercase ASCII DNS name with at least two labels and no punycode label.
pub(crate) fn is_plain_host(h: &str) -> bool {
    if h.is_empty() || h.len() > 253 {
        return false;
    }
    if !h
        .bytes()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-' || c == b'.')
    {
        return false;
    }
    let labels: Vec<&str> = h.split('.').collect();
    labels.len() >= 2
        && labels.iter().all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && !l.starts_with("xn--")
        })
}

/// Cuts a string to at most `max` UTF-16 code units, never inside a character (what C# `text[..max]` keeps).
pub(crate) fn truncate_utf16(text: &str, max: usize) -> String {
    let mut units = 0;
    let mut out = String::new();
    for c in text.chars() {
        units += c.len_utf16();
        if units > max {
            break;
        }
        out.push(c);
    }
    out
}

pub(crate) fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `https://` check without parsing, ASCII case-insensitive.
pub(crate) fn starts_with_ignore_case(text: &str, prefix: &str) -> bool {
    text.len() >= prefix.len()
        && text.is_char_boundary(prefix.len())
        && text[..prefix.len()].eq_ignore_ascii_case(prefix)
}

/// Host, port and decoded path of a plain https URL: lowercase ASCII DNS host with no punycode label, no
/// hidden separator in the raw path (%2f, %5c, %00, backslash, "//") and no dot segment after decoding.
pub(crate) struct StrictParts {
    pub host: String,
    pub port: u16,
    pub path: String,
}

pub(crate) fn strict_https_parts(url: &str) -> Option<StrictParts> {
    let u = parse_url(url)?;
    if u.scheme() != "https" {
        return None;
    }
    let host = u.host_str()?.to_lowercase();
    if !is_plain_host(&host) {
        return None;
    }
    let raw = u.path().to_lowercase();
    if raw.contains("%2f")
        || raw.contains("%5c")
        || raw.contains("%00")
        || raw.contains('\\')
        || raw.contains("//")
    {
        return None;
    }
    let decoded = decoded_path(&u);
    if decoded.split('/').any(|s| s == ".." || s == ".") {
        return None;
    }
    Some(StrictParts {
        host,
        port: port(&u)?,
        path: if decoded.is_empty() {
            "/".to_owned()
        } else {
            decoded
        },
    })
}
