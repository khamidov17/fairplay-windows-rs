use fp_core::connect::exit::ExitDecision;
use fp_core::connect::generic::{Action, PRACTICE_WAIT, Setup};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Cancel,
    KeepWorking,
    CloseListedApps,
    Leave,
    EnterExitCode,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Button {
    text: &'static str,
    choice: Choice,
}

impl Button {
    pub fn text(&self) -> &'static str {
        self.text
    }

    pub fn choice(&self) -> Choice {
        self.choice
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sheet {
    title: &'static str,
    text: String,
    apps: Vec<String>,
    buttons: Vec<Button>,
    wait: Duration,
}

impl Sheet {
    fn exit(title: &'static str, text: &str, secondary: Option<Button>, wait: Duration) -> Self {
        let mut buttons = vec![Button {
            text: "Keep working",
            choice: Choice::KeepWorking,
        }];
        buttons.extend(secondary);
        Self {
            title,
            text: text.to_owned(),
            apps: vec![],
            buttons,
            wait,
        }
    }

    pub fn generic(setup: Setup) -> Option<Self> {
        let leave = Some(Button {
            text: "Leave",
            choice: Choice::Leave,
        });
        Some(match setup.quit_action() {
            Action::AskTeacher => Self::exit(
                "Ask your teacher",
                "You cannot leave this exam on your own. Your teacher can release this PC from FairPlay, or give you an exit code. Your work stays as it is.",
                Some(Button {
                    text: "Enter exit code",
                    choice: Choice::EnterExitCode,
                }),
                Duration::ZERO,
            ),
            Action::LeaveAfterWait => Self::exit(
                "Leave this exam?",
                "The page stays open for a minute so nothing you already sent is lost. Then this PC unlocks.",
                leave,
                PRACTICE_WAIT,
            ),
            Action::LeaveWithWarning => Self::exit(
                "Leave this exam?",
                "Leaving is recorded with the time. Make sure you submitted on the website first. The page stays open for a minute, then this PC unlocks.",
                leave,
                Duration::ZERO,
            ),
            _ => return None,
        })
    }

    pub fn connect(decision: ExitDecision) -> Option<Self> {
        let leave = Some(Button {
            text: "Leave now",
            choice: Choice::Leave,
        });
        Some(match decision {
            ExitDecision::ConfirmThenLeave { seconds } => Self::exit(
                "Leave this exam?",
                "You have not answered anything yet. Leaving ends this exam attempt and is recorded as \"left before answering\".",
                leave,
                Duration::from_secs(seconds),
            ),
            ExitDecision::LeaveOffline => Self::exit(
                "Leave this exam?",
                "FairPlay could not be reached for a minute, so you may leave. This is recorded as \"left while offline\".",
                leave,
                Duration::ZERO,
            ),
            ExitDecision::Refuse(message) => Self::exit(
                "You cannot leave this exam yet",
                message,
                None,
                Duration::ZERO,
            ),
            ExitDecision::Unlock(_) => return None,
        })
    }

    /// The one question before an exam locks this PC. Shown only when apps are in the way (with
    /// none the exam locks at once and nothing is asked, so no sheet exists: `None`). The only
    /// answers are "Close them and lock" and Cancel; there is no "lock without closing".
    pub fn prelock(host: &str, apps: &[&str]) -> Option<Self> {
        if !display_safe(host, 253) || apps.len() > 128 {
            return None;
        }
        let mut names = Vec::new();
        for name in apps {
            if !display_safe(name, 160) {
                return None;
            }
            if !names
                .iter()
                .any(|prior: &String| prior.eq_ignore_ascii_case(name))
            {
                names.push((*name).to_owned());
            }
        }
        if names.is_empty() {
            return None;
        }
        names.sort_by_cached_key(|name| name.to_lowercase());
        let buttons = vec![
            Button {
                text: "Cancel",
                choice: Choice::Cancel,
            },
            Button {
                text: "Close them and lock",
                choice: Choice::CloseListedApps,
            },
        ];
        let text = format!(
            "This exam on {host} locks this PC until you hand it in.\r\n\r\nTo lock this PC, the listed apps must be closed. Each app is asked to quit and may ask you to save. FairPlay never forces an app to quit, so nothing you did not save is lost."
        );
        Some(Self {
            title: "Close other apps?",
            text,
            apps: names,
            buttons,
            wait: Duration::ZERO,
        })
    }

    pub fn title(&self) -> &'static str {
        self.title
    }
    pub fn text(&self) -> &str {
        &self.text
    }
    pub fn apps(&self) -> &[String] {
        &self.apps
    }
    pub fn buttons(&self) -> &[Button] {
        &self.buttons
    }
    pub fn safe_choice(&self) -> Choice {
        self.buttons[0].choice
    }
    pub fn remaining(&self, elapsed: Duration) -> u64 {
        let left = self.wait.saturating_sub(elapsed);
        left.as_secs()
            .saturating_add(u64::from(left.subsec_nanos() != 0))
    }
    pub fn choose(&self, index: usize, elapsed: Duration) -> Option<Choice> {
        let button = self.buttons.get(index)?;
        if button.choice == Choice::Leave && self.remaining(elapsed) != 0 {
            None
        } else {
            Some(button.choice)
        }
    }
    pub fn label(&self, index: usize, elapsed: Duration) -> Option<String> {
        let button = self.buttons.get(index)?;
        let remaining = self.remaining(elapsed);
        Some(if button.choice == Choice::Leave && remaining != 0 {
            format!("Leave ({remaining})")
        } else {
            button.text.to_owned()
        })
    }
}

fn display_safe(value: &str, limit: usize) -> bool {
    !value.trim().is_empty()
        && value.len() <= limit
        && !value.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fp_core::connect::exit::{CONFIRM_SECONDS, EndReason, REFUSAL, WAITING};
    use fp_core::connect::generic::{ExamType, SiteState};

    #[test]
    fn every_generic_setup_preserves_the_safe_default_and_teacher_rules() {
        for exam in [
            ExamType::Practice,
            ExamType::HomeGraded,
            ExamType::Supervised,
        ] {
            for site in [
                SiteState::Connected,
                SiteState::Registered,
                SiteState::Unregistered,
            ] {
                let setup = Setup::for_attempt(exam, site);
                let sheet = Sheet::generic(setup).unwrap();
                assert_eq!(sheet.safe_choice(), Choice::KeepWorking);
                let secondary = sheet.buttons()[1].choice();
                if setup.needs_teacher_way_out() {
                    assert_eq!(secondary, Choice::EnterExitCode);
                    assert!(!sheet.buttons().iter().any(|b| b.choice() == Choice::Leave));
                } else {
                    assert_eq!(secondary, Choice::Leave);
                }
            }
        }
        assert_eq!(
            Sheet::generic(Setup::SELF_STARTED)
                .unwrap()
                .remaining(Duration::ZERO),
            3
        );
    }

    #[test]
    fn practice_and_connected_countdowns_use_elapsed_time_not_timer_ticks() {
        for (sheet, seconds) in [
            (Sheet::generic(Setup::SELF_STARTED).unwrap(), 3),
            (
                Sheet::connect(ExitDecision::ConfirmThenLeave {
                    seconds: CONFIRM_SECONDS,
                })
                .unwrap(),
                10,
            ),
        ] {
            assert_eq!(
                sheet.choose(1, Duration::from_millis(seconds * 1000 - 1)),
                None
            );
            assert_eq!(
                sheet.remaining(Duration::from_millis(seconds * 1000 - 1)),
                1
            );
            assert_eq!(
                sheet.choose(1, Duration::from_secs(seconds)),
                Some(Choice::Leave)
            );
            assert_eq!(sheet.choose(0, Duration::ZERO), Some(Choice::KeepWorking));
            assert_eq!(sheet.choose(100, Duration::MAX), None);
            assert_eq!(sheet.remaining(Duration::MAX), 0);
        }
    }

    #[test]
    fn connected_refusal_offline_and_terminal_states_keep_separate_rules() {
        for message in [REFUSAL, WAITING] {
            let sheet = Sheet::connect(ExitDecision::Refuse(message)).unwrap();
            assert_eq!(sheet.buttons().len(), 1);
            assert_eq!(sheet.text(), message);
            assert_eq!(sheet.choose(1, Duration::MAX), None);
        }
        let offline = Sheet::connect(ExitDecision::LeaveOffline).unwrap();
        assert_eq!(offline.choose(1, Duration::ZERO), Some(Choice::Leave));
        assert!(offline.text().contains("left while offline"));
        assert!(Sheet::connect(ExitDecision::Unlock(EndReason::Submitted)).is_none());
    }

    #[test]
    fn warning_and_teacher_copy_keep_the_recording_and_exit_code_meaning() {
        let warning = Sheet::generic(Setup::for_attempt(
            ExamType::HomeGraded,
            SiteState::Unregistered,
        ))
        .unwrap();
        assert!(warning.text().contains("recorded with the time"));
        assert_eq!(warning.choose(1, Duration::ZERO), Some(Choice::Leave));
        let teacher = Sheet::generic(Setup::STRICT_RECOVERY).unwrap();
        assert!(teacher.text().contains("teacher can release this PC"));
        assert_eq!(
            teacher.choose(1, Duration::ZERO),
            Some(Choice::EnterExitCode)
        );
    }

    #[test]
    fn prelock_offers_only_close_them_and_cancel_and_is_never_shown_without_apps() {
        // With no app in the way the exam locks at once: there is no question to show.
        assert!(Sheet::prelock("exam.example", &[]).is_none());
        let apps = Sheet::prelock("exam.example", &["Editor", "browser", "EDITOR"]).unwrap();
        assert_eq!(apps.title(), "Close other apps?");
        assert_eq!(apps.apps(), &["browser", "Editor"]);
        assert_eq!(apps.safe_choice(), Choice::Cancel);
        assert_eq!(apps.buttons().len(), 2);
        assert_eq!(apps.buttons()[0].text(), "Cancel");
        assert_eq!(apps.buttons()[1].text(), "Close them and lock");
        assert_eq!(apps.buttons()[1].choice(), Choice::CloseListedApps);
        assert!(apps.text().contains("never forces"));
    }

    #[test]
    fn malformed_or_unbounded_display_data_is_refused_without_partial_app_lists() {
        for host in [
            "",
            "  ",
            "example\nLeave now",
            "exam\u{202e}elpmaxe",
            "exam\0ple",
        ] {
            assert!(Sheet::prelock(host, &["Editor"]).is_none());
        }
        assert!(Sheet::prelock(&"x".repeat(254), &["Editor"]).is_none());
        assert!(Sheet::prelock("example", &["x"; 129]).is_none());
        assert!(Sheet::prelock("example", &["ok", "bad\nname"]).is_none());
        assert!(Sheet::prelock("example", &[&"x".repeat(161)]).is_none());
    }
}
