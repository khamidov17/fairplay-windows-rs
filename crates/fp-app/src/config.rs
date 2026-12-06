//! The configuration a build carries. A release build reads nothing a student can change: the server,
//! app key, pins and public keys are embedded by `build.rs` from the same values the C# release workflow
//! embeds (`FAIRPLAY_SERVER`, `FAIRPLAY_APP_KEY`, `FAIRPLAY_PINS`, `FAIRPLAY_NATIVE_EXIT_PUBLIC_KEY`,
//! `FAIRPLAY_NATIVE_LOCK_SIGNING_PUBLIC_KEY`, `FAIRPLAY_WATCHDOG_SHA256`, `FAIRPLAY_REQUIRE_SEPARATE_DESKTOP`,
//! or one ready `FAIRPLAY_BUILD_JSON`). Without them the release build refuses to run: there is no
//! development fallback. The `development` feature is the only way to read environment variables.

use fp_core::config::{
    ConfigError, DevelopmentConfig, NativeTrustConfig, ReleaseConfig, ServerAddress,
};
use fp_core::managed_session::{ManagedSession, SessionError};
use url::Url;

pub const APP_VERSION: &str = embedded::EMBEDDED_APP_VERSION;
pub const BUILD_TAG_RELEASE: &str = "release";
pub const BUILD_TAG_DEV: &str = "dev";

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/embedded.rs"));
}

pub use embedded::EMBEDDED_RELEASE_JSON;

pub enum AppConfig {
    Release(ReleaseConfig),
    Development(DevelopmentConfig),
}

impl std::fmt::Debug for AppConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Release(c) => c.fmt(f),
            Self::Development(c) => c.fmt(f),
        }
    }
}

impl AppConfig {
    /// The production entry point: embedded release JSON for a release build, environment for a
    /// `development` build. A release build with no embedded configuration is an error.
    pub fn load() -> Result<Self, ConfigError> {
        if cfg!(feature = "development") {
            Self::development(|name| std::env::var(name).ok())
        } else {
            Self::release(EMBEDDED_RELEASE_JSON)
        }
    }

    pub fn release(json: Option<&str>) -> Result<Self, ConfigError> {
        Ok(Self::Release(ReleaseConfig::from_embedded_json(json)?))
    }

    pub fn development(env: impl FnMut(&str) -> Option<String>) -> Result<Self, ConfigError> {
        Ok(Self::Development(DevelopmentConfig::from_environment(env)?))
    }

    pub fn is_dev(&self) -> bool {
        matches!(self, Self::Development(_))
    }

    pub fn build_tag(&self) -> &'static str {
        if self.is_dev() {
            BUILD_TAG_DEV
        } else {
            BUILD_TAG_RELEASE
        }
    }

    pub fn server(&self) -> &ServerAddress {
        match self {
            Self::Release(c) => c.server(),
            Self::Development(c) => c.server(),
        }
    }

    /// The server's base address with a trailing slash.
    pub fn server_url(&self) -> &Url {
        self.server().url()
    }

    /// The student home (`<server>/student`).
    pub fn student_url(&self) -> Url {
        self.server().student_url()
    }

    pub fn app_key(&self) -> &[u8] {
        match self {
            Self::Release(c) => c.app_key(),
            Self::Development(c) => c.app_key(),
        }
    }

    pub fn require_signed_verdicts(&self) -> bool {
        match self {
            Self::Release(c) => c.require_signed_verdicts(),
            Self::Development(c) => c.require_signed_verdicts(),
        }
    }

    pub fn require_separate_desktop(&self) -> bool {
        match self {
            Self::Release(c) => c.require_separate_desktop(),
            Self::Development(c) => c.require_separate_desktop(),
        }
    }

    /// Dev builds only; a release build never arms a safety release.
    pub fn safety_minutes(&self) -> i32 {
        match self {
            Self::Release(_) => 0,
            Self::Development(c) => c.safety_unlock_minutes(),
        }
    }

    /// The exit key, lock-signing key and watchdog pin. Missing in a development build.
    pub fn native_trust(&self) -> Option<NativeTrustConfig<'_>> {
        match self {
            Self::Release(c) => c.native_trust().ok(),
            Self::Development(_) => None,
        }
    }

    pub fn managed_session(&self, device: &str) -> Result<ManagedSession, SessionError> {
        match self {
            Self::Release(c) => ManagedSession::from_release(c, device, APP_VERSION),
            Self::Development(c) => ManagedSession::from_development(c, device, APP_VERSION),
        }
    }

    /// The small label shown on the FairPlay screens (`FairPlay 0.9.0 . Windows`, with ` . dev` appended).
    pub fn version_label(&self) -> String {
        format!(
            "FairPlay {APP_VERSION} \u{b7} Windows{}",
            if self.is_dev() { " \u{b7} dev" } else { "" }
        )
    }
}
