//! The separate exam desktop (C# `ExamDesktop`): portable constants, command-line building and
//! the supervision decisions. The Win32 half is `crate::win::exam_desktop`.
//!
//! The exam runs on its OWN Windows desktop (`CreateDesktop` + `SwitchDesktop`, no admin needed).
//! Explorer does not run there, so there is no taskbar, Start menu, Task View or other app window
//! to switch to. The host creates the desktop, starts the app there, switches to it only once the
//! app has rendered, and while the exam is LOCKED pulls the user back if anything switches the
//! screen to another desktop. When the app exits the host switches back.

use crate::ports::LockMarkerProbe;
use std::time::Duration;

pub const DESKTOP_NAME: &str = "FairPlayExam";
pub const CHILD_ARG: &str = "--exam-desktop";
/// Exit code the child uses to say "I cannot run on this desktop - fall back".
pub const CHILD_FAILED_EXIT_CODE: i32 = 75;

pub const READY_EVENT_NAME: &str = r"Local\FairPlay.ExamDesktop.Ready";
pub const LOCKED_EVENT_NAME: &str = r"Local\FairPlay.ExamDesktop.Locked";
pub const HOST_MUTEX_NAME: &str = r"Local\FairPlay.ExamDesktop.Host";
pub const READY_TIMEOUT: Duration = Duration::from_secs(60);

pub const SELF_TEST_ARG: &str = "--selftest";
pub const SELF_TEST_DESKTOP: &str = "FairPlayCheck";
pub const SELF_TEST_READY_EVENT: &str = r"Local\FairPlay.SelfTest.Ready";

/// Supervision poll interval.
pub const SUPERVISE_POLL: Duration = Duration::from_millis(250);
/// Adoption of a relaunched app: up to 40 tries, 250 ms apart (about 10 s).
pub const ADOPT_TRIES: u32 = 40;
pub const ADOPT_INTERVAL: Duration = Duration::from_millis(250);
/// Only a process started within this many ms before the search counts as a relaunch.
pub const ADOPT_FRESH_MS: u64 = 5_000;

/// Name of the per-pid mutex a real exam-desktop child holds for its whole life.
pub fn child_mark_name(pid: u32) -> String {
    format!(r"Local\FairPlay.ExamDesktop.Child.{pid}")
}

/// Separate-desktop mode is always on in release. DEV builds only: `FAIRPLAY_SEPARATE_DESKTOP=0`
/// turns it off (an env var must never weaken a release lock: a student can set one).
pub fn separate_desktop_enabled(is_dev_build: bool, env_value: Option<&str>) -> bool {
    !is_dev_build || env_value != Some("0")
}

/// May the shell run the exam on the normal desktop when the exam desktop could not be created or its app did not
/// come up? Never when the build or the server config requires the separate desktop: a required separate desktop must
/// not silently turn into a lock on the student's normal desktop (the C# lock check blocks such an exam later, after
/// the student has already been shown the exam on the wrong desktop; the shell now refuses to start at all).
pub fn may_fall_back_to_normal_desktop(separate_desktop_required: bool) -> bool {
    !separate_desktop_required
}

/// The same quoting rule as the C# host: plain when non-empty without space, tab or quote;
/// otherwise wrapped in quotes with embedded quotes backslash-escaped.
pub fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        arg.to_owned()
    } else {
        quote_windows(arg)
    }
}

fn quote_windows(arg: &str) -> String {
    let mut quoted = String::from("\"");
    let mut backslashes = 0;
    for character in arg.chars() {
        if character == '\\' {
            backslashes += 1;
            continue;
        }
        let escaped = if character == '"' {
            backslashes * 2 + 1
        } else {
            backslashes
        };
        quoted.extend(std::iter::repeat_n('\\', escaped));
        quoted.push(character);
        backslashes = 0;
    }
    quoted.extend(std::iter::repeat_n('\\', backslashes * 2));
    quoted.push('"');
    quoted
}

/// `"exe" arg1 arg2 ...` (the executable always quoted).
pub fn build_command_line<S: AsRef<str>>(exe: &str, args: &[S]) -> String {
    let mut line = quote_windows(exe);
    for arg in args {
        line.push(' ');
        line.push_str(&quote_arg(arg.as_ref()));
    }
    line
}

/// The arguments the host passes to the app on the exam desktop: the child marker first.
pub fn child_args<S: AsRef<str>>(args: &[S]) -> Vec<String> {
    std::iter::once(CHILD_ARG.to_owned())
        .chain(args.iter().map(|a| a.as_ref().to_owned()))
        .collect()
}

/// The desktop the screen is on right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputDesktop {
    /// The secure desktop (Ctrl+Alt+Del, UAC): `OpenInputDesktop` refuses.
    Secure,
    Named(String),
}

/// What the supervisor saw this turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observation {
    /// `Some(exit code)` when the app process has exited.
    pub child_exit: Option<i32>,
    /// The lock marker file exists (the exam was locked when the app died).
    pub marker_exists: bool,
    pub input: InputDesktop,
}

/// What the supervisor does next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Continue,
    /// Switch the screen back to the exam desktop.
    PullBack {
        from: String,
    },
    /// The app died while locked: look for the watchdog's relaunched instance; if none appears,
    /// the host finishes with `exit_code` (see [`after_adopt`]).
    Adopt {
        exit_code: i32,
    },
    Finished(i32),
}

/// One supervision decision (C# `Supervise`). `is_locked` is only evaluated when the screen is on
/// a foreign non-secure desktop.
pub fn supervise_step(obs: &Observation, is_locked: impl FnOnce() -> bool) -> Action {
    if let Some(code) = obs.child_exit {
        // Killed while locked? The watchdog relaunches the app on this desktop within a few
        // seconds; follow it instead of tearing the desktop down under it.
        return if obs.marker_exists {
            Action::Adopt { exit_code: code }
        } else {
            Action::Finished(code)
        };
    }
    match &obs.input {
        InputDesktop::Secure => Action::Continue,
        InputDesktop::Named(name) if name.eq_ignore_ascii_case(DESKTOP_NAME) => Action::Continue,
        // Before and after the exam the user may leave freely (e.g. Ctrl+Alt+Del -> Task Manager).
        InputDesktop::Named(name) => {
            if is_locked() {
                Action::PullBack { from: name.clone() }
            } else {
                Action::Continue
            }
        }
    }
}

/// The host's decision once the adoption search ended.
pub fn after_adopt(exit_code: i32, adopted: bool) -> Action {
    if adopted {
        Action::Continue
    } else {
        Action::Finished(exit_code)
    }
}

/// Locked = the child's kernel event is set; if the event is unavailable, a live process owns the
/// marker. The student-writable marker file alone never frees the normal desktop.
pub fn is_exam_locked(event_state: Option<bool>, marker: &dyn LockMarkerProbe) -> bool {
    event_state.unwrap_or_else(|| marker.exists() && marker.owner_alive())
}

/// A process the host found while looking for the relaunched app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdoptCandidate {
    pub pid: u32,
    /// Start time in unix milliseconds; `None` when unreadable (never adopted).
    pub started_ms: Option<u64>,
    /// It holds the per-pid child mark mutex.
    pub has_child_mark: bool,
}

/// Only a FRESH exam-desktop CHILD (the watchdog's relaunch holds its per-pid mark), never this
/// host, the dead app, a second host about to exit with "another host running", or an old process.
pub fn is_adoptable(my_pid: u32, dead_pid: u32, candidate: AdoptCandidate, now_ms: u64) -> bool {
    if candidate.pid == my_pid || candidate.pid == dead_pid || !candidate.has_child_mark {
        return false;
    }
    let since = now_ms.saturating_sub(ADOPT_FRESH_MS);
    candidate.started_ms.is_some_and(|started| started >= since)
}

/// The self-test result text for a finished wait.
pub fn self_test_message(
    outcome: SelfTestOutcome,
    exit_code: i32,
    timeout_secs: u64,
) -> (bool, String) {
    match outcome {
        SelfTestOutcome::Rendered => (true, "the exam screen opens on this PC".into()),
        SelfTestOutcome::ChildStopped => (
            false,
            format!(
                "the test copy stopped (code {exit_code}); the page engine could not run on a separate screen"
            ),
        ),
        SelfTestOutcome::TimedOut => (false, format!("no page within {timeout_secs} s")),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelfTestOutcome {
    Rendered,
    ChildStopped,
    TimedOut,
}

/// How the host ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostResult {
    Finished,
    AnotherHostRunning,
    /// The caller should run the app normally instead.
    Unavailable,
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Marker(bool, bool);
    impl LockMarkerProbe for Marker {
        fn exists(&self) -> bool {
            self.0
        }
        fn owner_alive(&self) -> bool {
            self.1
        }
    }

    fn obs(exit: Option<i32>, marker: bool, input: InputDesktop) -> Observation {
        Observation {
            child_exit: exit,
            marker_exists: marker,
            input,
        }
    }

    #[test]
    fn a_required_separate_desktop_never_falls_back_to_the_normal_desktop() {
        assert!(!may_fall_back_to_normal_desktop(true));
        assert!(may_fall_back_to_normal_desktop(false));
    }

    #[test]
    fn constants_match_the_csharp_host() {
        assert_eq!(DESKTOP_NAME, "FairPlayExam");
        assert_eq!(CHILD_ARG, "--exam-desktop");
        assert_eq!(CHILD_FAILED_EXIT_CODE, 75);
        assert_eq!(child_mark_name(42), r"Local\FairPlay.ExamDesktop.Child.42");
        assert_eq!(READY_TIMEOUT, Duration::from_secs(60));
    }

    #[test]
    fn release_builds_ignore_the_env_var() {
        assert!(separate_desktop_enabled(false, Some("0")));
        assert!(separate_desktop_enabled(false, None));
        assert!(!separate_desktop_enabled(true, Some("0")));
        assert!(separate_desktop_enabled(true, Some("1")));
        assert!(separate_desktop_enabled(true, None));
    }

    #[test]
    fn quoting_rule() {
        assert_eq!(quote_arg("plain"), "plain");
        assert_eq!(quote_arg(""), "\"\"");
        assert_eq!(quote_arg("a b"), "\"a b\"");
        assert_eq!(quote_arg("a\tb"), "\"a\tb\"");
        assert_eq!(quote_arg("say \"hi\""), "\"say \\\"hi\\\"\"");
        assert_eq!(quote_arg(r"C:\App Dir\"), r#""C:\App Dir\\""#);
        assert_eq!(quote_arg(r#"a\"b"#), r#""a\\\"b""#);
        assert_eq!(
            build_command_line(r"C:\App Dir\x.exe", &["--a", "b c"]),
            "\"C:\\App Dir\\x.exe\" --a \"b c\""
        );
        assert_eq!(child_args(&["--x"]), vec!["--exam-desktop", "--x"]);
    }

    #[test]
    fn exited_app_is_adopted_only_while_locked_marker_exists() {
        let d = InputDesktop::Named("x".into());
        assert_eq!(
            supervise_step(&obs(Some(3), true, d.clone()), || true),
            Action::Adopt { exit_code: 3 }
        );
        assert_eq!(
            supervise_step(&obs(Some(3), false, d), || true),
            Action::Finished(3)
        );
        assert_eq!(after_adopt(3, true), Action::Continue);
        assert_eq!(after_adopt(3, false), Action::Finished(3));
    }

    #[test]
    fn pulls_back_only_while_locked_and_never_from_secure_or_own_desktop() {
        let foreign = InputDesktop::Named("Default".into());
        assert_eq!(
            supervise_step(&obs(None, false, foreign.clone()), || true),
            Action::PullBack {
                from: "Default".into()
            }
        );
        assert_eq!(
            supervise_step(&obs(None, false, foreign), || false),
            Action::Continue
        );
        assert_eq!(
            supervise_step(&obs(None, false, InputDesktop::Secure), || true),
            Action::Continue
        );
        assert_eq!(
            supervise_step(
                &obs(None, false, InputDesktop::Named("fairplayexam".into())),
                || true
            ),
            Action::Continue
        );
    }

    #[test]
    fn lock_state_is_not_evaluated_on_our_own_desktop() {
        let own = InputDesktop::Named(DESKTOP_NAME.into());
        let a = supervise_step(&obs(None, false, own), || panic!("must not be asked"));
        assert_eq!(a, Action::Continue);
    }

    #[test]
    fn locked_prefers_the_kernel_event_over_the_marker_file() {
        assert!(!is_exam_locked(Some(false), &Marker(true, true)));
        assert!(is_exam_locked(Some(true), &Marker(false, false)));
        assert!(is_exam_locked(None, &Marker(true, true)));
        assert!(!is_exam_locked(None, &Marker(true, false)));
        assert!(!is_exam_locked(None, &Marker(false, true)));
    }

    #[test]
    fn adoption_takes_only_fresh_marked_children() {
        let now = 100_000;
        let ok = AdoptCandidate {
            pid: 7,
            started_ms: Some(now - 1000),
            has_child_mark: true,
        };
        assert!(is_adoptable(1, 2, ok, now));
        assert!(!is_adoptable(7, 2, ok, now), "never this host");
        assert!(!is_adoptable(1, 7, ok, now), "never the dead app");
        assert!(!is_adoptable(
            1,
            2,
            AdoptCandidate {
                has_child_mark: false,
                ..ok
            },
            now
        ));
        assert!(!is_adoptable(
            1,
            2,
            AdoptCandidate {
                started_ms: Some(now - 5001),
                ..ok
            },
            now
        ));
        assert!(is_adoptable(
            1,
            2,
            AdoptCandidate {
                started_ms: Some(now - 5000),
                ..ok
            },
            now
        ));
        assert!(!is_adoptable(
            1,
            2,
            AdoptCandidate {
                started_ms: None,
                ..ok
            },
            now
        ));
        assert_eq!(ADOPT_TRIES, 40);
    }

    #[test]
    fn self_test_texts() {
        assert_eq!(
            self_test_message(SelfTestOutcome::Rendered, 0, 5),
            (true, "the exam screen opens on this PC".into())
        );
        assert!(
            self_test_message(SelfTestOutcome::ChildStopped, 75, 5)
                .1
                .contains("code 75")
        );
        assert_eq!(
            self_test_message(SelfTestOutcome::TimedOut, 0, 5).1,
            "no page within 5 s"
        );
    }
}
