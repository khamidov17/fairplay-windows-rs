use serde::Deserialize;
use serde::de::{MapAccess, Visitor};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

pub const HOST: &str = "fairplay-assets.example";
pub const BASE: &str = "https://fairplay-assets.example/";
pub const MAX_FILE: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub version: String,
    #[serde(deserialize_with = "files")]
    pub files: BTreeMap<String, String>,
}

fn files<'de, D: serde::Deserializer<'de>>(de: D) -> Result<BTreeMap<String, String>, D::Error> {
    struct Files;
    impl<'de> Visitor<'de> for Files {
        type Value = BTreeMap<String, String>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("unique safe asset paths and SHA256 hashes")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut files = BTreeMap::new();
            let mut seen = BTreeSet::new();
            while let Some((path, hash)) = map.next_entry::<String, String>()? {
                if files.len() >= 4096
                    || !safe_path(&path)
                    || path.eq_ignore_ascii_case("manifest.json")
                    || !seen.insert(path.to_lowercase())
                    || hash.len() != 64
                    || !hash.bytes().all(|b| b.is_ascii_hexdigit())
                {
                    return Err(serde::de::Error::custom("invalid asset entry"));
                }
                files.insert(path, hash.to_ascii_lowercase());
            }
            if files.is_empty() {
                return Err(serde::de::Error::custom("empty asset pack"));
            }
            Ok(files)
        }
    }
    de.deserialize_map(Files)
}

pub fn parse(bytes: &[u8]) -> Option<Manifest> {
    if bytes.len() > 1024 * 1024 {
        return None;
    }
    let result: Manifest = serde_json::from_slice(bytes).ok()?;
    if result.version.is_empty()
        || result.version.chars().count() > 128
        || !result.version.chars().all(|c| c >= ' ' && c != '\u{7f}')
        || result.version.trim().is_empty()
    {
        return None;
    }
    Some(result)
}

pub fn safe_path(path: &str) -> bool {
    if path.is_empty()
        || path.chars().count() > 400
        || path
            .chars()
            .any(|c| c < ' ' || c == '\u{7f}' || "\\:<>\"|?*".contains(c))
    {
        return false;
    }
    path.split('/').all(|part| {
        let stem = part
            .split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase();
        !part.is_empty()
            && !matches!(part, "." | "..")
            && !part.ends_with(['.', ' '])
            && !part.starts_with(' ')
            && !matches!(
                stem.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            )
            && !(stem.len() == 4
                && (stem.starts_with("COM") || stem.starts_with("LPT"))
                && matches!(stem.as_bytes()[3], b'1'..=b'9'))
    })
}

pub fn is_asset_url(raw: &str) -> bool {
    url::Url::parse(raw)
        .ok()
        .and_then(|u| {
            u.host_str()
                .map(|h| h.trim_end_matches('.').eq_ignore_ascii_case(HOST))
        })
        .unwrap_or(false)
}

pub fn relative_path(raw: &str) -> Option<String> {
    let prefix = raw.get(..BASE.len())?;
    if !prefix.eq_ignore_ascii_case(BASE) {
        return None;
    }
    let path = raw[BASE.len()..].split(['?', '#']).next()?;
    if path.len() > 1200 {
        return None;
    }
    let mut decoded = Vec::new();
    let bytes = path.as_bytes();
    let mut offset = 0;
    while offset < bytes.len() {
        if bytes[offset] == b'%' {
            let pair = std::str::from_utf8(bytes.get(offset + 1..offset + 3)?).ok()?;
            let byte = u8::from_str_radix(pair, 16).ok()?;
            if matches!(byte, b'/' | b'\\' | b'.' | b'%' | 0 | b':') {
                return None;
            }
            decoded.push(byte);
            offset += 3;
        } else {
            decoded.push(bytes[offset]);
            offset += 1;
        }
    }
    let decoded = String::from_utf8(decoded).ok()?;
    safe_path(&decoded).then_some(decoded)
}

#[derive(Debug, PartialEq, Eq)]
pub struct Answer {
    pub status: u16,
    pub path: Option<String>,
    pub hash: Option<String>,
}

pub fn route(method: &str, raw: &str, document: bool, manifest: Option<&Manifest>) -> Answer {
    let status = if document {
        403
    } else if manifest.is_none() {
        404
    } else if method.eq_ignore_ascii_case("OPTIONS") {
        204
    } else if !method.eq_ignore_ascii_case("GET") && !method.eq_ignore_ascii_case("HEAD") {
        405
    } else {
        200
    };
    if status != 200 {
        return Answer {
            status,
            path: None,
            hash: None,
        };
    }
    let Some(path) = relative_path(raw) else {
        return Answer {
            status: 400,
            path: None,
            hash: None,
        };
    };
    let Some(hash) = manifest.and_then(|m| m.files.get(&path)) else {
        return Answer {
            status: 404,
            path: None,
            hash: None,
        };
    };
    Answer {
        status,
        path: Some(path),
        hash: Some(hash.clone()),
    }
}

pub fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    }
}

pub fn headers(status: u16, path: Option<&str>) -> String {
    let mut result = "Access-Control-Allow-Origin: *\r\nX-Content-Type-Options: nosniff".to_owned();
    if status == 200
        && let Some(path) = path
    {
        let extension = path
            .rsplit('.')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let mime = match extension.as_str() {
            "js" | "mjs" => "text/javascript",
            "wasm" => "application/wasm",
            "json" => "application/json",
            "zip" => "application/zip",
            "ttf" => "font/ttf",
            "otf" => "font/otf",
            _ => "application/octet-stream",
        };
        result.push_str(&format!(
            "\r\nContent-Type: {mime}\r\nCache-Control: max-age=31536000, immutable"
        ));
    } else if status == 204 {
        result.push_str("\r\nAccess-Control-Allow-Methods: GET, HEAD, OPTIONS\r\nAccess-Control-Allow-Headers: *\r\nAccess-Control-Max-Age: 86400");
    } else {
        result.push_str("\r\nContent-Type: text/plain\r\nCache-Control: no-store");
    }
    result
}

pub fn injection(origin: &str, manifest: &Manifest) -> Option<String> {
    let url = url::Url::parse(origin).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    Some(format!(
        "if (location.origin === {}) {{ window.fairplayAssets = Object.freeze({{base: {}, version: {}}}); }}",
        serde_json::to_string(&url.origin().ascii_serialization()).ok()?,
        serde_json::to_string(BASE).ok()?,
        serde_json::to_string(&manifest.version).ok()?
    ))
}

pub fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub fn verify_file(file: &mut std::fs::File, expected: &str) -> io::Result<()> {
    verify_file_cancellable(file, expected, &|| false)
}

pub fn verify_file_cancellable(
    file: &mut std::fs::File,
    expected: &str,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<()> {
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_FILE {
        return Err(io::Error::other("invalid asset file"));
    }
    let mut digest = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    let mut total = 0;
    loop {
        if cancelled() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "asset read cancelled",
            ));
        }
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        total += count as u64;
        if total > MAX_FILE {
            return Err(io::Error::other("asset too large"));
        }
        digest.update(&buffer[..count]);
    }
    if hex::encode(digest.finalize()) != expected {
        return Err(io::Error::other("asset hash mismatch"));
    }
    file.seek(SeekFrom::Start(0))?;
    Ok(())
}

pub fn verify_pack(root: &Path, manifest: &Manifest) -> io::Result<()> {
    fn walk(root: &Path, current: &Path, manifest: &Manifest) -> io::Result<()> {
        if std::fs::symlink_metadata(current)?.file_type().is_symlink() {
            return Err(io::Error::other("asset symlink"));
        }
        for entry in std::fs::read_dir(current)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                return Err(io::Error::other("asset symlink"));
            }
            if kind.is_dir() {
                walk(root, &entry.path(), manifest)?;
            } else {
                let relative = entry
                    .path()
                    .strip_prefix(root)
                    .map_err(io::Error::other)?
                    .to_string_lossy()
                    .replace('\\', "/");
                if relative != "manifest.json" && !manifest.files.contains_key(&relative) {
                    return Err(io::Error::other("unlisted asset"));
                }
            }
        }
        Ok(())
    }
    walk(root, root, manifest)?;
    for (path, hash) in &manifest.files {
        verify_file(&mut std::fs::File::open(root.join(path))?, hash)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn manifest() -> Manifest {
        parse(
            format!(
                r#"{{"version":"1","files":{{"runtime/app.wasm":"{}"}}}}"#,
                "0".repeat(64)
            )
            .as_bytes(),
        )
        .unwrap()
    }
    #[test]
    fn paths_refuse_windows_aliases_traversal_and_encoded_separators() {
        for path in [
            "", "../x", "x/..", "/x", "a//b", "a\\b", "x:ads", "NUL.txt", "x/COM1", "x.", " x",
            "x ",
        ] {
            assert!(!safe_path(path), "{path}");
        }
        for path in [
            "%2e%2e/x", "a%2fb", "a%5cb", "a%25b", "a%3ab", "a%00b", "a%gg", "a%",
        ] {
            assert!(relative_path(&format!("{BASE}{path}")).is_none(), "{path}");
        }
        assert_eq!(
            relative_path(&format!("{BASE}a%20b/file.wasm?x=1#f")).as_deref(),
            Some("a b/file.wasm")
        );
        assert!(relative_path("https://fairplay-assets.example:443/a").is_none());
    }
    #[test]
    fn duplicate_case_manifest_and_unsafe_versions_are_refused() {
        for files in [
            format!(r#""a":"{0}","a":"{0}""#, "0".repeat(64)),
            format!(r#""a":"{0}","A":"{0}""#, "0".repeat(64)),
            format!(r#""manifest.json":"{}""#, "0".repeat(64)),
        ] {
            assert!(
                parse(format!(r#"{{"version":"1","files":{{{files}}}}}"#).as_bytes()).is_none()
            );
        }
        assert!(parse(br#"{"version":"\r\n","files":{"a":"bad"}}"#).is_none());
    }
    #[test]
    fn route_method_document_and_manifest_rules_match_source() {
        let m = manifest();
        let url = format!("{BASE}runtime/app.wasm");
        for (method, doc, pack, status) in [
            ("GET", false, Some(&m), 200),
            ("head", false, Some(&m), 200),
            ("OPTIONS", false, Some(&m), 204),
            ("POST", false, Some(&m), 405),
            ("GET", true, Some(&m), 403),
            ("GET", false, None, 404),
        ] {
            assert_eq!(route(method, &url, doc, pack).status, status);
        }
        assert_eq!(
            route("GET", &format!("{BASE}other"), false, Some(&m)).status,
            404
        );
        assert!(headers(200, Some("a.wasm")).contains("application/wasm"));
        assert!(
            injection("https://exam.example:443/path", &m)
                .unwrap()
                .starts_with("if (location.origin === \"https://exam.example\")")
        );
        assert!(is_asset_url("http://fairplay-assets.example./foo"));
    }
}
