use fp_lockdown::ports::LockSurface;
use std::sync::Mutex;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::*;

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
