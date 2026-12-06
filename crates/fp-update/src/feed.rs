//! Velopack's `releases.win.json` (the feed folder the server names in `feed_url`). The feed is the same folder the
//! C# Velopack clients read, so one set of server files serves both generations.

use crate::error::{Result, UpdateError};
use crate::paths::PACK_ID;
use fp_core::update::{full_package_name, is_newer, normalize_sha256};
use serde_json::Value;
use url::Url;

pub const FEED_FILE: &str = "releases.win.json";
pub const MAX_FEED_BYTES: u64 = 1024 * 1024;
/// The whole app is meant to stay under 20 MB; refuse a package that is absurdly larger than that.
pub const MAX_PACKAGE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedRelease {
    pub version: String,
    pub file_name: String,
    /// From the feed; `None` when the feed carries no SHA-256 (then the server's `package_sha256` must).
    pub sha256: Option<String>,
    pub size: u64,
}

/// Case-insensitive object key lookup (Velopack writes PascalCase, older tools camelCase).
fn field<'a>(object: &'a serde_json::Map<String, Value>, name: &str) -> Option<&'a Value> {
    object
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v)
}

/// The newest full release of this app in the feed. Entries that are not full packages of `FairPlay.Exam`, whose file
/// name is not exactly `FairPlay.Exam-<version>-full.nupkg`, or whose size is zero or above the limit are skipped.
pub fn newest_full_release(body: &[u8]) -> Result<Option<FeedRelease>> {
    let json: Value = serde_json::from_slice(body).map_err(|_| UpdateError::BadFeed("not JSON"))?;
    let root = json
        .as_object()
        .ok_or(UpdateError::BadFeed("not an object"))?;
    let assets = field(root, "Assets")
        .and_then(Value::as_array)
        .ok_or(UpdateError::BadFeed("no Assets"))?;
    let mut best: Option<FeedRelease> = None;
    for asset in assets.iter().take(512) {
        let Some(asset) = asset.as_object() else {
            continue;
        };
        let text = |name| field(asset, name).and_then(Value::as_str);
        if text("Type").is_none_or(|t| !t.eq_ignore_ascii_case("Full")) {
            continue;
        }
        if text("PackageId").is_some_and(|id| id != PACK_ID) {
            continue;
        }
        let (Some(version), Some(file_name)) = (text("Version"), text("FileName")) else {
            continue;
        };
        let version = version.trim();
        if !crate::paths::valid_version_component(version)
            || !is_newer(version, "0.0.0")
            || file_name != full_package_name(version)
        {
            continue;
        }
        let size = field(asset, "Size").and_then(Value::as_u64).unwrap_or(0);
        if size == 0 || size > MAX_PACKAGE_BYTES {
            continue;
        }
        let release = FeedRelease {
            version: version.to_owned(),
            file_name: file_name.to_owned(),
            sha256: text("SHA256").and_then(normalize_sha256),
            size,
        };
        if best
            .as_ref()
            .is_none_or(|b| is_newer(&release.version, &b.version))
        {
            best = Some(release);
        }
    }
    Ok(best)
}

/// URL of a file in the feed folder (`feed` already ends with `/` and is on the server's host).
pub fn file_url(feed: &Url, file_name: &str) -> Result<Url> {
    if file_name.is_empty()
        || file_name.contains(['/', '\\', '?', '#', '%'])
        || file_name == ".."
        || file_name == "."
    {
        return Err(UpdateError::BadFeed("bad file name"));
    }
    feed.join(file_name)
        .map_err(|_| UpdateError::BadFeed("bad file url"))
}

/// The SHA-256 the package must have. The feed's and the server answer's hashes, when both exist, must agree;
/// at least one must exist (a hash-less package is never applied).
pub fn required_hash(release: &FeedRelease, advertised: Option<&str>) -> Result<String> {
    match (
        release.sha256.as_deref(),
        advertised.and_then(normalize_sha256),
    ) {
        (Some(feed), Some(server)) if feed == server => Ok(server),
        (Some(_), Some(_)) => Err(UpdateError::HashMismatch),
        (Some(hash), None) => Ok(hash.to_owned()),
        (None, Some(hash)) => Ok(hash),
        (None, None) => Err(UpdateError::BadFeed("no SHA-256 for the package")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(assets: &str) -> Vec<u8> {
        format!(r#"{{"Assets":[{assets}]}}"#).into_bytes()
    }

    fn asset(version: &str, kind: &str, size: u64, sha: &str) -> String {
        format!(
            r#"{{"PackageId":"FairPlay.Exam","Version":"{version}","Type":"{kind}","FileName":"FairPlay.Exam-{version}-full.nupkg","SHA1":"x","SHA256":"{sha}","Size":{size}}}"#
        )
    }

    #[test]
    fn picks_the_highest_full_release() {
        let sha = "a".repeat(64);
        let body = feed(&format!(
            "{},{},{}",
            asset("0.8.7", "Full", 100, &sha),
            asset("0.9.0", "Full", 200, &sha),
            asset("1.0.0", "Delta", 50, &sha)
        ));
        let r = newest_full_release(&body).unwrap().unwrap();
        assert_eq!((r.version.as_str(), r.size), ("0.9.0", 200));
        assert_eq!(r.sha256.as_deref(), Some(sha.as_str()));
        assert_eq!(r.file_name, "FairPlay.Exam-0.9.0-full.nupkg");
    }

    #[test]
    fn prerelease_orders_below_release() {
        let sha = "b".repeat(64);
        let body = feed(&format!(
            "{},{}",
            asset("1.0.0-beta.1", "Full", 10, &sha),
            asset("1.0.0", "Full", 10, &sha)
        ));
        assert_eq!(
            newest_full_release(&body).unwrap().unwrap().version,
            "1.0.0"
        );
    }

    #[test]
    fn rejects_odd_entries() {
        let sha = "c".repeat(64);
        // wrong file name (path traversal), another package id, zero size, oversized, no Assets
        let bad = [
            r#"{"PackageId":"FairPlay.Exam","Version":"1.0.0","Type":"Full","FileName":"../x.nupkg","Size":10}"#.to_owned(),
            format!(r#"{{"PackageId":"Other","Version":"1.0.0","Type":"Full","FileName":"FairPlay.Exam-1.0.0-full.nupkg","SHA256":"{sha}","Size":10}}"#),
            asset("1.0.0", "Full", 0, &sha),
            asset("1.0.0", "Full", MAX_PACKAGE_BYTES + 1, &sha),
        ];
        for entry in bad {
            assert_eq!(newest_full_release(&feed(&entry)).unwrap(), None, "{entry}");
        }
        assert!(newest_full_release(b"{}").is_err());
        assert!(newest_full_release(b"[]").is_err());
        assert!(newest_full_release(b"nope").is_err());
    }

    #[test]
    fn keys_are_case_insensitive_and_a_missing_hash_is_allowed() {
        let body = br#"{"assets":[{"packageId":"FairPlay.Exam","version":"2.0.0","type":"full","fileName":"FairPlay.Exam-2.0.0-full.nupkg","size":5}]}"#;
        let r = newest_full_release(body).unwrap().unwrap();
        assert_eq!(r.sha256, None);
    }

    #[test]
    fn file_urls_cannot_leave_the_feed_folder() {
        let feed = Url::parse("https://dku.speakupai.uz/app/windows/").unwrap();
        assert_eq!(
            file_url(&feed, "FairPlay.Exam-1.0.0-full.nupkg")
                .unwrap()
                .as_str(),
            "https://dku.speakupai.uz/app/windows/FairPlay.Exam-1.0.0-full.nupkg"
        );
        for bad in ["../x", "a/b", "a\\b", "x?y", "x#y", "x%2e", "", ".."] {
            assert!(file_url(&feed, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn hash_sources_must_agree_and_one_must_exist() {
        let mut r = FeedRelease {
            version: "1.0.0".into(),
            file_name: "f".into(),
            sha256: Some("a".repeat(64)),
            size: 1,
        };
        assert_eq!(required_hash(&r, None).unwrap(), "a".repeat(64));
        assert_eq!(
            required_hash(&r, Some(&"A".repeat(64))).unwrap(),
            "a".repeat(64)
        );
        assert!(matches!(
            required_hash(&r, Some(&"b".repeat(64))),
            Err(UpdateError::HashMismatch)
        ));
        r.sha256 = None;
        assert_eq!(
            required_hash(&r, Some(&"b".repeat(64))).unwrap(),
            "b".repeat(64)
        );
        assert!(required_hash(&r, None).is_err());
        assert!(required_hash(&r, Some("short")).is_err());
    }
}
