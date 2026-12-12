//! The production entry: arguments, the single-instance rule, the link hand-over, the WebView2 runtime check, the
//! private profile, the message loop and the bounded shutdown.

use crate::brain::{Brain, StandaloneBrain};
use crate::link_pipe;
use crate::pipe::{self, LinkServer};
use crate::profile::Profile;
use crate::shell::{RunMode, Shell};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use webview2_com::CoTaskMemPWSTR;
use webview2_com::Microsoft::Web::WebView2::Win32::GetAvailableCoreWebView2BrowserVersionString;
use windows::Win32::Foundation::{CloseHandle, E_FAIL, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, HSTRING, PCWSTR, PWSTR, Result};

pub const SMOKE_FLAG: &str = "--smoke-headless=";
const MUTEX: &str = "Local\\FairPlay.Shell.SingleInstance";
const MUTEX_SMOKE: &str = "Local\\FairPlay.Shell.SingleInstance.Smoke";

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

struct Mutex_(HANDLE);

impl Drop for Mutex_ {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn smoke_site(args: &[String]) -> Option<String> {
    args.iter()
        .find_map(|a| a.strip_prefix(SMOKE_FLAG))
        .filter(|url| url.starts_with("http://127.0.0.1:") || url.starts_with("http://localhost:"))
        .map(str::to_owned)
}

pub fn run() -> i32 {
    // First thing, before any window, hook or WebView2: protect this process (never the WebView2 ones).
    let hardening = fp_windows::process_hardening::apply();
    if !hardening.all_applied() {
        eprintln!("process hardening: {}", hardening.summary());
    }
    let hardening_summary = hardening.summary();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args == ["--version"] {
        println!("{}", fp_app::config::APP_VERSION);
        return 0;
    }
    if args == ["--asset-manifest-sha256"] {
        println!("{}", crate::asset_server::embedded_manifest_sha256());
        return 0;
    }
    if args.iter().any(|argument| argument == "--restore-only") {
        return if args == ["--restore-only"] {
            fp_app::win::restore_only()
        } else {
            2
        };
    }
    if args
        .iter()
        .any(|argument| argument == fp_lockdown::exam_desktop::SELF_TEST_ARG)
    {
        return crate::desktop::run_self_test(&args);
    }
    if let Some(code) = fp_update::win::run_helper_if_requested(&args)
        .or_else(|| fp_update::win::run_velopack_hook_if_requested(&args))
    {
        return code;
    }
    let smoke = smoke_site(&args);
    if smoke.is_some() && !cfg!(debug_assertions) {
        eprintln!("Browser smoke mode is available only in debug builds.");
        return 2;
    }
    let config = if smoke.is_none() {
        match fp_app::config::AppConfig::load() {
            Ok(config) => Some(Arc::new(config)),
            Err(_) => {
                eprintln!("FairPlay cannot start without valid trusted configuration.");
                return 2;
            }
        }
    } else {
        None
    };
    let _diagnostics = if !args.iter().any(|argument| argument.starts_with(SMOKE_FLAG)) {
        crate::diagnostics::start()
    } else {
        None
    };
    crate::diagnostics::write("hardening", &hardening_summary);
    if args.iter().any(|a| a.starts_with(SMOKE_FLAG)) && smoke.is_none() {
        eprintln!("Usage: --smoke-headless=http://127.0.0.1:<port>/<page>");
        return 2;
    }
    if args.iter().any(|argument| argument == "--check") {
        if args != ["--check"] {
            eprintln!("Usage: fairplay.exe --check");
            return 2;
        }
        let Some(config) = config else {
            return 2;
        };
        return crate::check_window::run(config);
    }
    match fp_windows::session_account::startup_allowed() {
        Ok(true) => {}
        result => {
            let text = if result.is_ok() {
                "FairPlay was started with a different account's administrator rights. Start it normally from the student's own account."
            } else {
                "FairPlay could not verify the current Windows account. Close this copy and start FairPlay normally from the student's own account."
            };
            unsafe {
                MessageBoxW(
                    None,
                    &HSTRING::from(text),
                    &HSTRING::from("FairPlay — Windows account"),
                    MB_OK | MB_ICONERROR,
                );
            }
            return 2;
        }
    }
    let link = link_pipe::link_argument(&args).cloned();
    let mut desktop = match config
        .as_ref()
        .map(|config| crate::desktop::start(&args, config))
    {
        Some(crate::desktop::Startup::Exit(code)) => return code,
        Some(crate::desktop::Startup::Continue(session)) => Some(session),
        None => None,
    };
    // One instance per user; a second launch hands its link over and leaves.
    let name = if smoke.is_some() { MUTEX_SMOKE } else { MUTEX };
    let mutex = unsafe { CreateMutexW(None, true, &HSTRING::from(name)) };
    let Ok(mutex) = mutex else {
        eprintln!("FairPlay could not check for another running copy.");
        return 1;
    };
    let _mutex = Mutex_(mutex);
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        if let Some(raw) = link {
            if !pipe::send(&raw) {
                eprintln!("FairPlay is already running but did not accept the link.");
                return 1;
            }
        } else {
            activate_running();
        }
        return 0;
    }
    if let Some(desktop) = desktop.as_mut() {
        desktop.arm_restore();
    }
    if std::env::vars_os().any(|(k, _)| {
        k.to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("WEBVIEW2_")
    }) {
        eprintln!("Remove WEBVIEW2_* environment overrides before starting FairPlay.");
        return 2;
    }
    let mut version = PWSTR::null();
    let available =
        unsafe { GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version) };
    let _version = CoTaskMemPWSTR::from(version);
    if available.is_err() {
        crate::diagnostics::write(
            "webview-init",
            "Install the Microsoft Edge WebView2 Runtime to open FairPlay.",
        );
        return 3;
    }
    let native_relock = args.iter().any(|argument| argument == "--relock");
    match execute(smoke, link, config, native_relock) {
        Ok(code) => code,
        Err(error) => {
            crate::diagnostics::write(
                "error",
                &format!(
                    "FairPlay could not start (HRESULT 0x{:08x}).",
                    error.code().0 as u32
                ),
            );
            1
        }
    }
}

pub(crate) fn activate_running() {
    unsafe {
        if let Ok(hwnd) = FindWindowW(windows::core::w!("FairPlayWindow"), PCWSTR::null()) {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

pub(crate) fn make_brain() -> Box<dyn Brain> {
    let started = std::time::Instant::now();
    let base = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    Box::new(StandaloneBrain::new(
        fp_session::top_sites::MemoryTopSitesStore::default(),
        Box::new(move || base + started.elapsed().as_millis() as i64),
    ))
}

fn execute(
    smoke: Option<String>,
    link: Option<String>,
    config: Option<Arc<fp_app::config::AppConfig>>,
    native_relock: bool,
) -> Result<i32> {
    execute_with_brain(smoke, link, config, native_relock, make_brain())
}

fn execute_with_brain(
    smoke: Option<String>,
    link: Option<String>,
    config: Option<Arc<fp_app::config::AppConfig>>,
    native_relock: bool,
    brain: Box<dyn Brain>,
) -> Result<i32> {
    let mode = match &smoke {
        Some(site) => RunMode::Smoke { site: site.clone() },
        None => RunMode::Normal,
    };
    execute_mode(mode, link, config, native_relock, brain)
}

pub(crate) fn execute_self_test() -> Result<i32> {
    execute_mode(RunMode::SelfTest, None, None, false, make_brain())
}

fn execute_mode(
    mode: RunMode,
    link: Option<String>,
    config: Option<Arc<fp_app::config::AppConfig>>,
    native_relock: bool,
    brain: Box<dyn Brain>,
) -> Result<i32> {
    let isolated = mode != RunMode::Normal;
    let self_test = mode == RunMode::SelfTest;
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
    let _apartment = Apartment;
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let mut profile_failed = false;
    let mut profile = if isolated {
        Profile::new()
    } else {
        Profile::persistent_in_folder("FairPlay").or_else(|_| {
            profile_failed = true;
            crate::diagnostics::write(
                "webview-init",
                "persistent browser profile unavailable; using temporary profile",
            );
            Profile::new()
        })
    }
    .map_err(|_| Error::from(E_FAIL))?;
    let links: Arc<Mutex<VecDeque<String>>> = Arc::new(Mutex::new(VecDeque::new()));
    let mut server = if !isolated {
        LinkServer::start(links.clone())
    } else {
        None
    };
    if let Some(raw) = link {
        links
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back(raw);
    }
    let shell = Shell::create(brain, mode, links, !isolated || self_test)?;
    if self_test {
        crate::diagnostics::write(
            "check",
            &format!(
                "screen-check window visible={} desktop={}",
                unsafe { IsWindowVisible(shell.hwnd).as_bool() },
                fp_lockdown::win::exam_desktop::current_thread_desktop_name()
            ),
        );
    }
    let platform = if let Some(config) = config {
        shell
            .install_application(config, native_relock)
            .map_err(|error| {
                crate::diagnostics::write(
                    "error",
                    &format!("FairPlay platform could not start: {error}"),
                );
                Error::from(E_FAIL)
            })
    } else {
        Ok(())
    };
    if profile_failed && platform.is_ok() {
        shell.application_event(fp_app::api::Event::GuardEvent {
            kind: "client_webview_profile_error".into(),
            detail: "persistent browser profile unavailable".into(),
        });
    }
    let started = platform.and_then(|()| {
        profile.browser_requested();
        shell
            .start_engine(&profile)
            .and_then(|()| shell.open_start())
    });
    if let Err(error) = started {
        shell.fail(error);
    }
    run_message_loop(&shell, next_window_message);
    crate::desktop::release_screen_if_unlocked();
    let mut message = MSG::default();
    let mut result = shell.result();
    shell.close_everything();
    let mut budget = shell.shutdown_budget();
    let shutdown_started = Instant::now();
    let mut last_report = Instant::now();
    shell.report_shutdown_wait("shutdown wait begins");
    let mut browser_ended = false;
    while !shell.lifecycle_settled() {
        if !browser_ended && shell.end_browser_after_given_up_cleanup() {
            browser_ended = true;
        }
        if last_report.elapsed() >= Duration::from_secs(3) {
            last_report = Instant::now();
            shell.report_shutdown_wait(&format!(
                "shutdown still waiting after {} ms",
                shutdown_started.elapsed().as_millis()
            ));
        }
        if shell.budget_expired(&mut budget) {
            crate::diagnostics::write(
                "webview",
                &format!(
                    "WebView2 shutdown exceeded {}: {}",
                    shell.lifecycle_stage(),
                    shell.lifecycle_diagnostic()
                ),
            );
            result = crate::browser_events::SelfTestFailure::Lifecycle.exit_code(self_test);
            break;
        }
        unsafe {
            for _ in 0..64 {
                if !PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    break;
                }
                if message.message != WM_QUIT {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let stopped = shell.lifecycle_settled();
    crate::diagnostics::write(
        "webview",
        &format!(
            "shutdown wait ended after {} ms (settled={stopped})",
            shutdown_started.elapsed().as_millis()
        ),
    );
    shell.report_shutdown_wait("shutdown wait ended");
    if shell.result() != 0 {
        result = shell.result();
    }
    if let Some(server) = server.as_mut() {
        server.stop();
    }
    if !shell.cleanup_fallback_profile(stopped) && (!self_test || result == 0) {
        result = crate::browser_events::SelfTestFailure::FallbackProfile.exit_code(self_test);
    }
    drop(shell);
    match profile.cleanup(stopped) {
        Ok(()) => {
            if isolated {
                println!("Private profile cleanup passed.");
            }
        }
        Err(error) => {
            eprintln!("The private browser profile could not be safely removed ({error}).");
            if !self_test || result == 0 {
                result = crate::browser_events::SelfTestFailure::Profile.exit_code(self_test);
            }
        }
    }
    Ok(result)
}

fn next_window_message(message: &mut MSG) -> Result<bool> {
    let result = unsafe { GetMessageW(message, None, 0, 0).0 };
    if result == -1 {
        Err(Error::from_thread())
    } else {
        Ok(result != 0)
    }
}

fn run_message_loop(shell: &Shell, mut next: impl FnMut(&mut MSG) -> Result<bool>) {
    let mut message = MSG::default();
    loop {
        match next(&mut message) {
            Ok(true) => {}
            Ok(false) => break,
            Err(error) => {
                shell.fail(error);
                shell.close_everything();
                unsafe {
                    let _ = DestroyWindow(shell.hwnd);
                }
                break;
            }
        }
        if crate::app_dialog::pre_translate(&message) {
            continue;
        }
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

#[cfg(test)]
#[path = "smoke_tests.rs"]
mod smoke_tests;
