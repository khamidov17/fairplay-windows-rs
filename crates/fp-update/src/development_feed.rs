use crate::check::{CheckEnv, CheckResult, Found};
use crate::download::fetch_small;
use crate::error::{Result, UpdateError};
use crate::{cache, feed};
use fp_core::update::is_newer;
use std::path::Path;
use std::time::{Duration, Instant};
use url::Url;

pub const CHECK_TIMEOUT: Duration = Duration::from_secs(20);

pub struct CheckDeadline {
    deadline: Instant,
}
impl CheckDeadline {
    pub fn new(start: Instant, limit: Duration) -> Self {
        Self {
            deadline: start + limit,
        }
    }
    pub fn permits(&self, now: Instant) -> bool {
        now < self.deadline
    }
}

#[derive(Clone, Debug)]
pub struct DevelopmentFeed {
    base: Url,
}
impl DevelopmentFeed {
    pub fn from_lookup(
        development: bool,
        lookup: impl FnOnce() -> Option<String>,
    ) -> Result<Option<Self>> {
        if !development {
            return Ok(None);
        }
        let Some(value) = lookup().filter(|value| !value.trim().is_empty()) else {
            return Ok(None);
        };
        Self::parse(value.trim()).map(Some)
    }
    pub fn parse(value: &str) -> Result<Self> {
        if value.len() > 4096 || value.chars().any(char::is_control) {
            return Err(UpdateError::BadFeed("invalid development feed"));
        }
        let path = Path::new(value);
        let mut base = if path.is_absolute() {
            if path
                .components()
                .any(|part| matches!(part, std::path::Component::ParentDir))
            {
                return Err(UpdateError::BadFeed("invalid development path"));
            }
            Url::from_directory_path(path)
                .map_err(|_| UpdateError::BadFeed("invalid development path"))?
        } else {
            Url::parse(value).map_err(|_| UpdateError::BadFeed("invalid development URL"))?
        };
        if !base.username().is_empty()
            || base.password().is_some()
            || base.query().is_some()
            || base.fragment().is_some()
            || base.port() == Some(0)
        {
            return Err(UpdateError::BadFeed("invalid development authority"));
        }
        let allowed = match base.scheme() {
            "https" => base.host_str().is_some(),
            "http" => base
                .host_str()
                .and_then(|host| {
                    host.trim_matches(['[', ']'])
                        .parse::<std::net::IpAddr>()
                        .ok()
                })
                .is_some_and(|ip| ip.is_loopback()),
            "file" => {
                base.host_str().is_none()
                    && base.to_file_path().is_ok_and(|path| path.is_absolute())
            }
            _ => false,
        };
        if !allowed {
            return Err(UpdateError::BadFeed("development feed transport refused"));
        }
        if !base.path().ends_with('/') {
            base.set_path(&format!("{}/", base.path()));
        }
        Ok(Self { base })
    }
    pub fn base(&self) -> &Url {
        &self.base
    }
    pub fn allows(&self, url: &Url) -> bool {
        if url.host_str() != self.base.host_str()
            || url.port_or_known_default() != self.base.port_or_known_default()
            || url.scheme() != self.base.scheme()
            || url.query().is_some()
            || url.fragment().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return false;
        }
        let Some(file) = url.path().strip_prefix(self.base.path()) else {
            return false;
        };
        (file == feed::FEED_FILE
            || (file.starts_with("FairPlay.Exam-") && file.ends_with("-full.nupkg")))
            && !file.is_empty()
            && file.len() <= 200
            && file
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b".-_+".contains(&byte))
    }
    pub fn check(&self, env: &CheckEnv<'_>) -> Result<CheckResult> {
        if let Err(reason) = env.context.may_install() {
            return Ok(CheckResult::Refused(reason));
        }
        let body = fetch_small(
            env.files,
            &feed::file_url(&self.base, feed::FEED_FILE)?,
            feed::MAX_FEED_BYTES,
            env.sleeper,
            env.keep_going,
        )?;
        let answer = cache::read(&env.layout.update_cache(), env.server).answer;
        let Some(release) = feed::newest_full_release(&body)? else {
            return Ok(CheckResult::NoAnswer { cached: answer });
        };
        if !is_newer(&release.version, env.current)
            || cache::read_rejected(&env.layout.update_state()).contains(&release.version)
        {
            return Ok(CheckResult::NoAnswer { cached: answer });
        }
        Ok(CheckResult::Update(Found {
            package_url: feed::file_url(&self.base, &release.file_name)?,
            sha256: feed::required_hash(&release, None)?,
            mandatory: answer
                .as_ref()
                .is_some_and(|answer| answer.below_minimum(env.current)),
            satisfies_minimum: answer
                .as_ref()
                .and_then(|answer| answer.minimum.as_deref())
                .is_none_or(|minimum| !is_newer(minimum, &release.version)),
            version: release.version,
            file_name: release.file_name,
            size: release.size,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::{ApiReply, ApiSource};
    use crate::download::{ByteSource, Opened, SourceError, mock::NoSleep};
    struct NoApi;
    impl ApiSource for NoApi {
        fn get(&self, _: &str, _: Option<&str>) -> Option<ApiReply> {
            panic!("override contacted exam API")
        }
    }
    struct Source(Vec<u8>);
    impl ByteSource for Source {
        fn open(&self, _: &Url, _: u64) -> std::result::Result<Opened, SourceError> {
            Ok(Opened {
                status: 200,
                content_length: Some(self.0.len() as u64),
                content_range: None,
                reader: Box::new(std::io::Cursor::new(self.0.clone())),
            })
        }
    }
    #[test]
    fn override_checks_only_feed_and_requires_full_package_hash_and_gate() {
        let temp = crate::testutil::TempDir::new("development-feed-check");
        let layout = crate::paths::test_layout(temp.path());
        let server = Url::parse("https://exam.test/").unwrap();
        let feed = DevelopmentFeed::parse("http://127.0.0.1:1234/feed/").unwrap();
        let body=serde_json::to_vec(&serde_json::json!({"Assets":[{"PackageId":"FairPlay.Exam","Version":"9.0.0","Type":"Full","FileName":"FairPlay.Exam-9.0.0-full.nupkg","Size":10,"SHA256":"ab".repeat(32)}]})).unwrap();
        let source = Source(body.clone());
        let mut env = CheckEnv {
            layout: &layout,
            server: &server,
            current: "1.0.0",
            context: fp_core::update::UpdateContext {
                installed: true,
                ..Default::default()
            },
            api: &NoApi,
            files: &source,
            sleeper: &NoSleep,
            keep_going: &|| true,
        };
        let CheckResult::Update(found) = feed.check(&env).unwrap() else {
            panic!("missing candidate")
        };
        assert_eq!(
            found.package_url.as_str(),
            "http://127.0.0.1:1234/feed/FairPlay.Exam-9.0.0-full.nupkg"
        );
        assert_eq!(found.sha256, "ab".repeat(32));
        env.context.locked = true;
        assert!(matches!(feed.check(&env), Ok(CheckResult::Refused(_))));
        env.context.locked = false;
        let bad = Source(
            String::from_utf8(body)
                .unwrap()
                .replace(&"ab".repeat(32), "")
                .into_bytes(),
        );
        env.files = &bad;
        assert!(feed.check(&env).is_err());
    }
    #[test]
    fn release_ignores_environment_without_even_reading_it_and_development_is_scoped() {
        assert!(
            DevelopmentFeed::from_lookup(false, || panic!("release read override"))
                .unwrap()
                .is_none()
        );
        for base in [
            "http://127.0.0.1:1234/feed/",
            "https://updates.example.test/feed/",
            "http://[::1]:8765/feed/",
        ] {
            let feed = DevelopmentFeed::from_lookup(true, || Some(base.into()))
                .unwrap()
                .unwrap();
            assert!(feed.allows(&feed.base().join("releases.win.json").unwrap()));
            assert!(feed.allows(&feed.base().join("FairPlay.Exam-1.2.3-full.nupkg").unwrap()));
            assert!(!feed.allows(&feed.base().join("../outside/releases.win.json").unwrap()));
            assert!(
                !feed.allows(&Url::parse("https://foreign.test/feed/releases.win.json").unwrap())
            );
        }
        for base in [
            "http://public.test/feed/",
            "https://user@updates.test/feed/",
            "https://updates.test/feed/?token=x",
            "https://updates.test/feed/#fragment",
            "file://server/share",
            "relative/feed",
        ] {
            assert!(DevelopmentFeed::parse(base).is_err(), "{base}");
        }
        let directory = std::env::current_dir().unwrap();
        let local = DevelopmentFeed::parse(directory.to_str().unwrap()).unwrap();
        assert_eq!(local.base().scheme(), "file");
        assert!(local.allows(&local.base().join("releases.win.json").unwrap()));
    }
    #[test]
    fn metadata_deadline_is_shared_across_server_feed_and_public_fallback() {
        let start = Instant::now();
        let budget = CheckDeadline::new(start, CHECK_TIMEOUT);
        assert!(budget.permits(start + Duration::from_secs(8)));
        assert!(budget.permits(start + Duration::from_secs(19)));
        assert!(!budget.permits(start + Duration::from_secs(20)));
        assert!(!budget.permits(start + Duration::from_secs(21)));
    }
}
