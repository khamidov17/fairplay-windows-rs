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
/// The probe's own file next to the diagnostic log (plain appends, no flush): when the disk stalls, the
/// diagnostic log's writer waits on it for every line and goes silent, and this file shows whether the process
/// itself kept running.
fn probe_file(line: &str) {
    use std::io::Write;
    static PATH: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    let path = PATH.get_or_init(|| {
        fp_app::win::data_dir()
            .ok()
            .map(|dir| dir.join("logs").join("ui-probe.log"))
    });
    if let Some(path) = path
        && let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
    {
        let _ = writeln!(
            file,
            "{} {line}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0)
        );
    }
}

pub fn spawn_ui_probe(hwnd: isize) {
    let ui_thread = unsafe { windows::Win32::System::Threading::GetCurrentThreadId() };
    let _ = std::thread::Builder::new()
        .name("FairPlay ui probe".into())
        .spawn(move || {
            let mut stuck_since: Option<Instant> = None;
            let mut destroyed_logged = false;
            let mut gone_since: Option<Instant> = None;
            let mut last_gone_stack: Option<Instant> = None;
            let mut last_stack: Option<Instant> = None;
            loop {
                std::thread::sleep(Duration::from_secs(2));
                // A destroyed window answers nothing and never will: the app is shutting down (its message loop
                // has ended and it waits for the browser), which is not a stuck UI thread.
                if !unsafe { IsWindow(Some(HWND(hwnd as *mut _))) }.as_bool() {
                    let since = *gone_since.get_or_insert_with(Instant::now);
                    probe_file(&format!(
                        "window gone for {} ms",
                        since.elapsed().as_millis()
                    ));
                    // The app is waiting for its browser: say what its main thread is doing.
                    if since.elapsed().as_secs() >= 6
                        && last_gone_stack.is_none_or(|at| at.elapsed().as_secs() >= 10)
                    {
                        last_gone_stack = Some(Instant::now());
                        probe_file(&crate::stack_dump::thread_stack(ui_thread));
                    }
                    if !destroyed_logged {
                        destroyed_logged = true;
                        crate::diagnostics::write(
                            "shell",
                            "ui window is destroyed; the app is waiting for its browser to shut down",
                        );
                    }
                    continue;
                }
                let mut result = 0usize;
                probe_file("tick");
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
                    (false, Some(since)) => {
                        let seconds = since.elapsed().as_secs();
                        if seconds.is_multiple_of(10) {
                            crate::diagnostics::write(
                                "shell",
                                &format!(
                                    "ui thread still not answering after {} s (tick stage {})",
                                    seconds,
                                    UI_STAGE.load(Ordering::Relaxed)
                                ),
                            );
                        }
                        if seconds >= 3 && last_stack.is_none_or(|at| at.elapsed().as_secs() >= 8) {
                            last_stack = Some(Instant::now());
                            let thread = unsafe {
                                GetWindowThreadProcessId(HWND(hwnd as *mut _), None)
                            };
                            let stack = crate::stack_dump::thread_stack(thread);
                            probe_file(&format!("ui thread stuck for {seconds} s: {stack}"));
                            crate::diagnostics::write(
                                "shell",
                                &format!("ui thread stuck for {seconds} s: {stack}"),
                            );
                        }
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

/// Posted to the main window: apply (wparam 1) or undo (wparam 0) the locked window mode on the UI thread.
pub const WM_LOCK_SURFACE: u32 = WM_APP + 60;

pub struct NativeSurface {
    hwnd: isize,
    locked_flag: std::sync::atomic::AtomicBool,
    saved: Mutex<Option<(isize, WINDOWPLACEMENT)>>,
    blocking: Mutex<Option<String>>,
}

impl NativeSurface {
    pub fn new(hwnd: HWND) -> Self {
        Self {
            hwnd: hwnd.0 as isize,
            locked_flag: std::sync::atomic::AtomicBool::new(false),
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
        self.locked_flag.load(Ordering::SeqCst)
    }

    /// Runs on the UI thread when [`WM_LOCK_SURFACE`] arrives.
    pub fn apply(&self, enter: bool) {
        if enter {
            self.apply_enter();
        } else {
            self.apply_exit();
        }
    }

    fn post(&self, enter: bool) {
        self.locked_flag.store(enter, Ordering::SeqCst);
        unsafe {
            let _ = PostMessageW(
                Some(HWND(self.hwnd as *mut _)),
                WM_LOCK_SURFACE,
                WPARAM(enter as usize),
                LPARAM(0),
            );
        }
    }
}

impl LockSurface for NativeSurface {
    fn window_handle(&self) -> isize {
        self.hwnd
    }

    /// Posts to the UI thread and returns: the lock calls this while the application thread holds the
    /// application mutex, and the UI thread may be waiting for that mutex (page callbacks), so a window
    /// call that waits for the UI thread here deadlocks both.
    fn enter_locked_mode(&self) {
        self.post(true);
    }

    fn exit_locked_mode(&self) {
        self.post(false);
    }

    fn show_blocking(&self, reason: &str, _can_close: bool) {
        *self.blocking.lock().unwrap_or_else(|e| e.into_inner()) = Some(reason.into());
    }

    fn hide_blocking(&self) {
        *self.blocking.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

impl NativeSurface {
    fn apply_enter(&self) {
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

    fn apply_exit(&self) {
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
}
