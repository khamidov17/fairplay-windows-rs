//! Typed addresses (UrlNormalizer.cs, Punycode): what the address bar accepts and how it is
//! normalised. The rules are the Mac app's: https unless typed otherwise, plain http only when typed
//! on purpose or for a loopback host, never credentials, IDN shown as punycode.

use icu_normalizer::ComposingNormalizerBorrowed;
use std::net::Ipv6Addr;
use url::Url;

pub const MAX_ADDRESS_BYTES: usize = 2048;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UrlProblem {
    Empty,
    HasSpaces,
    TooLong,
    UnsupportedScheme(String),
    HasCredentials,
    BadHost,
    BadPort,
}

impl UrlProblem {
    /// The student-facing text, identical to the Mac app's.
    pub fn message(&self) -> String {
        match self {
            Self::Empty => "Type a website address or an exam code.".to_owned(),
            Self::HasSpaces => {
                "Addresses cannot contain spaces. Type a site such as example.com.".to_owned()
            }
            Self::TooLong => "That address is too long.".to_owned(),
            Self::UnsupportedScheme(s) => {
                format!("Only web pages (http or https) can be opened. \"{s}:\" is not supported.")
            }
            Self::HasCredentials => {
                "Addresses with a name or password in front of the host are not accepted."
                    .to_owned()
            }
            Self::BadHost => "That does not look like a website address.".to_owned(),
            Self::BadPort => "The port number must be between 1 and 65535.".to_owned(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NormalizedUrl {
    pub url: Url,
    pub text: String,
    pub host: String,
    pub upgraded_to_https: bool,
}

pub type UrlResult = Result<NormalizedUrl, UrlProblem>;

fn is_scheme_token(t: &str) -> bool {
    let mut chars = t.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() => {}
        _ => return false,
    }
    t.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

fn starts_with_port(s: &str) -> bool {
    let n = s.bytes().take_while(u8::is_ascii_digit).count();
    if n == 0 {
        return false;
    }
    n == s.len() || matches!(s.as_bytes()[n], b'/' | b'?' | b'#')
}

pub fn normalize(raw: &str) -> UrlResult {
    let s = raw.trim();
    if s.is_empty() {
        return Err(UrlProblem::Empty);
    }
    if s.len() > MAX_ADDRESS_BYTES {
        return Err(UrlProblem::TooLong);
    }
    if s.chars().any(char::is_whitespace) {
        return Err(UrlProblem::HasSpaces);
    }
    if s.chars().any(|c| (c as u32) < 0x20 || c as u32 == 0x7f) {
        return Err(UrlProblem::BadHost);
    }
    if s.contains('\\') {
        return Err(UrlProblem::BadHost);
    }

    let mut scheme: Option<String> = None;
    let mut rest = s;
    if let Some(stripped) = s.strip_prefix("//") {
        rest = stripped;
    } else if let Some(r) = s.find("://").filter(|&r| is_scheme_token(&s[..r])) {
        scheme = Some(s[..r].to_ascii_lowercase());
        rest = &s[r + 3..];
    } else if let Some(c) = s.find(':').filter(|&c| is_scheme_token(&s[..c])) {
        let after = &s[c + 1..];
        if starts_with_port(after) || s[..c].contains('.') {
            rest = s; // host:port, no scheme
        } else {
            let sch = s[..c].to_ascii_lowercase();
            if sch == "http" || sch == "https" {
                return Err(UrlProblem::BadHost);
            }
            return Err(UrlProblem::UnsupportedScheme(sch));
        }
    }
    if let Some(sch) = &scheme
        && sch != "http"
        && sch != "https"
    {
        return Err(UrlProblem::UnsupportedScheme(sch.clone()));
    }

    let end_idx = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end_idx];
    let tail = &rest[end_idx..];
    if authority.is_empty() {
        return Err(UrlProblem::BadHost);
    }
    if authority.contains('@') {
        return Err(UrlProblem::HasCredentials);
    }

    let host_part: String;
    let mut port_part: Option<String> = None;
    if let Some(inner) = authority.strip_prefix('[') {
        let close = inner.find(']').ok_or(UrlProblem::BadHost)?;
        let h = &inner[..close];
        let after = &inner[close + 1..];
        if !after.is_empty() {
            let p = after.strip_prefix(':').ok_or(UrlProblem::BadHost)?;
            port_part = Some(p.to_owned());
        }
        if !is_ipv6(h) {
            return Err(UrlProblem::BadHost);
        }
        host_part = h.to_ascii_lowercase();
    } else {
        let colons = authority.bytes().filter(|&b| b == b':').count();
        if colons > 1 {
            return Err(UrlProblem::BadHost);
        }
        let h = if colons == 1 {
            let i = authority.find(':').expect("one colon");
            port_part = Some(authority[i + 1..].to_owned());
            &authority[..i]
        } else {
            authority
        };
        host_part = canonical_host(h, scheme.is_some()).ok_or(UrlProblem::BadHost)?;
    }
    if let Some(p) = &port_part {
        let n = if p.is_empty() || p.len() > 5 || !p.bytes().all(|b| b.is_ascii_digit()) {
            None
        } else {
            p.parse::<u32>().ok().filter(|n| (1..=65535).contains(n))
        };
        port_part = Some(n.ok_or(UrlProblem::BadPort)?.to_string());
    }

    let loopback = is_loopback(&host_part);
    let final_scheme = match scheme.as_deref() {
        None => {
            if loopback {
                "http"
            } else {
                "https"
            }
        }
        Some("http") => "http", // typed on purpose: kept (a campus site may be plain http)
        Some(_) => "https",
    };
    let host_for_url = if host_part.contains(':') {
        format!("[{host_part}]")
    } else {
        host_part.clone()
    };
    let mut encoded_tail = encode_tail(tail);
    if !encoded_tail.is_empty() && !encoded_tail.starts_with('/') {
        encoded_tail.insert(0, '/');
    }
    let text = format!(
        "{final_scheme}://{host_for_url}{}{}",
        port_part.map(|p| format!(":{p}")).unwrap_or_default(),
        if encoded_tail.is_empty() {
            "/"
        } else {
            &encoded_tail
        }
    );
    let url = Url::parse(&text).map_err(|_| UrlProblem::BadHost)?;
    if url.host_str().is_none_or(str::is_empty) {
        return Err(UrlProblem::BadHost);
    }
    Ok(NormalizedUrl {
        url,
        text,
        host: host_part,
        upgraded_to_https: false,
    })
}

const TAIL_ALLOWED: &str = "-._~:/?#[]@!$&'()*+,;=%";

fn encode_tail(tail: &str) -> String {
    let mut out = String::with_capacity(tail.len());
    for b in tail.bytes() {
        let c = b as char;
        if b < 0x80 && (c.is_ascii_alphanumeric() || TAIL_ALLOWED.contains(c)) {
            out.push(c);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn is_loopback(host: &str) -> bool {
    let h = host.to_lowercase();
    if h == "localhost" || h.ends_with(".localhost") || h == "::1" {
        return true;
    }
    is_ipv4(&h) && h.starts_with("127.")
}

pub fn is_ipv4(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    if parts.len() != 4 {
        return false;
    }
    parts.iter().all(|p| {
        (1..=3).contains(&p.len())
            && p.bytes().all(|b| b.is_ascii_digit())
            && !(p.len() > 1 && p.starts_with('0'))
            && p.parse::<u32>().is_ok_and(|n| n <= 255)
    })
}

pub fn is_ipv6(s: &str) -> bool {
    if s.is_empty() || s.len() > 45 || !s.contains(':') {
        return false;
    }
    if !s
        .chars()
        .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.')
    {
        return false;
    }
    if s.parse::<Ipv6Addr>().is_err() {
        return false;
    }
    let tail = &s[s.rfind(':').expect("has colon") + 1..];
    !tail.contains('.') || is_ipv4(tail)
}

/// Lower case, NFC, ideographic full stops as dots, IDN labels as punycode. None for anything that
/// is not a host (a bare word needs an explicit scheme: `allow_single_label`).
pub fn canonical_host(input: &str, allow_single_label: bool) -> Option<String> {
    let composed = ComposingNormalizerBorrowed::new_nfc()
        .normalize(input)
        .to_lowercase();
    let mut h = composed;
    for dot in ["\u{3002}", "\u{FF0E}", "\u{FF61}"] {
        h = h.replace(dot, ".");
    }
    if h.ends_with('.') {
        h.pop();
    }
    if h.is_empty() || h.len() > 253 * 4 {
        return None;
    }
    if h.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return is_ipv4(&h).then_some(h);
    }
    let mut labels = Vec::new();
    for lab in h.split('.') {
        if lab.is_empty() {
            return None;
        }
        let l = if lab.is_ascii() {
            lab.to_owned()
        } else {
            format!("xn--{}", punycode_encode(lab)?)
        };
        if l.len() > 63
            || l.starts_with('-')
            || l.ends_with('-')
            || !l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            return None;
        }
        labels.push(l);
    }
    // A bare word is a search, not an address; with an explicit http:// or https:// a single label
    // (an intranet host such as http://exam) is fine.
    if labels.len() == 1 && labels[0] != "localhost" && !allow_single_label {
        return None;
    }
    if labels.last()?.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let output = labels.join(".");
    (output.len() <= 253).then_some(output)
}

/// RFC 3492 encoding of one label (without the `xn--` prefix). None on arithmetic overflow.
pub fn punycode_encode(label: &str) -> Option<String> {
    const BASE: i64 = 36;
    const T_MIN: i64 = 1;
    const T_MAX: i64 = 26;
    const SKEW: i64 = 38;
    const DAMP: i64 = 700;
    let input: Vec<i64> = label.chars().map(|c| i64::from(c as u32)).collect();
    let mut output = String::new();
    for &c in &input {
        if c < 128 {
            output.push(c as u8 as char);
        }
    }
    let basic = output.len() as i64;
    let mut h = basic;
    if basic > 0 {
        output.push('-');
    }
    let digit = |d: i64| -> char {
        if d < 26 {
            (d + 97) as u8 as char
        } else {
            (d - 26 + 48) as u8 as char
        }
    };
    let adapt = |mut d: i64, num: i64, first: bool| -> i64 {
        d = if first { d / DAMP } else { d / 2 };
        d += d / num;
        let mut k = 0;
        while d > ((BASE - T_MIN) * T_MAX) / 2 {
            d /= BASE - T_MIN;
            k += BASE;
        }
        k + (BASE - T_MIN + 1) * d / (d + SKEW)
    };
    let mut n: i64 = 128;
    let mut delta: i64 = 0;
    let mut bias: i64 = 72;
    while (h as usize) < input.len() {
        let m = input.iter().copied().filter(|&c| c >= n).min()?;
        delta = delta.checked_add((m - n).checked_mul(h + 1)?)?;
        n = m;
        for &c in &input {
            if c < n {
                delta = delta.checked_add(1)?;
            }
            if c == n {
                let mut q = delta;
                let mut k = BASE;
                loop {
                    let t = if k <= bias {
                        T_MIN
                    } else if k >= bias + T_MAX {
                        T_MAX
                    } else {
                        k - bias
                    };
                    if q < t {
                        break;
                    }
                    output.push(digit(t + (q - t) % (BASE - t)));
                    q = (q - t) / (BASE - t);
                    k += BASE;
                }
                output.push(digit(q));
                bias = adapt(delta, h + 1, h == basic);
                delta = 0;
                h += 1;
            }
        }
        delta = delta.checked_add(1)?;
        n = n.checked_add(1)?;
    }
    Some(output)
}
