//! Win32 half of Win+Space input-language switching (C# `InputLanguage`).
//!
//! Posts `WM_INPUTLANGCHANGEREQUEST` with an explicit HKL to the window holding the keyboard
//! focus (the exam page's input window, owned by the WebView2 process) and to its top-level
//! ancestor, then ~300 ms later logs whether the focus thread really took it. Nothing here
//! touches the calling thread's own input language, and `PostMessage` is safe from any thread.

use crate::input_language::{
    GA_ROOT, INPUTLANGCHANGE_SYSCHARSET, NO_FOCUS, ONLY_ONE, POST_FAILED, VERIFY_DELAY_MS,
    WM_INPUTLANGCHANGEREQUEST, choose_next, switch_text, verify_text,
};
use crate::ports::InputLanguageHost;
use std::sync::Arc;
use std::time::Duration;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyboardLayout, GetKeyboardLayoutList};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GUITHREADINFO, GetAncestor, GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId,
    PostMessageW,
};

/// Logs one line under the "input" category.
pub type LogFn = Arc<dyn Fn(&str) + Send + Sync>;

pub struct WindowsInputLanguage {
    log: LogFn,
}

impl WindowsInputLanguage {
    pub fn new(log: impl Fn(&str) + Send + Sync + 'static) -> Self {
        Self { log: Arc::new(log) }
    }
}

/// The window with the keyboard focus, else the active one, else the foreground window.
fn focus_window() -> HWND {
    let mut info: GUITHREADINFO = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
    if unsafe { GetGUIThreadInfo(0, &mut info) } != 0 {
        if !info.hwndFocus.is_null() {
            return info.hwndFocus;
        }
        if !info.hwndActive.is_null() {
            return info.hwndActive;
        }
    }
    unsafe { GetForegroundWindow() }
}

fn installed_layouts() -> Vec<isize> {
    let count = unsafe { GetKeyboardLayoutList(0, std::ptr::null_mut()) };
    let Ok(len) = usize::try_from(count) else {
        return Vec::new();
    };
    if len == 0 {
        return Vec::new();
    }
    let mut list = vec![std::ptr::null_mut(); len];
    let filled = unsafe { GetKeyboardLayoutList(count, list.as_mut_ptr()) };
    list.truncate(usize::try_from(filled).unwrap_or(0));
    list.into_iter().map(|h| h as isize).collect()
}

impl InputLanguageHost for WindowsInputLanguage {
    fn switch(&self, forward: bool) -> String {
        let target = focus_window();
        if target.is_null() {
            return NO_FOCUS.to_owned();
        }
        let list = installed_layouts();
        if list.len() < 2 {
            return ONLY_ONE.to_owned();
        }
        let mut pid = 0u32;
        let thread = unsafe { GetWindowThreadProcessId(target, &mut pid) };
        let current = unsafe { GetKeyboardLayout(thread) } as isize;
        let Some(index) = choose_next(&list, current, forward) else {
            return ONLY_ONE.to_owned();
        };
        let hkl = list[index];

        let mut posted = unsafe {
            PostMessageW(
                target,
                WM_INPUTLANGCHANGEREQUEST,
                INPUTLANGCHANGE_SYSCHARSET as usize,
                hkl,
            )
        } != 0;
        let root = unsafe { GetAncestor(target, GA_ROOT) };
        if !root.is_null() && root != target {
            posted |= unsafe {
                PostMessageW(
                    root,
                    WM_INPUTLANGCHANGEREQUEST,
                    INPUTLANGCHANGE_SYSCHARSET as usize,
                    hkl,
                )
            } != 0;
        }
        if !posted {
            return POST_FAILED.to_owned();
        }

        let own_pid = std::process::id();
        let log = self.log.clone();
        // Short-lived verifier: logs only, never touches this thread's own input language.
        let _ = std::thread::Builder::new()
            .name("FairPlay input verify".into())
            .spawn(move || {
                std::thread::sleep(Duration::from_millis(VERIFY_DELAY_MS));
                let now = unsafe { GetKeyboardLayout(thread) } as isize;
                log(&verify_text(now, hkl, pid, own_pid));
            });
        switch_text(current, hkl, index, list.len(), pid, own_pid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn switching_never_panics_and_returns_a_known_text() {
        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let sink = lines.clone();
        let host = WindowsInputLanguage::new(move |l| sink.lock().unwrap().push(l.to_owned()));
        let text = host.switch(true);
        assert!(
            [NO_FOCUS, ONLY_ONE, POST_FAILED].contains(&text.as_str()) || text.contains(" -> "),
            "{text}"
        );
    }

    #[test]
    fn layout_list_is_consistent() {
        let list = installed_layouts();
        assert!(list.len() < 1000);
    }
}
