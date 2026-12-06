use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use std::fmt;
use url::Url;
use zeroize::Zeroizing;

pub const DEV_APP_KEY: &str = "fairplay-dev-app-key-not-secret";
pub const MAX_CONFIG_BYTES: usize = 65_536;
pub const MAX_PINS: usize = 32;
pub const MAX_URL_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    Missing,
    TooLarge,
    InvalidJson,
    Server,
    AppKey,
    Pins,
    NativeTrust,
    RequestTarget,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Missing => "embedded release configuration is missing",
            Self::TooLarge => "configuration exceeds the size limit",
            Self::InvalidJson => "configuration is not valid JSON",
            Self::Server => "server address is not acceptable",
            Self::AppKey => "app key is not acceptable",
            Self::Pins => "certificate pins are not acceptable",
            Self::NativeTrust => "native lock trust configuration is incomplete",
            Self::RequestTarget => "request target is not acceptable",
        })
    }
}

impl std::error::Error for ConfigError {}

#[derive(Clone, PartialEq, Eq)]
pub struct CertificatePins(Vec<[u8; 32]>);

impl fmt::Debug for CertificatePins {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("CertificatePins")
            .field(&self.0.len())
            .finish()
    }
}

impl CertificatePins {
    pub fn parse(values: &[String]) -> Result<Self, ConfigError> {
        if values.is_empty() || values.len() > MAX_PINS {
            return Err(ConfigError::Pins);
        }
        let mut pins = Vec::with_capacity(values.len());
        for value in values {
            let pin = parse_base64_32(value).ok_or(ConfigError::Pins)?;
            if !pins.contains(&pin) {
                pins.push(pin);
            }
        }
        Ok(Self(pins))
    }

    pub fn contains_digest(&self, digest: &[u8; 32]) -> bool {
        self.0.contains(digest)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn encoded(&self) -> Vec<String> {
        self.0.iter().map(|pin| STANDARD.encode(pin)).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerAddress(Url);

impl ServerAddress {
    fn parse(raw: &str, allow_http: bool) -> Result<Self, ConfigError> {
        if raw.len() > MAX_URL_BYTES {
            return Err(ConfigError::Server);
        }
        let raw = raw.trim_end_matches(['/', ' ']);
        if raw.is_empty()
            || raw
                .chars()
                .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
        {
            return Err(ConfigError::Server);
        }
        let mut url = Url::parse(raw).map_err(|_| ConfigError::Server)?;
        if !(url.scheme() == "https" || allow_http && url.scheme() == "http")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.port() == Some(0)
        {
            return Err(ConfigError::Server);
        }
        let authority_end = raw.find("://").ok_or(ConfigError::Server)? + 3;
        if raw[authority_end..]
            .split('/')
            .next()
            .is_none_or(|s| s.is_empty() || s.contains('@'))
        {
            return Err(ConfigError::Server);
        }
        let raw_path = raw[authority_end..]
            .find('/')
            .map(|i| &raw[authority_end + i..])
            .unwrap_or("");
        if !safe_path(raw_path) {
            return Err(ConfigError::Server);
        }
        if !url.path().ends_with('/') {
            let path = format!("{}/", url.path());
            url.set_path(&path);
        }
        Ok(Self(url))
    }

    pub fn url(&self) -> &Url {
        &self.0
    }

    pub fn student_url(&self) -> Url {
        self.0.join("student").expect("validated hierarchical base")
    }

    pub fn request_url(&self, endpoint: &str) -> Result<Url, ConfigError> {
        if endpoint.is_empty()
            || endpoint.len() > MAX_URL_BYTES
            || endpoint.starts_with('/')
            || endpoint
                .chars()
                .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
            || endpoint.contains('#')
        {
            return Err(ConfigError::RequestTarget);
        }
        let path = endpoint.split_once('?').map_or(endpoint, |(p, _)| p);
        if path.is_empty() || path.contains(':') || !safe_path(path) {
            return Err(ConfigError::RequestTarget);
        }
        let url = self
            .0
            .join(endpoint)
            .map_err(|_| ConfigError::RequestTarget)?;
        if !self.same_origin(&url) || !url.path().starts_with(self.0.path()) {
            return Err(ConfigError::RequestTarget);
        }
        Ok(url)
    }

    pub fn same_origin(&self, url: &Url) -> bool {
        self.0.origin() == url.origin() && url.username().is_empty() && url.password().is_none()
    }

    pub fn is_pinned_host(&self, url: &Url) -> bool {
        url.scheme() == "https" && self.0.host_str() == url.host_str()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct BuildFile {
    server_url: String,
    app_key: String,
    pins: Vec<String>,
    require_signed_verdicts: Option<bool>,
    #[serde(default)]
    require_separate_desktop: bool,
    native_exit_public_key: Option<String>,
    native_lock_signing_public_key: Option<String>,
    watchdog_sha256: Option<String>,
    watchdog_dll_sha256: Option<String>,
}

pub struct ReleaseConfig {
    server: ServerAddress,
    app_key: Zeroizing<String>,
    pins: CertificatePins,
    require_signed_verdicts: bool,
    require_separate_desktop: bool,
    native_exit_public_key: Option<[u8; 32]>,
    native_lock_signing_public_key: Option<[u8; 32]>,
    watchdog_sha256: Option<[u8; 32]>,
    watchdog_dll_sha256: Option<[u8; 32]>,
}

impl fmt::Debug for ReleaseConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReleaseConfig")
            .field("server", &self.server)
            .field("app_key", &"[redacted]")
            .field("pins", &self.pins)
            .field("require_signed_verdicts", &self.require_signed_verdicts)
            .field("require_separate_desktop", &self.require_separate_desktop)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeTrustConfig<'a> {
    pub exit_public_key: &'a [u8; 32],
    pub signing_public_key: &'a [u8; 32],
    pub watchdog_sha256: &'a [u8; 32],
}

/// The release configuration compiled into this binary, or `None` when the build was made without
/// `FAIRPLAY_RELEASE_CONFIG_FILE`. It cannot be replaced at run time: no file, environment variable
/// or argument is consulted.
pub fn embedded_release_json() -> Option<&'static str> {
    const RAW: &str = include_str!(concat!(env!("OUT_DIR"), "/release-config.json"));
    (!RAW.is_empty()).then_some(RAW)
}

impl ReleaseConfig {
    /// The compiled-in configuration. A build without one is not configured (`Missing`) and must
    /// refuse to run; there is no development fallback.
    pub fn embedded() -> Result<Self, ConfigError> {
        Self::from_embedded_json(embedded_release_json())
    }

    pub fn from_embedded_json(raw: Option<&str>) -> Result<Self, ConfigError> {
        let raw = raw.filter(|s| !s.is_empty()).ok_or(ConfigError::Missing)?;
        if raw.len() > MAX_CONFIG_BYTES {
            return Err(ConfigError::TooLarge);
        }
        let built: BuildFile = serde_json::from_str(raw).map_err(|_| ConfigError::InvalidJson)?;
        let key = Zeroizing::new(built.app_key);
        if key.encode_utf16().count() < 32
            || key.len() > 4096
            || key.as_str() == DEV_APP_KEY
            || key.trim().is_empty()
            || key.chars().any(char::is_control)
        {
            return Err(ConfigError::AppKey);
        }
        Ok(Self {
            server: ServerAddress::parse(&built.server_url, false)?,
            app_key: key,
            pins: CertificatePins::parse(&built.pins)?,
            require_signed_verdicts: built.require_signed_verdicts.unwrap_or(true),
            require_separate_desktop: built.require_separate_desktop,
            native_exit_public_key: built
                .native_exit_public_key
                .as_deref()
                .and_then(parse_base64_32),
            native_lock_signing_public_key: built
                .native_lock_signing_public_key
                .as_deref()
                .and_then(parse_base64_32),
            watchdog_sha256: built.watchdog_sha256.as_deref().and_then(parse_sha256_hex),
            watchdog_dll_sha256: built
                .watchdog_dll_sha256
                .as_deref()
                .and_then(parse_sha256_hex),
        })
    }

    pub fn server(&self) -> &ServerAddress {
        &self.server
    }

    pub fn app_key(&self) -> &[u8] {
        self.app_key.as_bytes()
    }

    pub fn pins(&self) -> &CertificatePins {
        &self.pins
    }

    pub fn require_signed_verdicts(&self) -> bool {
        self.require_signed_verdicts
    }

    pub fn require_separate_desktop(&self) -> bool {
        self.require_separate_desktop
    }

    pub const fn safety_unlock_minutes(&self) -> i32 {
        0
    }

    pub fn native_trust(&self) -> Result<NativeTrustConfig<'_>, ConfigError> {
        Ok(NativeTrustConfig {
            exit_public_key: self
                .native_exit_public_key
                .as_ref()
                .ok_or(ConfigError::NativeTrust)?,
            signing_public_key: self
                .native_lock_signing_public_key
                .as_ref()
                .ok_or(ConfigError::NativeTrust)?,
            watchdog_sha256: self
                .watchdog_sha256
                .as_ref()
                .ok_or(ConfigError::NativeTrust)?,
        })
    }

    /// The pinned SHA-256 of the one helper the app may launch (the published watchdog).
    pub fn trusted_watchdog_sha256(&self) -> Result<&[u8; 32], ConfigError> {
        self.watchdog_sha256
            .as_ref()
            .ok_or(ConfigError::NativeTrust)
    }

    pub fn legacy_watchdog_dll_sha256(&self) -> Option<&[u8; 32]> {
        self.watchdog_dll_sha256.as_ref()
    }
}

pub struct DevelopmentConfig {
    server: ServerAddress,
    app_key: Zeroizing<String>,
    safety_unlock_minutes: i32,
    require_separate_desktop: bool,
}

impl fmt::Debug for DevelopmentConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DevelopmentConfig")
            .field("server", &self.server)
            .field("app_key", &"[redacted]")
            .field("safety_unlock_minutes", &self.safety_unlock_minutes)
            .field("require_separate_desktop", &self.require_separate_desktop)
            .finish()
    }
}

impl DevelopmentConfig {
    pub fn from_environment(
        mut env: impl FnMut(&str) -> Option<String>,
    ) -> Result<Self, ConfigError> {
        let server = env("FAIRPLAY_SERVER")
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "http://127.0.0.1:8000".to_owned());
        let app_key = Zeroizing::new(
            env("FAIRPLAY_APP_KEY")
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| DEV_APP_KEY.to_owned()),
        );
        if app_key.len() > 4096 || app_key.chars().any(char::is_control) {
            return Err(ConfigError::AppKey);
        }
        Ok(Self {
            server: ServerAddress::parse(&server, true)?,
            app_key,
            safety_unlock_minutes: env("FAIRPLAY_SAFETY_MINUTES")
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(180),
            require_separate_desktop: env("FAIRPLAY_REQUIRE_SEPARATE_DESKTOP").as_deref()
                == Some("1"),
        })
    }

    pub fn server(&self) -> &ServerAddress {
        &self.server
    }

    pub fn app_key(&self) -> &[u8] {
        self.app_key.as_bytes()
    }

    pub fn safety_unlock_minutes(&self) -> i32 {
        self.safety_unlock_minutes
    }

    pub fn require_separate_desktop(&self) -> bool {
        self.require_separate_desktop
    }

    pub const fn require_signed_verdicts(&self) -> bool {
        false
    }
}

fn parse_base64_32(value: &str) -> Option<[u8; 32]> {
    if value.len() > 256 {
        return None;
    }
    let normalized: String = value
        .chars()
        .filter(|c| !matches!(c, ' ' | '\t' | '\r' | '\n'))
        .collect();
    STANDARD.decode(normalized).ok()?.try_into().ok()
}

pub fn parse_sha256_hex(value: &str) -> Option<[u8; 32]> {
    if value.len() != 64 {
        return None;
    }
    let mut digest = [0; 32];
    hex::decode_to_slice(value, &mut digest).ok()?;
    Some(digest)
}

fn safe_path(path: &str) -> bool {
    path.split('/').all(|segment| {
        if segment == "." || segment == ".." {
            return false;
        }
        let bytes = segment.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' {
                if i + 2 >= bytes.len() {
                    return false;
                }
                let high = (bytes[i + 1] as char).to_digit(16);
                let low = (bytes[i + 2] as char).to_digit(16);
                let (Some(high), Some(low)) = (high, low) else {
                    return false;
                };
                let decoded = (high * 16 + low) as u8;
                if decoded.is_ascii_control() || matches!(decoded, b'.' | b'/' | b'\\' | b'%') {
                    return false;
                }
                i += 3;
            } else {
                i += 1;
            }
        }
        true
    })
}
