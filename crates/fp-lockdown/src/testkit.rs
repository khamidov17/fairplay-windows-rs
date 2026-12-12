//! Fakes shared by the portable tests.

use crate::ports::{
    ClipboardHost, Clock, DesktopHost, ForegroundInfo, Hwnd, ProcessEntry, ProcessHost, WindowEntry,
};
use fp_core::screen::Rect;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

#[derive(Clone, Debug)]
pub struct FakeWindow {
    pub entry: WindowEntry,
    pub app_window: bool,
    /// `hide` does nothing (an elevated window under UIPI).
    pub unhideable: bool,
}

#[derive(Default)]
pub struct DesktopState {
    pub windows: Vec<FakeWindow>,
    pub refuse_show: bool,
    pub taskbars: Vec<(Hwnd, bool)>,
    pub foreground: Option<ForegroundInfo>,
    pub force_ok: bool,
    pub cover: Rect,
    pub own_rect: Option<Rect>,
    pub placed: Vec<(Hwnd, Rect)>,
    pub calls: Vec<String>,
    pub escapes: u64,
    pub vdm: Option<i32>,
}

#[derive(Default)]
pub struct FakeDesktop {
    pub state: Mutex<DesktopState>,
}

impl FakeDesktop {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with<R>(&self, f: impl FnOnce(&mut DesktopState) -> R) -> R {
        f(&mut self.state.lock().unwrap())
    }

    pub fn add_window(&self, hwnd: Hwnd, pid: u32, class: &str, app_window: bool) {
        self.with(|s| {
            s.windows.push(FakeWindow {
                entry: WindowEntry {
                    hwnd,
                    pid,
                    class: class.into(),
                    visible: true,
                    has_area: true,
                },
                app_window,
                unhideable: false,
            });
        });
    }

    pub fn visible(&self, hwnd: Hwnd) -> bool {
        self.with(|s| {
            s.taskbars
                .iter()
                .find(|t| t.0 == hwnd)
                .map(|t| t.1)
                .unwrap_or_else(|| {
                    s.windows
                        .iter()
                        .find(|w| w.entry.hwnd == hwnd)
                        .is_some_and(|w| w.entry.visible)
                })
        })
    }

    pub fn calls(&self) -> Vec<String> {
        self.with(|s| s.calls.clone())
    }
}

impl DesktopHost for FakeDesktop {
    fn top_level_windows(&self) -> Vec<WindowEntry> {
        self.with(|s| s.windows.iter().map(|w| w.entry.clone()).collect())
    }
    fn app_window_pids(&self) -> BTreeSet<u32> {
        self.with(|s| {
            s.windows
                .iter()
                .filter(|w| w.app_window && w.entry.visible)
                .map(|w| w.entry.pid)
                .collect()
        })
    }
    fn app_windows_of(&self, pid: u32, include_hidden: bool) -> Vec<Hwnd> {
        self.with(|s| {
            s.windows
                .iter()
                .filter(|w| {
                    w.entry.pid == pid && (w.entry.visible || include_hidden) && w.app_window
                })
                .map(|w| w.entry.hwnd)
                .collect()
        })
    }
    fn is_app_window(&self, hwnd: Hwnd) -> bool {
        self.with(|s| {
            s.windows
                .iter()
                .any(|w| w.entry.hwnd == hwnd && w.app_window && w.entry.visible)
        })
    }
    fn is_window(&self, hwnd: Hwnd) -> bool {
        self.with(|s| s.windows.iter().any(|w| w.entry.hwnd == hwnd))
    }
    fn is_visible(&self, hwnd: Hwnd) -> bool {
        self.visible(hwnd)
    }
    fn hide(&self, hwnd: Hwnd) {
        self.with(|s| {
            s.calls.push(format!("hide {hwnd}"));
            if let Some(w) = s.windows.iter_mut().find(|w| w.entry.hwnd == hwnd)
                && !w.unhideable
            {
                w.entry.visible = false;
            }
            if let Some(t) = s.taskbars.iter_mut().find(|t| t.0 == hwnd) {
                t.1 = false;
            }
        });
    }
    fn show_no_activate(&self, hwnd: Hwnd) {
        self.with(|s| {
            s.calls.push(format!("shown_na {hwnd}"));
            if s.refuse_show {
                return;
            }
            if let Some(w) = s.windows.iter_mut().find(|w| w.entry.hwnd == hwnd) {
                w.entry.visible = true;
            }
        });
    }
    fn show(&self, hwnd: Hwnd) {
        self.with(|s| {
            s.calls.push(format!("show {hwnd}"));
            if s.refuse_show {
                return;
            }
            if let Some(t) = s.taskbars.iter_mut().find(|t| t.0 == hwnd) {
                t.1 = true;
            }
        });
    }
    fn post_close(&self, hwnd: Hwnd) {
        self.with(|s| s.calls.push(format!("close {hwnd}")));
    }
    fn taskbar_windows(&self) -> Vec<Hwnd> {
        self.with(|s| s.taskbars.iter().map(|t| t.0).collect())
    }
    fn foreground(&self) -> Option<ForegroundInfo> {
        self.with(|s| s.foreground.clone())
    }
    fn force_foreground(&self, hwnd: Hwnd) -> bool {
        self.with(|s| {
            s.calls.push(format!("force {hwnd}"));
            if s.force_ok {
                s.foreground = Some(ForegroundInfo {
                    hwnd,
                    pid: 1,
                    class: "Own".into(),
                });
            }
            s.force_ok
        })
    }
    fn restore(&self, hwnd: Hwnd) {
        self.with(|s| s.calls.push(format!("restore {hwnd}")));
    }
    fn cover_target(&self, _hwnd: Hwnd) -> Rect {
        self.with(|s| s.cover)
    }
    fn window_rect(&self, _hwnd: Hwnd) -> Option<Rect> {
        self.with(|s| s.own_rect)
    }
    fn place_topmost(&self, hwnd: Hwnd, rect: Rect) -> bool {
        self.with(|s| {
            s.placed.push((hwnd, rect));
            s.own_rect = Some(rect);
            true
        })
    }
    fn follow_current_virtual_desktop(&self, _hwnd: Hwnd) -> Option<i32> {
        self.with(|s| s.vdm.take())
    }
    fn send_self_escape(&self) -> u64 {
        self.with(|s| {
            s.escapes += 1;
            1
        })
    }
}

#[derive(Default)]
pub struct FakeProcesses {
    pub list: Mutex<Vec<ProcessEntry>>,
    pub asked: Mutex<Vec<u32>>,
    pub killed: Mutex<Vec<u32>>,
    /// pids that survive `terminate`.
    pub unkillable: Mutex<BTreeSet<u32>>,
    /// pids that exit as soon as they are asked to close.
    pub exit_on_close: Mutex<BTreeSet<u32>>,
}

pub fn entry(pid: u32, parent: u32, image: &str, start: u64) -> ProcessEntry {
    ProcessEntry {
        pid,
        parent_pid: parent,
        image_name: image.into(),
        name: image.trim_end_matches(".exe").into(),
        start_ticks: start,
        session_id: Some(1),
        original_name: None,
        description: None,
        product: None,
        evidence: Default::default(),
    }
}

/// An entry whose image is proven: a Microsoft-signed file in a system folder.
pub fn system_entry(pid: u32, parent: u32, image: &str, start: u64) -> ProcessEntry {
    let mut e = entry(pid, parent, image, start);
    e.evidence = fp_core::process_trust::Evidence {
        class: fp_core::process_trust::ImageClass::System,
        microsoft_signed: true,
    };
    e
}

/// An entry that looks like the WebView2 runtime (signed, in the runtime folder).
pub fn webview_entry(pid: u32, parent: u32, start: u64) -> ProcessEntry {
    let mut e = entry(pid, parent, "msedgewebview2.exe", start);
    e.evidence = fp_core::process_trust::Evidence {
        class: fp_core::process_trust::ImageClass::WebView2Runtime,
        microsoft_signed: true,
    };
    e
}

impl FakeProcesses {
    pub fn add(&self, e: ProcessEntry) {
        self.list.lock().unwrap().push(e);
    }
    pub fn killed(&self) -> Vec<u32> {
        self.killed.lock().unwrap().clone()
    }
    pub fn asked(&self) -> Vec<u32> {
        self.asked.lock().unwrap().clone()
    }
    pub fn remove(&self, pid: u32) {
        self.list.lock().unwrap().retain(|e| e.pid != pid);
    }
}

impl ProcessHost for FakeProcesses {
    fn my_pid(&self) -> u32 {
        1
    }
    fn my_session(&self) -> Option<u32> {
        Some(1)
    }
    fn processes(&self) -> Vec<ProcessEntry> {
        self.list.lock().unwrap().clone()
    }
    fn start_ticks(&self, pid: u32) -> u64 {
        self.list
            .lock()
            .unwrap()
            .iter()
            .find(|e| e.pid == pid)
            .map_or(0, |e| e.start_ticks)
    }
    fn is_running(&self, pid: u32, start_ticks: u64) -> bool {
        self.list
            .lock()
            .unwrap()
            .iter()
            .any(|e| e.pid == pid && e.start_ticks == start_ticks)
    }
    fn ask_to_close(&self, pid: u32, _start_ticks: u64) {
        self.asked.lock().unwrap().push(pid);
        if self.exit_on_close.lock().unwrap().contains(&pid) {
            self.remove(pid);
        }
    }
    fn terminate(&self, pid: u32, _start_ticks: u64) -> bool {
        if self.unkillable.lock().unwrap().contains(&pid) {
            return false;
        }
        self.killed.lock().unwrap().push(pid);
        self.remove(pid);
        true
    }
}

#[derive(Default)]
pub struct FakeClock(pub AtomicU64);

impl FakeClock {
    pub fn advance(&self, ms: u64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
}

impl Clock for FakeClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

#[derive(Default)]
pub struct FakeClipboard {
    pub seq: AtomicU32,
    pub empty_ok: Mutex<bool>,
    pub empties: AtomicU32,
}

impl FakeClipboard {
    pub fn new() -> Self {
        let c = Self::default();
        *c.empty_ok.lock().unwrap() = true;
        c
    }
}

impl ClipboardHost for FakeClipboard {
    fn sequence(&self) -> Result<u32, fp_core::clipboard::ClipboardError> {
        Ok(self.seq.load(Ordering::SeqCst))
    }
    fn clear_and_sequence(&self) -> Result<u32, fp_core::clipboard::ClipboardError> {
        self.empties.fetch_add(1, Ordering::SeqCst);
        if *self.empty_ok.lock().unwrap() {
            Ok(self.seq.fetch_add(1, Ordering::SeqCst) + 1)
        } else {
            Err(fp_core::clipboard::ClipboardError::Unavailable)
        }
    }
}

/// Collects `(type, detail)` events.
#[derive(Default)]
pub struct Events(pub Mutex<Vec<(String, String)>>);

impl Events {
    pub fn sink(self: &std::sync::Arc<Self>) -> crate::events::EventSink {
        let me = self.clone();
        std::sync::Arc::new(move |t, d| me.0.lock().unwrap().push((t.into(), d.into())))
    }
    pub fn all(&self) -> Vec<(String, String)> {
        self.0.lock().unwrap().clone()
    }
    pub fn of(&self, kind: &str) -> Vec<String> {
        self.all()
            .into_iter()
            .filter(|(t, _)| t == kind)
            .map(|(_, d)| d)
            .collect()
    }
}

pub fn temp_dir(name: &str) -> std::path::PathBuf {
    // A per-process counter, not only the clock: tests start in parallel threads and two of them with the same
    // name must never share a journal directory.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "fp-lockdown-{name}-{}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[allow(dead_code)]
pub type Map = BTreeMap<String, String>;

/// A stand-in for `fp_core::process_policy`: `anydesk`/`teamviewer` are denied, `explorer` and
/// `fairplay` are always kept, a windowless process is kept, a teacher-allowed one is kept, the
/// rest is closed.
#[derive(Default)]
pub struct FakeRules;

impl crate::ports::ProcessRules for FakeRules {
    fn decide(
        &self,
        name: &str,
        original: Option<&str>,
        has_window: bool,
        teacher_allowed: &[String],
        extra_keep: &[String],
        identity: fp_core::process_trust::Identity,
    ) -> fp_core::process_consent::AppAction {
        use fp_core::process_consent::AppAction;
        let name = name.to_lowercase();
        if self.is_denied(&name) || original.is_some_and(|o| self.is_denied(o)) {
            return AppAction::Kill;
        }
        if matches!(name.as_str(), "explorer" | "fairplay")
            || extra_keep.iter().any(|k| k.eq_ignore_ascii_case(&name))
        {
            return AppAction::Keep;
        }
        if teacher_allowed
            .iter()
            .any(|k| k.eq_ignore_ascii_case(&name))
        {
            return AppAction::Keep;
        }
        if !has_window {
            return if identity.newcomer && !identity.trust.is_verified() {
                AppAction::Close
            } else {
                AppAction::Keep
            };
        }
        AppAction::Close
    }
    fn is_denied(&self, name: &str) -> bool {
        matches!(name.to_lowercase().as_str(), "anydesk" | "teamviewer")
    }
    fn friendly_name(
        &self,
        process: &str,
        description: Option<&str>,
        _product: Option<&str>,
    ) -> String {
        description.unwrap_or(process).to_owned()
    }
}

/// A rectangle for a test; the numbers are always valid.
pub fn rect(left: i32, top: i32, width: i32, height: i32) -> Rect {
    Rect::new(left, top, width, height).expect("valid test rectangle")
}
