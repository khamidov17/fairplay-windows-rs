//! Asking the exam server and reading the feed it names: `FindCoreAsync` / `FetchAnswerAsync` of `Updater.cs`.

use crate::cache;
use crate::decision::{Decision, decide};
use crate::download::{ByteSource, Sleeper, fetch_small};
use crate::error::{Result, UpdateError};
use crate::feed::{self, FEED_FILE, FeedRelease, MAX_FEED_BYTES};
use crate::paths::Layout;
use fp_core::update::{LEGACY_PATH, UpdateAnswer, UpdateContext, is_newer, request_path};
use url::Url;

pub struct ApiReply {
    pub status: u16,
    pub body: Vec<u8>,
    pub etag: Option<String>,
}

/// `GET <server>/<path>` over the pinned API transport (`fp_windows::transport::ApiClient`), with an optional
/// `If-None-Match`. `None` = no answer at all (offline, TLS refusal, timeout).
pub trait ApiSource {
    fn cancelled(&self) -> bool {
        false
    }
    fn get(&self, path: &str, if_none_match: Option<&str>) -> Option<ApiReply>;
}

/// An update this client may download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub version: String,
    pub file_name: String,
    pub size: u64,
    pub sha256: String,
    pub package_url: Url,
    /// The running build is below `min_version`: this update is required before an exam.
    pub mandatory: bool,
    /// Installing it would reach the minimum (false = the feed's newest is still below `min_version`).
    pub satisfies_minimum: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckResult {
    Update(Found),
    UpToDate {
        answer: UpdateAnswer,
    },
    /// The server named no feed: show `setup_url` (verify `setup_sha256` after download) to the student.
    Manual {
        decision: Decision,
        answer: UpdateAnswer,
    },
    /// The server announced a newer version but its feed has nothing newer (a publishing lag).
    FeedBehind {
        answer: UpdateAnswer,
    },
    Rejected {
        version: String,
        answer: UpdateAnswer,
    },
    Refused(fp_core::update::Refusal),
    /// No answer (offline, 404 with no legacy answer). The cached answer, if any, still enforces the minimum.
    NoAnswer {
        cached: Option<UpdateAnswer>,
    },
}

/// The server's answer: 200 or 426 with a usable body (cached with its ETag), 304 = the cached answer, 404 = an older
/// server (only the legacy version path), anything else = none.
pub fn fetch_answer(
    api: &dyn ApiSource,
    layout: &Layout,
    server: &Url,
    current: &str,
) -> Option<UpdateAnswer> {
    let cached = cache::read(&layout.update_cache(), server);
    let etag = cached.etag.as_deref().filter(|_| cached.answer.is_some());
    let reply = api.get(&request_path(current), etag)?;
    match reply.status {
        304 => cached.answer,
        200 | 426 => {
            let json: serde_json::Value = serde_json::from_slice(&reply.body).ok()?;
            let answer = UpdateAnswer::parse(&json, server)?;
            if let Ok(text) = std::str::from_utf8(&reply.body) {
                cache::write(&layout.update_cache(), reply.etag.as_deref(), text);
            }
            Some(answer)
        }
        404 => {
            let legacy = api.get(LEGACY_PATH, None)?;
            if !(200..300).contains(&legacy.status) {
                return None;
            }
            let json: serde_json::Value = serde_json::from_slice(&legacy.body).ok()?;
            UpdateAnswer::parse(&json, server)
        }
        _ => None,
    }
}

pub struct CheckEnv<'a> {
    pub layout: &'a Layout,
    pub server: &'a Url,
    pub current: &'a str,
    pub context: UpdateContext,
    pub api: &'a dyn ApiSource,
    pub files: &'a dyn ByteSource,
    pub sleeper: &'a dyn Sleeper,
    pub keep_going: &'a dyn Fn() -> bool,
}

pub fn check_for_update(env: &CheckEnv<'_>) -> Result<CheckResult> {
    if let Err(refusal) = env.context.may_install() {
        return Ok(CheckResult::Refused(refusal));
    }
    let Some(answer) = fetch_answer(env.api, env.layout, env.server, env.current) else {
        if env.api.cancelled() || !(env.keep_going)() {
            return Err(UpdateError::Cancelled);
        }
        return Ok(CheckResult::NoAnswer {
            cached: cache::read(&env.layout.update_cache(), env.server).answer,
        });
    };
    let rejected = cache::read_rejected(&env.layout.update_state());
    match decide(&answer, env.current, env.context, &rejected) {
        Decision::UpToDate => Ok(CheckResult::UpToDate { answer }),
        Decision::Refused(r) => Ok(CheckResult::Refused(r)),
        Decision::Rejected { version } => Ok(CheckResult::Rejected { version, answer }),
        decision @ Decision::ManualInstall { .. } => Ok(CheckResult::Manual { decision, answer }),
        Decision::Available { mandatory, .. } => {
            let feed_url = answer
                .feed_url
                .clone()
                .ok_or(UpdateError::BadAnswer("no feed"))?;
            let feed_file = feed::file_url(&feed_url, FEED_FILE)?;
            let body = fetch_small(
                env.files,
                &feed_file,
                MAX_FEED_BYTES,
                env.sleeper,
                env.keep_going,
            )?;
            let Some(release) = feed::newest_full_release(&body)? else {
                return Ok(CheckResult::FeedBehind { answer });
            };
            if !is_newer(&release.version, env.current) {
                return Ok(CheckResult::FeedBehind { answer });
            }
            if rejected.contains(&release.version) {
                return Ok(CheckResult::Rejected {
                    version: release.version,
                    answer,
                });
            }
            let found = found_from(&release, &feed_url, &answer, mandatory)?;
            Ok(CheckResult::Update(found))
        }
    }
}

fn found_from(
    release: &FeedRelease,
    feed_url: &Url,
    answer: &UpdateAnswer,
    mandatory: bool,
) -> Result<Found> {
    let advertised = answer
        .package_sha256
        .get(&release.file_name.to_lowercase())
        .map(String::as_str);
    let sha256 = feed::required_hash(release, advertised)?;
    let satisfies_minimum = answer
        .minimum
        .as_deref()
        .is_none_or(|min| !is_newer(min, &release.version));
    Ok(Found {
        version: release.version.clone(),
        file_name: release.file_name.clone(),
        size: release.size,
        sha256,
        package_url: feed::file_url(feed_url, &release.file_name)?,
        mandatory,
        satisfies_minimum,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::download::SourceError;
    use crate::download::mock::{Fault, MockSource, NoSleep};
    use crate::paths::test_layout;
    use crate::testutil::TempDir;
    use std::cell::RefCell;

    type Script<'a> = Vec<(&'a str, Option<(u16, &'a str, Option<&'a str>)>)>;

    struct FakeApi {
        replies: RefCell<Vec<(String, Option<ApiReply>)>>,
        seen: RefCell<Vec<(String, Option<String>)>>,
    }

    impl FakeApi {
        fn new(replies: Script<'_>) -> Self {
            Self {
                replies: RefCell::new(
                    replies
                        .into_iter()
                        .map(|(p, r)| {
                            (
                                p.to_owned(),
                                r.map(|(s, b, e)| ApiReply {
                                    status: s,
                                    body: b.as_bytes().to_vec(),
                                    etag: e.map(str::to_owned),
                                }),
                            )
                        })
                        .collect(),
                ),
                seen: Default::default(),
            }
        }
    }

    impl ApiSource for FakeApi {
        fn get(&self, path: &str, inm: Option<&str>) -> Option<ApiReply> {
            self.seen
                .borrow_mut()
                .push((path.to_owned(), inm.map(str::to_owned)));
            let mut r = self.replies.borrow_mut();
            let i = r.iter().position(|(p, _)| p == path)?;
            r.remove(i).1
        }
    }

    fn server() -> Url {
        Url::parse("https://dku.speakupai.uz/").unwrap()
    }

    const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn feed_json(version: &str, sha: Option<&str>) -> Vec<u8> {
        let sha = sha
            .map(|s| format!(r#","SHA256":"{s}""#))
            .unwrap_or_default();
        format!(r#"{{"Assets":[{{"PackageId":"FairPlay.Exam","Version":"{version}","Type":"Full","FileName":"FairPlay.Exam-{version}-full.nupkg"{sha},"Size":12345}}]}}"#).into_bytes()
    }

    fn env<'a>(
        t: &'a TempDir,
        layout: &'a Layout,
        server: &'a Url,
        api: &'a dyn ApiSource,
        files: &'a dyn ByteSource,
        ctx: UpdateContext,
    ) -> CheckEnv<'a> {
        let _ = t;
        CheckEnv {
            layout,
            server,
            current: "0.8.7",
            context: ctx,
            api,
            files,
            sleeper: &NoSleep,
            keep_going: &|| true,
        }
    }

    fn ctx() -> UpdateContext {
        UpdateContext {
            installed: true,
            ..Default::default()
        }
    }

    const ANSWER: &str = r#"{"platform":"windows","latest_version":"0.8.8","min_version":"0.8.8","feed_url":"/app/windows/"}"#;
    const PATH: &str = "api/app/update?platform=windows&version=0.8.7";

    #[test]
    fn finds_the_update_in_the_servers_feed_and_caches_the_answer() {
        let t = TempDir::new("chk1");
        let layout = test_layout(t.path());
        let api = FakeApi::new(vec![(PATH, Some((200, ANSWER, Some("\"e1\""))))]);
        let files = MockSource::new(feed_json("0.8.8", Some(SHA)));
        let s = server();
        let r = check_for_update(&env(&t, &layout, &s, &api, &files, ctx())).unwrap();
        let CheckResult::Update(f) = r else {
            panic!("{r:?}")
        };
        assert_eq!(
            (f.version.as_str(), f.size, f.sha256.as_str()),
            ("0.8.8", 12345, SHA)
        );
        assert_eq!(
            f.package_url.as_str(),
            "https://dku.speakupai.uz/app/windows/FairPlay.Exam-0.8.8-full.nupkg"
        );
        assert!(f.mandatory && f.satisfies_minimum);
        let c = cache::read(&layout.update_cache(), &s);
        assert_eq!(c.etag.as_deref(), Some("\"e1\""));
    }

    #[test]
    fn second_request_sends_the_etag_and_a_304_uses_the_cache() {
        let t = TempDir::new("chk2");
        let layout = test_layout(t.path());
        let s = server();
        let api = FakeApi::new(vec![(PATH, Some((200, ANSWER, Some("\"e1\""))))]);
        let files = MockSource::new(feed_json("0.8.8", Some(SHA)));
        check_for_update(&env(&t, &layout, &s, &api, &files, ctx())).unwrap();
        let api2 = FakeApi::new(vec![(PATH, Some((304, "", None)))]);
        let files = MockSource::new(feed_json("0.8.8", Some(SHA)));
        let r = check_for_update(&env(&t, &layout, &s, &api2, &files, ctx())).unwrap();
        assert!(matches!(r, CheckResult::Update(_)));
        assert_eq!(api2.seen.borrow()[0].1.as_deref(), Some("\"e1\""));
    }

    #[test]
    fn a_426_body_is_a_valid_answer() {
        let t = TempDir::new("chk3");
        let layout = test_layout(t.path());
        let s = server();
        let api = FakeApi::new(vec![(PATH, Some((426, ANSWER, None)))]);
        let files = MockSource::new(feed_json("0.8.8", Some(SHA)));
        assert!(matches!(
            check_for_update(&env(&t, &layout, &s, &api, &files, ctx())).unwrap(),
            CheckResult::Update(_)
        ));
    }

    #[test]
    fn nothing_is_asked_while_locked_or_bound() {
        let t = TempDir::new("chk4");
        let layout = test_layout(t.path());
        let s = server();
        let api = FakeApi::new(vec![]);
        let files = MockSource::new(vec![]);
        for c in [
            UpdateContext {
                installed: true,
                locked: true,
                ..Default::default()
            },
            UpdateContext {
                installed: true,
                exam_bound: true,
                ..Default::default()
            },
            UpdateContext {
                installed: true,
                device_preview: true,
                ..Default::default()
            },
        ] {
            let r = check_for_update(&env(&t, &layout, &s, &api, &files, c)).unwrap();
            assert_eq!(r, CheckResult::Refused(fp_core::update::Refusal::Locked));
        }
        assert!(api.seen.borrow().is_empty());
        assert!(files.requests.borrow().is_empty());
    }

    #[test]
    fn offline_returns_the_cached_answer_for_the_minimum() {
        let t = TempDir::new("chk5");
        let layout = test_layout(t.path());
        let s = server();
        let api = FakeApi::new(vec![(PATH, Some((200, ANSWER, None)))]);
        let files = MockSource::new(feed_json("0.8.8", Some(SHA)));
        check_for_update(&env(&t, &layout, &s, &api, &files, ctx())).unwrap();
        let offline = FakeApi::new(vec![(PATH, None)]);
        let r = check_for_update(&env(&t, &layout, &s, &offline, &files, ctx())).unwrap();
        let CheckResult::NoAnswer { cached: Some(a) } = r else {
            panic!("{r:?}")
        };
        assert!(a.below_minimum("0.8.7"));
    }

    #[test]
    fn legacy_path_is_used_after_a_404() {
        let t = TempDir::new("chk6");
        let layout = test_layout(t.path());
        let s = server();
        let api = FakeApi::new(vec![
            (PATH, Some((404, "", None))),
            (
                "api/app/version",
                Some((200, r#"{"min_app_version":"0.9.0"}"#, None)),
            ),
        ]);
        let files = MockSource::new(vec![]);
        let r = check_for_update(&env(&t, &layout, &s, &api, &files, ctx())).unwrap();
        // only a minimum, no feed: manual install
        assert!(matches!(r, CheckResult::Manual { .. }));
        let api = FakeApi::new(vec![
            (PATH, Some((404, "", None))),
            ("api/app/version", Some((500, "", None))),
        ]);
        assert!(matches!(
            check_for_update(&env(&t, &layout, &s, &api, &files, ctx())).unwrap(),
            CheckResult::NoAnswer { .. }
        ));
    }

    #[test]
    fn up_to_date_makes_no_feed_request() {
        let t = TempDir::new("chk7");
        let layout = test_layout(t.path());
        let s = server();
        let api = FakeApi::new(vec![(
            PATH,
            Some((
                200,
                r#"{"latest_version":"0.8.7","feed_url":"/app/windows/"}"#,
                None,
            )),
        )]);
        let files = MockSource::new(vec![]);
        assert!(matches!(
            check_for_update(&env(&t, &layout, &s, &api, &files, ctx())).unwrap(),
            CheckResult::UpToDate { .. }
        ));
        assert!(files.requests.borrow().is_empty());
    }

    #[test]
    fn feed_without_anything_newer_is_reported_not_applied() {
        let t = TempDir::new("chk8");
        let layout = test_layout(t.path());
        let s = server();
        let api = FakeApi::new(vec![(PATH, Some((200, ANSWER, None)))]);
        let files = MockSource::new(feed_json("0.8.7", Some(SHA)));
        assert!(matches!(
            check_for_update(&env(&t, &layout, &s, &api, &files, ctx())).unwrap(),
            CheckResult::FeedBehind { .. }
        ));
    }

    #[test]
    fn server_and_feed_hashes_must_agree() {
        let t = TempDir::new("chk9");
        let layout = test_layout(t.path());
        let s = server();
        let answer = format!(
            r#"{{"latest_version":"0.8.8","feed_url":"/app/windows/","package_sha256":{{"FairPlay.Exam-0.8.8-full.nupkg":"{}"}}}}"#,
            "b".repeat(64)
        );
        let api = FakeApi::new(vec![(PATH, Some((200, &answer, None)))]);
        let files = MockSource::new(feed_json("0.8.8", Some(SHA)));
        assert!(matches!(
            check_for_update(&env(&t, &layout, &s, &api, &files, ctx())),
            Err(UpdateError::HashMismatch)
        ));
        // the server's hash alone is enough when the feed has none
        let api = FakeApi::new(vec![(PATH, Some((200, &answer, None)))]);
        let files = MockSource::new(feed_json("0.8.8", None));
        let CheckResult::Update(f) =
            check_for_update(&env(&t, &layout, &s, &api, &files, ctx())).unwrap()
        else {
            panic!()
        };
        assert_eq!(f.sha256, "b".repeat(64));
        // no hash anywhere: refused
        let api = FakeApi::new(vec![(PATH, Some((200, ANSWER, None)))]);
        let files = MockSource::new(feed_json("0.8.8", None));
        assert!(check_for_update(&env(&t, &layout, &s, &api, &files, ctx())).is_err());
    }

    #[test]
    fn a_broken_feed_is_an_error_not_an_update() {
        let t = TempDir::new("chk10");
        let layout = test_layout(t.path());
        let s = server();
        let api = FakeApi::new(vec![(PATH, Some((200, ANSWER, None)))]);
        let files = MockSource::new(b"<html>".to_vec());
        assert!(check_for_update(&env(&t, &layout, &s, &api, &files, ctx())).is_err());
        let api = FakeApi::new(vec![(PATH, Some((200, ANSWER, None)))]);
        let files = MockSource::new(vec![]).with(&[Fault::Status(404)]);
        assert!(check_for_update(&env(&t, &layout, &s, &api, &files, ctx())).is_err());
        let _ = SourceError::Refused;
    }

    #[test]
    fn a_rolled_back_version_is_not_offered_again() {
        let t = TempDir::new("chk11");
        let layout = test_layout(t.path());
        cache::add_rejected(&layout.update_state(), "0.8.8");
        let s = server();
        let api = FakeApi::new(vec![(PATH, Some((200, ANSWER, None)))]);
        let files = MockSource::new(feed_json("0.8.8", Some(SHA)));
        let r = check_for_update(&env(&t, &layout, &s, &api, &files, ctx())).unwrap();
        assert!(matches!(r, CheckResult::Rejected { .. }));
    }

    #[test]
    fn feed_newest_below_the_minimum_is_flagged() {
        let t = TempDir::new("chk12");
        let layout = test_layout(t.path());
        let s = server();
        let api = FakeApi::new(vec![(
            PATH,
            Some((
                200,
                r#"{"latest_version":"0.8.9","min_version":"0.9.0","feed_url":"/app/windows/"}"#,
                None,
            )),
        )]);
        let files = MockSource::new(feed_json("0.8.9", Some(SHA)));
        let CheckResult::Update(f) =
            check_for_update(&env(&t, &layout, &s, &api, &files, ctx())).unwrap()
        else {
            panic!()
        };
        assert!(f.mandatory && !f.satisfies_minimum);
    }
}
