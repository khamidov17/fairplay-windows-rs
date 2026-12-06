use regex::{Captures, Regex};
use std::sync::LazyLock;
use time::OffsetDateTime;

pub const MAX_MESSAGE: usize = 400;
pub const MAX_LOG_BYTES: usize = 256 * 1024;
pub const LOG_FILE: &str = "fairplay-diag.log";
pub const OLD_LOG_FILE: &str = "fairplay-diag.log.old";
const MAX_INPUT: usize = 65_536;

static HOME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)[a-z]:[\\/]+users[\\/]+[^\\/\r\n]+").expect("home path pattern")
});
static URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b(?:https?|fairplay|file)://[^\s\"'<>]+"#).expect("URL pattern")
});
static HEADERS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(authorization|cookie|set-cookie)\s*:\s*[^\r\n]*").expect("header pattern")
});
static SECRETS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b(token|access[_-]?token|refresh[_-]?token|csrf(?:token)?|session(?:id)?|secret|password|passcode|pin|authorization|cookie|signature|bearer|apikey|app[-_]?key|nonce)\b[\"']?(?:\s*[=:]\s*|\s+)(?:\"[^\"]*\"|'[^']*'|[^\s,;}]+)"#).expect("secret pattern")
});
static INPUT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b(input|typed|answers?|text|value|user(?:name)?)\b[\"']?\s*[=:]\s*.*"#)
        .expect("input pattern")
});
static CODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b(code|otp)\b[\"']?\s*[=:]\s*[\"']?\d{4,10}\b"#).expect("code pattern")
});
static LONG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[A-Za-z0-9+/_-]{32,}={0,2}").expect("long token pattern"));

pub struct Line(String);
impl Line {
    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }
    pub fn text(&self) -> &str {
        &self.0
    }
}

pub fn redact(message: &str) -> String {
    if message.len() > MAX_INPUT {
        return "diagnostic message exceeded its limit".into();
    }
    let paths = HOME.replace_all(message, "%USERPROFILE%");
    let urls = URL.replace_all(&paths, |capture: &Captures<'_>| {
        let value = capture[0].trim_end_matches([',', ')', ']', ';']);
        url::Url::parse(value)
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https"))
            .and_then(|url| {
                url.host_str().map(|host| {
                    format!(
                        "{}://{}{}",
                        url.scheme(),
                        host,
                        url.port()
                            .map(|port| format!(":{port}"))
                            .unwrap_or_default()
                    )
                })
            })
            .unwrap_or_else(|| "<link>".into())
    });
    let headers = HEADERS.replace_all(&urls, "$1=<redacted>");
    let secrets = SECRETS.replace_all(&headers, "$1=<redacted>");
    let input = INPUT.replace_all(&secrets, "$1=<redacted>");
    let codes = CODE.replace_all(&input, "$1=<redacted>");
    let hidden = LONG.replace_all(&codes, "<redacted>");
    let mut cleaned = String::new();
    let mut units = 0;
    for ch in hidden.chars() {
        let ch = if ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') {
            ' '
        } else {
            ch
        };
        if units + ch.len_utf16() > MAX_MESSAGE {
            cleaned.push('…');
            break;
        }
        units += ch.len_utf16();
        cleaned.push(ch);
    }
    cleaned
}

pub fn channel(kind: &str) -> &str {
    match kind {
        "startup" => "app",
        "oj" => "native",
        "server" => "webview",
        "error" | "lock" | "desktop" | "webview" | "webview-init" | "update" | "tls" | "shell"
        | "app" | "check" | "devicetest" | "exit" | "leave" | "handin" | "seal" | "identity"
        | "native" | "vpn" | "display" | "assets" | "files" | "homework" | "canvas" | "box"
        | "home" | "approval" | "guard" | "bridge" | "nav" | "click" | "input" | "debug"
        | "site" | "events" | "start" => kind,
        _ => "other",
    }
}

pub fn release_kind(kind: &str) -> bool {
    matches!(
        channel(kind),
        "error"
            | "lock"
            | "desktop"
            | "webview"
            | "webview-init"
            | "update"
            | "tls"
            | "shell"
            | "app"
            | "check"
            | "devicetest"
            | "exit"
            | "leave"
            | "handin"
            | "seal"
            | "identity"
            | "native"
            | "vpn"
            | "display"
            | "assets"
            | "files"
            | "homework"
            | "canvas"
            | "box"
            | "home"
            | "approval"
    )
}

pub fn line(kind: &str, message: &str, development: bool, unix_ms: i64) -> Option<Line> {
    if !development && !release_kind(kind) {
        return None;
    }
    let stamp = OffsetDateTime::from_unix_timestamp_nanos(i128::from(unix_ms) * 1_000_000)
        .unwrap_or(OffsetDateTime::UNIX_EPOCH);
    let message = if kind == "input" {
        "input metadata event (text omitted)".into()
    } else {
        redact(message)
    };
    Some(Line(format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03} [{}] {}\r\n",
        stamp.year(),
        u8::from(stamp.month()),
        stamp.day(),
        stamp.hour(),
        stamp.minute(),
        stamp.second(),
        stamp.millisecond(),
        channel(kind),
        message
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_vectors_preserve_safe_diagnostics_and_remove_secrets() {
        let token = "AbCdEf0123456789AbCdEf0123456789AbCdEf0123456789";
        for raw in [
            "token=abc123 status=500".to_owned(),
            format!("Authorization: Bearer {token}"),
            format!("verifier {token} ok"),
            format!("sha {}", "a".repeat(64)),
            "exit code=123456 typed".into(),
            r"open C:\Users\Zhang Wei\AppData\x".into(),
        ] {
            let cleaned = redact(&raw);
            for secret in [
                "abc123",
                token,
                "aaaaaaaaaaaaaaaa",
                "123456",
                "Zhang",
                "Wei",
            ] {
                assert!(!cleaned.contains(secret), "{cleaned}");
            }
        }
        for raw in [
            "LOCKED ok (offlineStart=False) attempt 3",
            "update available: 0.8.8 (installed 0.8.7) from server",
            "status=500 HRESULT=0x80070005",
        ] {
            assert_eq!(redact(raw), raw);
        }
    }

    #[test]
    fn quoted_values_urls_input_and_username_cannot_escape_scrubbing() {
        for raw in [
            r#"{"token":"shortvalue","password":"two words"}"#,
            "https://student:passphrase@exam.test/secret_path?ticket=secret#answer",
            "input=multiple secret words",
            "username=Zhang Wei",
            "file:///C:/Users/student/private.txt",
            "fairplay://secret-ticket",
            "nonce : 'two words'",
            "csrftoken=shortvalue sessionid=shortvalue access_token=shortvalue",
        ] {
            let cleaned = redact(raw);
            for secret in [
                "shortvalue",
                "two words",
                "student",
                "passphrase",
                "secret_path",
                "secret-ticket",
                "multiple",
                "Zhang",
                "Wei",
            ] {
                assert!(!cleaned.contains(secret), "{cleaned}");
            }
        }
        assert_eq!(
            redact("open https://exam.test/student/1?token=short"),
            "open https://exam.test"
        );
    }

    #[test]
    fn bounded_single_lines_have_safe_channels_and_release_filtering() {
        assert!(line("nav", "event", false, 0).is_none());
        assert!(line("click", "event", false, 0).is_none());
        assert!(line("nav", "event", true, 0).is_some());
        assert!(
            !line("input", "private input", true, 0)
                .unwrap()
                .text()
                .contains("private")
        );
        let value = line("lock", &format!("{}\\r\\n", "a ".repeat(800)), false, 0).unwrap();
        assert!(value.text().encode_utf16().count() < 450);
        assert_eq!(value.text().matches('\n').count(), 1);
        assert!(
            line("token=in-channel", "safe", true, 0)
                .unwrap()
                .text()
                .contains("[other]")
        );
        assert_eq!(redact(&"中".repeat(401)).chars().count(), 401);
        assert_eq!(
            redact(&"x".repeat(MAX_INPUT + 1)),
            "diagnostic message exceeded its limit"
        );
    }
}
