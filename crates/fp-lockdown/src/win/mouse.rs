//! Session-wide low-level mouse hook (C# `MouseHook`, `WH_MOUSE_LL`).
//!
//! Swallows only the middle and side (X1/X2) buttons; otherwise its job is to count injected
//! mouse events (`LLMHF_INJECTED`), which remote-control tools and scripts post. The callback
//! does no allocation and never blocks. Advisory: a refused mouse hook does not fail the lock.

use crate::ports::{MouseFactory, MousePort};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::Duration;
use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, HC_ACTION, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, PeekMessageW,
    PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WH_MOUSE_LL, WM_MBUTTONDBLCLK,
    WM_MBUTTONDOWN, WM_MBUTTONUP, WM_QUIT, WM_XBUTTONDBLCLK, WM_XBUTTONDOWN, WM_XBUTTONUP,
};

const LLMHF_INJECTED: u32 = 0x01;
const START_TIMEOUT: Duration = Duration::from_secs(3);
const STOP_TIMEOUT: Duration = Duration::from_secs(2);

// The hook procedure is a free function, so its counters are process-wide. Only one hook may
// run at a time (`ACTIVE`).
static ACTIVE: AtomicBool = AtomicBool::new(false);
static SYNTHETIC: AtomicU64 = AtomicU64::new(0);
static BLOCKED: AtomicU64 = AtomicU64::new(0);

unsafe extern "system" fn callback(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lparam != 0 {
        let info = unsafe { &*(lparam as *const MSLLHOOKSTRUCT) };
        if info.flags & LLMHF_INJECTED != 0 {
            SYNTHETIC.fetch_add(1, Ordering::Relaxed);
        }
        match wparam as u32 {
            WM_XBUTTONDOWN | WM_MBUTTONDOWN => {
                BLOCKED.fetch_add(1, Ordering::Relaxed);
                return 1;
            }
            WM_XBUTTONUP | WM_XBUTTONDBLCLK | WM_MBUTTONUP | WM_MBUTTONDBLCLK => return 1,
            _ => {}
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) }
}

/// A running mouse hook. Stops (and joins) on drop.
pub struct MouseHook {
    thread_id: AtomicU32,
    running: std::sync::Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    done: Option<mpsc::Receiver<()>>,
}

impl MouseHook {
    /// Install the hook. `None` when another mouse hook of this process runs or Windows refuses.
    pub fn start() -> Option<Self> {
        if ACTIVE.swap(true, Ordering::AcqRel) {
            return None;
        }
        SYNTHETIC.store(0, Ordering::Relaxed);
        BLOCKED.store(0, Ordering::Relaxed);
        let running = std::sync::Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Option<u32>>(1);
        let (done_tx, done_rx) = mpsc::sync_channel::<()>(1);
        let flag = running.clone();
        let spawned = thread::Builder::new()
            .name("FairPlay mouse".into())
            .spawn(move || {
                let mut message = MSG::default();
                unsafe {
                    // Create the thread's message queue before anyone posts to it.
                    PeekMessageW(&mut message, null_mut(), 0, 0, PM_NOREMOVE);
                }
                let module = unsafe { GetModuleHandleW(std::ptr::null()) };
                let hook = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(callback), module, 0) };
                if hook.is_null() {
                    let _ = ready_tx.send(None);
                    let _ = done_tx.send(());
                    return;
                }
                flag.store(true, Ordering::Release);
                let _ = ready_tx.send(Some(unsafe { GetCurrentThreadId() }));
                loop {
                    let got = unsafe { GetMessageW(&mut message, null_mut(), 0, 0) };
                    if got <= 0 || message.message == WM_QUIT {
                        break;
                    }
                }
                flag.store(false, Ordering::Release);
                unsafe {
                    UnhookWindowsHookEx(hook);
                }
                let _ = done_tx.send(());
            });
        let Ok(handle) = spawned else {
            ACTIVE.store(false, Ordering::Release);
            return None;
        };
        let mut hook = Self {
            thread_id: AtomicU32::new(0),
            running,
            thread: Some(handle),
            done: Some(done_rx),
        };
        match ready_rx.recv_timeout(START_TIMEOUT) {
            Ok(Some(id)) => {
                hook.thread_id.store(id, Ordering::Release);
                Some(hook)
            }
            _ => {
                hook.shutdown();
                None
            }
        }
    }

    pub fn is_healthy(&self) -> bool {
        self.running.load(Ordering::Acquire)
            && self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }

    /// Injected mouse events seen since the hook started.
    pub fn synthetic_mouse_count(&self) -> u64 {
        SYNTHETIC.load(Ordering::Relaxed)
    }

    /// Middle/side button presses swallowed since the hook started.
    pub fn blocked_button_count(&self) -> u64 {
        BLOCKED.load(Ordering::Relaxed)
    }

    fn shutdown(&mut self) {
        let Some(thread) = self.thread.take() else {
            return;
        };
        self.running.store(false, Ordering::Release);
        let id = self.thread_id.load(Ordering::Acquire);
        if id != 0 {
            unsafe {
                PostThreadMessageW(id, WM_QUIT, 0, 0);
            }
        }
        let confirmed = self
            .done
            .take()
            .is_some_and(|done| done.recv_timeout(STOP_TIMEOUT).is_ok());
        if confirmed {
            let _ = thread.join();
            ACTIVE.store(false, Ordering::Release);
        }
        // An unconfirmed worker keeps the process-wide `ACTIVE` flag: a new hook must not start
        // while the old one may still be installed.
    }

    pub fn stop(&mut self) {
        self.shutdown();
    }
}

impl Drop for MouseHook {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl MousePort for MouseHook {
    fn synthetic_count(&self) -> u64 {
        self.synthetic_mouse_count()
    }

    fn stop(&mut self) {
        self.shutdown();
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct WindowsMouseFactory;

impl MouseFactory for WindowsMouseFactory {
    fn start(&self) -> Option<Box<dyn MousePort>> {
        MouseHook::start().map(|hook| Box::new(hook) as Box<dyn MousePort>)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_starts_and_stops_cleanly_and_is_exclusive() {
        // A runner without an interactive desktop may refuse the hook; then nothing is left.
        let Some(mut hook) = MouseHook::start() else {
            assert!(!ACTIVE.load(Ordering::Acquire));
            return;
        };
        assert!(hook.is_healthy());
        assert!(MouseHook::start().is_none(), "second hook must be refused");
        hook.stop();
        assert!(!hook.is_healthy());
        assert!(!ACTIVE.load(Ordering::Acquire));
        hook.stop(); // idempotent
        let again = MouseHook::start();
        drop(again);
        assert!(!ACTIVE.load(Ordering::Acquire));
    }
}
