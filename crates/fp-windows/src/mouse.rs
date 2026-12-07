use fp_core::mouse::{Button, Counts, MouseSession, Sample, Transition};
use rand_core::{OsRng, RngCore};
use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::null_mut;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use windows_sys::Win32::Foundation::{GetLastError, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEEVENTF_MOVE_NOCOALESCE, MOUSEINPUT,
    SendInput,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const STOP_MESSAGE: u32 = WM_APP + 92;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseError {
    Windows(u32),
    Thread,
    StartTimeout,
    StopTimeout,
    Stopped,
    Random,
}

#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    installed: AtomicBool,
    locked: AtomicBool,
    failed: AtomicBool,
    thread_id: AtomicU32,
    synthetic: AtomicU64,
    blocked: AtomicU64,
    marker: usize,
    last_probe: AtomicU64,
    probe_seen: AtomicBool,
    #[cfg(test)]
    observed_probe_marker: AtomicU64,
    #[cfg(test)]
    observed_probe_data: AtomicU32,
    #[cfg(test)]
    observed_injected_move: AtomicBool,
}

struct State {
    shared: Arc<Shared>,
    mouse: MouseSession,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    static SHARED: RefCell<Option<Arc<Shared>>> = const { RefCell::new(None) };
}

pub struct MouseHook {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    done: Receiver<Result<(), MouseError>>,
}

impl MouseHook {
    pub fn start() -> Result<Self, MouseError> {
        Self::start_inner(None)
    }

    fn start_inner(desktop: Option<usize>) -> Result<Self, MouseError> {
        let mut bytes = [0; std::mem::size_of::<u32>()];
        OsRng
            .try_fill_bytes(&mut bytes)
            .map_err(|_| MouseError::Random)?;
        let shared = Arc::new(Shared {
            marker: probe_marker(bytes),
            ..Shared::default()
        });
        let worker = shared.clone();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let (done_tx, done) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("fairplay-mouse".into())
            .spawn(move || {
                let result = catch_unwind(AssertUnwindSafe(|| run(&worker, desktop, ready_tx)))
                    .unwrap_or(Err(MouseError::Thread));
                worker.installed.store(false, Ordering::Release);
                if result.is_err() {
                    worker.failed.store(true, Ordering::Release);
                }
                worker.thread_id.store(0, Ordering::Release);
                let _ = done_tx.send(result);
            })
            .map_err(|_| MouseError::Thread)?;
        let mut hook = Self {
            shared,
            thread: Some(thread),
            done,
        };
        match ready_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok(())) => Ok(hook),
            result => {
                let error = match result {
                    Ok(Err(error)) => error,
                    _ => MouseError::StartTimeout,
                };
                let _ = hook.stop();
                Err(error)
            }
        }
    }

    pub fn set_locked(&self, locked: bool) -> Result<(), MouseError> {
        if !self.is_installed() {
            return Err(MouseError::Stopped);
        }
        self.shared.locked.store(locked, Ordering::Release);
        if self.is_installed() {
            Ok(())
        } else {
            self.shared.locked.store(false, Ordering::Release);
            Err(MouseError::Stopped)
        }
    }

    pub fn is_installed(&self) -> bool {
        self.shared.installed.load(Ordering::Acquire)
            && !self.shared.stop.load(Ordering::Acquire)
            && !self.shared.failed.load(Ordering::Acquire)
    }

    pub fn has_failed(&self) -> bool {
        self.shared.failed.load(Ordering::Acquire)
    }

    pub fn is_healthy(&self) -> bool {
        self.is_installed()
            && self.shared.probe_seen.load(Ordering::Acquire)
            && unsafe { GetTickCount64() }
                .checked_sub(self.shared.last_probe.load(Ordering::Acquire))
                .is_some_and(|elapsed| elapsed < 9000)
    }

    pub fn pulse_probe(&self) -> Result<(), MouseError> {
        if !self.is_installed() {
            return Err(MouseError::Stopped);
        }
        let input = probe_input(self.shared.marker);
        if unsafe { SendInput(1, &input, std::mem::size_of::<INPUT>() as i32) } != 1 {
            return Err(last_error());
        }
        Ok(())
    }

    pub fn counts(&self) -> Counts {
        Counts {
            synthetic: self.shared.synthetic.load(Ordering::Acquire),
            blocked_down: self.shared.blocked.load(Ordering::Acquire),
        }
    }

    pub fn stop(&mut self) -> Result<(), MouseError> {
        self.shared.stop.store(true, Ordering::Release);
        self.shared.locked.store(false, Ordering::Release);
        if self.thread.is_none() {
            return Ok(());
        }
        let id = self.shared.thread_id.load(Ordering::Acquire);
        if id != 0 {
            unsafe {
                PostThreadMessageW(id, STOP_MESSAGE, 0, 0);
            }
        }
        let result = self
            .done
            .recv_timeout(Duration::from_secs(2))
            .map_err(|_| MouseError::StopTimeout)?;
        if let Some(thread) = self.thread.take() {
            thread.join().map_err(|_| MouseError::Thread)?;
        }
        result
    }
}

impl Drop for MouseHook {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

struct Installed {
    hook: HHOOK,
    timer: usize,
    shared: Arc<Shared>,
}

impl Installed {
    fn close(&mut self) -> Result<(), MouseError> {
        self.shared.installed.store(false, Ordering::Release);
        let mut result = Ok(());
        if !self.hook.is_null() {
            if unsafe { UnhookWindowsHookEx(self.hook) } == 0 {
                self.shared.failed.store(true, Ordering::Release);
                result = Err(last_error());
            }
            self.hook = null_mut();
        }
        if self.timer != 0 {
            unsafe {
                KillTimer(null_mut(), self.timer);
            }
            self.timer = 0;
        }
        STATE.with(|state| state.borrow_mut().take());
        SHARED.with(|shared| shared.borrow_mut().take());
        result
    }
}

impl Drop for Installed {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

fn run(
    shared: &Arc<Shared>,
    desktop: Option<usize>,
    ready: mpsc::SyncSender<Result<(), MouseError>>,
) -> Result<(), MouseError> {
    let setup = || -> Result<Installed, MouseError> {
        if let Some(desktop) = desktop
            && unsafe {
                windows_sys::Win32::System::StationsAndDesktops::SetThreadDesktop(desktop as _)
            } == 0
        {
            return Err(last_error());
        }
        let mut message = MSG::default();
        unsafe {
            PeekMessageW(&mut message, null_mut(), 0, 0, PM_NOREMOVE);
        }
        shared
            .thread_id
            .store(unsafe { GetCurrentThreadId() }, Ordering::Release);
        if shared.stop.load(Ordering::Acquire) {
            return Err(MouseError::Stopped);
        }
        STATE.with(|state| {
            *state.borrow_mut() = Some(State {
                shared: shared.clone(),
                mouse: MouseSession::default(),
            })
        });
        SHARED.with(|state| *state.borrow_mut() = Some(shared.clone()));
        let mut installed = Installed {
            hook: null_mut(),
            timer: 0,
            shared: shared.clone(),
        };
        installed.timer = unsafe { SetTimer(null_mut(), 0, 50, None) };
        if installed.timer == 0 {
            return Err(last_error());
        }
        let module = unsafe { GetModuleHandleW(std::ptr::null()) };
        if module.is_null() {
            return Err(last_error());
        }
        installed.hook = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(callback), module, 0) };
        if installed.hook.is_null() {
            return Err(last_error());
        }
        if shared.stop.load(Ordering::Acquire) {
            return Err(MouseError::Stopped);
        }
        shared.installed.store(true, Ordering::Release);
        Ok(installed)
    };
    let mut installed = match setup() {
        Ok(installed) => installed,
        Err(error) => {
            let _ = ready.send(Err(error));
            return Err(error);
        }
    };
    if ready.send(Ok(())).is_err() {
        shared.stop.store(true, Ordering::Release);
    }
    let mut result = Ok(());
    while !shared.stop.load(Ordering::Acquire) {
        let mut message = MSG::default();
        let got = unsafe { GetMessageW(&mut message, null_mut(), 0, 0) };
        if got <= 0 {
            result = Err(if got == -1 {
                last_error()
            } else {
                MouseError::Thread
            });
            break;
        }
        if message.message == STOP_MESSAGE {
            shared.stop.store(true, Ordering::Release);
        }
    }
    result.and(installed.close())
}

unsafe extern "system" fn callback(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code != HC_ACTION as i32 {
        return unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) };
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        if lparam == 0 {
            return Err(());
        }
        let native = unsafe { &*(lparam as *const MSLLHOOKSTRUCT) };
        STATE.with(|state| {
            let mut state = state.try_borrow_mut().map_err(|_| ())?;
            let state = state.as_mut().ok_or(())?;
            #[cfg(test)]
            if wparam as u32 == WM_MOUSEMOVE && native.flags & LLMHF_INJECTED != 0 {
                state
                    .shared
                    .observed_probe_marker
                    .store(native.dwExtraInfo as u64, Ordering::Release);
                state
                    .shared
                    .observed_probe_data
                    .store(native.mouseData, Ordering::Release);
                state
                    .shared
                    .observed_injected_move
                    .store(true, Ordering::Release);
            }
            if wparam as u32 == WM_MOUSEMOVE
                && native.flags & LLMHF_INJECTED != 0
                && state.shared.marker != 0
                && native.dwExtraInfo == state.shared.marker
            {
                state
                    .shared
                    .last_probe
                    .store(unsafe { GetTickCount64() }, Ordering::Release);
                state.shared.probe_seen.store(true, Ordering::Release);
                return Ok(true);
            }
            let blocked = state.mouse.observe(
                decode(wparam as u32, native),
                state.shared.locked.load(Ordering::Acquire)
                    && !state.shared.stop.load(Ordering::Acquire),
            );
            let counts = state.mouse.counts();
            state
                .shared
                .synthetic
                .store(counts.synthetic, Ordering::Release);
            state
                .shared
                .blocked
                .store(counts.blocked_down, Ordering::Release);
            Ok(blocked)
        })
    }));
    match result {
        Ok(Ok(false)) => unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) },
        Ok(Ok(true)) => 1,
        _ => {
            SHARED.with(|shared| {
                if let Ok(shared) = shared.try_borrow()
                    && let Some(shared) = shared.as_ref()
                {
                    shared.failed.store(true, Ordering::Release);
                }
            });
            1
        }
    }
}

fn decode(message: u32, native: &MSLLHOOKSTRUCT) -> Sample {
    let button = match message {
        WM_MBUTTONDOWN | WM_MBUTTONUP | WM_MBUTTONDBLCLK => Some(Button::Middle),
        WM_XBUTTONDOWN | WM_XBUTTONUP | WM_XBUTTONDBLCLK => match native.mouseData >> 16 {
            1 => Some(Button::SideOne),
            2 => Some(Button::SideTwo),
            _ => Some(Button::OtherSide),
        },
        _ => None,
    };
    let transition = match message {
        WM_MBUTTONDOWN | WM_XBUTTONDOWN => Transition::Down,
        WM_MBUTTONUP | WM_XBUTTONUP => Transition::Up,
        WM_MBUTTONDBLCLK | WM_XBUTTONDBLCLK => Transition::DoubleClick,
        _ => Transition::Other,
    };
    Sample {
        button,
        transition,
        injected: native.flags & LLMHF_INJECTED != 0,
    }
}

fn last_error() -> MouseError {
    MouseError::Windows(unsafe { GetLastError() })
}

fn probe_marker(bytes: [u8; 4]) -> usize {
    (u32::from_ne_bytes(bytes) | 1) as usize
}

fn probe_input(marker: usize) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 1,
                dy: 0,
                mouseData: 0,
                dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_MOVE_NOCOALESCE,
                time: 0,
                dwExtraInfo: marker,
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand_core::{OsRng, RngCore};
    use windows_sys::Win32::System::StationsAndDesktops::{
        CloseDesktop, CreateDesktopW, DESKTOP_CREATEWINDOW, DESKTOP_HOOKCONTROL,
        DESKTOP_READOBJECTS, DESKTOP_WRITEOBJECTS, HDESK,
    };

    struct Desktop(HDESK);

    impl Desktop {
        fn new() -> Self {
            let name: Vec<u16> = format!(
                "FairPlayMouseTest-{}-{}",
                std::process::id(),
                OsRng.next_u64()
            )
            .encode_utf16()
            .chain(Some(0))
            .collect();
            let handle = unsafe {
                CreateDesktopW(
                    name.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    DESKTOP_CREATEWINDOW
                        | DESKTOP_HOOKCONTROL
                        | DESKTOP_READOBJECTS
                        | DESKTOP_WRITEOBJECTS,
                    std::ptr::null(),
                )
            };
            assert!(
                !handle.is_null(),
                "private desktop failed: {:?}",
                last_error()
            );
            Self(handle)
        }
    }

    impl Drop for Desktop {
        fn drop(&mut self) {
            unsafe {
                CloseDesktop(self.0);
            }
        }
    }

    #[test]
    fn real_mouse_hook_installs_disabled_and_stops_on_private_non_input_desktop() {
        let desktop = Desktop::new();
        for _ in 0..2 {
            let mut hook = MouseHook::start_inner(Some(desktop.0 as usize)).unwrap();
            assert!(hook.is_installed());
            assert!(!hook.is_healthy());
            assert!(!hook.shared.locked.load(Ordering::Acquire));
            assert!(!hook.has_failed());
            assert_eq!(hook.counts(), Counts::default());
            hook.set_locked(true).unwrap();
            hook.set_locked(false).unwrap();
            hook.stop().unwrap();
            assert!(!hook.is_installed());
            assert!(hook.thread.is_none());
            assert_eq!(hook.shared.thread_id.load(Ordering::Acquire), 0);
            hook.stop().unwrap();
            assert_eq!(hook.set_locked(true), Err(MouseError::Stopped));
            assert_eq!(hook.pulse_probe(), Err(MouseError::Stopped));
        }
    }

    #[test]
    fn stopped_mouse_hook_never_posts_to_a_reused_thread_identifier() {
        std::thread::spawn(|| {
            let mut message = MSG::default();
            unsafe {
                PeekMessageW(&mut message, null_mut(), 0, 0, PM_NOREMOVE);
            }
            let (_, done) = mpsc::sync_channel(1);
            let mut hook = MouseHook {
                shared: Arc::new(Shared {
                    thread_id: AtomicU32::new(unsafe { GetCurrentThreadId() }),
                    ..Shared::default()
                }),
                thread: None,
                done,
            };
            hook.stop().unwrap();
            drop(hook);
            assert_eq!(
                unsafe {
                    PeekMessageW(
                        &mut message,
                        null_mut(),
                        STOP_MESSAGE,
                        STOP_MESSAGE,
                        PM_REMOVE,
                    )
                },
                0
            );
        })
        .join()
        .unwrap();
    }

    #[test]
    fn mouse_probe_marker_fits_u32_carrier_width() {
        assert_eq!(probe_marker([0; 4]), 1);
        assert_eq!(probe_marker([u8::MAX; 4]), u32::MAX as usize);
        for value in [0u32, 1, 0x8000_0000, 0xffff_fffe, u32::MAX] {
            let marker = probe_marker(value.to_ne_bytes());
            assert_ne!(marker, 0);
            assert_eq!(u32::try_from(marker).unwrap() as usize, marker);
            let input = probe_input(marker);
            assert_eq!(unsafe { input.Anonymous.mi.dwExtraInfo }, marker);
        }
    }

    #[test]
    fn native_probe_reaches_hook_without_moving_cursor_or_counting_input() {
        let mut hook = MouseHook::start().unwrap();
        let mut before = windows_sys::Win32::Foundation::POINT::default();
        assert_ne!(unsafe { GetCursorPos(&mut before) }, 0);
        let result = (|| {
            hook.pulse_probe()?;
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while !hook.is_healthy() && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok::<_, MouseError>(hook.is_healthy())
        })();
        let mut after = windows_sys::Win32::Foundation::POINT::default();
        let cursor_read = unsafe { GetCursorPos(&mut after) };
        let counts = hook.counts();
        let stopped = hook.stop();
        assert!(
            result.unwrap(),
            "native mouse probe was not acknowledged: marker={} observed={} observed_marker={} observed_data={} failed={}",
            hook.shared.marker,
            hook.shared.observed_injected_move.load(Ordering::Acquire),
            hook.shared.observed_probe_marker.load(Ordering::Acquire),
            hook.shared.observed_probe_data.load(Ordering::Acquire),
            hook.has_failed()
        );
        assert_ne!(cursor_read, 0);
        assert_eq!((before.x, before.y), (after.x, after.y));
        assert_eq!(counts, Counts::default());
        stopped.unwrap();
    }

    #[test]
    fn dropped_mouse_hook_stops_worker_and_invalid_desktop_refuses_start() {
        let desktop = Desktop::new();
        let hook = MouseHook::start_inner(Some(desktop.0 as usize)).unwrap();
        let shared = hook.shared.clone();
        drop(hook);
        assert!(!shared.installed.load(Ordering::Acquire));
        assert!(shared.stop.load(Ordering::Acquire));
        assert_eq!(shared.thread_id.load(Ordering::Acquire), 0);
        assert!(matches!(
            MouseHook::start_inner(Some(usize::MAX)),
            Err(MouseError::Windows(_))
        ));
    }

    #[test]
    fn native_mouse_codec_counts_injection_and_refuses_every_side_message() {
        let mut native = MSLLHOOKSTRUCT {
            flags: LLMHF_INJECTED,
            ..Default::default()
        };
        for (data, expected) in [
            (0, Button::OtherSide),
            (1, Button::SideOne),
            (2, Button::SideTwo),
            (3, Button::OtherSide),
        ] {
            native.mouseData = data << 16;
            for (message, transition) in [
                (WM_XBUTTONDOWN, Transition::Down),
                (WM_XBUTTONUP, Transition::Up),
                (WM_XBUTTONDBLCLK, Transition::DoubleClick),
            ] {
                assert_eq!(
                    decode(message, &native),
                    Sample {
                        button: Some(expected),
                        transition,
                        injected: true
                    }
                );
            }
        }
        for message in [WM_LBUTTONDOWN, WM_RBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL] {
            assert_eq!(decode(message, &native).button, None);
        }
        assert_eq!(decode(WM_MBUTTONDOWN, &native).button, Some(Button::Middle));
        native.flags = 0;
        assert!(!decode(WM_MOUSEMOVE, &native).injected);
    }

    #[test]
    fn callback_contains_missing_state_null_pointer_and_reentrant_faults() {
        let shared = Arc::new(Shared::default());
        SHARED.with(|value| *value.borrow_mut() = Some(shared.clone()));
        assert_eq!(
            unsafe { callback(HC_ACTION as i32, WM_MBUTTONDOWN as _, 0) },
            1
        );
        assert!(shared.failed.load(Ordering::Acquire));
        shared.failed.store(false, Ordering::Release);
        let native = MSLLHOOKSTRUCT::default();
        assert_eq!(
            unsafe {
                callback(
                    HC_ACTION as i32,
                    WM_MBUTTONDOWN as _,
                    &native as *const _ as _,
                )
            },
            1
        );
        assert!(shared.failed.load(Ordering::Acquire));
        STATE.with(|value| {
            *value.borrow_mut() = Some(State {
                shared: shared.clone(),
                mouse: MouseSession::default(),
            });
            let _borrowed = value.borrow_mut();
            assert_eq!(
                unsafe {
                    callback(
                        HC_ACTION as i32,
                        WM_MBUTTONDOWN as _,
                        &native as *const _ as _,
                    )
                },
                1
            );
        });
        STATE.with(|value| value.borrow_mut().take());
        SHARED.with(|value| value.borrow_mut().take());
    }

    #[test]
    fn callback_blocks_buttons_and_preserves_release_after_unlock() {
        let shared = Arc::new(Shared::default());
        shared.locked.store(true, Ordering::Release);
        STATE.with(|value| {
            *value.borrow_mut() = Some(State {
                shared: shared.clone(),
                mouse: MouseSession::default(),
            })
        });
        SHARED.with(|value| *value.borrow_mut() = Some(shared.clone()));
        let native = MSLLHOOKSTRUCT {
            flags: LLMHF_INJECTED,
            ..Default::default()
        };
        for message in [WM_MBUTTONDOWN, WM_MBUTTONDBLCLK] {
            assert_eq!(
                unsafe { callback(HC_ACTION as i32, message as _, &native as *const _ as _) },
                1
            );
        }
        shared.locked.store(false, Ordering::Release);
        assert_eq!(
            unsafe {
                callback(
                    HC_ACTION as i32,
                    WM_MBUTTONUP as _,
                    &native as *const _ as _,
                )
            },
            1
        );
        assert_eq!(shared.synthetic.load(Ordering::Acquire), 3);
        assert_eq!(shared.blocked.load(Ordering::Acquire), 1);
        assert!(!shared.failed.load(Ordering::Acquire));
        STATE.with(|value| value.borrow_mut().take());
        SHARED.with(|value| value.borrow_mut().take());
    }

    #[test]
    fn exact_tagged_motion_probe_is_consumed_without_counting_synthetic_input() {
        let shared = Arc::new(Shared {
            marker: 12345,
            ..Shared::default()
        });
        STATE.with(|value| {
            *value.borrow_mut() = Some(State {
                shared: shared.clone(),
                mouse: MouseSession::default(),
            })
        });
        SHARED.with(|value| *value.borrow_mut() = Some(shared.clone()));
        let mut native = MSLLHOOKSTRUCT {
            flags: LLMHF_INJECTED,
            dwExtraInfo: shared.marker,
            ..Default::default()
        };
        for data in [0, 1, 0x0001_0000, u32::MAX] {
            native.mouseData = data;
            shared.probe_seen.store(false, Ordering::Release);
            assert_eq!(
                unsafe {
                    callback(
                        HC_ACTION as i32,
                        WM_MOUSEMOVE as _,
                        &native as *const _ as _,
                    )
                },
                1
            );
            assert!(shared.probe_seen.load(Ordering::Acquire));
            assert_eq!(shared.synthetic.load(Ordering::Acquire), 0);
        }
        shared.probe_seen.store(false, Ordering::Release);
        shared.locked.store(true, Ordering::Release);
        assert_eq!(
            unsafe {
                callback(
                    HC_ACTION as i32,
                    WM_MBUTTONDOWN as _,
                    &native as *const _ as _,
                )
            },
            1
        );
        assert!(!shared.probe_seen.load(Ordering::Acquire));
        assert_eq!(shared.synthetic.load(Ordering::Acquire), 1);
        native.dwExtraInfo = 9;
        let _ = unsafe {
            callback(
                HC_ACTION as i32,
                WM_MOUSEMOVE as _,
                &native as *const _ as _,
            )
        };
        assert!(!shared.probe_seen.load(Ordering::Acquire));
        assert_eq!(shared.synthetic.load(Ordering::Acquire), 2);
        native.dwExtraInfo = shared.marker;
        native.flags = 0;
        let _ = unsafe {
            callback(
                HC_ACTION as i32,
                WM_MOUSEMOVE as _,
                &native as *const _ as _,
            )
        };
        assert!(!shared.probe_seen.load(Ordering::Acquire));
        assert_eq!(shared.synthetic.load(Ordering::Acquire), 2);
        let input = probe_input(shared.marker);
        assert_eq!(input.r#type, INPUT_MOUSE);
        let mouse = unsafe { input.Anonymous.mi };
        assert_eq!(
            (
                mouse.dx,
                mouse.dy,
                mouse.mouseData,
                mouse.dwFlags,
                mouse.dwExtraInfo
            ),
            (
                1,
                0,
                0,
                MOUSEEVENTF_MOVE | MOUSEEVENTF_MOVE_NOCOALESCE,
                shared.marker
            )
        );
        STATE.with(|value| value.borrow_mut().take());
        SHARED.with(|value| value.borrow_mut().take());
    }
}
