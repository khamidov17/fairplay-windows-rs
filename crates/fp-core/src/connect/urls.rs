use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::Value;
use url::Url;

use crate::crypto::is_safe_token;

pub const MAX_URL_LENGTH: usize = 2048;
pub const MAX_CHALLENGE_LENGTH: usize = 2048;

pub fn web_url(raw: &str) -> Option<Url> {
    if raw.len() > MAX_URL_LENGTH
        || raw
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || raw
            .split("://")
            .nth(1)?
            .split(['/', '?', '#'])
            .next()?
            .contains('@')
        || url.port() == Some(0)
    {
        return None;
    }
    Some(url)
}

pub fn origin(url: &Url) -> Option<String> {
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return None;
    }
    Some(url.origin().ascii_serialization())
}

pub fn challenge_header(value: &str) -> Option<&str> {
    let value = value.trim_matches([' ', '\t']);
    let parts: Vec<_> = value.split('.').collect();
    if value.len() > MAX_CHALLENGE_LENGTH
        || parts.len() != 3
        || parts[0] != "fpx1"
        || parts[1].is_empty()
        || !parts[1]
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        || parts[2].len() != 64
        || !parts[2]
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        return None;
    }
    Some(value)
}

pub fn challenge_origin_matches(challenge: &str, response: &Url) -> bool {
    let Some(header) = challenge_header(challenge) else {
        return false;
    };
    let Some(payload) = header
        .split('.')
        .nth(1)
        .and_then(|p| URL_SAFE_NO_PAD.decode(p).ok())
    else {
        return false;
    };
    let Ok(json) = serde_json::from_slice::<Value>(&payload) else {
        return false;
    };
    let Some(origin_url) = json.get("o").and_then(Value::as_str).and_then(web_url) else {
        return false;
    };
    origin_url.path() == "/"
        && origin_url.query().is_none()
        && origin_url.fragment().is_none()
        && origin(&origin_url) == origin(response)
}

pub fn fairplay_link_target(raw: &str) -> Option<Url> {
    if raw.len() > 4096
        || raw
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return None;
    }
    let link = Url::parse(raw).ok()?;
    if link.scheme() != "fairplay"
        || !link.host_str()?.eq_ignore_ascii_case("open")
        || !link.username().is_empty()
        || link.password().is_some()
        || link.port().is_some()
        || link.fragment().is_some()
        || raw
            .split("://")
            .nth(1)?
            .split(['/', '?', '#'])
            .next()?
            .contains('@')
    {
        return None;
    }
    let targets: Vec<_> = link
        .query()?
        .split('&')
        .filter_map(|field| {
            let (key, value) = field.split_once('=').unwrap_or((field, ""));
            (percent_decode(key) == "url").then(|| percent_decode(value))
        })
        .collect();
    if targets.len() != 1 {
        return None;
    }
    let target = web_url(&targets[0])?;
    target.fragment().is_none().then_some(target)
}

pub fn ticket_accepted(ticket: &Url, page: &Url) -> bool {
    origin(ticket).is_some()
        && origin(ticket) == origin(page)
        && ticket.username().is_empty()
        && ticket.password().is_none()
        && ticket.fragment().is_none()
}

pub fn ticket_address(
    page: &Url,
    challenge: Option<&str>,
    ticket: Option<&str>,
    fallback: Option<&str>,
) -> Option<Url> {
    if let (Some(challenge), Some(ticket)) = (challenge, ticket)
        && is_safe_token(ticket, 8, 512)
        && challenge_origin_matches(challenge, page)
        && page.username().is_empty()
        && page.password().is_none()
    {
        let mut result = page.clone();
        result.set_fragment(None);
        let mut fields: Vec<String> = page
            .query()
            .unwrap_or("")
            .split('&')
            .filter(|field| !field.is_empty())
            .filter(|field| {
                let name = field.split('=').next().unwrap_or("");
                let decoded = percent_decode(name);
                decoded != "fp_ticket"
            })
            .map(str::to_owned)
            .collect();
        fields.push(format!("fp_ticket={ticket}"));
        result.set_query(Some(&fields.join("&")));
        if ticket_accepted(&result, page) {
            return Some(result);
        }
    }
    let ticket = web_url(fallback?)?;
    ticket_accepted(&ticket, page).then_some(ticket)
}

fn percent_decode(input: &str) -> String {
    let mut bytes = Vec::with_capacity(input.len());
    let mut iter = input.as_bytes().iter().copied();
    while let Some(c) = iter.next() {
        if c == b'%' {
            let a = iter.next();
            let b = iter.next();
            if let (Some(a), Some(b)) = (a, b)
                && let (Some(a), Some(b)) = ((a as char).to_digit(16), (b as char).to_digit(16))
            {
                bytes.push((a * 16 + b) as u8);
                continue;
            }
            return input.to_owned();
        }
        bytes.push(c);
    }
    String::from_utf8(bytes).unwrap_or_else(|_| input.to_owned())
}
