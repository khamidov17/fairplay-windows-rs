#![cfg(windows)]

//! Starts the real `fairplay.exe` headless: the start page loads, the site browser opens a local page, Home parks
//! the browser, the parked browser is reused, and the app closes cleanly with its private profile removed.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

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
    let _ = child.wait();
    stop.store(true, Ordering::SeqCst);
    let _ = server.join();
    let Some(status) = status else {
        panic!("the production exe exceeded 60 seconds.\nstdout: {out}\nstderr: {err}");
    };
    if status.code() == Some(3) && std::env::var_os("FAIRPLAY_REQUIRE_WEBVIEW2").is_none() {
        eprintln!("WebView2 runtime is not installed; skipping.");
        return;
    }
    assert_eq!(status.code(), Some(0), "stdout: {out}\nstderr: {err}");
    for marker in [
        "FAIRPLAY_SMOKE start page loaded",
        "FAIRPLAY_SMOKE site browser opened the local page",
        "FAIRPLAY_SMOKE home parked the browser",
        "FAIRPLAY_SMOKE parked browser reused",
        "Private profile cleanup passed.",
    ] {
        assert!(
            out.contains(marker),
            "missing {marker:?}\nstdout: {out}\nstderr: {err}"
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
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("valid trusted configuration"));
}
