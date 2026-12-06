//! What to do with the server's answer. The pure rules (version order, minimum, context gates, hashes, jitter)
//! are `fp_core::update`; this module only combines them the way `Updater.cs` / `UpdatePolicy.cs` do.

use fp_core::update::{
    FIRST_RECHECK_DELAY, FORCED_JITTER_SECONDS, LAUNCH_JITTER_SECONDS, RECHECK_INTERVAL,
    RECHECK_JITTER_SECONDS, Refusal, UpdateAnswer, UpdateContext, jitter,
};
use std::time::Duration;
use url::Url;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// The server says this build is current (and not below the minimum).
    UpToDate,
    /// A newer build exists and the server named a feed. `mandatory` = this build is below `min_version`.
    Available {
        version: Option<String>,
        mandatory: bool,
    },
    /// Newer build or below the minimum, but the server named no feed: the student installs by hand from `setup_url`.
    ManualInstall {
        version: Option<String>,
        setup_url: Option<Url>,
        setup_sha256: Option<String>,
        mandatory: bool,
    },
    /// The wanted version already failed its first-start health check on this PC and was rolled back.
    Rejected { version: String },
    /// Locked, exam bound, device test, or not an installed copy. Nothing is checked or applied.
    Refused(Refusal),
}

pub fn decide(
    answer: &UpdateAnswer,
    current: &str,
    context: UpdateContext,
    rejected: &[String],
) -> Decision {
    if let Err(refusal) = context.may_install() {
        return Decision::Refused(refusal);
    }
    let mandatory = answer.below_minimum(current);
    let newer = answer.newer_available(current);
    if !mandatory && !newer {
        return Decision::UpToDate;
    }
    let version = if newer {
        answer.latest.clone()
    } else {
        answer.minimum.clone()
    };
    if answer.feed_url.is_none() {
        return Decision::ManualInstall {
            version,
            setup_url: answer.setup_url.clone(),
            setup_sha256: answer.setup_sha256.clone(),
            mandatory,
        };
    }
    if let Some(version) = &version
        && rejected.iter().any(|r| r == version)
    {
        return Decision::Rejected {
            version: version.clone(),
        };
    }
    Decision::Available { version, mandatory }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExamEntry {
    Allowed,
    /// This build is below the server's minimum: it must update before an exam (the update-required screen).
    MustUpdate {
        minimum: String,
    },
}

/// May an exam start with this build? Only the minimum matters; an offline start with no cached answer is allowed
/// (the server's own 426 gate still applies on the exam endpoints).
pub fn exam_entry(answer: Option<&UpdateAnswer>, current: &str) -> ExamEntry {
    match answer {
        Some(a) if a.below_minimum(current) => ExamEntry::MustUpdate {
            minimum: a.minimum.clone().unwrap_or_default(),
        },
        _ => ExamEntry::Allowed,
    }
}

/// Delay before the first background check after launch: a room opens the app together, so it is spread; below the
/// minimum it is almost immediate.
pub fn first_check_delay(below_minimum: bool, unit_random: f64) -> Duration {
    if below_minimum {
        jitter(unit_random, FORCED_JITTER_SECONDS)
    } else {
        FIRST_RECHECK_DELAY + jitter(unit_random, LAUNCH_JITTER_SECONDS)
    }
}

pub fn recheck_delay(unit_random: f64) -> Duration {
    RECHECK_INTERVAL + jitter(unit_random, RECHECK_JITTER_SECONDS)
}

/// Reasons sent to the page (`updateFailed`), the same words as the C# page contract.
pub fn page_reason(refusal: Refusal) -> &'static str {
    refusal.wire_reason()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn server() -> Url {
        Url::parse("https://dku.speakupai.uz/").unwrap()
    }

    fn answer(v: serde_json::Value) -> UpdateAnswer {
        UpdateAnswer::parse(&v, &server()).unwrap()
    }

    fn ctx() -> UpdateContext {
        UpdateContext {
            installed: true,
            ..Default::default()
        }
    }

    #[test]
    fn current_build_is_up_to_date() {
        let a = answer(json!({"latest_version": "0.8.8", "feed_url": "/app/windows/"}));
        assert_eq!(decide(&a, "0.8.8", ctx(), &[]), Decision::UpToDate);
        assert_eq!(decide(&a, "0.9.0", ctx(), &[]), Decision::UpToDate);
    }

    #[test]
    fn newer_with_feed_is_available_and_below_minimum_is_mandatory() {
        let a = answer(
            json!({"latest_version": "0.8.8", "min_version": "0.8.8", "feed_url": "/app/windows/"}),
        );
        assert_eq!(
            decide(&a, "0.8.7", ctx(), &[]),
            Decision::Available {
                version: Some("0.8.8".into()),
                mandatory: true
            }
        );
        let b = answer(
            json!({"latest_version": "0.8.8", "min_version": "0.8.0", "feed_url": "/app/windows/"}),
        );
        assert_eq!(
            decide(&b, "0.8.7", ctx(), &[]),
            Decision::Available {
                version: Some("0.8.8".into()),
                mandatory: false
            }
        );
    }

    #[test]
    fn minimum_alone_with_a_feed_is_mandatory() {
        let a = answer(json!({"min_version": "0.9.0", "feed_url": "/app/windows/"}));
        assert_eq!(
            decide(&a, "0.8.7", ctx(), &[]),
            Decision::Available {
                version: Some("0.9.0".into()),
                mandatory: true
            }
        );
    }

    #[test]
    fn no_feed_means_manual_install() {
        let a = answer(json!({"latest_version": "0.8.8", "min_version": "0.8.8",
            "setup_url": "https://dku.speakupai.uz/app/windows/FairPlay-Windows-Setup.exe", "setup_sha256": "a".repeat(64)}));
        match decide(&a, "0.8.7", ctx(), &[]) {
            Decision::ManualInstall {
                mandatory,
                setup_url,
                ..
            } => {
                assert!(mandatory);
                assert!(setup_url.is_some());
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn lock_bound_preview_and_not_installed_refuse_everything() {
        let a = answer(
            json!({"latest_version": "0.8.8", "min_version": "0.8.8", "feed_url": "/app/windows/"}),
        );
        for context in [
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
            assert_eq!(
                decide(&a, "0.8.7", context, &[]),
                Decision::Refused(Refusal::Locked)
            );
        }
        assert_eq!(
            decide(&a, "0.8.7", UpdateContext::default(), &[]),
            Decision::Refused(Refusal::NotInstalled)
        );
        // locked wins over not installed, like RefuseReason
        assert_eq!(
            decide(
                &a,
                "0.8.7",
                UpdateContext {
                    locked: true,
                    ..Default::default()
                },
                &[]
            ),
            Decision::Refused(Refusal::Locked)
        );
    }

    #[test]
    fn a_rolled_back_version_is_not_retried() {
        let a = answer(json!({"latest_version": "0.8.8", "feed_url": "/app/windows/"}));
        assert_eq!(
            decide(&a, "0.8.7", ctx(), &["0.8.8".to_owned()]),
            Decision::Rejected {
                version: "0.8.8".into()
            }
        );
        let b = answer(json!({"latest_version": "0.8.9", "feed_url": "/app/windows/"}));
        assert!(matches!(
            decide(&b, "0.8.7", ctx(), &["0.8.8".to_owned()]),
            Decision::Available { .. }
        ));
    }

    #[test]
    fn exam_entry_requires_the_minimum() {
        let a = answer(json!({"min_version": "0.8.8"}));
        assert_eq!(exam_entry(Some(&a), "0.8.8"), ExamEntry::Allowed);
        assert_eq!(
            exam_entry(Some(&a), "0.8.7"),
            ExamEntry::MustUpdate {
                minimum: "0.8.8".into()
            }
        );
        assert_eq!(exam_entry(None, "0.1.0"), ExamEntry::Allowed);
        // an unparsable current version is never "below"
        assert_eq!(exam_entry(Some(&a), "garbage"), ExamEntry::Allowed);
    }

    #[test]
    fn schedule_uses_the_c_sharp_numbers() {
        assert_eq!(first_check_delay(false, 0.0), Duration::from_secs(10));
        assert_eq!(first_check_delay(false, 1.0), Duration::from_secs(30));
        assert_eq!(first_check_delay(true, 1.0), Duration::from_secs(3));
        assert_eq!(first_check_delay(true, f64::NAN), Duration::ZERO);
        assert_eq!(recheck_delay(0.0), Duration::from_secs(6 * 3600));
        assert_eq!(recheck_delay(1.0), Duration::from_secs(6 * 3600 + 1800));
    }

    #[test]
    fn page_reasons_match_the_contract() {
        assert_eq!(page_reason(Refusal::Locked), "locked");
        assert_eq!(page_reason(Refusal::NotInstalled), "not_installed");
    }
}
