use super::shared_suffix_data::SHARED_SUFFIX_LIST;
use url::Url;

pub const MAX_ENTRIES: usize = 200;

const PUBLIC_SUFFIXES: &[&str] = &[
    "com", "net", "org", "edu", "gov", "mil", "int", "info", "biz", "io", "app", "dev", "page",
    "site", "online", "xyz", "me", "co", "ai", "cn", "uk", "us", "eu", "de", "ru", "uz", "jp",
    "co.uk", "org.uk", "ac.uk", "gov.uk", "com.cn", "net.cn", "org.cn", "edu.cn", "gov.cn",
    "ac.cn",
];
const SHARED_HOSTS: &[&str] = &[
    "github.io",
    "githubusercontent.com",
    "github.com",
    "github.dev",
    "gitlab.io",
    "gitlab.com",
    "bitbucket.io",
    "gitpod.io",
    "codesandbox.io",
    "stackblitz.io",
    "codepen.io",
    "jsfiddle.net",
    "vercel.app",
    "now.sh",
    "netlify.app",
    "netlify.com",
    "pages.dev",
    "workers.dev",
    "r2.dev",
    "trycloudflare.com",
    "web.app",
    "firebaseapp.com",
    "appspot.com",
    "herokuapp.com",
    "blogspot.com",
    "wordpress.com",
    "glitch.me",
    "replit.app",
    "replit.dev",
    "repl.co",
    "onrender.com",
    "fly.dev",
    "deno.dev",
    "streamlit.app",
    "huggingface.co",
    "hf.space",
    "pythonanywhere.com",
    "azurewebsites.net",
    "azurestaticapps.net",
    "azureedge.net",
    "cloudfront.net",
    "amazonaws.com",
    "s3.amazonaws.com",
    "wixsite.com",
    "weebly.com",
    "notion.site",
    "carrd.co",
    "surge.sh",
    "neocities.org",
    "ngrok.io",
    "ngrok-free.app",
    "loca.lt",
    "google.com",
    "googleusercontent.com",
    "sites.google.com",
    "docs.google.com",
    "translate.goog",
];
const COUNTRY_SECOND_LEVELS: &[&str] = &[
    "com", "net", "org", "edu", "gov", "mil", "ac", "co", "go", "or", "ne", "gob", "nic", "sch",
    "gv",
];

/// The exam server's own wildcard-base list (DKU OJ site lists): exact matches on the sorted list, a single
/// label, a country-code second level (`com.au`) or a Blogger domain (`blogspot.co.uk`). This is a different
/// question from [`is_shared_suffix`] (which also refuses every subdomain of a shared host), so it keeps its
/// own function; the data lives next to it in `shared_suffix_data`.
pub fn is_server_shared_suffix(suffix: &str) -> bool {
    if SHARED_SUFFIX_LIST.binary_search(&suffix).is_ok() {
        return true;
    }
    let labels: Vec<&str> = suffix.split('.').collect();
    if labels.len() < 2 {
        return true;
    }
    if labels.len() == 2 && labels[1].len() == 2 && COUNTRY_SECOND_LEVELS.contains(&labels[0]) {
        return true;
    }
    labels[0] == "blogspot"
}

pub fn is_shared_suffix(host: &str) -> bool {
    if PUBLIC_SUFFIXES.contains(&host)
        || SHARED_HOSTS
            .iter()
            .any(|suffix| host == *suffix || host.ends_with(&format!(".{suffix}")))
    {
        return true;
    }
    let labels: Vec<_> = host.split('.').collect();
    if labels.len() < 2
        || (labels.len() == 2 && labels[1].len() == 2 && COUNTRY_SECOND_LEVELS.contains(&labels[0]))
    {
        return true;
    }
    labels.iter().enumerate().any(|(i, label)| {
        let rest = &labels[i + 1..];
        *label == "blogspot"
            && (rest.len() == 1
                || (rest.len() == 2
                    && rest[1].len() == 2
                    && COUNTRY_SECOND_LEVELS.contains(&rest[0])))
    })
}

pub fn normalized_host(raw: &str) -> Option<String> {
    let lower = raw.trim_matches([' ', '\t']).to_ascii_lowercase();
    let host = lower
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(&lower);
    let host = host.strip_suffix('.').unwrap_or(host);
    if host.is_empty() || host.len() > 253 {
        return None;
    }
    if host.contains(':') {
        return (host.bytes().filter(|&c| c == b':').count() >= 2
            && host
                .bytes()
                .all(|c| c.is_ascii_hexdigit() || c == b':' || c == b'.'))
        .then(|| host.to_owned());
    }
    (host
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || b"-._".contains(&c))
        && !host.starts_with('.')
        && !host.ends_with('.')
        && !host.contains(".."))
    .then(|| host.to_owned())
}

pub fn is_ip_literal(host: &str) -> bool {
    host.contains(':')
        || host
            .rsplit('.')
            .next()
            .is_some_and(|last| !last.is_empty() && last.bytes().all(|c| c.is_ascii_digit()))
}

/// International names in an entry are converted to their ASCII (punycode) form, like .NET `IdnMapping`.
/// Entries that are already ASCII pass through unchanged; anything with a separator, control character or
/// whitespace in a Unicode name is refused.
fn idna_entry(raw: &str) -> Option<String> {
    if raw.is_ascii() {
        return Some(raw.to_owned());
    }
    let t = raw.trim();
    let (prefix, host) = match t.strip_prefix("*.") {
        Some(rest) => ("*.", rest),
        None => ("", t),
    };
    if host != host.trim()
        || host
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || "/\\@:?#[]%*".contains(c))
    {
        return None;
    }
    let url = Url::parse(&format!("https://{host}/")).ok()?;
    Some(format!("{prefix}{}", url.host_str()?))
}

pub fn normalized_entry(raw: &str) -> Option<String> {
    let converted = idna_entry(raw)?;
    let trimmed = converted.trim_matches([' ', '\t']);
    if let Some(base) = trimmed.strip_prefix("*.") {
        if base != base.trim_matches([' ', '\t']) {
            return None;
        }
        let base = normalized_host(base)?;
        return (!is_ip_literal(&base) && !is_shared_suffix(&base)).then(|| format!("*.{base}"));
    }
    let host = normalized_host(trimmed)?;
    (!is_ip_literal(&host) && host.contains('.')).then_some(host)
}

pub fn parse(raw: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for entry in raw {
        if out.len() == MAX_ENTRIES {
            break;
        }
        if let Some(normalized) = normalized_entry(entry)
            && !out.contains(&normalized)
        {
            out.push(normalized);
        }
    }
    out
}

pub fn entry_matches(host: &str, entry: &str) -> bool {
    if let Some(base) = entry.strip_prefix("*.") {
        return !is_ip_literal(host) && (host == base || host.ends_with(&format!(".{base}")));
    }
    if host == entry {
        return true;
    }
    if is_ip_literal(host) || is_ip_literal(entry) {
        return false;
    }
    host == format!("www.{entry}")
        || entry
            .strip_prefix("www.")
            .is_some_and(|bare| bare.contains('.') && bare == host)
}

pub fn host_allowed(host: &str, entries: &[String]) -> bool {
    let Some(host) = normalized_host(host) else {
        return false;
    };
    entries
        .iter()
        .filter_map(|e| normalized_entry(e))
        .any(|e| entry_matches(&host, &e))
}

pub fn frame_allowed(url: &Url, entries: &[String]) -> bool {
    if url.scheme() == "about" {
        let value = url.as_str().to_ascii_lowercase();
        return ["about:blank", "about:srcdoc"].iter().any(|page| {
            value == *page
                || value.starts_with(&format!("{page}#"))
                || value.starts_with(&format!("{page}%23"))
        });
    }
    url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && url.host_str().is_some_and(|h| host_allowed(h, entries))
}
