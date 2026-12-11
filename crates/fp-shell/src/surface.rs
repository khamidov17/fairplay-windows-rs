use fp_lockdown::ports::LockSurface;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Where the UI thread's periodic tick is (0 = outside it); read by [`spawn_ui_probe`] when the thread stops answering.
static UI_STAGE: AtomicU32 = AtomicU32::new(0);

pub fn stage(value: u32) {
    UI_STAGE.store(value, Ordering::Relaxed);
}

/// Development builds only: a thread that asks the window to answer a no-op message every 2 s and writes to the
/// diagnostic log when the UI thread does not, and when it recovers. Cross-thread window calls (the lock's
/// `enter_locked_mode`) wait for the UI thread, so a stuck UI thread shows up here before anything else.
pub fn spawn_ui_probe(hwnd: isize) {
    let _ = std::thread::Builder::new()
        .name("FairPlay ui probe".into())
        .spawn(move || {
            let mut stuck_since: Option<Instant> = None;
            loop {
                std::thread::sleep(Duration::from_secs(2));
                let mut result = 0usize;
                let answered = unsafe {
                    SendMessageTimeoutW(
                        HWND(hwnd as *mut _),
                        WM_NULL,
                        WPARAM(0),
                        LPARAM(0),
                        SMTO_BLOCK | SMTO_ABORTIFHUNG,
                        1500,
                        Some(&mut result),
                    )
                }
                .0 != 0;
                match (answered, stuck_since) {
                    (false, None) => {
                        stuck_since = Some(Instant::now());
                        crate::diagnostics::write(
                            "shell",
                            &format!(
                                "ui thread did not answer within 1.5 s (tick stage {})",
                                UI_STAGE.load(Ordering::Relaxed)
                            ),
                        );
                    }
                    (false, Some(since)) if since.elapsed().as_secs().is_multiple_of(10) => {
                        crate::diagnostics::write(
                            "shell",
                            &format!(
                                "ui thread still not answering after {} s (tick stage {})",
                                since.elapsed().as_secs(),
                                UI_STAGE.load(Ordering::Relaxed)
                            ),
                        );
                    }
                    (true, Some(since)) => {
                        stuck_since = None;
                        crate::diagnostics::write(
                            "shell",
                            &format!(
                                "ui thread answers again after {} s",
                                since.elapsed().as_secs()
                            ),
                        );
                    }
                    _ => {}
                }
            }
        });
}

pub struct NativeSurface {
    hwnd: isize,
    saved: Mutex<Option<(isize, WINDOWPLACEMENT)>>,
    blocking: Mutex<Option<String>>,
}

impl NativeSurface {
    pub fn new(hwnd: HWND) -> Self {
        Self {
            hwnd: hwnd.0 as isize,
            saved: Mutex::new(None),
            blocking: Mutex::new(None),
        }
    }

    pub fn blocking(&self) -> Option<String> {
        self.blocking
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn locked(&self) -> bool {
        self.saved
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }
}

impl LockSurface for NativeSurface {
    fn window_handle(&self) -> isize {
        self.hwnd
    }

    fn enter_locked_mode(&self) {
        let hwnd = HWND(self.hwnd as *mut _);
        let mut saved = self.saved.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            if saved.is_none() {
                let mut placement = WINDOWPLACEMENT {
                    length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                    ..Default::default()
                };
                if GetWindowPlacement(hwnd, &mut placement).is_err() {
                    return;
                }
                *saved = Some((GetWindowLongPtrW(hwnd, GWL_STYLE), placement));
            }
            SetWindowLongPtrW(
                hwnd,
                GWL_STYLE,
                (WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN).0 as isize,
            );
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
                SWP_FRAMECHANGED | SWP_SHOWWINDOW | SWP_ASYNCWINDOWPOS,
            );
        }
    }

    fn exit_locked_mode(&self) {
        let hwnd = HWND(self.hwnd as *mut _);
        let mut saved = self.saved.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((style, placement)) = saved.take() {
            unsafe {
                SetWindowLongPtrW(hwnd, GWL_STYLE, style);
                let _ = SetWindowPlacement(hwnd, &placement);
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_NOTOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_FRAMECHANGED | SWP_ASYNCWINDOWPOS,
                );
            }
        }
    }

    fn show_blocking(&self, reason: &str, _can_close: bool) {
        *self.blocking.lock().unwrap_or_else(|e| e.into_inner()) = Some(reason.into());
    }

    fn hide_blocking(&self) {
        *self.blocking.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}
