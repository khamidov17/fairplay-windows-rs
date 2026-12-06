//! Address bar input: an address passes through, anything else becomes a web search (WebSearch.cs).

pub const ENGINE_NAME: &str = "DuckDuckGo";
pub const ENGINE_URL: &str = "https://duckduckgo.com/?q=";

/// An address is returned as typed (the address checks decide); words become a search URL.
pub fn resolve(input: &str) -> String {
    let s = input.trim();
    if s.is_empty() || looks_like_address(s) {
        return input.to_owned();
    }
    search_url(s)
}

pub fn search_url(query: &str) -> String {
    let mut out = String::from(ENGINE_URL);
    for c in query.trim().chars() {
        if c == ' ' {
            out.push('+');
        } else if c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '~') {
            out.push(c);
        } else {
            let mut buf = [0u8; 4];
            for b in c.encode_utf8(&mut buf).bytes() {
                out.push_str(&format!("%{b:02X}"));
            }
        }
    }
    out
}

fn is_int(t: &str) -> bool {
    !t.is_empty() && t.is_ascii() && t.parse::<i64>().is_ok()
}

pub fn looks_like_address(s: &str) -> bool {
    if s.chars().any(char::is_whitespace) {
        return false;
    }
    if let Some(c) = s.find(':') {
        let scheme = &s[..c];
        let after: Vec<char> = s[c + 1..].chars().collect();
        let is_token = scheme.chars().next().is_some_and(char::is_alphabetic)
            && scheme
                .chars()
                .all(|ch| ch.is_alphabetic() || ch.is_numeric() || matches!(ch, '+' | '-' | '.'));
        let digits = after.iter().take_while(|ch| ch.is_numeric()).count();
        let is_port = !after.is_empty()
            && digits > 0
            && (digits == after.len() || "/?#".contains(after[digits]));
        if is_token && !is_port && !scheme.contains('.') {
            return true;
        }
        if is_port {
            return true; // host:port
        }
    }
    if s.starts_with("//") || s.starts_with('[') {
        return true;
    }
    let host_end = s.find(['/', '?', '#']).unwrap_or(s.len());
    let host = s[..host_end].to_lowercase();
    if host == "localhost" {
        return true;
    }
    if s[host_end..].starts_with('/') && host.contains('.') {
        return true;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 || labels.iter().any(|l| l.is_empty()) {
        return false;
    }
    if labels.len() == 4 && labels.iter().all(|l| is_int(l)) {
        return true; // IPv4
    }
    let tld = labels[labels.len() - 1];
    tld.chars().count() >= 2
        && tld
            .chars()
            .all(|c| c.is_alphabetic() || c.is_numeric() || c == '-')
        && tld.chars().any(char::is_alphabetic)
}
