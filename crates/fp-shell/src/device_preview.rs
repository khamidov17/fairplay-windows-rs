use fp_core::{
    input_session::{HookPolicy, KeyboardEvent},
    screen,
};
use fp_shell::preview::{EndReason, Preview};
use fp_windows::{
    keyboard::KeyboardHook,
    mouse::MouseHook,
    screen as native_screen,
    window_protection::{ForegroundGuard, WindowProtection},
};
use std::{
    cell::{Cell, RefCell},
    io::Write,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr::null_mut,
    rc::{Rc, Weak},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{GetLastError, HWND, LPARAM, LRESULT, WPARAM},
    Graphics::Gdi::{
        COLOR_WINDOW, DEFAULT_GUI_FONT, GetStockObject, GetSysColorBrush, UpdateWindow,
    },
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        HiDpi::{
            AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT,
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetThreadDpiAwarenessContext,
            SetThreadDpiAwarenessContext,
        },
        Input::KeyboardAndMouse::{GetFocus, SetFocus},
        WindowsAndMessaging::*,
    },
};
use windows_sys::core::w;

const LEAVE: usize = 10;
const TIMER: usize = 1;
static ABORT: AtomicBool = AtomicBool::new(false);
thread_local! { static ACTIVE: RefCell<Weak<State>> = const { RefCell::new(Weak::new()) }; }

type Result<T> = std::result::Result<T, ()>;

fn failure(stage: &str, error: impl std::fmt::Debug) {
    eprintln!("Development preview {stage}: {error:?}");
}

struct DpiScope(Option<DPI_AWARENESS_CONTEXT>);
impl DpiScope {
    fn enter() -> Result<Self> {
        let old =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        if old.is_null() {
            return Err(());
        }
        let scope = Self(Some(old));
        if unsafe {
            AreDpiAwarenessContextsEqual(
                GetThreadDpiAwarenessContext(),
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            )
        } == 0
        {
            return Err(());
        }
        Ok(scope)
    }
    fn restore(&mut self) -> Result<()> {
        if let Some(old) = self.0 {
            if unsafe { SetThreadDpiAwarenessContext(old) }.is_null()
                || unsafe { AreDpiAwarenessContextsEqual(GetThreadDpiAwarenessContext(), old) } == 0
            {
                return Err(());
            }
            self.0 = None;
        }
        Ok(())
    }
}
impl Drop for DpiScope {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

enum Installation {
    Ready(Hooks),
    Canceled,
}

struct Hooks {
    keyboard: KeyboardHook,
    mouse: MouseHook,
}
impl Hooks {
    fn install(cancel: &AtomicBool) -> Result<Installation> {
        let mut keyboard = KeyboardHook::start(HookPolicy {
            allow_copy_paste: false,
            native_lock: false,
            reload_allowed: false,
            locked: false,
        })
        .map_err(|error| failure("keyboard installation failed", error))?;
        if cancel.load(Ordering::Acquire) {
            keyboard
                .stop()
                .map_err(|error| failure("keyboard cancellation cleanup failed", error))?;
            return Ok(Installation::Canceled);
        }
        let mouse =
            MouseHook::start().map_err(|error| failure("mouse installation failed", error))?;
        let mut hooks = Self { keyboard, mouse };
        if cancel.load(Ordering::Acquire) {
            hooks.stop()?;
            return Ok(Installation::Canceled);
        }
        if let Err(error) = hooks.mouse.set_locked(true) {
            failure("mouse activation failed", error);
            let _ = hooks.stop();
            return Err(());
        }
        if hooks.pulse().is_err() {
            let _ = hooks.stop();
            return Err(());
        }
        if cancel.load(Ordering::Acquire) {
            hooks.stop()?;
            return Ok(Installation::Canceled);
        }
        Ok(Installation::Ready(hooks))
    }
    fn pulse(&self) -> Result<()> {
        self.keyboard
            .pulse_probe()
            .map_err(|error| failure("keyboard probe injection failed", error))?;
        self.mouse
            .pulse_probe()
            .map_err(|error| failure("mouse probe injection failed", error))
    }
    fn healthy(&self) -> bool {
        self.keyboard.is_healthy() && self.mouse.is_healthy()
    }
    fn failed(&self) -> bool {
        self.keyboard.fault().is_some() || self.mouse.has_failed() || !self.mouse.is_installed()
    }
    fn leave(&mut self) -> bool {
        let mut leave = false;
        while let Some(event) = self.keyboard.next_event() {
            leave |= event == KeyboardEvent::EmergencyExit;
        }
        leave
    }
    fn stop(&mut self) -> Result<()> {
        let keyboard = self.keyboard.stop();
        let mouse = self.mouse.stop();
        if let Err(error) = &keyboard {
            failure("keyboard shutdown unconfirmed", error);
        }
        if let Err(error) = &mouse {
            failure("mouse shutdown unconfirmed", error);
        }
        if keyboard.is_ok() && mouse.is_ok() {
            Ok(())
        } else {
            Err(())
        }
    }
}

struct Installer {
    cancel: Arc<AtomicBool>,
    receiver: Receiver<Result<Installation>>,
    thread: Option<JoinHandle<()>>,
}
impl Installer {
    fn start() -> Result<Self> {
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let (sender, receiver) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("fairplay-preview-setup".into())
            .spawn(move || {
                let result = catch_unwind(AssertUnwindSafe(|| Hooks::install(&worker_cancel)))
                    .unwrap_or(Err(()));
                let _ = sender.send(result);
            })
            .map_err(|_| ())?;
        Ok(Self {
            cancel,
            receiver,
            thread: Some(thread),
        })
    }
    fn poll(&mut self) -> Result<Option<Installation>> {
        let result = match self.receiver.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return Ok(None),
            Err(TryRecvError::Disconnected) => Err(()),
        };
        if self
            .thread
            .take()
            .is_some_and(|thread| thread.join().is_err())
        {
            return Err(());
        }
        result.map(Some)
    }
}
impl Drop for Installer {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

struct State {
    hwnd: HWND,
    status: HWND,
    leave: HWND,
    model: RefCell<Preview>,
    hooks: RefCell<Option<Hooks>>,
    installer: RefCell<Option<Installer>>,
    protection: RefCell<Option<ForegroundGuard>>,
    started: Instant,
    smoke: bool,
    ready: Cell<bool>,
    cleaned: Cell<bool>,
    failed: Cell<bool>,
    destroyed: Cell<bool>,
    last_probe: Cell<Duration>,
    last_displayed: Cell<Option<u64>>,
    last_layout: Cell<Option<(screen::Rect, screen::Rect)>>,
}

impl State {
    fn end(&self, reason: EndReason) {
        self.model.borrow_mut().end(reason);
        if let Some(installer) = self.installer.borrow().as_ref() {
            installer.cancel.store(true, Ordering::Release);
        }
        if reason == EndReason::Error {
            self.failed.set(true);
        }
    }
    fn set_status(&self, text: &str) -> Result<()> {
        let text: Vec<_> = text.encode_utf16().chain(Some(0)).collect();
        if unsafe { SetWindowTextW(self.status, text.as_ptr()) } == 0 {
            Err(())
        } else {
            Ok(())
        }
    }
    fn cover(&self) -> Result<()> {
        let before = native_screen::measure(Some(self.hwnd as usize))
            .map_err(|error| failure("physical screen measurement failed", error))?;
        let cover = before.cover;
        let needs_placement = before
            .window
            .as_ref()
            .is_none_or(|window| !screen::covers(window.bounds, cover));
        let measured = if needs_placement {
            if unsafe {
                SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    cover.left(),
                    cover.top(),
                    cover.width(),
                    cover.height(),
                    SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                )
            } == 0
            {
                return Err(());
            }
            native_screen::measure(Some(self.hwnd as usize))
                .map_err(|error| failure("physical screen measurement failed", error))?
        } else {
            before
        };
        let window = measured.window.as_ref().ok_or(())?;
        if !fp_shell::preview::covers_screen(window.bounds, window.client, measured.cover) {
            failure(
                "coverage refused",
                "outer and client must both cover the physical desktop",
            );
            return Err(());
        }
        let primary = measured
            .monitors
            .iter()
            .find(|monitor| monitor.primary)
            .or(measured.monitors.first())
            .ok_or(())?;
        if primary.bounds.width() < 320 || primary.bounds.height() < 220 {
            return Err(());
        }
        if self.last_layout.get() == Some((measured.cover, primary.bounds)) {
            return Ok(());
        }
        let width = (primary.bounds.width() - 40).min(680);
        let left = i32::try_from(
            i64::from(primary.bounds.left()) - i64::from(cover.left())
                + i64::from((primary.bounds.width() - width) / 2),
        )
        .map_err(|_| ())?;
        let top = i32::try_from(
            i64::from(primary.bounds.top()) - i64::from(cover.top())
                + i64::from(primary.bounds.height() / 2 - 90),
        )
        .map_err(|_| ())?;
        if unsafe { MoveWindow(self.status, left, top, width, 100, 1) } == 0
            || unsafe { MoveWindow(self.leave, left + (width - 180) / 2, top + 110, 180, 44, 1) }
                == 0
        {
            return Err(());
        }
        self.last_layout.set(Some((measured.cover, primary.bounds)));
        Ok(())
    }
    fn foreground_ok(&self) -> bool {
        let ok = (unsafe { GetForegroundWindow() }) == self.hwnd;
        if !ok {
            failure("foreground refused", "preview is not the foreground window");
        }
        ok
    }
    fn capture_ok(&self) -> bool {
        let mut affinity = 0;
        let available = unsafe { GetWindowDisplayAffinity(self.hwnd, &mut affinity) } != 0;
        let ok = available && affinity == WDA_EXCLUDEFROMCAPTURE;
        if !ok {
            failure("capture readback refused", (available, affinity));
        }
        ok
    }
    fn poll_installer(&self) -> Result<()> {
        let result = {
            let mut installer = self.installer.borrow_mut();
            let Some(value) = installer.as_mut() else {
                return Ok(());
            };
            value.poll()
        };
        match result {
            Ok(Some(Installation::Ready(hooks))) => {
                self.installer.borrow_mut().take();
                *self.hooks.borrow_mut() = Some(hooks);
                let now = self.started.elapsed();
                self.last_probe.set(now);
                self.model.borrow_mut().begin(now);
                Ok(())
            }
            Ok(Some(Installation::Canceled)) => {
                self.installer.borrow_mut().take();
                let active = self.model.borrow().reason().is_none();
                if active {
                    self.end(EndReason::Error);
                }
                Ok(())
            }
            Ok(None) => Ok(()),
            Err(()) => {
                self.installer.borrow_mut().take();
                Err(())
            }
        }
    }
    fn fast_exit_checks(&self) {
        if self.cleaned.get() {
            return;
        }
        if self.poll_installer().is_err() {
            self.end(EndReason::Error);
        }
        if ABORT.load(Ordering::Acquire) || self.destroyed.get() {
            self.end(EndReason::Error);
        }
        let faulted = self
            .hooks
            .borrow()
            .as_ref()
            .is_some_and(|hooks| hooks.failed() || (self.ready.get() && !hooks.healthy()));
        if faulted {
            self.end(EndReason::Error);
        }
        let leave = self.hooks.borrow_mut().as_mut().is_some_and(Hooks::leave);
        if leave {
            self.end(EndReason::Leave);
        }
        let now = self.started.elapsed();
        let running = self.model.borrow().reason().is_none();
        let remaining = self.model.borrow().remaining(now);
        if self.ready.get() && running && remaining == 0 {
            self.tick();
        } else if !self.ready.get() && now >= Duration::from_secs(12) {
            self.end(EndReason::Error);
        }
        if self.model.borrow().reason().is_some() {
            self.cleanup();
        }
    }

    fn tick(&self) {
        if self.cleaned.get() {
            return;
        }
        if ABORT.load(Ordering::Acquire) || self.destroyed.get() {
            self.end(EndReason::Error);
        }
        if self.poll_installer().is_err() {
            self.end(EndReason::Error);
        }
        if self.model.borrow().reason().is_some() {
            self.cleanup();
            return;
        }
        let now = self.started.elapsed();
        if self.installer.borrow().is_some() {
            if self.cover().is_err() || !self.capture_ok() || !self.foreground_ok() {
                self.end(EndReason::Error);
                self.cleanup();
                return;
            }
            if now >= Duration::from_secs(8) {
                self.end(EndReason::Error);
                self.cleanup();
            }
            return;
        }
        let covered = self.cover().is_ok() && self.capture_ok() && self.foreground_ok();
        let (healthy, failed, leave) = if let Some(hooks) = self.hooks.borrow_mut().as_mut() {
            let leave = hooks.leave();
            let pulse_failed =
                if now.saturating_sub(self.last_probe.get()) >= Duration::from_secs(3) {
                    self.last_probe.set(now);
                    hooks.pulse().is_err()
                } else {
                    false
                };
            (hooks.healthy(), hooks.failed() || pulse_failed, leave)
        } else {
            (false, true, false)
        };
        if leave {
            self.end(EndReason::Leave);
        } else if failed {
            self.end(EndReason::Error);
        } else {
            let became_ready = self.model.borrow_mut().observe(now, covered, healthy);
            if became_ready {
                self.ready.set(true);
                println!("FAIRPLAY_PREVIEW_READY");
                if std::io::stdout().flush().is_err() {
                    self.end(EndReason::Error);
                }
            }
        }
        if self.model.borrow().reason().is_some() {
            if self.model.borrow().reason() == Some(EndReason::Error) && !healthy {
                failure(
                    "native probe readiness/health failed",
                    self.hooks.borrow().as_ref().map(|hooks| {
                        format!(
                            "ready={} elapsed_ms={} keyboard_healthy={} keyboard_fault={:?} mouse_healthy={} mouse_installed={} mouse_failed={}",
                            self.ready.get(),
                            now.as_millis(),
                            hooks.keyboard.is_healthy(),
                            hooks.keyboard.fault(),
                            hooks.mouse.is_healthy(),
                            hooks.mouse.is_installed(),
                            hooks.mouse.has_failed(),
                        )
                    }),
                );
            }
            self.cleanup();
            return;
        }
        let remaining = self.model.borrow().remaining(now);
        if self.ready.get() && self.last_displayed.replace(Some(remaining)) != Some(remaining)
            && self.set_status(&format!("Development device preview\n{remaining} seconds remaining\nLeave at any time, or press Ctrl+Alt+E.")).is_err() { self.end(EndReason::Error); self.cleanup(); }
    }
    fn cleanup(&self) {
        let pending = self.installer.borrow().is_some();
        if pending {
            if let Some(installer) = self.installer.borrow().as_ref() {
                installer.cancel.store(true, Ordering::Release);
            }
            if self.started.elapsed() < Duration::from_secs(10) {
                return;
            }
            failure(
                "setup cancellation timed out",
                "hook shutdown was not confirmed",
            );
            self.failed.set(true);
            self.installer.borrow_mut().take();
        }
        if self.cleaned.replace(true) {
            return;
        }
        let hooks = self.hooks.borrow_mut().take();
        if let Some(mut hooks) = hooks
            && hooks.stop().is_err()
        {
            self.failed.set(true);
        }
        let protection = self.protection.borrow_mut().take();
        if let Some(mut protection) = protection
            && let Err(error) = protection.restore()
        {
            failure("owned window restoration unconfirmed", error);
            self.failed.set(true);
        }
        unsafe {
            KillTimer(self.hwnd, TIMER);
            PostQuitMessage(0);
        }
    }
}

unsafe extern "system" fn procedure(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let state = ACTIVE.with(|active| active.borrow().upgrade());
        if let Some(state) = state {
            match message {
                WM_COMMAND if wparam & 0xffff == LEAVE => {
                    state.end(EndReason::Leave);
                    return 0;
                }
                WM_CLOSE => {
                    state.end(EndReason::Leave);
                    return 0;
                }
                WM_KEYDOWN
                    if wparam == 0x1b
                        || (wparam == 0x0d && unsafe { GetFocus() } == state.leave) =>
                {
                    state.end(EndReason::Leave);
                    return 0;
                }
                WM_TIMER if wparam == TIMER => {
                    state.tick();
                    return 0;
                }
                WM_DESTROY => {
                    state.destroyed.set(true);
                    state.end(EndReason::Error);
                    unsafe {
                        PostQuitMessage(1);
                    }
                    return 0;
                }
                _ => {}
            }
        }
        unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
    }));
    result.unwrap_or_else(|_| {
        ABORT.store(true, Ordering::Release);
        0
    })
}

struct Window(HWND);
impl Window {
    fn close(&mut self) -> Result<()> {
        if !self.0.is_null()
            && unsafe { IsWindow(self.0) } != 0
            && (unsafe { DestroyWindow(self.0) } == 0 || unsafe { IsWindow(self.0) } != 0)
        {
            failure("owned window destruction unconfirmed", unsafe {
                GetLastError()
            });
            return Err(());
        }
        self.0 = null_mut();
        Ok(())
    }
}
impl Drop for Window {
    fn drop(&mut self) {
        if unsafe { IsWindow(self.0) } != 0 {
            unsafe {
                DestroyWindow(self.0);
            }
        }
    }
}

fn execute(seconds: u32, smoke: bool, early_leave: bool) -> Result<bool> {
    let mut dpi = DpiScope::enter()?;
    let hinstance = unsafe { GetModuleHandleW(null_mut()) };
    if hinstance.is_null() {
        return Err(());
    }
    let class = WNDCLASSW {
        lpfnWndProc: Some(procedure),
        hInstance: hinstance,
        lpszClassName: w!("FairPlayDevelopmentPreview"),
        hbrBackground: unsafe { GetSysColorBrush(COLOR_WINDOW) },
        hCursor: unsafe { LoadCursorW(null_mut(), IDC_ARROW) },
        ..Default::default()
    };
    if unsafe { RegisterClassW(&class) } == 0 {
        return Err(());
    }
    let measured = native_screen::measure(None)
        .map_err(|error| failure("initial physical screen measurement failed", error))?;
    let cover = measured.cover;
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class.lpszClassName,
            w!("FairPlay development device preview"),
            WS_POPUP | WS_CLIPCHILDREN,
            cover.left(),
            cover.top(),
            cover.width(),
            cover.height(),
            null_mut(),
            null_mut(),
            hinstance,
            null_mut(),
        )
    };
    if hwnd.is_null() {
        return Err(());
    }
    let mut window = Window(hwnd);
    let status = unsafe {
        CreateWindowExW(
            0,
            w!("STATIC"),
            w!("Preparing development device preview…\nLeave at any time, or press Ctrl+Alt+E."),
            WS_CHILD | WS_VISIBLE | 1,
            0,
            0,
            600,
            100,
            hwnd,
            null_mut(),
            hinstance,
            null_mut(),
        )
    };
    let leave = unsafe {
        CreateWindowExW(
            0,
            w!("BUTTON"),
            w!("Leave preview"),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | 1,
            0,
            110,
            180,
            44,
            hwnd,
            LEAVE as _,
            hinstance,
            null_mut(),
        )
    };
    if status.is_null() || leave.is_null() {
        return Err(());
    }
    let font = unsafe { GetStockObject(DEFAULT_GUI_FONT) };
    unsafe {
        SendMessageW(status, WM_SETFONT, font as usize, 1);
        SendMessageW(leave, WM_SETFONT, font as usize, 1);
    }
    let state = Rc::new(State {
        hwnd,
        status,
        leave,
        model: RefCell::new(Preview::new(seconds).ok_or(())?),
        hooks: RefCell::new(None),
        installer: RefCell::new(None),
        protection: RefCell::new(Some(ForegroundGuard::new(
            WindowProtection::bind(hwnd as usize)
                .map_err(|error| failure("owned window binding failed", error))?,
        ))),
        started: Instant::now(),
        smoke,
        ready: Cell::new(false),
        cleaned: Cell::new(false),
        failed: Cell::new(false),
        destroyed: Cell::new(false),
        last_probe: Cell::new(Duration::ZERO),
        last_displayed: Cell::new(None),
        last_layout: Cell::new(None),
    });
    ACTIVE.with(|active| *active.borrow_mut() = Rc::downgrade(&state));
    let setup = (|| {
        state
            .protection
            .borrow_mut()
            .as_mut()
            .ok_or(())?
            .set_topmost()
            .map_err(|error| failure("topmost placement failed", error))?;
        state.cover()?;
        unsafe {
            ShowWindow(hwnd, SW_SHOW);
            UpdateWindow(hwnd);
            SetFocus(leave);
        }
        state
            .protection
            .borrow_mut()
            .as_mut()
            .ok_or(())?
            .exclude_from_capture()
            .map_err(|error| failure("capture exclusion failed", error))?;
        if !state.capture_ok() {
            return Err(());
        }
        if !state
            .protection
            .borrow_mut()
            .as_mut()
            .ok_or(())?
            .bring_to_front()
            .map_err(|error| failure("foreground acquisition failed", error))?
            || !state.foreground_ok()
        {
            return Err(());
        }
        if unsafe { SetTimer(hwnd, TIMER, 250, None) } == 0 {
            return Err(());
        }
        *state.installer.borrow_mut() = Some(Installer::start()?);
        if early_leave {
            state.end(EndReason::Leave);
        }
        Ok(())
    })();
    if setup.is_err() {
        state.end(EndReason::Error);
    }
    let mut message = MSG::default();
    state.tick();
    while !state.cleaned.get() {
        let got = unsafe { GetMessageW(&mut message, null_mut(), 0, 0) };
        if got <= 0 {
            state.end(EndReason::Error);
            break;
        }
        state.fast_exit_checks();
        if state.cleaned.get() {
            break;
        }
        if message.message == WM_KEYDOWN
            && [state.hwnd, state.leave, state.status].contains(&message.hwnd)
            && (message.wParam == 0x1b
                || (message.wParam == 0x0d && unsafe { GetFocus() } == state.leave))
        {
            state.end(EndReason::Leave);
            state.cleanup();
            continue;
        }
        unsafe {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    let reason = state.model.borrow().reason().unwrap_or(EndReason::Error);
    state.end(reason);
    let cleanup_deadline = Instant::now() + Duration::from_secs(10);
    while !state.cleaned.get() {
        if state.poll_installer().is_err() {
            state.failed.set(true);
        }
        state.cleanup();
        if state.cleaned.get() {
            break;
        }
        if Instant::now() >= cleanup_deadline {
            state.failed.set(true);
            state.installer.borrow_mut().take();
            state.cleanup();
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let success = state.cleaned.get()
        && !state.failed.get()
        && state.model.borrow().reason() != Some(EndReason::Error)
        && (!state.smoke
            || (state.ready.get() && state.model.borrow().reason() == Some(EndReason::Timeout)));
    ACTIVE.with(|active| *active.borrow_mut() = Weak::new());
    drop(state);
    let closed = window.close().is_ok();
    drop(window);
    dpi.restore().map_err(|()| {
        failure("DPI context restoration unconfirmed", unsafe {
            GetLastError()
        })
    })?;
    let success = success && closed;
    if success {
        if early_leave {
            println!("FAIRPLAY_PREVIEW_CANCELED_BEFORE_READY");
        }
        println!("FAIRPLAY_PREVIEW_CLEANUP_OK");
        std::io::stdout().flush().map_err(|_| ())?;
    }
    Ok(success)
}

pub fn run(seconds: u32, smoke: bool) -> i32 {
    run_with(seconds, smoke, false)
}

pub fn run_early_leave() -> i32 {
    run_with(10, false, true)
}

fn run_with(seconds: u32, smoke: bool, early_leave: bool) -> i32 {
    match execute(seconds, smoke, early_leave) {
        Ok(true) => 0,
        _ => {
            eprintln!(
                "Development device preview failed its native coverage, capture, hook or cleanup checks."
            );
            1
        }
    }
}
