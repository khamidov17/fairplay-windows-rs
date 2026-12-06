#![cfg(windows)]

use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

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
                "Development shell exceeded 45 seconds: {}",
                String::from_utf8_lossy(&output.stderr)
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
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    true
}

#[test]
fn native_window_quit_command_exits_without_webview_runtime() {
    let output = run("--window-smoke", false);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn private_webview_loads_offline_document_and_receives_ready_message() {
    let output = run("--smoke", false);
    if require_success_or_missing_runtime(&output) {
        assert!(String::from_utf8_lossy(&output.stdout).contains("WebView2 smoke passed:"));
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("Private profile cleanup passed.")
        );
    }
}

#[test]
fn closing_during_async_environment_creation_is_safe() {
    let output = run("--close-during-init", false);
    if require_success_or_missing_runtime(&output) {
        assert!(
            String::from_utf8_lossy(&output.stdout)
                .contains("Pending controller closed without navigation.")
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("Private profile cleanup passed.")
        );
    }
}

#[test]
fn browser_environment_overrides_are_refused_before_window_creation() {
    let output = run("--window-smoke", true);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("WEBVIEW2_*"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("9222"));
}

#[test]
fn command_line_urls_and_unknown_options_are_refused() {
    let output = run("http://127.0.0.1:9/exam", false);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).starts_with("Usage:"));
}
