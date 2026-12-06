use crate::check::{CheckEnv, CheckResult, Found};
use crate::download::{ByteSource, fetch_small};
use crate::error::{Result, UpdateError};
use crate::{cache, feed};
use fp_core::update::{UpdateAnswer, is_newer};
use serde::Deserialize;
use std::collections::BTreeMap;
use url::Url;

pub const REPOSITORY: &str = "avazbekkhamidovedu-creator/fairplay-download";
pub const LATEST_API: &str =
    "https://api.github.com/repos/avazbekkhamidovedu-creator/fairplay-download/releases/latest";
pub const LATEST_PAGE: &str =
    "https://github.com/avazbekkhamidovedu-creator/fairplay-download/releases/latest";
pub const MAX_REDIRECTS: usize = 3;
pub const MAX_METADATA: u64 = 1024 * 1024;

#[derive(Debug)]
pub struct Release {
    tag: String,
    assets: BTreeMap<String, (Url, u64)>,
}
impl Release {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        #[derive(Deserialize)]
        struct Asset {
            name: String,
            browser_download_url: String,
            size: u64,
        }
        #[derive(Deserialize)]
        struct Wire {
            tag_name: String,
            draft: bool,
            prerelease: bool,
            assets: Vec<Asset>,
        }
        if bytes.len() > MAX_METADATA as usize {
            return Err(UpdateError::TooLarge);
        }
        let wire: Wire = serde_json::from_slice(bytes)
            .map_err(|_| UpdateError::BadFeed("invalid public release"))?;
        if wire.draft || wire.prerelease || !valid_tag(&wire.tag_name) || wire.assets.len() > 256 {
            return Err(UpdateError::BadFeed("invalid stable public release"));
        }
        let mut assets = BTreeMap::new();
        for asset in wire.assets {
            if asset.name.len() > 200
                || asset.name.is_empty()
                || !asset
                    .name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-_+".contains(&b))
            {
                return Err(UpdateError::BadFeed("invalid public asset name"));
            }
            let url = Url::parse(&asset.browser_download_url)
                .map_err(|_| UpdateError::BadFeed("invalid public asset URL"))?;
            let expected = format!(
                "https://github.com/{REPOSITORY}/releases/download/{}/{}",
                wire.tag_name, asset.name
            );
            if url.as_str() != expected || assets.insert(asset.name, (url, asset.size)).is_some() {
                return Err(UpdateError::BadFeed("public asset outside release"));
            }
        }
        Ok(Self {
            tag: wire.tag_name,
            assets,
        })
    }
    pub fn feed_url(&self) -> Result<&Url> {
        self.assets
            .get(feed::FEED_FILE)
            .filter(|(_, size)| *size > 0 && *size <= feed::MAX_FEED_BYTES)
            .map(|(url, _)| url)
            .ok_or(UpdateError::BadFeed("public release has no feed"))
    }
    pub fn found(
        &self,
        bytes: &[u8],
        current: &str,
        answer: Option<&UpdateAnswer>,
        rejected: &[String],
    ) -> Result<Option<Found>> {
        let Some(release) = feed::newest_full_release(bytes)? else {
            return Ok(None);
        };
        if !is_newer(&release.version, current) || rejected.contains(&release.version) {
            return Ok(None);
        }
        let tag = self.tag.strip_prefix(['v', 'V']).unwrap_or(&self.tag);
        if release.version != tag {
            return Err(UpdateError::BadFeed(
                "public feed and release versions differ",
            ));
        }
        let (package_url, size) = self
            .assets
            .get(&release.file_name)
            .ok_or(UpdateError::BadFeed("public release lacks full package"))?;
        if *size != release.size {
            return Err(UpdateError::BadFeed("public asset size differs from feed"));
        }
        let hash = feed::required_hash(&release, None)?;
        Ok(Some(Found {
            version: release.version,
            file_name: release.file_name,
            size: release.size,
            sha256: hash,
            package_url: package_url.clone(),
            mandatory: answer.is_some_and(|a| a.below_minimum(current)),
            satisfies_minimum: answer
                .and_then(|a| a.minimum.as_deref())
                .is_none_or(|min| !is_newer(min, tag)),
        }))
    }
}
fn valid_tag(tag: &str) -> bool {
    let version = tag.strip_prefix(['v', 'V']).unwrap_or(tag);
    tag.len() <= 128
        && crate::paths::valid_version_component(version)
        && !version.contains('-')
        && is_newer(version, "0.0.0")
}
pub fn initial_url_allowed(url: &Url) -> bool {
    if !plain_https(url) || url.query().is_some() {
        return false;
    }
    if url.as_str() == LATEST_API {
        return true;
    }
    if url.host_str() != Some("github.com") {
        return false;
    }
    let prefix = format!("/{REPOSITORY}/releases/download/");
    let Some(rest) = url.path().strip_prefix(&prefix) else {
        return false;
    };
    let Some((tag, file)) = rest.split_once('/') else {
        return false;
    };
    valid_tag(tag)
        && (file == feed::FEED_FILE
            || (file.starts_with("FairPlay.Exam-")
                && file.ends_with("-full.nupkg")
                && file.len() <= 200
                && file
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-_+".contains(&b))))
}
fn plain_https(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && url.as_str().len() <= 8192
}
pub fn redirect_allowed(initial: &Url, from: &Url, to: &Url, hops: usize) -> bool {
    if hops >= MAX_REDIRECTS
        || !initial_url_allowed(initial)
        || initial.as_str() == LATEST_API
        || !plain_https(to)
    {
        return false;
    }
    if from == initial && to == initial {
        return false;
    }
    to.host_str() == Some("release-assets.githubusercontent.com")
        && to.path().starts_with("/github-production-release-asset/")
        && !to.path().contains('%')
        && to.query().is_some_and(|q| {
            q.len() <= 6144 && q.is_ascii() && !q.bytes().any(|b| b.is_ascii_control())
        })
        && matches!(
            from.host_str(),
            Some("github.com" | "release-assets.githubusercontent.com")
        )
}

pub fn check_with_public(env: &CheckEnv<'_>, public: &dyn ByteSource) -> Result<CheckResult> {
    let primary = crate::check::check_for_update(env);
    if matches!(&primary, Err(UpdateError::Cancelled)) || env.api.cancelled() {
        return Err(UpdateError::Cancelled);
    }
    if matches!(
        &primary,
        Ok(CheckResult::Update(_) | CheckResult::UpToDate { .. } | CheckResult::Refused(_))
    ) {
        return primary;
    }
    if !(env.keep_going)() {
        return Err(UpdateError::Cancelled);
    }
    let answer = cache::read(&env.layout.update_cache(), env.server).answer;
    let fallback = (|| {
        let metadata = fetch_small(
            public,
            &Url::parse(LATEST_API).expect("fixed public URL"),
            MAX_METADATA,
            env.sleeper,
            env.keep_going,
        )?;
        let release = Release::parse(&metadata)?;
        let feed = fetch_small(
            public,
            release.feed_url()?,
            feed::MAX_FEED_BYTES,
            env.sleeper,
            env.keep_going,
        )?;
        release.found(
            &feed,
            env.current,
            answer.as_ref(),
            &cache::read_rejected(&env.layout.update_state()),
        )
    })();
    match fallback {
        Ok(Some(found)) => Ok(CheckResult::Update(found)),
        Err(UpdateError::Cancelled) => Err(UpdateError::Cancelled),
        _ => primary,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::{ApiReply, ApiSource};
    use crate::download::{Opened, SourceError, mock::NoSleep};
    use crate::paths::test_layout;
    use crate::testutil::TempDir;
    use fp_core::update::UpdateContext;
    use std::cell::Cell;
    use std::io::Cursor;
    fn metadata() -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({"tag_name":"v1.2.3","draft":false,"prerelease":false,"assets":[
        {"name":"releases.win.json","size":500,"browser_download_url":format!("https://github.com/{REPOSITORY}/releases/download/v1.2.3/releases.win.json")},
        {"name":"FairPlay.Exam-1.2.3-full.nupkg","size":123,"browser_download_url":format!("https://github.com/{REPOSITORY}/releases/download/v1.2.3/FairPlay.Exam-1.2.3-full.nupkg")}
    ]})).unwrap()
    }
    fn feed() -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({"Assets":[{"PackageId":"FairPlay.Exam","Version":"1.2.3","Type":"Full","FileName":"FairPlay.Exam-1.2.3-full.nupkg","Size":123,"SHA256":"ab".repeat(32)}]})).unwrap()
    }
    #[test]
    fn fixed_repo_stable_release_requires_matching_version_size_hash_and_asset() {
        let release = Release::parse(&metadata()).unwrap();
        let found = release.found(&feed(), "1.0.0", None, &[]).unwrap().unwrap();
        assert_eq!(found.size, 123);
        assert!(
            release
                .found(&feed(), "1.2.3", None, &[])
                .unwrap()
                .is_none()
        );
        assert!(
            release
                .found(&feed(), "1.0.0", None, &["1.2.3".into()])
                .unwrap()
                .is_none()
        );
        let wrong = String::from_utf8(metadata())
            .unwrap()
            .replace(REPOSITORY, "attacker/project");
        assert!(Release::parse(wrong.as_bytes()).is_err());
        let duplicate = String::from_utf8(metadata())
            .unwrap()
            .replace("\"draft\":false", "\"draft\":true");
        assert!(Release::parse(duplicate.as_bytes()).is_err());
        let bad = String::from_utf8(feed()).unwrap().replace("1.2.3", "1.2.4");
        assert!(release.found(bad.as_bytes(), "1.0.0", None, &[]).is_err());
        let mut answer = UpdateAnswer::parse(
            &serde_json::json!({"latest_version":"1.2.3","min_version":"2.0.0"}),
            &Url::parse("https://exam.test").unwrap(),
        )
        .unwrap();
        let found = release
            .found(&feed(), "1.0.0", Some(&answer), &[])
            .unwrap()
            .unwrap();
        assert!(found.mandatory);
        assert!(!found.satisfies_minimum);
        answer
            .package_sha256
            .insert(found.file_name.to_lowercase(), "cd".repeat(32));
        let public = release
            .found(&feed(), "1.0.0", Some(&answer), &[])
            .unwrap()
            .unwrap();
        assert_eq!(public.sha256, "ab".repeat(32));
        assert!(public.mandatory);
        assert!(!public.satisfies_minimum);
        let missing_hash = String::from_utf8(feed())
            .unwrap()
            .replace(&"ab".repeat(32), "");
        assert!(
            release
                .found(missing_hash.as_bytes(), "1.0.0", Some(&answer), &[])
                .is_err()
        );
    }
    #[test]
    fn redirects_only_follow_fixed_release_to_exact_https_asset_host_with_limit() {
        let start = Release::parse(&metadata())
            .unwrap()
            .feed_url()
            .unwrap()
            .clone();
        let asset=Url::parse("https://release-assets.githubusercontent.com/github-production-release-asset/1/2?sig=abc").unwrap();
        assert!(initial_url_allowed(&start));
        assert!(redirect_allowed(&start, &start, &asset, 0));
        for target in [
            "http://release-assets.githubusercontent.com/github-production-release-asset/1/2?sig=x",
            "https://evil.test/github-production-release-asset/1/2?sig=x",
            "https://release-assets.githubusercontent.com.evil.test/github-production-release-asset/1/2?sig=x",
            "https://user@release-assets.githubusercontent.com/github-production-release-asset/1/2?sig=x",
            "https://release-assets.githubusercontent.com:444/github-production-release-asset/1/2?sig=x",
        ] {
            assert!(!redirect_allowed(
                &start,
                &start,
                &Url::parse(target).unwrap(),
                0
            ));
        }
        assert!(!redirect_allowed(&start, &start, &asset, MAX_REDIRECTS));
        assert!(!redirect_allowed(
            &Url::parse(LATEST_API).unwrap(),
            &Url::parse(LATEST_API).unwrap(),
            &asset,
            0
        ));
    }
    struct Api(Option<serde_json::Value>);
    impl ApiSource for Api {
        fn get(&self, _: &str, _: Option<&str>) -> Option<ApiReply> {
            self.0.as_ref().map(|v| ApiReply {
                status: 200,
                body: serde_json::to_vec(v).unwrap(),
                etag: None,
            })
        }
    }
    struct Public(Cell<usize>);
    impl ByteSource for Public {
        fn open(&self, url: &Url, _: u64) -> std::result::Result<Opened, SourceError> {
            self.0.set(self.0.get() + 1);
            let body = if url.as_str() == LATEST_API {
                metadata()
            } else {
                feed()
            };
            Ok(Opened {
                status: 200,
                content_length: Some(body.len() as u64),
                content_range: None,
                reader: Box::new(Cursor::new(body)),
            })
        }
    }
    struct Failure(SourceError);
    impl ByteSource for Failure {
        fn open(&self, _: &Url, _: u64) -> std::result::Result<Opened, SourceError> {
            Err(self.0)
        }
    }
    struct CancelledApi;
    impl ApiSource for CancelledApi {
        fn cancelled(&self) -> bool {
            true
        }
        fn get(&self, _: &str, _: Option<&str>) -> Option<ApiReply> {
            None
        }
    }
    #[test]
    fn failed_server_feed_falls_back_but_cancellation_never_does() {
        let dir = TempDir::new("public-fallback-cancel");
        let layout = test_layout(dir.path());
        let server = Url::parse("https://exam.test").unwrap();
        let public = Public(Cell::new(0));
        let api = Api(Some(
            serde_json::json!({"latest_version":"1.2.3","feed_url":"https://exam.test/app/windows/"}),
        ));
        let failure = Failure(SourceError::Refused);
        let cancelled = Failure(SourceError::Cancelled);
        let mut env = CheckEnv {
            layout: &layout,
            server: &server,
            current: "1.0.0",
            context: UpdateContext {
                installed: true,
                ..Default::default()
            },
            api: &api,
            files: &failure,
            sleeper: &NoSleep,
            keep_going: &|| true,
        };
        assert!(matches!(
            check_with_public(&env, &public),
            Ok(CheckResult::Update(_))
        ));
        assert_eq!(public.0.get(), 2);
        env.files = &cancelled;
        assert!(matches!(
            check_with_public(&env, &public),
            Err(UpdateError::Cancelled)
        ));
        assert_eq!(public.0.get(), 2);
        env.api = &CancelledApi;
        env.files = &failure;
        assert!(matches!(
            check_with_public(&env, &public),
            Err(UpdateError::Cancelled)
        ));
        assert_eq!(public.0.get(), 2);
    }
    #[test]
    fn failed_public_service_preserves_manual_setup_and_hash() {
        let dir = TempDir::new("public-fallback-manual");
        let layout = test_layout(dir.path());
        let server = Url::parse("https://exam.test").unwrap();
        let api = Api(Some(
            serde_json::json!({"latest_version":"1.2.3","setup_url":"https://exam.test/Setup.exe","setup_sha256":"ab".repeat(32)}),
        ));
        let failure = Failure(SourceError::Refused);
        let env = CheckEnv {
            layout: &layout,
            server: &server,
            current: "1.0.0",
            context: UpdateContext {
                installed: true,
                ..Default::default()
            },
            api: &api,
            files: &failure,
            sleeper: &NoSleep,
            keep_going: &|| true,
        };
        let CheckResult::Manual { answer, .. } = check_with_public(&env, &failure).unwrap() else {
            panic!("manual fallback lost")
        };
        assert_eq!(
            answer.setup_url.unwrap().as_str(),
            "https://exam.test/Setup.exe"
        );
        assert_eq!(answer.setup_sha256, Some("ab".repeat(32)));
    }
    #[test]
    fn fallback_is_skipped_for_current_or_locked_and_used_only_for_missing_or_failed_feed() {
        let dir = TempDir::new("public-fallback");
        let layout = test_layout(dir.path());
        let server = Url::parse("https://exam.test").unwrap();
        let public = Public(Cell::new(0));
        let api = Api(Some(serde_json::json!({"latest_version":"1.0.0"})));
        let context = UpdateContext {
            installed: true,
            ..Default::default()
        };
        let mut env = CheckEnv {
            layout: &layout,
            server: &server,
            current: "1.0.0",
            context,
            api: &api,
            files: &public,
            sleeper: &NoSleep,
            keep_going: &|| true,
        };
        assert!(matches!(
            check_with_public(&env, &public).unwrap(),
            CheckResult::UpToDate { .. }
        ));
        assert_eq!(public.0.get(), 0);
        let absent = Api(None);
        env.api = &absent;
        assert!(matches!(
            check_with_public(&env, &public).unwrap(),
            CheckResult::Update(_)
        ));
        assert_eq!(public.0.get(), 2);
        env.context.locked = true;
        assert!(matches!(
            check_with_public(&env, &public).unwrap(),
            CheckResult::Refused(_)
        ));
        assert_eq!(public.0.get(), 2);
    }
}
