use crate::lifecycle::BrowserLifecycle;
use crate::navigation::OfflineNavigation;
use crate::profile::Profile;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::*;
use windows::Win32::Foundation::{
    E_FAIL, E_POINTER, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, HBRUSH};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Error, HSTRING, Interface, PCWSTR, PWSTR, Result, w};

const TIMER: usize = 1;
const QUIT: usize = 100;
const READY: &str = "fairplay-shell-ready-v1";
const HOME: &str = include_str!("home.html");
const SMOKE_HOME: &str = include_str!("smoke.html");
const CLASS: PCWSTR = w!("FairPlayRustDevelopmentWindow");
const INIT_TIMEOUT_MS: u32 = 30_000;

thread_local! {
    static HOST: RefCell<Weak<Host>> = const { RefCell::new(Weak::new()) };
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Development,
    Smoke,
    WindowSmoke,
    CloseDuringInit,
}

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

struct WindowGuard(Option<HWND>);

impl Drop for WindowGuard {
    fn drop(&mut self) {
        if let Some(hwnd) = self.0.take() {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
    }
}

struct Host {
    hwnd: HWND,
    quit: HWND,
    banner: HWND,
    mode: Mode,
    stopped: Cell<bool>,
    window_alive: Cell<bool>,
    lifecycle: RefCell<BrowserLifecycle>,
    result: Cell<i32>,
    loaded: Cell<bool>,
    message: Cell<bool>,
    navigation: RefCell<OfflineNavigation>,
    stage: Cell<&'static str>,
    controller: RefCell<Option<ICoreWebView2Controller>>,
    webview: RefCell<Option<ICoreWebView2>>,
    environment: RefCell<Option<ICoreWebView2Environment>>,
}

impl Host {
    fn finish(&self, result: i32) {
        if self.stopped.replace(true) {
            return;
        }
        self.result.set(result);
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER);
            let _ = ShowWindow(self.hwnd, SW_HIDE);
            let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }

    fn fail(&self, error: Error) {
        eprintln!(
            "The development web view failed at {} (HRESULT 0x{:08x}).",
            self.stage.get(),
            error.code().0 as u32
        );
        self.result.set(1);
        self.finish(1);
    }

    fn ready(&self) {
        if !self.loaded.get() || !self.message.get() {
            return;
        }
        if self.mode == Mode::Smoke {
            println!(
                "WebView2 smoke passed: native window, private controller, offline navigation and bound ready message."
            );
            self.finish(0);
        }
    }

    fn layout(&self) -> Result<()> {
        unsafe {
            let mut rect = RECT::default();
            GetClientRect(self.hwnd, &mut rect)?;
            MoveWindow(self.quit, (rect.right - 100).max(0), 8, 88, 30, true)?;
            MoveWindow(self.banner, 12, 14, (rect.right - 132).max(0), 22, true)?;
            let controller = self.controller.borrow().clone();
            if let Some(controller) = controller {
                controller.SetBounds(RECT {
                    left: 0,
                    top: 48,
                    right: rect.right,
                    bottom: rect.bottom.max(48),
                })?;
            }
        }
        Ok(())
    }

    fn close_browser(&self) {
        let controller = self.controller.borrow_mut().take();
        if let Some(controller) = controller {
            unsafe {
                if let Err(error) = controller.Close() {
                    self.stage.set("controller close");
                    self.fail(error);
                }
            }
        }
        let webview = self.webview.borrow_mut().take();
        drop(webview);
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.close_browser();
        unsafe {
            if self.window_alive.replace(false) {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let host = HOST.with(|slot| slot.borrow().upgrade());
    if let Some(host) = host.filter(|host| host.hwnd == hwnd) {
        match message {
            WM_SIZE => {
                if let Err(error) = host.layout() {
                    host.fail(error);
                }
                return LRESULT(0);
            }
            WM_COMMAND if wparam.0 & 0xffff == QUIT => {
                host.finish(if host.mode == Mode::Smoke { 1 } else { 0 });
                return LRESULT(0);
            }
            WM_TIMER if wparam.0 == TIMER => {
                eprintln!(
                    "The development browser did not complete initialization within 30 seconds."
                );
                host.finish(1);
                return LRESULT(0);
            }
            WM_CLOSE => {
                if !host.stopped.replace(true) {
                    host.result
                        .set(if host.mode == Mode::Smoke { 1 } else { 0 });
                }
                host.close_browser();
                unsafe {
                    let _ = KillTimer(Some(hwnd), TIMER);
                    let _ = ShowWindow(hwnd, SW_HIDE);
                    PostQuitMessage(host.result.get());
                }
                return LRESULT(0);
            }
            WM_DESTROY => {
                host.window_alive.set(false);
                unsafe {
                    PostQuitMessage(host.result.get());
                }
                return LRESULT(0);
            }
            _ => {}
        }
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

fn start_browser(host: &Rc<Host>, profile: &Profile) -> Result<()> {
    host.stage.set("environment creation");
    let weak = Rc::downgrade(host);
    let options: ICoreWebView2EnvironmentOptions = CoreWebView2EnvironmentOptions::default().into();
    unsafe {
        options.SetAdditionalBrowserArguments(w!("--disable-features=Translate,TouchpadOverscrollHistoryNavigation --disable-background-networking"))?;
        options
            .cast::<ICoreWebView2EnvironmentOptions2>()?
            .SetExclusiveUserDataFolderAccess(true)?;
        host.lifecycle.borrow_mut().environment_requested();
        let result = CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            &HSTRING::from(profile.path().as_os_str()),
            &options,
            &CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
                move |status, environment| {
                    let Some(host) = weak.upgrade() else {
                        return Ok(());
                    };
                    host.lifecycle.borrow_mut().environment_completed();
                    let result = status
                        .and_then(|()| environment.ok_or_else(|| Error::from(E_POINTER)))
                        .and_then(|environment| start_controller(&host, environment));
                    if let Err(error) = result {
                        host.fail(error);
                    }
                    Ok(())
                },
            )),
        );
        if result.is_err() {
            host.lifecycle.borrow_mut().environment_completed();
        }
        result
    }
}

fn start_controller(host: &Rc<Host>, environment: ICoreWebView2Environment) -> Result<()> {
    host.stage.set("private controller creation");
    let environment10 = environment.cast::<ICoreWebView2Environment10>()?;
    let weak = Rc::downgrade(host);
    *host.environment.borrow_mut() = Some(environment.clone());
    unsafe {
        let weak_exit = Rc::downgrade(host);
        let mut token = 0;
        environment
            .cast::<ICoreWebView2Environment5>()?
            .add_BrowserProcessExited(
                &BrowserProcessExitedEventHandler::create(Box::new(move |_, _| {
                    if let Some(host) = weak_exit.upgrade() {
                        host.lifecycle.borrow_mut().browser_exited();
                        if !host.stopped.get() {
                            host.stage.set("browser process exit");
                            host.fail(Error::from(E_FAIL));
                        }
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        let options = environment10.CreateCoreWebView2ControllerOptions()?;
        options.SetIsInPrivateModeEnabled(true)?;
        host.lifecycle.borrow_mut().controller_requested();
        let result = environment10.CreateCoreWebView2ControllerWithOptions(
            host.hwnd,
            &options,
            &CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                move |status, controller| {
                    let host = weak.upgrade();
                    if let Some(host) = &host {
                        host.lifecycle.borrow_mut().controller_completed();
                    }
                    if host.as_ref().is_none_or(|host| host.stopped.get()) {
                        if let Some(host) = &host {
                            if let Err(error) = status {
                                host.fail(error);
                            } else if controller.is_none() {
                                host.fail(Error::from(E_POINTER));
                            }
                        }
                        if let Some(controller) = controller {
                            let closed = controller.Close();
                            if let Some(host) = &host {
                                if let Err(error) = closed {
                                    host.stage.set("pending controller close");
                                    host.fail(error);
                                } else if host.mode == Mode::CloseDuringInit {
                                    println!("Pending controller closed without navigation.");
                                }
                            }
                        }
                        return Ok(());
                    }
                    let host = host.ok_or_else(|| Error::from(E_POINTER))?;
                    let result = status
                        .and_then(|()| controller.ok_or_else(|| Error::from(E_POINTER)))
                        .and_then(|controller| configure_browser(&host, controller));
                    if let Err(error) = result {
                        host.fail(error);
                    }
                    Ok(())
                },
            )),
        );
        if result.is_err() {
            host.lifecycle.borrow_mut().controller_completed();
        }
        result
    }
}

fn configure_browser(host: &Rc<Host>, controller: ICoreWebView2Controller) -> Result<()> {
    host.stage.set("browser policy configuration");
    *host.controller.borrow_mut() = Some(controller.clone());
    unsafe {
        controller
            .cast::<ICoreWebView2Controller4>()?
            .SetAllowExternalDrop(false)?;
        let webview = controller.CoreWebView2()?;
        *host.webview.borrow_mut() = Some(webview.clone());
        let settings = webview.Settings()?;
        settings.SetAreDevToolsEnabled(false)?;
        settings.SetAreDefaultContextMenusEnabled(false)?;
        settings.SetAreHostObjectsAllowed(false)?;
        settings.SetIsStatusBarEnabled(false)?;
        settings.SetIsZoomControlEnabled(false)?;
        settings.SetAreDefaultScriptDialogsEnabled(false)?;
        settings.SetIsScriptEnabled(host.mode == Mode::Smoke)?;
        settings.SetIsWebMessageEnabled(host.mode == Mode::Smoke)?;
        settings
            .cast::<ICoreWebView2Settings3>()?
            .SetAreBrowserAcceleratorKeysEnabled(false)?;
        let settings4 = settings.cast::<ICoreWebView2Settings4>()?;
        settings4.SetIsPasswordAutosaveEnabled(false)?;
        settings4.SetIsGeneralAutofillEnabled(false)?;
        register_events(host, &webview)?;
        host.layout()?;
        controller.SetIsVisible(true)?;
        host.stage.set("offline navigation");
        host.navigation.borrow_mut().arm();
        webview.NavigateToString(&HSTRING::from(if host.mode == Mode::Smoke {
            SMOKE_HOME
        } else {
            HOME
        }))?;
    }
    Ok(())
}

fn register_events(host: &Rc<Host>, webview: &ICoreWebView2) -> Result<()> {
    unsafe {
        let mut token = 0;
        let weak = Rc::downgrade(host);
        webview.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    let mut uri = PWSTR::null();
                    args.Uri(&mut uri)?;
                    let uri = take_pwstr(uri);
                    let mut id = 0;
                    args.NavigationId(&mut id)?;
                    let mut redirected = BOOL(0);
                    args.IsRedirected(&mut redirected)?;
                    let allowed = weak.upgrade().is_some_and(|host| {
                        !host.stopped.get()
                            && host
                                .navigation
                                .borrow_mut()
                                .starting(&uri, id, redirected.as_bool())
                    });
                    args.SetCancel(!allowed)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        webview.add_FrameNavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    args.SetCancel(true)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        webview.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    args.SetHandled(true)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        webview.add_PermissionRequested(
            &PermissionRequestedEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        webview.cast::<ICoreWebView2_4>()?.add_DownloadStarting(
            &DownloadStartingEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    args.SetCancel(true)?;
                    args.SetHandled(true)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        webview
            .cast::<ICoreWebView2_18>()?
            .add_LaunchingExternalUriScheme(
                &LaunchingExternalUriSchemeEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        args.SetCancel(true)?;
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        let environment = host
            .environment
            .borrow()
            .clone()
            .ok_or_else(|| Error::from(E_POINTER))?;
        let blocked_response = environment.CreateWebResourceResponse(
            None,
            403,
            w!("Blocked in development shell"),
            w!("Content-Length: 0\r\n"),
        )?;
        webview.AddWebResourceRequestedFilter(w!("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)?;
        webview.add_WebResourceRequested(
            &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    args.SetResponse(&blocked_response)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        let weak = Rc::downgrade(host);
        webview.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new(move |sender, args| {
                if let Some(host) = weak.upgrade().filter(|host| !host.stopped.get()) {
                    let result = (|| {
                        let args = args.ok_or_else(|| Error::from(E_POINTER))?;
                        let sender = sender.ok_or_else(|| Error::from(E_POINTER))?;
                        let mut id = 0;
                        args.NavigationId(&mut id)?;
                        if !host.navigation.borrow().owns(id) {
                            return Ok(());
                        }
                        let mut success = BOOL(0);
                        args.IsSuccess(&mut success)?;
                        let mut source = PWSTR::null();
                        sender.Source(&mut source)?;
                        let source_matches = take_pwstr(source) == "about:blank";
                        if !success.as_bool() || !source_matches {
                            let mut status = COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN;
                            args.WebErrorStatus(&mut status)?;
                            eprintln!("Offline navigation failed: web_error={}, expected_source={source_matches}.", status.0);
                            return Err(Error::from(E_FAIL));
                        }
                        host.loaded.set(true);
                        if host.mode == Mode::Development {
                            KillTimer(Some(host.hwnd), TIMER)?;
                        }
                        host.ready();
                        Ok(())
                    })();
                    if let Err(error) = result {
                        host.fail(error);
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
        let weak = Rc::downgrade(host);
        webview.add_WebMessageReceived(
            &WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
                if let Some(host) = weak
                    .upgrade()
                    .filter(|host| !host.stopped.get() && host.mode == Mode::Smoke)
                {
                    let result = (|| {
                        let args = args.ok_or_else(|| Error::from(E_POINTER))?;
                        let mut source = PWSTR::null();
                        args.Source(&mut source)?;
                        if take_pwstr(source) != "about:blank" {
                            return Err(Error::from(E_FAIL));
                        }
                        let mut message = PWSTR::null();
                        args.TryGetWebMessageAsString(&mut message)?;
                        if take_pwstr(message) != READY {
                            return Err(Error::from(E_FAIL));
                        }
                        host.message.set(true);
                        host.ready();
                        Ok(())
                    })();
                    if let Err(error) = result {
                        host.fail(error);
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
        let weak = Rc::downgrade(host);
        webview.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |_, args| {
                if let Some(host) = weak.upgrade().filter(|host| !host.stopped.get()) {
                    host.stage.set("browser process failure");
                    if let Some(args) = args {
                        let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED;
                        if args.ProcessFailedKind(&mut kind).is_ok() {
                            eprintln!("WebView2 process failure kind={}.", kind.0);
                        }
                    }
                    host.fail(Error::from(E_FAIL));
                }
                Ok(())
            })),
            &mut token,
        )?;
    }
    Ok(())
}

fn create_window(mode: Mode) -> Result<Rc<Host>> {
    unsafe {
        let instance = HINSTANCE(GetModuleHandleW(None)?.0);
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as usize as *mut _),
            lpszClassName: CLASS,
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(Error::from_thread());
        }
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            CLASS,
            w!("FairPlay - development shell"),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1000,
            720,
            None,
            None,
            Some(instance),
            None,
        )?;
        let mut window_guard = WindowGuard(Some(hwnd));
        let quit = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("BUTTON"),
            w!("Quit"),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP,
            880,
            8,
            88,
            30,
            Some(hwnd),
            Some(HMENU(QUIT as *mut _)),
            Some(instance),
            None,
        )?;
        let banner = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("STATIC"),
            w!("Development build - exam protection is unavailable"),
            WS_CHILD | WS_VISIBLE,
            12,
            14,
            850,
            22,
            Some(hwnd),
            None,
            Some(instance),
            None,
        )?;
        let host = Rc::new(Host {
            hwnd,
            quit,
            banner,
            mode,
            stopped: Cell::new(false),
            window_alive: Cell::new(true),
            lifecycle: RefCell::new(BrowserLifecycle::default()),
            result: Cell::new(1),
            loaded: Cell::new(false),
            message: Cell::new(false),
            navigation: RefCell::new(OfflineNavigation::default()),
            stage: Cell::new("native window"),
            controller: RefCell::new(None),
            webview: RefCell::new(None),
            environment: RefCell::new(None),
        });
        window_guard.0 = None;
        HOST.with(|slot| *slot.borrow_mut() = Rc::downgrade(&host));
        host.layout()?;
        if SetTimer(Some(hwnd), TIMER, INIT_TIMEOUT_MS, None) == 0 {
            return Err(Error::from_thread());
        }
        if mode == Mode::Development {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        Ok(host)
    }
}

fn execute(mode: Mode) -> Result<i32> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    }
    let _apartment = Apartment;
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let mut profile = Profile::new().map_err(|_| Error::from(E_FAIL))?;
    let host = create_window(mode)?;
    if mode == Mode::WindowSmoke {
        unsafe {
            if GetDlgItem(Some(host.hwnd), QUIT as i32)? != host.quit {
                return Err(Error::from(E_FAIL));
            }
            PostMessageW(
                Some(host.hwnd),
                WM_COMMAND,
                WPARAM(QUIT),
                LPARAM(host.quit.0 as isize),
            )?;
        }
    } else {
        profile.browser_requested();
        if let Err(error) = start_browser(&host, &profile) {
            host.fail(error);
        }
        if mode == Mode::CloseDuringInit {
            host.finish(0);
        }
    }
    let mut message = MSG::default();
    loop {
        let result = unsafe { GetMessageW(&mut message, None, 0, 0).0 };
        if result == -1 {
            return Err(Error::from_thread());
        }
        if result == 0 {
            break;
        }
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    let mut result = host.result.get();
    host.close_browser();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !host.lifecycle.borrow().settled() {
        if Instant::now() >= deadline {
            eprintln!(
                "WebView2 shutdown did not acknowledge {} within five seconds.",
                host.lifecycle.borrow().pending_stage()
            );
            result = 1;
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
    let browser_stopped = host.lifecycle.borrow().settled();
    if host.result.get() != 0 {
        result = host.result.get();
    }
    drop(host);
    HOST.with(|slot| *slot.borrow_mut() = Weak::new());
    match profile.cleanup(browser_stopped) {
        Ok(()) if mode != Mode::Development => println!("Private profile cleanup passed."),
        Ok(()) => {}
        Err(_) => {
            eprintln!("The private development browser profile could not be safely removed.");
            result = 1;
        }
    }
    Ok(result)
}

pub fn run() -> i32 {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let mode = match args.as_slice() {
        [] => Mode::Development,
        [arg] if arg == "--development" => Mode::Development,
        [arg] if arg == "--smoke" => Mode::Smoke,
        [arg] if arg == "--window-smoke" => Mode::WindowSmoke,
        [arg] if arg == "--close-during-init" => Mode::CloseDuringInit,
        _ => {
            eprintln!(
                "Usage: fairplay-shell-development [--development|--smoke|--window-smoke|--close-during-init]"
            );
            return 2;
        }
    };
    if std::env::vars_os().any(|(key, _)| {
        key.to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("WEBVIEW2_")
    }) {
        eprintln!("Remove WEBVIEW2_* environment overrides before starting the development shell.");
        return 2;
    }
    if mode != Mode::WindowSmoke {
        let mut version = PWSTR::null();
        let available =
            unsafe { GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version) };
        let _version = CoTaskMemPWSTR::from(version);
        if available.is_err() {
            eprintln!(
                "Install the Microsoft Edge WebView2 Evergreen Runtime to open FairPlay's development shell."
            );
            return 3;
        }
    }
    match execute(mode) {
        Ok(code) => code,
        Err(error) => {
            eprintln!(
                "FairPlay's development shell could not start (HRESULT 0x{:08x}).",
                error.code().0 as u32
            );
            1
        }
    }
}
