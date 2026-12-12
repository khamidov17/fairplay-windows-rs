#![cfg(windows)]

mod support;

use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};
use support::output_diagnostic;

static PREVIEW: std::sync::Mutex<()> = std::sync::Mutex::new(());
/// Every run of the shell starts its own WebView2 browser (several processes). The tests of this binary run on parallel
/// threads, and browsers started at once starve each other's environment and controller creation on a CI runner, so one
/// shell runs at a time. Lock order: `PREVIEW`, then `NATIVE_BROWSER`.
static NATIVE_BROWSER: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct ChildGuard(Option<Child>);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn run(argument: &str, override_environment: bool) -> Output {
    let _one_browser = NATIVE_BROWSER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut command = Command::new(env!("CARGO_BIN_EXE_fairplay-shell-development"));
    command
        .arg(argument)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, _) in std::env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("WEBVIEW2_")
        {
            command.env_remove(key);
        }
    }
    if override_environment {
        command.env(
            "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
            "--remote-debugging-port=9222",
        );
    }
    let mut child = ChildGuard(Some(command.spawn().unwrap()));
    let deadline = Instant::now() + Duration::from_secs(45);
    loop {
        if child.0.as_mut().unwrap().try_wait().unwrap().is_some() {
            return child.0.take().unwrap().wait_with_output().unwrap();
        }
        if Instant::now() >= deadline {
            let _ = child.0.as_mut().unwrap().kill();
            let output = child.0.take().unwrap().wait_with_output().unwrap();
            panic!(
                "Development shell {argument:?} exceeded 45 seconds: {}",
                output_diagnostic(&output)
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn require_success_or_missing_runtime(output: &Output) -> bool {
    if output.status.code() == Some(3) && std::env::var_os("FAIRPLAY_REQUIRE_WEBVIEW2").is_none() {
        eprintln!(
            "WebView2 runtime unavailable: skipped browser smoke; set FAIRPLAY_REQUIRE_WEBVIEW2=1 to make this a failure."
        );
        return false;
    }
    assert!(output.status.success(), "{}", output_diagnostic(output));
    true
}

#[test]
fn native_window_quit_command_exits_without_webview_runtime() {
    let output = run("--window-smoke", false);
    assert!(output.status.success(), "{}", output_diagnostic(&output));
}

#[test]
fn private_webview_loads_offline_document_and_receives_ready_message() {
    let output = run("--smoke", false);
    if require_success_or_missing_runtime(&output) {
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("WebView2 smoke passed:"),
            "{}",
            output_diagnostic(&output)
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("Private profile cleanup passed."),
            "{}",
            output_diagnostic(&output)
        );
    }
}

#[test]
fn closing_during_async_environment_creation_is_safe() {
    let output = run("--close-during-init", false);
    if require_success_or_missing_runtime(&output) {
        assert!(
            String::from_utf8_lossy(&output.stdout)
                .contains("Pending controller closed without navigation."),
            "{}",
            output_diagnostic(&output)
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("Private profile cleanup passed."),
            "{}",
            output_diagnostic(&output)
        );
    }
}

#[test]
fn closing_during_async_controller_creation_is_safe() {
    let output = run("--close-during-controller", false);
    if require_success_or_missing_runtime(&output) {
        assert!(
            String::from_utf8_lossy(&output.stdout)
                .contains("Pending controller closed without navigation."),
            "{}",
            output_diagnostic(&output)
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("Private profile cleanup passed."),
            "{}",
            output_diagnostic(&output)
        );
    }
}

#[test]
fn private_webview_parks_blanks_mutes_and_reuses_the_same_controller() {
    let output = run("--parking-smoke", false);
    if require_success_or_missing_runtime(&output) {
        assert!(
            String::from_utf8_lossy(&output.stdout)
                .contains("Private WebView2 parked and reused with a fresh ready message."),
            "{}",
            output_diagnostic(&output)
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("Private profile cleanup passed."),
            "{}",
            output_diagnostic(&output)
        );
    }
}

#[test]
fn browser_environment_overrides_are_refused_before_window_creation() {
    let output = run("--window-smoke", true);
    assert_eq!(
        output.status.code(),
        Some(2),
        "{}",
        output_diagnostic(&output)
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("WEBVIEW2_*"),
        "{}",
        output_diagnostic(&output)
    );
    assert!(
        !String::from_utf8_lossy(&output.stderr).contains("9222"),
        "{}",
        output_diagnostic(&output)
    );
}

#[test]
fn command_line_urls_and_unknown_options_are_refused() {
    let output = run("http://127.0.0.1:9/exam", false);
    assert_eq!(
        output.status.code(),
        Some(2),
        "{}",
        output_diagnostic(&output)
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).starts_with("Usage:"),
        "{}",
        output_diagnostic(&output)
    );
}

#[test]
fn development_device_preview_proves_native_guards_runs_ten_seconds_and_cleans_up() {
    let _preview = PREVIEW
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let started = Instant::now();
    let output = run("--preview-smoke", false);
    assert!(output.status.success(), "{}", output_diagnostic(&output));
    assert!(
        started.elapsed() >= Duration::from_secs(10),
        "{}",
        output_diagnostic(&output)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout.matches("FAIRPLAY_PREVIEW_READY").count(),
        1,
        "{}",
        output_diagnostic(&output)
    );
    assert_eq!(
        stdout.matches("FAIRPLAY_PREVIEW_CLEANUP_OK").count(),
        1,
        "{}",
        output_diagnostic(&output)
    );
}

#[test]
fn invalid_preview_durations_are_refused_before_any_native_effect() {
    for argument in [
        "--device-preview=9",
        "--device-preview=91",
        "--device-preview=0",
        "--device-preview=-1",
        "--device-preview=010",
        "--device-preview=10s",
        "--device-preview=",
    ] {
        let output = run(argument, false);
        assert_eq!(
            output.status.code(),
            Some(2),
            "{}",
            output_diagnostic(&output)
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).starts_with("Usage:"),
            "{}",
            output_diagnostic(&output)
        );
        assert!(
            !String::from_utf8_lossy(&output.stdout).contains("FAIRPLAY_PREVIEW_READY"),
            "{}",
            output_diagnostic(&output)
        );
    }
}

#[test]
fn leaving_during_native_preview_startup_confirms_cleanup_without_readiness() {
    let _preview = PREVIEW
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let output = run("--preview-early-leave", false);
    assert!(output.status.success(), "{}", output_diagnostic(&output));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("FAIRPLAY_PREVIEW_READY"),
        "{}",
        output_diagnostic(&output)
    );
    assert_eq!(
        stdout
            .matches("FAIRPLAY_PREVIEW_CANCELED_BEFORE_READY")
            .count(),
        1,
        "{}",
        output_diagnostic(&output)
    );
    assert_eq!(
        stdout.matches("FAIRPLAY_PREVIEW_CLEANUP_OK").count(),
        1,
        "{}",
        output_diagnostic(&output)
    );
}
