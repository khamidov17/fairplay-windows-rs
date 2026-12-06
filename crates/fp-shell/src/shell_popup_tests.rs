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
    fn frame_navigation(&mut self, _: &NavInfo) -> bool {
        false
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

fn pump_until(label: &str, mut condition: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(20);
    while !condition() {
        assert!(Instant::now() < until, "Timed out: {label}");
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
            *returned.borrow_mut() =
                Some(serde_json::from_str::<serde_json::Value>(&json).unwrap());
        }),
    );
    pump_until("script result", || result.borrow().is_some());
    result.borrow_mut().take().unwrap()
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

struct Fixture {
    shell: Rc<Shell>,
    profile: Option<Profile>,
    stop: Arc<AtomicBool>,
    server: Option<std::thread::JoinHandle<()>>,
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
        self.stop.store(true, Ordering::Release);
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
        if let Some(mut profile) = self.profile.take() {
            let _ = profile.cleanup(self.shell.lifecycle_settled());
        }
        unsafe {
            let _ = DestroyWindow(self.shell.hwnd);
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, WM_QUIT, WM_QUIT, PM_REMOVE).as_bool() {}
            CoUninitialize();
        }
    }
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
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    let server = std::thread::spawn(move || {
        while !stopped.load(Ordering::Acquire) {
            if let Ok((mut stream, _)) = listener.accept() {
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
        stop,
        server: Some(server),
    };
    shell
        .start_engine(fixture.profile.as_ref().unwrap())
        .unwrap();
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
    assert_eq!(
        evaluate(
            &parent_pane,
            "document.cookie='fp_popup=shared; path=/'; localStorage.setItem('fp_popup','stored'); true"
        ),
        true
    );
    assert_eq!(evaluate(&parent_pane, "window.open('/child'); true"), true);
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
    shell.remove_view(&child, false);
    assert!(
        evaluate(&parent_pane, "document.cookie")
            .as_str()
            .unwrap()
            .contains("fp_popup=shared")
    );
    next.set(43);
    assert_eq!(
        evaluate(&parent_pane, "window.open('/cancelled'); true"),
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
    fixture.profile.take().unwrap().cleanup(true).unwrap();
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
    let mut root = Profile::new().unwrap();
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
        shell.start_engine(&profile).unwrap();
        shell.open_view(ViewSpec {
            id: 1,
            kind: ViewKind::ServerPage,
            title: "Persistent answer test".into(),
            first_url: Some(page.clone()),
            site_name: String::new(),
            rules: Rules::site(),
            profile: ProfileKind::Shared,
        });
        pump_until("persistent browser navigation", || {
            shell
                .view_by_brain(1)
                .and_then(|view| view.main_pane())
                .is_some_and(|pane| source(&pane) == page)
        });
        let pane = shell.view_by_brain(1).unwrap().main_pane().unwrap();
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
        shell.close_everything();
        drop(pane);
        pump_until("persistent browser shutdown", || shell.lifecycle_settled());
        profile.cleanup(true).unwrap();
        drop(profile);
        unsafe {
            let _ = DestroyWindow(shell.hwnd);
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, WM_QUIT, WM_QUIT, PM_REMOVE).as_bool() {}
        }
        drop(shell);
    }
    stop.store(true, Ordering::Release);
    let _ = server.join();
    root.cleanup(true).unwrap();
    unsafe {
        CoUninitialize();
    }
}
