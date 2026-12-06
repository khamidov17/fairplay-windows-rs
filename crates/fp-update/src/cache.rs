//! The last server answer and its ETag (`%LocalAppData%\FairPlay\update-answer.json`, the same file and shape as C#),
//! plus the list of versions that were rolled back on this PC (`update-state.json`).

use crate::fsutil::{read_limited, write_atomic};
use fp_core::update::UpdateAnswer;
use serde_json::{Value, json};
use std::path::Path;
use url::Url;

const MAX_CACHE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_REJECTED: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Cached {
    pub etag: Option<String>,
    pub answer: Option<UpdateAnswer>,
}

pub fn read(path: &Path, server: &Url) -> Cached {
    let parsed = || -> Option<Cached> {
        let bytes = read_limited(path, MAX_CACHE_BYTES).ok()?;
        let outer: Value = serde_json::from_slice(&bytes).ok()?;
        let etag = outer.get("etag").and_then(Value::as_str).map(str::to_owned);
        let body = outer.get("body").and_then(Value::as_str)?;
        let inner: Value = serde_json::from_str(body).ok()?;
        Some(Cached {
            etag,
            answer: UpdateAnswer::parse(&inner, server),
        })
    };
    parsed().unwrap_or_default()
}

/// Best effort: the cache is only an optimisation.
pub fn write(path: &Path, etag: Option<&str>, body: &str) {
    let text = json!({ "etag": etag, "body": body }).to_string();
    let _ = write_atomic(path, text.as_bytes());
}

pub fn read_rejected(path: &Path) -> Vec<String> {
    read_limited(path, 64 * 1024)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| {
            v.get("rejected").and_then(Value::as_array).map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .take(MAX_REJECTED)
                    .collect()
            })
        })
        .unwrap_or_default()
}

pub fn add_rejected(path: &Path, version: &str) {
    let mut list = read_rejected(path);
    if !list.iter().any(|v| v == version) {
        list.push(version.to_owned());
        if list.len() > MAX_REJECTED {
            list.remove(0);
        }
    }
    let _ = write_atomic(path, json!({ "rejected": list }).to_string().as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    fn server() -> Url {
        Url::parse("https://dku.speakupai.uz/").unwrap()
    }

    #[test]
    fn round_trips_like_the_c_sharp_file() {
        let t = TempDir::new("cache");
        let p = t.path().join("update-answer.json");
        assert_eq!(read(&p, &server()), Cached::default());
        write(
            &p,
            Some("\"abc\""),
            r#"{"latest_version":"0.8.8","feed_url":"/app/windows/"}"#,
        );
        let c = read(&p, &server());
        assert_eq!(c.etag.as_deref(), Some("\"abc\""));
        assert_eq!(c.answer.unwrap().latest.as_deref(), Some("0.8.8"));
    }

    #[test]
    fn corrupt_or_foreign_files_read_as_empty() {
        let t = TempDir::new("cache2");
        let p = t.path().join("a.json");
        std::fs::write(&p, "not json").unwrap();
        assert_eq!(read(&p, &server()), Cached::default());
        std::fs::write(
            &p,
            r#"{"etag":"x","body":"{\"feed_url\":\"https://evil.example/\"}"}"#,
        )
        .unwrap();
        // a feed on another host is dropped by the parser, so the answer is unusable
        assert!(read(&p, &server()).answer.is_none());
    }

    #[test]
    fn rejected_versions_persist_without_duplicates() {
        let t = TempDir::new("cache3");
        let p = t.path().join("state.json");
        assert!(read_rejected(&p).is_empty());
        add_rejected(&p, "0.8.8");
        add_rejected(&p, "0.8.8");
        add_rejected(&p, "0.8.9");
        assert_eq!(
            read_rejected(&p),
            vec!["0.8.8".to_owned(), "0.8.9".to_owned()]
        );
    }
}
