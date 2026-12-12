#![cfg(windows)]

//! Starts the real `fairplay.exe` headless: the start page loads, the site browser opens a local page, Home parks
//! the browser, the parked browser is reused, and the app closes cleanly with its private profile removed.

mod support;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use support::{diagnostic, output_diagnostic};

/// The tests that start the freshly built executable (a browser, or the PowerShell resource check that reads the
/// whole image) run one at a time. Started together on a CI runner they compete for the antivirus scan of the new
/// image and for the disk, and two of them exceeded 60 s in one run (48852376040).
static HEAVY: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn one_heavy_test() -> std::sync::MutexGuard<'static, ()> {
    HEAVY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

const PAGE: &str = "<!doctype html><html><head><title>FairPlay smoke page</title></head><body><p>local page</p></body></html>";

fn serve(listener: TcpListener, stop: Arc<AtomicBool>) {
    listener.set_nonblocking(true).unwrap();
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((mut stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                let mut buffer = [0u8; 2048];
                let _ = stream.read(&mut buffer);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{}",
                    PAGE.len(),
                    PAGE
                );
                let _ = stream.write_all(response.as_bytes());
            }
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

#[test]
fn the_production_exe_opens_the_start_page_and_a_local_site_and_closes_cleanly() {
    let _one = one_heavy_test();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let server = {
        let stop = stop.clone();
        std::thread::spawn(move || serve(listener, stop))
    };
    let mut command = Command::new(env!("CARGO_BIN_EXE_fairplay"));
    command
        .arg(format!("--smoke-headless=http://127.0.0.1:{port}/"))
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
    let mut child = command.spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut out = String::new();
    let mut err = String::new();
    if let Some(mut s) = child.stdout.take() {
        let _ = s.read_to_string(&mut out);
    }
    if let Some(mut s) = child.stderr.take() {
        let _ = s.read_to_string(&mut err);
    }
    let final_status = child.wait().unwrap();
    let child_diagnostic = diagnostic(final_status, out.as_bytes(), err.as_bytes());
    stop.store(true, Ordering::SeqCst);
    let _ = server.join();
    let Some(status) = status else {
        panic!("the production exe exceeded 60 seconds.\n{child_diagnostic}");
    };
    if status.code() == Some(3) && std::env::var_os("FAIRPLAY_REQUIRE_WEBVIEW2").is_none() {
        eprintln!("WebView2 runtime is not installed; skipping.");
        return;
    }
    assert_eq!(status.code(), Some(0), "{child_diagnostic}");
    for marker in [
        "FAIRPLAY_SMOKE start page loaded",
        "FAIRPLAY_SMOKE site browser opened the local page",
        "FAIRPLAY_SMOKE home parked the browser",
        "FAIRPLAY_SMOKE parked browser reused",
        "Private profile cleanup passed.",
    ] {
        assert!(
            out.contains(marker),
            "missing {marker:?}\n{child_diagnostic}"
        );
    }
}

#[test]
fn an_unconfigured_normal_executable_refuses_before_opening_any_browser_or_device_state() {
    if cfg!(feature = "development") || fp_app::config::EMBEDDED_RELEASE_JSON.is_some() {
        return;
    }
    let output = Command::new(env!("CARGO_BIN_EXE_fairplay"))
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(2),
        "{}",
        output_diagnostic(&output)
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("valid trusted configuration"),
        "{}",
        output_diagnostic(&output)
    );
}

#[test]
fn screen_selftest_refuses_the_default_desktop_before_reading_production_configuration() {
    for args in [vec!["--selftest"], vec!["--selftest", "--relock"]] {
        let output = Command::new(env!("CARGO_BIN_EXE_fairplay"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(2),
            "{}",
            output_diagnostic(&output)
        );
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .contains("isolated desktop and live test signal"),
            "{}",
            output_diagnostic(&output)
        );
    }
}

#[test]
fn screen_selftest_renders_real_webview_on_hidden_desktop_and_cleans_its_profile() {
    let _one = one_heavy_test();
    let before = input_desktop_name();
    let store = fp_windows::diagnostic_log::LogStore::new(
        fp_app::win::data_dir()
            .unwrap()
            .join("logs")
            .join("screen-check"),
    );
    let run = unsafe { windows::Win32::System::Com::CoCreateGuid() }.unwrap();
    let marker = format!(
        "screen-check fixture boundary {}",
        format!("{run:?}").replace('-', " ")
    );
    assert_eq!(fp_core::diagnostics::redact(&marker), marker);
    store
        .append(&fp_core::diagnostics::line("check", &marker, false, 0).unwrap())
        .unwrap();
    let (ok, detail) = fp_lockdown::win::exam_desktop::self_test(
        env!("CARGO_BIN_EXE_fairplay"),
        Duration::from_secs(45),
    );
    let lines = store
        .recent(1000)
        .unwrap_or_else(|error| vec![format!("screen-check diagnostics unavailable: {error}")]);
    let evidence = lines
        .iter()
        .rev()
        .take(24)
        .rev()
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    // Always show the child's diagnostics, so the timing lines of a passing run are visible in the CI log too.
    eprintln!("screen-check diagnostics (ok={ok}):\n{evidence}");
    assert!(ok, "{detail}\n{evidence}");
    assert!(
        screen_check_completed_after(&lines, &marker),
        "screen-check did not retain this run's completion diagnostic: {evidence}"
    );
    assert!(
        lines
            .iter()
            .position(|line| line.ends_with(&marker))
            .is_some_and(|boundary| {
                lines[boundary + 1..].iter().any(|line| {
                    line.ends_with("[check] screen-check window visible=true desktop=FairPlayCheck")
                })
            }),
        "screen-check did not show its native window on the isolated desktop: {evidence}"
    );
    assert_eq!(input_desktop_name(), before);
}

fn screen_check_completed_after(lines: &[String], marker: &str) -> bool {
    lines
        .iter()
        .position(|line| line.ends_with(marker))
        .is_some_and(|boundary| {
            lines[boundary + 1..]
                .iter()
                .any(|line| line.ends_with("[check] screen-check completed result=0"))
        })
}

#[test]
fn screen_check_evidence_requires_completion_after_this_fixture_boundary() {
    let marker = "screen-check fixture boundary current";
    let completed = "stamp [check] screen-check completed result=0".to_owned();
    let boundary = format!("stamp [check] {marker}");
    assert!(!screen_check_completed_after(
        std::slice::from_ref(&completed),
        marker
    ));
    assert!(!screen_check_completed_after(
        &[completed.clone(), boundary.clone()],
        marker
    ));
    assert!(!screen_check_completed_after(
        &[
            boundary.clone(),
            "stamp [check] screen-check completed result=20".into()
        ],
        marker
    ));
    assert!(screen_check_completed_after(&[boundary, completed], marker));
}

fn input_desktop_name() -> String {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::StationsAndDesktops::{
        CloseDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, GetUserObjectInformationW,
        OpenInputDesktop, UOI_NAME,
    };
    let desktop =
        unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) }.unwrap();
    let mut name = [0u16; 256];
    let mut needed = 0;
    let result = unsafe {
        GetUserObjectInformationW(
            HANDLE(desktop.0),
            UOI_NAME,
            Some(name.as_mut_ptr().cast()),
            std::mem::size_of_val(&name) as u32,
            Some(&mut needed),
        )
    };
    unsafe {
        CloseDesktop(desktop).unwrap();
    }
    result.unwrap();
    String::from_utf16(&name[..name.iter().position(|unit| *unit == 0).unwrap()]).unwrap()
}

#[test]
fn exact_version_argument_reports_embedded_version_without_configuration() {
    let output = Command::new(env!("CARGO_BIN_EXE_fairplay"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", output_diagnostic(&output));
    assert_eq!(
        std::str::from_utf8(&output.stdout).unwrap().trim(),
        fp_app::config::APP_VERSION,
        "{}",
        output_diagnostic(&output)
    );
    assert!(output.stderr.is_empty(), "{}", output_diagnostic(&output));
}

#[test]
fn the_production_exe_embeds_the_source_brand_and_windows_manifest_contract() {
    let _one = one_heavy_test();
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packaging/test-binary-resources.ps1");
    let mut child = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(script)
        .arg("-Path")
        .arg(env!("CARGO_BIN_EXE_fairplay"))
        .arg("-Version")
        .arg(fp_app::config::APP_VERSION)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let output = child.wait_with_output().unwrap();
            panic!(
                "Windows executable resource validation timed out\n{}",
                output_diagnostic(&output)
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", output_diagnostic(&output));
}
