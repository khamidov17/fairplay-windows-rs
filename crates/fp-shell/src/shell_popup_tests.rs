use super::*;
use crate::policy::{NavInfo, PanePolicy};
use fp_app::api::{ProfileKind, UiCommand};
use fp_session::top_sites::MemoryTopSitesStore;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};

struct Policy {
    origin: String,
    next: Rc<Cell<u32>>,
}

impl PanePolicy for Policy {
    fn navigation(&mut self, nav: &NavInfo) -> NavVerdict {
        if Url::parse(&nav.url).is_ok_and(|url| url.origin().ascii_serialization() == self.origin) {
            NavVerdict::Allow
        } else {
            NavVerdict::cancel()
        }
    }
    fn frame_navigation(&mut self, nav: &NavInfo) -> bool {
        Url::parse(&nav.url).is_ok_and(|url| url.origin().ascii_serialization() == self.origin)
    }
    fn new_window(&mut self, url: &str, _: bool, source: Option<&str>) -> PopupVerdict {
        let safe = |raw: &str| {
            Url::parse(raw).is_ok_and(|url| url.origin().ascii_serialization() == self.origin)
        };
        if safe(url) && source.is_some_and(safe) {
            PopupVerdict::ApplicationChild {
                view: self.next.get(),
            }
        } else {
            PopupVerdict::Refuse { notice: None }
        }
    }
}

fn pump_until(label: &str, condition: impl FnMut() -> bool) {
    pump_until_with_detail(label, condition, String::new);
}

fn pump_until_with_detail(
    label: &str,
    mut condition: impl FnMut() -> bool,
    detail: impl Fn() -> String,
) {
    let until = Instant::now() + Duration::from_secs(20);
    while !condition() {
        assert!(Instant::now() < until, "Timed out: {label}: {}", detail());
        unsafe {
            let mut message = MSG::default();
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
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn evaluate(pane: &Rc<Pane>, script: &str) -> serde_json::Value {
    let result = Rc::new(RefCell::new(None));
    let returned = result.clone();
    pane.eval(
        script,
        Box::new(move |json| {
            *returned.borrow_mut() = Some(json);
        }),
    );
    pump_until("script result", || result.borrow().is_some());
    serde_json::from_str(&result.borrow_mut().take().unwrap()).unwrap()
}

fn source(pane: &Rc<Pane>) -> String {
    let Some(core) = pane.core() else {
        return String::new();
    };
    unsafe {
        let mut value = windows::core::PWSTR::null();
        if core.Source(&mut value).is_err() {
            return String::new();
        }
        let source = take_pwstr(value);
        let mut title = windows::core::PWSTR::null();
        if core.DocumentTitle(&mut title).is_err() {
            return String::new();
        }
        if take_pwstr(title) == "Popup fixture" {
            source
        } else {
            String::new()
        }
    }
}

/// Native WebView2 fixtures create several browser processes each. Running them
/// concurrently starves environment and controller completion on CI runners, so
/// one fixture at a time owns the browser for its whole COM apartment.
static NATIVE_BROWSER: Mutex<()> = Mutex::new(());

#[path = "shell_profile_tests.rs"]
mod profile_tests;

struct ApartmentFixture(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

impl ApartmentFixture {
    fn enter() -> Self {
        Self(NATIVE_BROWSER.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

impl Drop for ApartmentFixture {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

struct ServerFixture {
    stop: Arc<AtomicBool>,
    server: Option<std::thread::JoinHandle<()>>,
}

impl Drop for ServerFixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
    }
}

struct Fixture {
    shell: Rc<Shell>,
    profile: Option<Profile>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.shell.close_everything();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.shell.lifecycle_settled() && Instant::now() < deadline {
            unsafe {
                let mut message = MSG::default();
                if PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool()
                    && message.message != WM_QUIT
                {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = self
            .shell
            .cleanup_fallback_profile(self.shell.lifecycle_settled());
        if let Some(mut profile) = self.profile.take() {
            let _ = profile.cleanup(self.shell.lifecycle_settled());
        }
        unsafe {
            let _ = DestroyWindow(self.shell.hwnd);
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, WM_QUIT, WM_QUIT, PM_REMOVE).as_bool() {}
        }
    }
}

fn complete_fixture_startup(shell: &Rc<Shell>) {
    shell.open_start().unwrap();
    pump_until_with_detail(
        "fixture trusted start page readiness",
        || shell.start_health.borrow().reported(),
        || browser_fixture_state(shell, 0),
    );
    assert_eq!(
        shell.handle(WM_TIMER, WPARAM(INIT), LPARAM(0)),
        Some(LRESULT(0))
    );
    assert!(!shell.stopping.get());
    assert!(unsafe { IsWindow(Some(shell.hwnd)).as_bool() });
}

#[test]
fn fixture_without_start_page_is_rejected_by_the_production_startup_timer() {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
    }
    let _apartment = ApartmentFixture::enter();
    let shell = Shell::create(
        Box::new(crate::brain::StandaloneBrain::new(
            MemoryTopSitesStore::default(),
            Box::new(|| 0),
        )),
        RunMode::Normal,
        Arc::new(Mutex::new(VecDeque::new())),
        false,
    )
    .unwrap();
    let _fixture = Fixture {
        shell: shell.clone(),
        profile: None,
    };
    assert_eq!(
        shell.handle(WM_TIMER, WPARAM(INIT), LPARAM(0)),
        Some(LRESULT(0))
    );
    assert!(shell.stopping.get());
    assert_eq!(
        shell.result(),
        crate::browser_events::SelfTestFailure::StartupTimeout.exit_code(false)
    );
    pump_until("missing-start fixture window closes", || !unsafe {
        IsWindow(Some(shell.hwnd)).as_bool()
    });
}

#[test]
fn fixture_unwind_releases_window_profile_and_server() {
    let window = Cell::new(HWND::default());
    let path = RefCell::new(None);
    let stopped = Arc::new(AtomicBool::new(false));
    let joined = stopped.clone();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        }
        let _apartment = ApartmentFixture::enter();
        let stop = Arc::new(AtomicBool::new(false));
        let signal = stop.clone();
        let server = std::thread::spawn(move || {
            while !signal.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(5));
            }
            joined.store(true, Ordering::Release);
        });
        let _server = ServerFixture {
            stop,
            server: Some(server),
        };
        let shell = Shell::create(
            Box::new(crate::brain::StandaloneBrain::new(
                MemoryTopSitesStore::default(),
                Box::new(|| 0),
            )),
            RunMode::Normal,
            Arc::new(Mutex::new(VecDeque::new())),
            false,
        )
        .unwrap();
        let profile = Profile::new().unwrap();
        window.set(shell.hwnd);
        *path.borrow_mut() = Some(profile.path().to_owned());
        let _fixture = Fixture {
            shell,
            profile: Some(profile),
        };
        std::panic::panic_any(26_u32);
    }));
    assert_eq!(*result.unwrap_err().downcast::<u32>().unwrap(), 26);
    assert!(stopped.load(Ordering::Acquire));
    assert!(!unsafe { IsWindow(Some(window.get())).as_bool() });
    assert!(!path.borrow().as_ref().unwrap().exists());
}

#[test]
fn popup_preserves_opener_and_private_cookies_and_parent_close_cancels_creation() {
    let mut version = windows::core::PWSTR::null();
    let available =
        unsafe { GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version) };
    let _version = CoTaskMemPWSTR::from(version);
    if available.is_err() && std::env::var_os("FAIRPLAY_REQUIRE_WEBVIEW2").is_none() {
        return;
    }
    available.unwrap();
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
    }
    let _apartment = ApartmentFixture::enter();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    let server = std::thread::spawn(move || {
        while !stopped.load(Ordering::Acquire) {
            if let Ok((mut stream, _)) = listener.accept() {
                stream.set_nonblocking(false).unwrap();
                let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
                let _ = stream.read(&mut [0; 4096]);
                let html = "<!doctype html><title>Popup fixture</title><p>Local popup test</p>";
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    html.len(),
                    html
                );
            } else {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    });
    let _server = ServerFixture {
        stop,
        server: Some(server),
    };
    let shell = Shell::create(
        Box::new(crate::brain::StandaloneBrain::new(
            MemoryTopSitesStore::default(),
            Box::new(|| 0),
        )),
        RunMode::Normal,
        Arc::new(Mutex::new(VecDeque::new())),
        false,
    )
    .unwrap();
    let mut profile = Profile::new().unwrap();
    profile.browser_requested();
    let mut fixture = Fixture {
        shell: shell.clone(),
        profile: Some(profile),
    };
    let original_path = fixture.profile.as_ref().unwrap().path().join("persistent");
    let mut original = Profile::persistent_at(original_path.clone()).unwrap();
    std::fs::create_dir(original_path.join("Default")).unwrap();
    std::fs::write(
        original_path.join("Default/offline-answers"),
        b"preserved original answers",
    )
    .unwrap();
    shell.profile_retry_allowed.set(true);
    assert!(shell.retry_profile(&Error::from(E_FAIL)).unwrap());
    let fallback_path = shell
        .fallback_profile
        .borrow()
        .as_ref()
        .unwrap()
        .path()
        .to_owned();
    assert!(!shell.retry_profile(&Error::from(E_FAIL)).unwrap());
    assert!(fallback_path.exists());
    assert_eq!(
        std::fs::read(original_path.join("Default/offline-answers")).unwrap(),
        b"preserved original answers"
    );
    complete_fixture_startup(&shell);
    let next = Rc::new(Cell::new(42));
    let policy_origin = origin.clone();
    let policy_next = next.clone();
    let rules = Rules::new(move |_, _| {
        Box::new(Policy {
            origin: policy_origin.clone(),
            next: policy_next.clone(),
        })
    });
    let view = |id, first_url| ViewSpec {
        id,
        kind: ViewKind::Canvas,
        title: "Popup test".into(),
        first_url,
        site_name: String::new(),
        rules: rules.clone(),
        profile: ProfileKind::Private,
    };
    shell.open_view(view(1, Some(format!("{origin}/parent"))));
    pump_until("parent controller", || {
        shell
            .view_by_brain(1)
            .and_then(|view| view.main_pane())
            .is_some()
    });
    let parent = shell.view_by_brain(1).unwrap();
    let parent_pane = parent.main_pane().unwrap();
    pump_until("parent navigation", || {
        source(&parent_pane) == format!("{origin}/parent")
    });
    exercise_late_failure_exit_status(&shell);
    exercise_controller_completion_ownership(&shell);
    exercise_failed_controller_initialization(&shell);
    exercise_profile_sweep_completion_ownership(&shell);
    exercise_profile_sweep_close_failure(&shell);
    exercise_pane_close_failure(&shell, &rules);
    exercise_connect_reference_profiles(&shell, &rules, &origin);
    exercise_panel_controls(&shell, &parent, &rules);
    exercise_draft_capture_and_recovery(&parent_pane, &origin);
    exercise_all_profile_cookie_cleanup(&parent_pane);
    let mut shared_spec = view(53, Some(format!("{origin}/shared")));
    shared_spec.profile = ProfileKind::Shared;
    shell.open_view(shared_spec);
    pump_until("shared sentinel navigation", || {
        shell
            .view_by_brain(53)
            .and_then(|view| view.main_pane())
            .is_some_and(|pane| source(&pane) == format!("{origin}/shared"))
    });
    let shared_view = shell.view_by_brain(53).unwrap();
    let shared_pane = shared_view.main_pane().unwrap();
    assert_eq!(
        evaluate(
            &shared_pane,
            "localStorage.setItem('keep-proof','preserved'); true"
        ),
        true
    );
    shell.application_command(UiCommand::ClearSiteData {
        view: 53,
        keep_hosts: Vec::new(),
    });
    assert!(shared_pane.core().is_some());
    assert_eq!(
        evaluate(&shared_pane, "localStorage.getItem('keep-proof')"),
        "preserved"
    );
    shell.open_view(view(54, Some(format!("{origin}/overlap"))));
    pump_until("overlap clear navigation", || {
        shell
            .view_by_brain(54)
            .and_then(|view| view.main_pane())
            .is_some_and(|pane| source(&pane) == format!("{origin}/overlap"))
    });
    let overlap_view = shell.view_by_brain(54).unwrap();
    let overlap_pane = overlap_view.main_pane().unwrap();
    let overlap_name = overlap_pane.profile_name().to_owned();
    shell.pending_controllers.set(1);
    shell.lifecycle.borrow_mut().controller_requested();
    let overlap_result = Rc::new(Cell::new(None));
    let overlap_done = overlap_result.clone();
    shell.clean_pane(
        &overlap_pane,
        true,
        Box::new(move |ok| overlap_done.set(Some(ok))),
    );
    shell.remove_view(&overlap_view, true);
    assert_eq!(shell.pending_profile_wipes.borrow().len(), 1);
    shell.controller_completed();
    pump_until("overlap clear acknowledgement", || {
        shell.poll_profile_deletions();
        overlap_result.get().is_some()
    });
    assert_eq!(overlap_result.get(), Some(true));
    assert!(
        shell
            .profile_ledger
            .borrow()
            .as_ref()
            .unwrap()
            .names()
            .contains(&overlap_name)
    );
    let retried = Rc::new(Cell::new(None));
    let retried_done = retried.clone();
    shell.create_profile_cleanup(
        overlap_name.clone(),
        Box::new(move |ok| retried_done.set(Some(ok))),
        Instant::now() + Duration::from_secs(10),
    );
    pump_until("overlap orphan cleanup retry", || {
        shell.poll_profile_deletions();
        retried.get().is_some()
    });
    assert_eq!(retried.get(), Some(true));
    assert!(
        !shell
            .profile_ledger
            .borrow()
            .as_ref()
            .unwrap()
            .names()
            .contains(&overlap_name)
    );
    shell.open_view(view(51, Some(format!("{origin}/wipe-parent"))));
    pump_until_with_detail(
        "wipe parent navigation",
        || {
            shell
                .view_by_brain(51)
                .and_then(|view| view.main_pane())
                .is_some_and(|pane| source(&pane) == format!("{origin}/wipe-parent"))
        },
        || browser_fixture_state(&shell, 51),
    );
    let wipe_parent = shell.view_by_brain(51).unwrap();
    let wipe_pane = wipe_parent.main_pane().unwrap();
    let wipe_profile = wipe_pane.profile_name().to_owned();
    assert_eq!(
        evaluate(
            &wipe_pane,
            "localStorage.setItem('wipe-proof','secret'); document.cookie='wipe_proof=secret; Path=/'; true"
        ),
        true
    );
    next.set(52);
    assert_eq!(
        evaluate(
            &wipe_pane,
            "setTimeout(() => window.open('/wipe-child'), 0); true"
        ),
        true
    );
    pump_until("deferred popup before all-data wipe", || {
        shell.pending_popups.borrow().contains_key(&52)
    });
    assert_eq!(
        shell.popup_parents.borrow().get(&52),
        Some(&wipe_parent.key)
    );
    shell.application_command(UiCommand::ClearSiteData {
        view: 51,
        keep_hosts: Vec::new(),
    });
    assert!(!shell.pending_popups.borrow().contains_key(&52));
    assert!(!shell.popup_parents.borrow().contains_key(&52));
    assert!(shell.cancelled_popups.borrow().contains(&52));
    assert!(wipe_pane.core().is_none());
    shell.application_command(UiCommand::OpenView {
        view: 52,
        kind: fp_app::api::ViewKind::External,
        profile: ProfileKind::Private,
    });
    assert!(!shell.cancelled_popups.borrow().contains(&52));
    assert!(shell.view_by_brain(52).is_none());
    pump_until("all-data wipe acknowledgement", || {
        shell.poll_profile_deletions();
        wipe_pane.data_cleared()
    });
    assert!(
        shell
            .profile_ledger
            .borrow()
            .as_ref()
            .unwrap()
            .names()
            .contains(&wipe_profile)
    );
    let cleared = test_controller_with_profile(&shell, Some(&wipe_profile));
    let cleared_web = unsafe { cleared.CoreWebView2().unwrap() };
    unsafe {
        cleared_web
            .Navigate(&HSTRING::from(format!("{origin}/cleared")))
            .unwrap()
    };
    pump_until("cleared profile navigation", || unsafe {
        let mut title = windows::core::PWSTR::null();
        cleared_web.DocumentTitle(&mut title).is_ok() && take_pwstr(title) == "Popup fixture"
    });
    let proof = Rc::new(RefCell::new(None));
    let received = proof.clone();
    unsafe {
        cleared_web
            .ExecuteScript(
                w!("[localStorage.getItem('wipe-proof'), document.cookie]"),
                &ExecuteScriptCompletedHandler::create(Box::new(move |status, json| {
                    status?;
                    *received.borrow_mut() = Some(json);
                    Ok(())
                })),
            )
            .unwrap();
    }
    pump_until("cleared profile data", || proof.borrow().is_some());
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(proof.borrow().as_ref().unwrap()).unwrap(),
        serde_json::json!([null, ""])
    );
    unsafe { cleared.Close().unwrap() };
    shell.remove_view(&wipe_parent, true);
    pump_until("cleared profile final deletion", || {
        shell.poll_profile_deletions();
        !shell
            .profile_ledger
            .borrow()
            .as_ref()
            .unwrap()
            .names()
            .contains(&wipe_profile)
    });
    assert_eq!(
        evaluate(&shared_pane, "localStorage.getItem('keep-proof')"),
        "preserved"
    );
    shell.remove_view(&shared_view, false);
    next.set(42);
    let asset_root = std::env::temp_dir().join(format!(
        "fairplay-assets-browser-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&asset_root).unwrap();
    std::fs::write(asset_root.join("test.js"), b"verified asset body").unwrap();
    std::fs::write(asset_root.join("tamper.js"), b"verified asset body").unwrap();
    let manifest = serde_json::json!({"version":"fixture-v1","files":{"test.js":fp_core::app_assets::sha256(b"verified asset body"),"tamper.js":fp_core::app_assets::sha256(b"verified asset body")}}).to_string();
    let reports = Rc::new(RefCell::new(Vec::<String>::new()));
    let reported = reports.clone();
    let assets = crate::asset_server::AssetServer::register_at(
        &parent_pane.core().unwrap(),
        shell.env.borrow().as_ref().unwrap(),
        asset_root.clone(),
        manifest.as_bytes(),
        Rc::new(move |kind, _| reported.borrow_mut().push(kind.into())),
    )
    .unwrap();
    assert_eq!(
        evaluate(
            &parent_pane,
            &format!(
                "{}; window.fairplayAssets.version",
                assets.script(&origin).unwrap()
            )
        ),
        "fixture-v1"
    );
    for (path, method, status) in [
        ("test.js", "GET", 200),
        ("test.js", "HEAD", 200),
        ("test.js", "OPTIONS", 204),
        ("missing.js", "GET", 404),
        ("test.js", "POST", 405),
    ] {
        let code = format!(
            "window.assetResult=null; fetch('https://fairplay-assets.example/{path}',{{method:'{method}',cache:'no-store'}}).then(async r=>window.assetResult={{status:r.status,body:await r.text()}}).catch(e=>window.assetResult={{error:String(e)}}); true"
        );
        assert_eq!(evaluate(&parent_pane, &code), true);
        pump_until("verified asset fetch", || {
            crate::asset_server::poll();
            !evaluate(&parent_pane, "window.assetResult").is_null()
        });
        let result = evaluate(&parent_pane, "window.assetResult");
        assert_eq!(result["status"], status, "{result}");
        if method == "GET" && status == 200 {
            assert_eq!(result["body"], "verified asset body");
        }
        if method == "HEAD" {
            assert_eq!(result["body"], "");
        }
    }
    std::fs::write(asset_root.join("tamper.js"), b"modified after build").unwrap();
    assert_eq!(
        evaluate(
            &parent_pane,
            "window.assetResult=null; fetch('https://fairplay-assets.example/tamper.js',{cache:'no-store'}).then(r=>window.assetResult=r.status); true"
        ),
        true
    );
    pump_until("tampered asset refused", || {
        crate::asset_server::poll();
        !evaluate(&parent_pane, "window.assetResult").is_null()
    });
    assert_eq!(evaluate(&parent_pane, "window.assetResult"), 404);
    assert_eq!(
        reports
            .borrow()
            .iter()
            .filter(|kind| kind.as_str() == "client_assets_tampered")
            .count(),
        1
    );
    assert_eq!(
        evaluate(
            &parent_pane,
            "document.cookie='fp_popup=shared; path=/'; localStorage.setItem('fp_popup','stored'); true"
        ),
        true
    );
    assert_eq!(
        evaluate(
            &parent_pane,
            "setTimeout(() => window.open('/child'), 0); true"
        ),
        true
    );
    pump_until("deferred child request", || {
        shell.pending_popups.borrow().contains_key(&42)
    });
    shell.open_view(view(42, None));
    pump_until("child navigation", || {
        shell
            .view_by_brain(42)
            .and_then(|view| view.main_pane())
            .is_some_and(|pane| source(&pane) == format!("{origin}/child"))
    });
    let child = shell.view_by_brain(42).unwrap();
    let child_pane = child.main_pane().unwrap();
    let evidence = evaluate(
        &child_pane,
        "({opener:!!window.opener,cookie:document.cookie,stored:localStorage.getItem('fp_popup'),parent:window.opener.document.title})",
    );
    assert_eq!(evidence["opener"], true);
    assert!(
        evidence["cookie"]
            .as_str()
            .unwrap()
            .contains("fp_popup=shared")
    );
    assert_eq!(evidence["stored"], "stored");
    assert_eq!(evidence["parent"], "Popup fixture");
    next.set(44);
    assert_eq!(
        evaluate(
            &parent_pane,
            "setTimeout(() => window.open('/parked'), 0); true"
        ),
        true
    );
    pump_until("deferred request before parking", || {
        shell.pending_popups.borrow().contains_key(&44)
    });
    let mut parked_request = shell.pending_popups.borrow_mut().remove(&44).unwrap();
    shell.popup_parents.borrow_mut().remove(&44);
    let before_park = parent_pane.generation();
    crate::pane::callback_tests::park_clearing_deferred_navigation(&parent_pane);
    assert_ne!(parent_pane.generation(), before_park);
    assert!(parked_request.bind(&child_pane).is_err());
    parent_pane.unpark().unwrap();
    assert!(parked_request.bind(&child_pane).is_err());
    drop(parked_request);
    parent_pane.navigate(&format!("{origin}/parent")).unwrap();
    pump_until("parent after popup parking", || {
        source(&parent_pane) == format!("{origin}/parent")
    });
    crate::pane::callback_tests::parked_renderer_exit_refuses_reuse(&child_pane);
    crate::pane::callback_tests::assert_asset_close_is_reentrant(&child_pane, &assets);
    shell.remove_view(&child, false);
    assert!(
        evaluate(&parent_pane, "document.cookie")
            .as_str()
            .unwrap()
            .contains("fp_popup=shared")
    );
    next.set(43);
    assert_eq!(
        evaluate(
            &parent_pane,
            "setTimeout(() => window.open('/cancelled'), 0); true"
        ),
        true
    );
    pump_until("second deferred request", || {
        shell.pending_popups.borrow().contains_key(&43)
    });
    shell.open_view(view(43, None));
    shell.remove_view(&parent, true);
    pump_until("cancelled child creation", || {
        shell.pending_controllers.get() == 0 && shell.pending_popups.borrow().is_empty()
    });
    assert!(shell.view_by_brain(43).is_none());
    assert!(parent_pane.core().is_none());
    pump_until("private profile data clear", || parent_pane.data_cleared());
    shell.application_command(UiCommand::CloseView {
        view: 43,
        wipe: false,
    });
    drop(child_pane);
    drop(parent_pane);
    drop(child);
    drop(parent);
    shell.close_everything();
    pump_until("browser shutdown", || shell.lifecycle_settled());
    assert!(shell.cleanup_fallback_profile(true));
    assert!(!fallback_path.exists());
    assert_eq!(
        std::fs::read(original_path.join("Default/offline-answers")).unwrap(),
        b"preserved original answers"
    );
    original.cleanup(true).unwrap();
    drop(original);
    fixture.profile.take().unwrap().cleanup(true).unwrap();
    drop(assets);
    std::fs::remove_dir_all(asset_root).unwrap();
    drop(fixture);
}

#[test]
fn default_profile_keeps_offline_answers_across_browser_environment_restart() {
    let mut version = windows::core::PWSTR::null();
    let available =
        unsafe { GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version) };
    let _version = CoTaskMemPWSTR::from(version);
    if available.is_err() && std::env::var_os("FAIRPLAY_REQUIRE_WEBVIEW2").is_none() {
        return;
    }
    available.unwrap();
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
    }
    let _apartment = ApartmentFixture::enter();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let page = format!(
        "http://127.0.0.1:{}/student",
        listener.local_addr().unwrap().port()
    );
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    let server = std::thread::spawn(move || {
        while !stopped.load(Ordering::Acquire) {
            if let Ok((mut stream, _)) = listener.accept() {
                stream.set_nonblocking(false).unwrap();
                let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
                let _ = stream.read(&mut [0; 4096]);
                let html =
                    "<!doctype html><title>Popup fixture</title><p>Persistent answer fixture</p>";
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    html.len(),
                    html
                );
            } else {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    });
    let _server = ServerFixture {
        stop,
        server: Some(server),
    };
    let mut root = Profile::new().unwrap();
    root.browser_requested();
    let profile_path = root.path().join("webview");
    let mut orphan = None;
    for launch in 0..2 {
        let shell = Shell::create(
            Box::new(crate::brain::StandaloneBrain::new(
                MemoryTopSitesStore::default(),
                Box::new(|| 0),
            )),
            RunMode::Normal,
            Arc::new(Mutex::new(VecDeque::new())),
            false,
        )
        .unwrap();
        let mut profile = Profile::persistent_at(profile_path.clone()).unwrap();
        profile.browser_requested();
        let mut fixture = Fixture {
            shell: shell.clone(),
            profile: Some(profile),
        };
        let profile = fixture.profile.as_ref().unwrap();
        shell.start_engine(profile).unwrap();
        complete_fixture_startup(&shell);
        shell.open_view(ViewSpec {
            id: 1,
            kind: ViewKind::ServerPage,
            title: "Persistent answer test".into(),
            first_url: Some(page.clone()),
            site_name: String::new(),
            rules: Rules::site(),
            profile: ProfileKind::Shared,
        });
        pump_until_with_detail(
            "persistent browser navigation",
            || {
                shell
                    .view_by_brain(1)
                    .and_then(|view| view.main_pane())
                    .is_some_and(|pane| source(&pane) == page)
            },
            || format!("launch={launch} {}", browser_fixture_state(&shell, 1)),
        );
        let pane = shell.view_by_brain(1).unwrap().main_pane().unwrap();
        pane.assert_navigation_observed();
        if launch == 0 {
            assert_eq!(
                evaluate(
                    &pane,
                    "localStorage.setItem('offline-answer','preserved across relaunch'); document.cookie='fp_restart=kept; Max-Age=3600; Path=/'; true"
                ),
                true
            );
            shell.open_view(ViewSpec {
                id: 2,
                kind: ViewKind::Site,
                title: "Synthetic orphan".into(),
                first_url: Some(page.clone()),
                site_name: String::new(),
                rules: Rules::site(),
                profile: ProfileKind::Private,
            });
            pump_until("private orphan navigation", || {
                shell
                    .view_by_brain(2)
                    .and_then(|view| view.main_pane())
                    .is_some_and(|pane| source(&pane) == page)
            });
            let private = shell.view_by_brain(2).unwrap();
            let private_pane = private.main_pane().unwrap();
            assert_eq!(
                evaluate(
                    &private_pane,
                    "localStorage.setItem('private-answer','private'); true"
                ),
                true
            );
            let mut name = windows::core::PWSTR::null();
            unsafe {
                private_pane.profile().ProfileName(&mut name).unwrap();
            }
            let name = take_pwstr(name);
            assert!(profile.ledger().names().contains(&name));
            shell.remove_view(&private, false);
            assert!(profile.ledger().names().contains(&name));
            orphan = Some(name);
        } else {
            let old = orphan.as_ref().unwrap();
            pump_until("orphan profile Deleted acknowledgement", || {
                shell.poll_profile_deletions();
                !profile.ledger().names().contains(old)
            });
            assert_eq!(
                evaluate(&pane, "localStorage.getItem('offline-answer')"),
                "preserved across relaunch"
            );
            assert!(
                evaluate(&pane, "document.cookie")
                    .as_str()
                    .unwrap()
                    .contains("fp_restart=kept")
            );
        }
        *shell.native_context_path.borrow_mut() = Some(root.path().join("university-browser"));
        for id in [900, 901] {
            shell.open_view(ViewSpec {
                id,
                kind: ViewKind::University,
                title: "Native persistent fixture".into(),
                first_url: Some(page.clone()),
                site_name: String::new(),
                rules: Rules::site(),
                profile: ProfileKind::University,
            });
            pump_until_with_detail(
                "native persistent browser navigation",
                || {
                    shell
                        .view_by_brain(id)
                        .and_then(|view| view.main_pane())
                        .is_some_and(|pane| source(&pane) == page)
                },
                || {
                    format!(
                        "launch={launch} view={id} {}",
                        browser_fixture_state(&shell, id)
                    )
                },
            );
            let native = shell.view_by_brain(id).unwrap().main_pane().unwrap();
            assert_ne!(native.view, id);
            assert_eq!(shell.view_by_key(native.view).unwrap().brain_id, id);
            if launch == 0 && id == 900 {
                assert_eq!(
                    evaluate(
                        &native,
                        "document.cookie='native_login=kept; Max-Age=3600; Path=/'; localStorage.setItem('native-answer','native kept'); true"
                    ),
                    true
                );
            } else {
                assert!(
                    evaluate(&native, "document.cookie")
                        .as_str()
                        .unwrap()
                        .contains("native_login=kept")
                );
                assert_eq!(
                    evaluate(&native, "localStorage.getItem('native-answer')"),
                    "native kept"
                );
            }
            assert_eq!(
                evaluate(&native, "localStorage.getItem('offline-answer')"),
                serde_json::Value::Null
            );
        }
        let native = shell.view_by_brain(900).unwrap();
        shell.remove_view(&native, true);
        assert!(
            evaluate(
                &shell.view_by_brain(901).unwrap().main_pane().unwrap(),
                "document.cookie"
            )
            .as_str()
            .unwrap()
            .contains("native_login=kept")
        );
        assert!(
            !evaluate(&pane, "document.cookie")
                .as_str()
                .unwrap()
                .contains("native_login")
        );
        let prior_result = shell.result();
        shell.close_everything();
        assert!(shell.stopping.get());
        drop(pane);
        pump_until("persistent browser shutdown", || shell.lifecycle_settled());
        assert_eq!(shell.result(), prior_result);
        assert!(shell.cleanup_fallback_profile(true));
        fixture.profile.take().unwrap().cleanup(true).unwrap();
        drop(fixture);
        assert!(!unsafe { IsWindow(Some(shell.hwnd)).as_bool() });
        drop(shell);
    }
    root.cleanup(true).unwrap();
}

fn read_draft_script(
    pane: &Rc<Pane>,
    script: &str,
) -> (String, std::result::Result<String, String>) {
    let result = Rc::new(RefCell::new(None));
    let returned = result.clone();
    pane.read_script(
        script,
        Box::new(move |source, value| {
            *returned.borrow_mut() = Some((source, value));
        }),
    );
    pump_until("draft script result", || result.borrow().is_some());
    result.borrow_mut().take().unwrap()
}

fn exercise_draft_capture_and_recovery(pane: &Rc<Pane>, origin: &str) {
    assert_eq!(
        evaluate(
            pane,
            r#"document.body.innerHTML='<div id="workspace" data-mode="exam" data-native-user="fixture-user" data-context-id="context-1" data-problem="problem-1"><textarea name="source">typed source</textarea><textarea name="answer">typed answer</textarea><input name="fb_secret" type="password" value="must-not-capture"><input name="unrelated" value="must-not-capture"><input name="blank_1" value="blank answer"><input type="checkbox" name="choice" value="a" checked><input type="checkbox" name="choice" value="b"><select name="language"><option selected value="rust">Rust</option></select></div>'; window.draftEvents=[]; window.addEventListener('fairplay-restore-draft',e=>{window.draftEvents.push(e.detail); document.querySelector('textarea[name="source"]').value=e.detail.source;}); true"#
        ),
        true
    );
    let (page_source, raw) = read_draft_script(pane, fp_core::draft::COLLECT);
    let raw = raw.unwrap();
    assert!(!raw.contains("must-not-capture"));
    let draft = fp_core::draft::Draft::capture(&raw, &page_source, 0)
        .unwrap()
        .unwrap();
    assert_eq!(draft.origin, origin);
    assert_eq!(draft.fields["source"], "typed source");
    assert_eq!(draft.fields["answer"], "typed answer");
    assert_eq!(draft.fields["blank_1"], "blank answer");
    assert_eq!(draft.fields["choice:a"], "true");
    assert_eq!(draft.fields["choice:b"], "false");
    assert_eq!(draft.fields["language"], "rust");
    assert!(!draft.fields.contains_key("fb_secret"));
    assert_eq!(
        evaluate(
            pane,
            "document.querySelector('textarea[name=source]').value='changed'; true"
        ),
        true
    );
    let (_, restored) = read_draft_script(pane, &draft.restore_script().unwrap());
    assert_eq!(restored.unwrap(), "true");
    assert_eq!(
        evaluate(
            pane,
            "document.querySelector('textarea[name=source]').value"
        ),
        "typed source"
    );
    for field in ["nativeUser", "contextId", "problem"] {
        let script = format!(
            "window.oldScope=document.querySelector('#workspace').dataset.{field}; document.querySelector('#workspace').dataset.{field}='wrong'; true"
        );
        assert_eq!(evaluate(pane, &script), true);
        let (_, restored) = read_draft_script(pane, &draft.restore_script().unwrap());
        assert_eq!(restored.unwrap(), "false");
        assert_eq!(
            evaluate(
                pane,
                &format!(
                    "document.querySelector('#workspace').dataset.{field}=window.oldScope; true"
                )
            ),
            true
        );
    }
    assert_eq!(evaluate(pane, "window.draftEvents.length"), 1);
    assert_eq!(
        evaluate(
            pane,
            "document.querySelector('#workspace').dataset.isFile='1'; true"
        ),
        true
    );
    assert_eq!(
        read_draft_script(pane, fp_core::draft::COLLECT).1.unwrap(),
        "null"
    );
    let stale = Rc::new(RefCell::new(None));
    let returned = stale.clone();
    pane.read_script(
        fp_core::draft::COLLECT,
        Box::new(move |_, result| *returned.borrow_mut() = Some(result)),
    );
    let before_park = pane.generation();
    pane.park().unwrap();
    assert_ne!(pane.generation(), before_park);
    pane.unpark().unwrap();
    pump_until("parked draft completion", || stale.borrow().is_some());
    assert!(stale.borrow_mut().take().unwrap().is_err());
    pane.park().unwrap();
    assert!(read_draft_script(pane, fp_core::draft::COLLECT).1.is_err());
    pane.unpark().unwrap();
    pane.navigate(&format!("{origin}/parent")).unwrap();
    pump_until("parent after draft test", || {
        source(pane) == format!("{origin}/parent")
    });
}

fn exercise_all_profile_cookie_cleanup(pane: &Rc<Pane>) {
    let webview = pane.core().unwrap();
    let manager = unsafe {
        webview
            .cast::<ICoreWebView2_2>()
            .unwrap()
            .CookieManager()
            .unwrap()
    };
    for (name, domain) in [
        ("server_keep", "fairplay.example.edu"),
        ("parent_keep", ".example.edu"),
        ("unvisited_remove", "other.example.net"),
    ] {
        unsafe {
            let cookie = manager
                .CreateCookie(
                    &HSTRING::from(name),
                    w!("fixture"),
                    &HSTRING::from(domain),
                    w!("/"),
                )
                .unwrap();
            manager.AddOrUpdateCookie(&cookie).unwrap();
        }
    }
    assert_eq!(
        evaluate(
            pane,
            "localStorage.setItem('cleanup-offline-answer','keep answer'); true"
        ),
        true
    );
    let done = Rc::new(Cell::new(false));
    let completed = done.clone();
    let deleting = manager.clone();
    unsafe {
        manager
            .GetCookies(
                w!(""),
                &GetCookiesCompletedHandler::create(Box::new(move |status, list| {
                    status.unwrap();
                    let all = list.unwrap();
                    let removed = crate::pane::other_cookies(&all, "fairplay.example.edu").unwrap();
                    assert!(!removed.is_empty());
                    for cookie in removed {
                        deleting.DeleteCookie(&cookie).unwrap();
                    }
                    completed.set(true);
                    Ok(())
                })),
            )
            .unwrap();
    }
    pump_until("other profile cookies deleted", || done.get());
    let names = Rc::new(RefCell::new(None));
    let collected = names.clone();
    unsafe {
        manager
            .GetCookies(
                w!(""),
                &GetCookiesCompletedHandler::create(Box::new(move |status, list| {
                    status.unwrap();
                    let list = list.unwrap();
                    let mut count = 0;
                    list.Count(&mut count).unwrap();
                    let mut names = Vec::new();
                    for index in 0..count {
                        let mut name = windows::core::PWSTR::null();
                        list.GetValueAtIndex(index)
                            .unwrap()
                            .Name(&mut name)
                            .unwrap();
                        names.push(take_pwstr(name));
                    }
                    *collected.borrow_mut() = Some(names);
                    Ok(())
                })),
            )
            .unwrap();
    }
    pump_until("remaining profile cookies", || names.borrow().is_some());
    let names = names.borrow_mut().take().unwrap();
    assert!(names.iter().any(|name| name == "server_keep"));
    assert!(names.iter().any(|name| name == "parent_keep"));
    assert!(!names.iter().any(|name| name == "unvisited_remove"));
    assert_eq!(
        evaluate(pane, "localStorage.getItem('cleanup-offline-answer')"),
        "keep answer"
    );
}

fn exercise_panel_controls(shell: &Rc<Shell>, parent: &Rc<View>, rules: &Rules) {
    let visible =
        |window: HWND| unsafe { GetWindowLongPtrW(window, GWL_STYLE) as u32 & WS_VISIBLE.0 != 0 };
    let toolbar = || fp_app::api::ToolbarState {
        buttons: vec![fp_app::api::ToolbarButton {
            id: "exam-action".into(),
            label: "Underlying exam action".into(),
            enabled: true,
        }],
        ..Default::default()
    };
    shell.application_toolbar(toolbar());
    for (id, kind, tool) in [
        (1001, ViewKind::Box, Tool::CloseBox),
        (1002, ViewKind::Homework, Tool::CloseHomework),
    ] {
        let panel = shell
            .create_view(kind, id, rules.clone(), "FairPlay")
            .unwrap();
        shell.show_view(&panel);
        shell.view_command(
            &panel,
            ViewCommand::Navigate("https://user:secret@adfs.duke.edu/login?ticket=secret".into()),
        );
        shell.application_toolbar(toolbar());
        assert!(!panel.state.borrow().hidden.contains(&tool));
        let close = panel.button(tool).unwrap();
        assert!(visible(close));
        assert!(unsafe {
            windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(close).as_bool()
        });
        assert_eq!(get_text(panel.slot(Slot::Title).unwrap()), "adfs.duke.edu");
        assert!(
            shell
                .application_buttons
                .borrow()
                .iter()
                .all(|(window, _)| !visible(*window))
        );
        shell.remove_view(&panel, false);
        assert_eq!(shell.top_view().unwrap().key, parent.key);
        assert!(
            shell
                .application_buttons
                .borrow()
                .iter()
                .all(|(window, _)| visible(*window))
        );
    }
    shell.application_toolbar(fp_app::api::ToolbarState::default());
}

fn exercise_connect_reference_profiles(shell: &Rc<Shell>, rules: &Rules, origin: &str) {
    let make = |id, profile| ViewSpec {
        id,
        kind: ViewKind::ConnectExam,
        title: "Connect reference fixture".into(),
        first_url: Some(format!("{origin}/reference")),
        site_name: String::new(),
        rules: rules.clone(),
        profile,
    };
    shell.open_view(make(700, ProfileKind::Private));
    shell.open_view_with_visibility(make(701, ProfileKind::SharedPrivate { owner: 700 }), false);
    pump_until("Connect reference controllers", || {
        [700, 701].iter().all(|id| {
            shell
                .view_by_brain(*id)
                .and_then(|view| view.main_pane())
                .is_some_and(|pane| source(&pane) == format!("{origin}/reference"))
        })
    });
    let owner = shell.view_by_brain(700).unwrap();
    let reference = shell.view_by_brain(701).unwrap();
    assert!(!reference.state.borrow().shown);
    let main = owner.main_pane().unwrap();
    let child = reference.main_pane().unwrap();
    assert_eq!(
        evaluate(
            &main,
            "localStorage.setItem('connect-reference','shared'); true"
        ),
        true
    );
    assert_eq!(
        evaluate(&child, "localStorage.getItem('connect-reference')"),
        "shared"
    );
    shell.show_view(&reference);
    shell.application_toolbar(fp_app::api::ToolbarState {
        can_back: true,
        can_forward: true,
        ..Default::default()
    });
    assert!(!child.can_go_back() && !child.can_go_forward());
    for tool in [Tool::Back, Tool::Forward] {
        assert!(!unsafe {
            windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(
                reference.button(tool).unwrap(),
            )
            .as_bool()
        });
    }
    for pane in [&main, &child] {
        assert_eq!(
            evaluate(
                pane,
                "['contextmenu','copy','cut','paste','dragstart','dragenter','dragover','drop'].every(n=>!document.dispatchEvent(new Event(n,{bubbles:true,cancelable:true})))"
            ),
            true
        );
        assert_eq!(
            evaluate(
                pane,
                "['copy','cut','paste','insertfrompaste'].every(n=>document.execCommand(n)===false)"
            ),
            true
        );
        assert_eq!(
            evaluate(
                pane,
                "navigator.clipboard ? ['read','readText','write','writeText'].every(n=>Object.getOwnPropertyDescriptor(navigator.clipboard,n).configurable===false) : true"
            ),
            true
        );
    }
    for pane in [&main, &child] {
        assert_eq!(
            evaluate(
                pane,
                "['insertFromPaste','insertFromDrop','insertFromPasteAsQuotation','deleteByCut','insertFromYank'].every(n=>{let e=new InputEvent('beforeinput',{inputType:n,bubbles:true,cancelable:true});Object.defineProperty(e,'inputType',{value:n});return !document.dispatchEvent(e)}) && document.dispatchEvent(new InputEvent('beforeinput',{inputType:'insertText',bubbles:true,cancelable:true}))"
            ),
            true
        );
        assert_eq!(
            evaluate(
                pane,
                "Object.getOwnPropertyDescriptor(Navigator.prototype,'clipboard').configurable===false && navigator.clipboard.dispatchEvent(new Event('change'))===false"
            ),
            true
        );
        assert_eq!(
            evaluate(
                pane,
                "window.clipboardDenied=false; Promise.all(['read','readText','write','writeText'].map(n=>navigator.clipboard[n]().then(()=>false,e=>e.name==='NotAllowedError'))).then(r=>window.clipboardDenied=r.every(Boolean)); true"
            ),
            true
        );
        pump_until("Connect clipboard API refusal", || {
            evaluate(pane, "window.clipboardDenied") == true
        });
    }
    assert_eq!(
        evaluate(
            &child,
            "var f=document.createElement('iframe'); f.id='clipboard-frame'; f.src='/clipboard-frame'; document.body.appendChild(f); true"
        ),
        true
    );
    pump_until("Connect clipboard frame", || {
        evaluate(
            &child,
            "!!document.getElementById('clipboard-frame').contentDocument && document.getElementById('clipboard-frame').contentDocument.title==='Popup fixture'",
        ) == true
    });
    assert_eq!(
        evaluate(
            &child,
            "var f=document.getElementById('clipboard-frame'); var d=f.contentDocument; ['contextmenu','copy','cut','paste','dragstart','dragenter','dragover','drop'].every(n=>!d.dispatchEvent(new Event(n,{bubbles:true,cancelable:true}))) && ['copy','cut','paste','insertfrompaste'].every(n=>d.execCommand(n)===false) && ['insertFromPaste','insertFromDrop','insertFromPasteAsQuotation','deleteByCut','insertFromYank'].every(n=>{let e=new f.contentWindow.InputEvent('beforeinput',{inputType:n,bubbles:true,cancelable:true});Object.defineProperty(e,'inputType',{value:n});return !d.dispatchEvent(e)}) && Object.getOwnPropertyDescriptor(f.contentWindow.Navigator.prototype,'clipboard').configurable===false"
        ),
        true
    );
    for pane in [&main, &child] {
        assert_eq!(
            evaluate(
                pane,
                "HTMLInputElement.prototype.click.toString().includes('[native code]') && (!HTMLInputElement.prototype.showPicker || HTMLInputElement.prototype.showPicker.toString().includes('[native code]')) && typeof window.__fairplayFiles==='undefined'"
            ),
            true
        );
        assert_eq!(
            evaluate(
                pane,
                "var upload=document.createElement('input'); upload.type='file'; document.body.appendChild(upload); upload.dispatchEvent(new Event('click',{bubbles:true,cancelable:true}))"
            ),
            true
        );
        assert_eq!(
            evaluate(
                pane,
                "window.fileApisDenied=false; Promise.all(['showOpenFilePicker','showSaveFilePicker','showDirectoryPicker'].map(n=>window[n]().then(()=>false,e=>e.name==='SecurityError'))).then(r=>window.fileApisDenied=r.every(Boolean)); window.print()===undefined"
            ),
            true
        );
        pump_until("Connect file system API refusal", || {
            evaluate(pane, "window.fileApisDenied") == true
        });
    }
    assert_eq!(
        evaluate(
            &child,
            "var w=document.getElementById('clipboard-frame').contentWindow; w.HTMLInputElement.prototype.click.toString().includes('[native code]') && typeof w.__fairplayFiles==='undefined' && w.print()===undefined"
        ),
        true
    );
    let history_buttons = |view: &Rc<View>, pane: &Rc<Pane>| {
        for (tool, expected) in [
            (Tool::Back, pane.can_go_back()),
            (Tool::Forward, pane.can_go_forward()),
        ] {
            let button = view.button(tool).unwrap();
            assert_eq!(
                unsafe {
                    windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(button).as_bool()
                },
                expected
            );
        }
    };
    shell.show_view(&reference);
    shell.application_toolbar(fp_app::api::ToolbarState {
        can_back: true,
        can_forward: true,
        ..Default::default()
    });
    history_buttons(&reference, &child);
    child.navigate(&format!("{origin}/reference-next")).unwrap();
    pump_until("reference history next", || {
        source(&child) == format!("{origin}/reference-next") && child.can_go_back()
    });
    shell.application_toolbar(fp_app::api::ToolbarState::default());
    history_buttons(&reference, &child);
    history_buttons(&owner, &main);
    shell.show_view(&reference);
    shell.application_toolbar(fp_app::api::ToolbarState {
        can_back: false,
        can_forward: true,
        ..Default::default()
    });
    history_buttons(&reference, &child);
    child.go_back();
    pump_until("reference history back", || {
        source(&child) == format!("{origin}/reference") && child.can_go_forward()
    });
    shell.application_toolbar(fp_app::api::ToolbarState::default());
    history_buttons(&reference, &child);
    shell.remove_view(&reference, true);
    assert_eq!(
        evaluate(&main, "localStorage.getItem('connect-reference')"),
        "shared"
    );
    shell.open_view(make(702, ProfileKind::SharedPrivate { owner: 700 }));
    assert!(shell.pending_controllers.get() > 0);
    crate::pane::callback_tests::assert_pending_close_is_cancelled_once(&main);
    shell.remove_view(&owner, true);
    assert!(
        shell
            .pending_profile_wipes
            .borrow()
            .iter()
            .any(|wipe| Rc::ptr_eq(&wipe.pane, &main))
    );
    let queued = shell.pending_profile_wipes.borrow().len();
    shell.wipe_pane(&main);
    assert_eq!(shell.pending_profile_wipes.borrow().len(), queued);
    pump_until("Connect owner closes pending reference", || {
        shell.pending_controllers.get() == 0
    });
    assert!(shell.view_by_brain(702).is_none());
    assert!(main.core().is_none());
    let closed_ready = Rc::new(Cell::new(None));
    let observed = closed_ready.clone();
    main.when_scripts_ready(Box::new(move |result| {
        observed.set(Some(result.is_err()));
    }));
    assert_eq!(closed_ready.get(), Some(true));
    assert!(main.navigate(&format!("{origin}/closed-owner")).is_err());
    assert!(main.unpark().is_err());
    assert!(main.close().is_ok());
    pump_until_with_detail(
        "Connect owner profile wipe",
        || {
            shell.poll_profile_deletions();
            main.data_cleared()
        },
        || {
            let deletions: Vec<_> = shell
                .profile_deletions
                .borrow()
                .iter()
                .map(|deletion| deletion.diagnostic_state())
                .collect();
            format!(
                "pending={} ledger={} deletions={deletions:?}",
                shell.pending_controllers.get(),
                shell
                    .profile_ledger
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .names()
                    .len()
            )
        },
    );
    shell.open_view(make(703, ProfileKind::SharedPrivate { owner: 700 }));
    assert!(shell.view_by_brain(703).is_none());
    shell.open_view(make(704, ProfileKind::Private));
    pump_until("deferred wipe fixture navigation", || {
        shell
            .view_by_brain(704)
            .and_then(|view| view.main_pane())
            .is_some_and(|pane| source(&pane) == format!("{origin}/reference"))
    });
    let view = shell.view_by_brain(704).unwrap();
    let pane = view.main_pane().unwrap();
    let name = view.state.borrow().private_profile.clone().unwrap();
    assert_eq!(
        evaluate(
            &pane,
            "localStorage.setItem('expired-delete','preserved'); true"
        ),
        true
    );
    let expired_result = Rc::new(Cell::new(None));
    let expired_done = expired_result.clone();
    let expired = crate::private_profiles::Deletion::start(
        pane.profile(),
        shell.profile_ledger.borrow().as_ref().unwrap().clone(),
        Box::new(move |ok| expired_done.set(Some(ok))),
        Instant::now(),
        Box::new(|| Ok(())),
    );
    assert!(expired.finished());
    assert_eq!(expired_result.get(), Some(false));
    assert!(
        expired
            .diagnostic_state()
            .contains("delete_requested=false")
    );
    assert_eq!(
        evaluate(&pane, "localStorage.getItem('expired-delete')"),
        "preserved"
    );
    assert!(
        shell
            .profile_ledger
            .borrow()
            .as_ref()
            .unwrap()
            .names()
            .contains(&name)
    );
    shell.poll_profile_deletions();
    assert!(!shell.lifecycle.borrow().callbacks_pending());
    shell.pending_controllers.set(1);
    shell.lifecycle.borrow_mut().controller_requested();
    let completion = ControllerCompletion(shell);
    let reentered = Rc::new(Cell::new(false));
    let observed = reentered.clone();
    let weak_shell = Rc::downgrade(shell);
    let weak_pane = Rc::downgrade(&pane);
    crate::pane::callback_tests::on_pending_close(&pane, move || {
        let shell = weak_shell.upgrade().unwrap();
        let pane = weak_pane.upgrade().unwrap();
        assert!(shell.active_profile_wipes.borrow().contains(&pane.id));
        shell.wipe_pane(&pane);
        observed.set(true);
    });
    shell.remove_view(&view, true);
    assert!(reentered.get());
    shell.poll_profile_deletions();
    assert_eq!(shell.pending_profile_wipes.borrow().len(), 1);
    assert!(shell.profile_deletions.borrow().is_empty());
    shell.pending_profile_wipes.borrow_mut()[0].deadline = Instant::now();
    shell.poll_profile_deletions();
    assert!(shell.pending_profile_wipes.borrow().is_empty());
    assert!(!shell.active_profile_wipes.borrow().contains(&pane.id));
    assert!(!pane.data_cleared());
    assert!(
        shell
            .profile_ledger
            .borrow()
            .as_ref()
            .unwrap()
            .names()
            .contains(&name)
    );
    assert!(shell.lifecycle.borrow().callbacks_pending());
    drop(completion);
    assert!(!shell.lifecycle.borrow().callbacks_pending());
    shell.wipe_pane(&pane);
    pump_until("expired deferred wipe retry", || {
        shell.poll_profile_deletions();
        pane.data_cleared()
    });
}

fn exercise_failed_controller_initialization(shell: &Rc<Shell>) {
    for stage in 0..3 {
        let controller = test_controller(shell);
        let webview = unsafe { controller.CoreWebView2().unwrap() };
        let result = crate::pane::initialize_controller(&controller, || {
            if stage == 0 {
                return Err(Error::from(E_FAIL));
            }
            unsafe {
                controller.SetIsVisible(false)?;
                webview.Settings()?.SetAreDevToolsEnabled(false)?;
            }
            if stage == 1 {
                return Err(Error::from(E_FAIL));
            }
            Ok(())
        });
        if stage < 2 {
            assert_eq!(result.unwrap_err().code(), E_FAIL);
            assert!(unsafe { webview.Navigate(w!("about:blank")) }.is_err());
        } else {
            result.unwrap();
            unsafe {
                webview.Navigate(w!("about:blank")).unwrap();
                controller.Close().unwrap();
            }
        }
    }
}

fn exercise_controller_completion_ownership(shell: &Rc<Shell>) {
    assert_eq!(shell.pending_controllers.get(), 0);
    let first = RefCell::new(Some(1));
    let second = RefCell::new(Some(2));
    shell.pending_controllers.set(2);
    shell.lifecycle.borrow_mut().controller_requested();
    assert_eq!(shell.take_controller_completion(&first), Some(1));
    assert_eq!(shell.pending_controllers.get(), 1);
    assert!(shell.lifecycle.borrow().callbacks_pending());
    assert_eq!(shell.take_controller_completion(&first), None);
    assert_eq!(shell.pending_controllers.get(), 1);
    assert!(shell.lifecycle.borrow().callbacks_pending());
    assert_eq!(shell.take_controller_completion(&second), Some(2));
    assert_eq!(shell.pending_controllers.get(), 0);
    assert!(!shell.lifecycle.borrow().callbacks_pending());
    assert_eq!(shell.take_controller_completion(&second), None);
    assert_eq!(shell.pending_controllers.get(), 0);
}

fn test_controller(shell: &Rc<Shell>) -> ICoreWebView2Controller {
    test_controller_with_profile(shell, None)
}

fn test_controller_with_profile(shell: &Rc<Shell>, name: Option<&str>) -> ICoreWebView2Controller {
    let captured = Rc::new(RefCell::new(None));
    let returned = captured.clone();
    unsafe {
        let environment = shell.env.borrow().clone().unwrap();
        let callback = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
            move |status, controller| {
                *returned.borrow_mut() =
                    Some(status.and_then(|()| controller.ok_or_else(|| Error::from(E_POINTER))));
                Ok(())
            },
        ));
        if let Some(name) = name {
            let environment = environment.cast::<ICoreWebView2Environment10>().unwrap();
            let options = environment.CreateCoreWebView2ControllerOptions().unwrap();
            options.SetIsInPrivateModeEnabled(true).unwrap();
            options.SetProfileName(&HSTRING::from(name)).unwrap();
            environment
                .CreateCoreWebView2ControllerWithOptions(shell.hwnd, &options, &callback)
                .unwrap();
        } else {
            environment
                .CreateCoreWebView2Controller(shell.hwnd, &callback)
                .unwrap();
        }
    }
    pump_until("controller initialization failure fixture", || {
        captured.borrow().is_some()
    });
    captured.borrow_mut().take().unwrap().unwrap()
}

fn exercise_profile_sweep_completion_ownership(shell: &Rc<Shell>) {
    assert_eq!(shell.pending_controllers.get(), 0);
    for consumed in [false, true] {
        let controller = test_controller(shell);
        let webview = unsafe { controller.CoreWebView2().unwrap() };
        let calls = Rc::new(Cell::new(0));
        let observed = calls.clone();
        let slot: RefCell<Option<ProfileCleanupDone>> = RefCell::new(Some(Box::new(move |ok| {
            assert!(!ok);
            observed.set(observed.get() + 1);
        })));
        let other = RefCell::new(Some(()));
        shell.pending_controllers.set(2);
        shell.lifecycle.borrow_mut().controller_requested();
        if consumed {
            shell.take_controller_completion(&slot).unwrap()(false);
        }
        shell.complete_profile_cleanup_request(
            &slot,
            Err(Error::from(E_FAIL)),
            Some(controller),
            Instant::now() + Duration::from_secs(10),
            false,
        );
        assert!(unsafe { webview.Navigate(w!("about:blank")) }.is_err());
        assert_eq!(shell.pending_controllers.get(), 1);
        assert_eq!(calls.get(), 1);
        shell.complete_profile_cleanup_request(
            &slot,
            Err(Error::from(E_FAIL)),
            None,
            Instant::now(),
            false,
        );
        assert_eq!(calls.get(), 1);
        assert_eq!(shell.pending_controllers.get(), 1);
        assert_eq!(shell.take_controller_completion(&other), Some(()));
        assert_eq!(shell.pending_controllers.get(), 0);
        assert!(!shell.lifecycle.borrow().callbacks_pending());
    }
}

fn browser_fixture_state(shell: &Shell, view: u32) -> String {
    let context = shell.native_context.borrow().clone();
    let native = context.map(|context| context.diagnostic());
    let view = shell.view_by_brain(view);
    let pane = view.as_ref().and_then(|view| view.main_pane());
    let state = pane.as_ref().map(|pane| pane.diagnostic_state());
    let core = pane.as_ref().and_then(|pane| pane.core());
    let identity = core.as_ref().map(|core| unsafe {
        let mut url = windows::core::PWSTR::null();
        let source = core.Source(&mut url).map(|()| take_pwstr(url));
        let mut title = windows::core::PWSTR::null();
        let title = core.DocumentTitle(&mut title).map(|()| take_pwstr(title));
        (source, title)
    });
    format!(
        "stage={} result={} stopping={} hwnd_valid={} pending={} view={} pane={} state={state:?} identity={identity:?} native={native:?}",
        shell.stage.get(),
        shell.result.get(),
        shell.stopping.get(),
        unsafe { IsWindow(Some(shell.hwnd)).as_bool() },
        shell.pending_controllers.get(),
        view.is_some(),
        pane.is_some(),
    )
}

fn exercise_late_failure_exit_status(shell: &Rc<Shell>) {
    assert!(!shell.stopping.get());
    let result = shell.result.get();
    shell.result.set(0);
    shell.stopping.set(true);
    shell.fail(Error::from(E_FAIL));
    assert_eq!(
        shell.result.get(),
        crate::browser_events::SelfTestFailure::Engine.exit_code(shell.mode == RunMode::SelfTest)
    );
    assert!(shell.stopping.get());
    shell.result.set(result);
    shell.stopping.set(false);
}

fn exercise_profile_sweep_close_failure(shell: &Rc<Shell>) {
    let ledger = shell.profile_ledger.borrow().clone().unwrap();
    let name = "fpv999-00000000-0000-0000-0000-000000000000-1";
    ledger.add(name).unwrap();
    let names = ledger.names();
    let controller = test_controller_with_profile(shell, Some(name));
    let called = Rc::new(Cell::new(false));
    let observed = called.clone();
    let result = Rc::new(Cell::new(None));
    let returned = result.clone();
    shell.complete_profile_cleanup(
        Ok(()),
        Some(controller.clone()),
        Box::new(move |ok| returned.set(Some(ok))),
        Instant::now() + Duration::from_secs(10),
        move |_| {
            observed.set(true);
            Err(Error::from(E_FAIL))
        },
        false,
    );
    pump_until("cleanup controller close failure", || {
        shell.poll_profile_deletions();
        result.get().is_some()
    });
    assert!(called.get());
    assert_eq!(result.get(), Some(false));
    assert_eq!(ledger.names(), names);
    unsafe {
        let _ = controller.Close();
    }
    assert_eq!(ledger.names(), names);
}

fn exercise_pane_close_failure(shell: &Rc<Shell>, rules: &Rules) {
    shell.open_view(ViewSpec {
        id: 901,
        kind: ViewKind::Canvas,
        title: "Close failure fixture".into(),
        first_url: None,
        site_name: String::new(),
        rules: rules.clone(),
        profile: ProfileKind::Private,
    });
    pump_until("close failure controller", || {
        shell
            .view_by_brain(901)
            .and_then(|view| view.main_pane())
            .is_some()
    });
    let view = shell.view_by_brain(901).unwrap();
    let pane = view.main_pane().unwrap();
    let ledger = shell.profile_ledger.borrow().clone().unwrap();
    let names = ledger.names();
    let deletions = shell.profile_deletions.borrow().len();
    let controller = RefCell::new(None);
    assert!(
        pane.close_with(|native| {
            *controller.borrow_mut() = Some(native.clone());
            assert!(pane.close().is_err());
            Err(Error::from(E_FAIL))
        })
        .is_err()
    );
    assert!(pane.core().is_none());
    assert!(pane.close().is_err());
    shell.wipe_pane(&pane);
    shell.wipe_pane(&pane);
    assert_eq!(shell.profile_deletions.borrow().len(), deletions);
    assert!(!pane.data_cleared());
    assert_eq!(ledger.names(), names);
    let controller = controller.into_inner().unwrap();
    unsafe {
        controller
            .CoreWebView2()
            .unwrap()
            .Navigate(w!("about:blank"))
            .unwrap();
        controller.Close().unwrap();
    }
    shell.remove_view(&view, true);
    assert_eq!(shell.profile_deletions.borrow().len(), deletions);
    assert_eq!(ledger.names(), names);
    let cleaned = Rc::new(Cell::new(None));
    let completed = cleaned.clone();
    shell.create_profile_cleanup(
        pane.profile_name().to_owned(),
        Box::new(move |ok| completed.set(Some(ok))),
        Instant::now() + Duration::from_secs(10),
    );
    pump_until("close failure fixture cleanup", || {
        shell.poll_profile_deletions();
        cleaned.get().is_some()
            && shell.pending_controllers.get() == 0
            && shell.profile_deletions.borrow().is_empty()
    });
    assert_eq!(cleaned.get(), Some(true));
    assert!(!ledger.names().contains(&pane.profile_name().to_owned()));
}

#[path = "shell_fetch_probe_tests.rs"]
mod fetch_probe;

#[cfg(test)]
#[path = "shell_challenge_tests.rs"]
mod challenge;
