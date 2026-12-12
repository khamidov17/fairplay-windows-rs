use fp_app::config::AppConfig;
use fp_lockdown::exam_desktop::{CHILD_ARG, HostResult};
use fp_lockdown::ports::LockMarkerProbe;
use fp_lockdown::win::exam_desktop as native;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, PartialEq, Eq)]
enum Entry {
    Child,
    Host,
    Direct,
    Refuse,
}

fn entry(child_arg: bool, exam_desktop: bool, host_running: bool, enabled: bool) -> Entry {
    if exam_desktop {
        if host_running {
            Entry::Child
        } else {
            Entry::Refuse
        }
    } else if child_arg {
        Entry::Refuse
    } else if enabled {
        Entry::Host
    } else {
        Entry::Direct
    }
}

struct Marker(PathBuf);

impl LockMarkerProbe for Marker {
    fn exists(&self) -> bool {
        [fp_windows::lock_marker::FILE_NAME, "locked.marker", "prelock.marker"]
            .into_iter()
            .any(|name| !matches!(std::fs::symlink_metadata(self.0.join(name)), Err(error) if error.kind() == io::ErrorKind::NotFound))
    }

    fn owner_alive(&self) -> bool {
        fp_windows::lock_marker::marker_owner_alive(&self.0)
            .ok()
            .flatten()
            .unwrap_or(true)
    }
}

pub struct Session {
    child: bool,
    restore: bool,
}

impl Session {
    pub fn arm_restore(&mut self) {
        self.restore = self.child;
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if self.restore {
            native::switch_back_to_default();
        }
    }
}

pub enum Startup {
    Continue(Session),
    Exit(i32),
}

pub fn start(args: &[String], config: &AppConfig) -> Startup {
    let enabled = fp_lockdown::exam_desktop::separate_desktop_enabled(
        config.is_dev(),
        std::env::var("FAIRPLAY_SEPARATE_DESKTOP").ok().as_deref(),
    );
    let mode = entry(
        args.iter().any(|argument| argument == CHILD_ARG),
        native::is_current_process_on_exam_desktop(),
        native::host_running(),
        enabled,
    );
    match mode {
        Entry::Refuse => {
            eprintln!("FairPlay cannot attach to an unverified exam desktop.");
            Startup::Exit(2)
        }
        Entry::Child => {
            native::init_text_services();
            native::mark_as_child();
            Startup::Continue(Session {
                child: true,
                restore: false,
            })
        }
        Entry::Direct => Startup::Continue(Session {
            child: false,
            restore: false,
        }),
        Entry::Host => {
            let Ok(exe) = std::env::current_exe() else {
                return Startup::Exit(2);
            };
            let Some(exe_path) = exe.to_str() else {
                return Startup::Exit(2);
            };
            let Some(image) = exe.file_name().and_then(|name| name.to_str()) else {
                return Startup::Exit(2);
            };
            let Ok(directory) = fp_app::win::data_dir() else {
                return Startup::Exit(2);
            };
            let deadline = Instant::now() + Duration::from_secs(5);
            while native::host_running() && Instant::now() < deadline {
                if let Some(link) = crate::link_pipe::link_argument(args)
                    && crate::pipe::send(link)
                {
                    return Startup::Exit(0);
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            let outcome = native::run_host(&native::HostConfig {
                exe_path: exe_path.to_owned(),
                args: args.to_vec(),
                adopt_image_name: image.to_owned(),
                marker: Arc::new(Marker(directory)),
                log: Arc::new(|line| crate::diagnostics::write("desktop", line)),
            });
            match outcome.result {
                HostResult::Finished => Startup::Exit(outcome.exit_code),
                HostResult::AnotherHostRunning => {
                    crate::prod::activate_running();
                    Startup::Exit(0)
                }
                HostResult::Unavailable => {
                    // Not silent: the app continues on the normal desktop for its start page, unlocked browsing and
                    // updates, but an exam is refused there at once ("could not open its secure exam screen, so it
                    // did not lock"): no attempt, no app closed, nothing locked (`LockHost::exam_screen_ready`).
                    crate::diagnostics::write(
                        "desktop",
                        &format!(
                            "the exam desktop is unavailable; continuing on the normal desktop without exams (they are refused here; separate desktop required: {})",
                            config.require_separate_desktop()
                        ),
                    );
                    Startup::Continue(Session {
                        child: false,
                        restore: false,
                    })
                }
            }
        }
    }
}

/// Whether the app may give the screen back to the normal desktop once its window is gone: it runs on the exam
/// desktop under a host, and no exam lock holds the screen (the lock's event is known to be clear). While the
/// lock is engaged, or when that cannot be told, only the host decides.
fn may_release_screen(on_exam_desktop: bool, host_running: bool, locked: Option<bool>) -> bool {
    on_exam_desktop && host_running && locked == Some(false)
}

/// The window is gone (or going) and the app only has its browser to shut down. That can take many seconds on a
/// slow disk (measured on GitHub windows-latest: 15 to 40 s), and the host only switches the screen back when the
/// process ends, which left the student looking at an empty exam desktop after handing in. The app gives the
/// screen back itself as soon as nothing locks it; the host keeps supervising until the process exits.
pub fn release_screen_if_unlocked() -> bool {
    let release = may_release_screen(
        native::is_current_process_on_exam_desktop(),
        native::host_running(),
        native::locked_event_state(),
    );
    if release {
        native::switch_back_to_default();
        crate::diagnostics::write(
            "desktop",
            "screen given back to the normal desktop; the app is finishing its browser cleanup",
        );
    }
    release
}

pub fn rendered() {
    if native::is_current_process_on_exam_desktop() && native::host_running() {
        native::signal_ready();
    }
}

fn self_test_admitted(args: &[String], desktop: &str, pending_signal: bool) -> bool {
    args == [fp_lockdown::exam_desktop::SELF_TEST_ARG]
        && desktop == fp_lockdown::exam_desktop::SELF_TEST_DESKTOP
        && pending_signal
}

pub fn run_self_test(args: &[String]) -> i32 {
    use windows::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
    use windows::Win32::System::Threading::{
        EVENT_MODIFY_STATE, OpenEventW, SYNCHRONIZATION_SYNCHRONIZE, SetEvent, WaitForSingleObject,
    };
    use windows::core::{HSTRING, PCWSTR, PWSTR};
    let event = unsafe {
        OpenEventW(
            EVENT_MODIFY_STATE | SYNCHRONIZATION_SYNCHRONIZE,
            false,
            &HSTRING::from(fp_lockdown::exam_desktop::SELF_TEST_READY_EVENT),
        )
    };
    let pending = event
        .as_ref()
        .is_ok_and(|event| unsafe { WaitForSingleObject(*event, 0) == WAIT_TIMEOUT });
    let admitted = self_test_admitted(args, &native::current_thread_desktop_name(), pending);
    if !admitted {
        if let Ok(event) = event {
            unsafe {
                let _ = CloseHandle(event);
            }
        }
        eprintln!("FairPlay's screen check requires its isolated desktop and live test signal.");
        return 2;
    }
    let event = event.expect("test signal checked");
    let _diagnostics = crate::diagnostics::start_screen_check();
    crate::diagnostics::write("check", "screen-check admitted on isolated desktop");
    let result = (|| {
        if std::env::vars_os().any(|(name, _)| {
            name.to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("WEBVIEW2_")
        }) {
            eprintln!("Remove WEBVIEW2_* environment overrides before checking FairPlay.");
            return 2;
        }
        let mut version = PWSTR::null();
        let available = unsafe {
            webview2_com::Microsoft::Web::WebView2::Win32::GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version)
        };
        let _version = webview2_com::CoTaskMemPWSTR::from(version);
        if available.is_err() {
            return 3;
        }
        crate::prod::execute_self_test().unwrap_or_else(|error| {
            crate::diagnostics::write(
                "check",
                &format!(
                    "Screen-check engine failed: HRESULT 0x{:08x}",
                    error.code().0 as u32
                ),
            );
            crate::browser_events::SelfTestFailure::Engine.exit_code(true)
        })
    })();
    crate::diagnostics::write("check", &format!("screen-check completed result={result}"));
    crate::diagnostics::flush();
    let result = if result == 0 && unsafe { SetEvent(event) }.is_err() {
        crate::diagnostics::write("check", "screen-check ready signal failed");
        crate::diagnostics::flush();
        1
    } else {
        result
    };
    unsafe {
        let _ = CloseHandle(event);
    }
    result
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_screen_is_given_back_only_when_the_app_is_a_child_on_the_exam_desktop_and_the_lock_is_known_clear()
     {
        assert!(may_release_screen(true, true, Some(false)));
        assert!(!may_release_screen(true, true, Some(true)));
        assert!(!may_release_screen(true, true, None));
        assert!(!may_release_screen(false, true, Some(false)));
        assert!(!may_release_screen(true, false, Some(false)));
    }

    use super::*;

    #[test]
    fn self_test_needs_exact_hidden_desktop_arguments_and_pending_parent_signal() {
        let args = vec![fp_lockdown::exam_desktop::SELF_TEST_ARG.to_owned()];
        assert!(self_test_admitted(&args, "FairPlayCheck", true));
        for desktop in [
            "Default",
            "FairPlayExam",
            "fairplaycheck",
            "FairPlayCheck-unknown",
            "",
        ] {
            assert!(!self_test_admitted(&args, desktop, true));
        }
        assert!(!self_test_admitted(&args, "FairPlayCheck", false));
        assert!(!self_test_admitted(&[], "FairPlayCheck", true));
        assert!(!self_test_admitted(
            &[args[0].clone(), "--relock".into()],
            "FairPlayCheck",
            true
        ));
    }

    #[test]
    fn child_entry_requires_the_actual_exam_desktop_and_a_live_host() {
        assert_eq!(entry(true, false, true, true), Entry::Refuse);
        assert_eq!(entry(true, true, false, true), Entry::Refuse);
        assert_eq!(entry(false, true, false, true), Entry::Refuse);
        assert_eq!(entry(true, true, true, true), Entry::Child);
        assert_eq!(entry(false, true, true, true), Entry::Child);
        assert_eq!(entry(false, false, false, true), Entry::Host);
        assert_eq!(entry(false, false, false, false), Entry::Direct);
    }

    #[test]
    fn second_child_never_arms_desktop_restoration() {
        let mut child = Session {
            child: true,
            restore: false,
        };
        assert!(!child.restore);
        child.arm_restore();
        assert!(child.restore);
        child.restore = false;
        let mut direct = Session {
            child: false,
            restore: false,
        };
        direct.arm_restore();
        assert!(!direct.restore);
    }

    #[test]
    fn host_probe_treats_unreadable_or_reparse_markers_conservatively() {
        let mut profile = crate::profile::Profile::new().unwrap();
        let marker = Marker(profile.path().to_owned());
        assert!(!marker.exists());
        std::fs::create_dir(profile.path().join(fp_windows::lock_marker::FILE_NAME)).unwrap();
        assert!(marker.exists());
        assert!(marker.owner_alive());
        profile.cleanup(true).unwrap();
    }
}
