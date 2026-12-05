use serde_json::Value;
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::time::Duration;
use url::Url;

pub const RECHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
pub const FIRST_RECHECK_DELAY: Duration = Duration::from_secs(10);
pub const BUTTON_CHECK_TIMEOUT: Duration = Duration::from_secs(20);
pub const APPLY_ON_HOST_EXIT_CODE: i32 = 76;
pub const LEGACY_PATH: &str = "api/app/version";
pub const LAUNCH_JITTER_SECONDS: f64 = 20.0;
pub const FORCED_JITTER_SECONDS: f64 = 3.0;
pub const RECHECK_JITTER_SECONDS: f64 = 30.0 * 60.0;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UpdateContext {
    pub installed: bool,
    pub locked: bool,
    pub exam_bound: bool,
    pub device_preview: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Locked,
    NotInstalled,
}

impl Refusal {
    pub fn wire_reason(self) -> &'static str {
        match self {
            Self::Locked => "locked",
            Self::NotInstalled => "not_installed",
        }
    }
}

impl UpdateContext {
    pub fn may_check(self) -> bool {
        !self.locked && !self.exam_bound && !self.device_preview
    }

    pub fn may_install(self) -> Result<(), Refusal> {
        if !self.may_check() {
            Err(Refusal::Locked)
        } else if !self.installed {
            Err(Refusal::NotInstalled)
        } else {
            Ok(())
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Version<'a> {
    parts: [i32; 4],
    labels: Vec<&'a str>,
}

impl<'a> Version<'a> {
    fn parse(raw: &'a str) -> Option<Self> {
        let raw = raw.trim();
        let raw = raw.strip_prefix(['v', 'V']).unwrap_or(raw);
        let raw = raw.split_once('+').map_or(raw, |(head, _)| head);
        let (numeric, labels) = match raw.split_once('-') {
            Some((head, tail)) => (head, tail.split('.').collect::<Vec<_>>()),
            None => (raw, vec![]),
        };
        if labels.iter().any(|label| label.is_empty()) {
            return None;
        }
        let segments: Vec<_> = numeric.split('.').collect();
        if !(3..=4).contains(&segments.len()) {
            return None;
        }
        let mut parts = [0; 4];
        for (i, segment) in segments.iter().enumerate() {
            if segment.is_empty() || !segment.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            parts[i] = segment.parse().ok()?;
        }
        Some(Self { parts, labels })
    }

    fn compare(&self, other: &Self) -> Ordering {
        let numeric = self.parts.cmp(&other.parts);
        if numeric != Ordering::Equal {
            return numeric;
        }
        match (self.labels.is_empty(), other.labels.is_empty()) {
            (true, true) => return Ordering::Equal,
            (true, false) => return Ordering::Greater,
            (false, true) => return Ordering::Less,
            (false, false) => {}
        }
        for (a, b) in self.labels.iter().zip(&other.labels) {
            let an = a.bytes().all(|c| c.is_ascii_digit());
            let bn = b.bytes().all(|c| c.is_ascii_digit());
            let order = match (an, bn) {
                (true, true) => match (a.parse::<i64>(), b.parse::<i64>()) {
                    (Ok(a), Ok(b)) => a.cmp(&b),
                    _ => Ordering::Equal,
                },
                (true, false) => Ordering::Less,
                (false, true) => Ordering::Greater,
                (false, false) => a.encode_utf16().cmp(b.encode_utf16()),
            };
            if order != Ordering::Equal {
                return order;
            }
        }
        self.labels.len().cmp(&other.labels.len())
    }
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (Version::parse(candidate), Version::parse(current)) {
        (Some(candidate), Some(current)) => candidate.compare(&current) == Ordering::Greater,
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateAnswer {
    pub latest: Option<String>,
    pub minimum: Option<String>,
    pub feed_url: Option<Url>,
    pub setup_url: Option<Url>,
    pub setup_sha256: Option<String>,
    pub package_sha256: BTreeMap<String, String>,
}

impl UpdateAnswer {
    pub fn parse(json: &Value, server: &Url) -> Option<Self> {
        let object = json.as_object()?;
        let string = |key| object.get(key).and_then(Value::as_str);
        let version = |raw: Option<&str>| {
            raw.filter(|v| is_newer(v, "0.0.0"))
                .map(|v| v.trim().trim_start_matches(['v', 'V']).to_owned())
        };
        let latest = version(string("latest_version").or_else(|| string("latest_app_version")));
        let minimum = version(string("min_version").or_else(|| string("min_app_version")));
        let feed_url = string("feed_url").and_then(|v| resolve_url(v, server, true));
        let setup_url = string("setup_url").and_then(|v| resolve_url(v, server, false));
        if latest.is_none() && minimum.is_none() && feed_url.is_none() && setup_url.is_none() {
            return None;
        }
        let mut package_sha256 = BTreeMap::new();
        if let Some(packages) = object.get("package_sha256").and_then(Value::as_object) {
            for (name, hash) in packages {
                if !name.is_empty()
                    && name.encode_utf16().count() <= 200
                    && !name.contains(['/', '\\'])
                    && let Some(hash) = hash.as_str().and_then(normalize_sha256)
                {
                    package_sha256.insert(name.to_lowercase(), hash);
                }
            }
        }
        Some(Self {
            latest,
            minimum,
            feed_url,
            setup_url,
            setup_sha256: string("setup_sha256").and_then(normalize_sha256),
            package_sha256,
        })
    }

    pub fn below_minimum(&self, current: &str) -> bool {
        self.minimum
            .as_deref()
            .is_some_and(|v| is_newer(v, current))
    }

    pub fn newer_available(&self, current: &str) -> bool {
        self.latest.as_deref().is_some_and(|v| is_newer(v, current))
    }

    pub fn advertised_package_matches(&self, filename: &str, actual: Option<&str>) -> bool {
        match self.package_sha256.get(&filename.to_lowercase()) {
            Some(expected) => actual.and_then(normalize_sha256).as_ref() == Some(expected),
            None => true,
        }
    }
}

pub fn normalize_sha256(raw: &str) -> Option<String> {
    let raw = raw.trim();
    (raw.len() == 64 && raw.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| raw.to_ascii_lowercase())
}

pub fn resolve_url(raw: &str, server: &Url, folder: bool) -> Option<Url> {
    if raw.is_empty()
        || raw.encode_utf16().count() > 2048
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
        || raw.contains('\\')
    {
        return None;
    }
    let mut url = if raw.starts_with('/') && !raw.starts_with("//") {
        server.join(raw).ok()?
    } else {
        Url::parse(raw).ok()?
    };
    let permitted_scheme =
        url.scheme() == "https" || (url.scheme() == "http" && server.scheme() == "http");
    if !permitted_scheme
        || url.host_str().is_none()
        || url.host_str() != server.host_str()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || (folder && url.query().is_some())
    {
        return None;
    }
    if folder && !url.path().ends_with('/') {
        url.set_path(&format!("{}/", url.path()));
    }
    Some(url)
}

pub fn request_path(current_version: &str) -> String {
    let mut encoded = String::new();
    for byte in current_version.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            use std::fmt::Write;
            write!(encoded, "%{byte:02X}").expect("writing a String cannot fail");
        }
    }
    format!("api/app/update?platform=windows&version={encoded}")
}

pub fn full_package_name(version: &str) -> String {
    format!("FairPlay.Exam-{version}-full.nupkg")
}

pub fn jitter(unit_random: f64, max_seconds: f64) -> Duration {
    if !unit_random.is_finite() || !max_seconds.is_finite() {
        return Duration::ZERO;
    }
    Duration::try_from_secs_f64(unit_random.clamp(0.0, 1.0) * max_seconds.max(0.0))
        .unwrap_or(Duration::MAX)
}
