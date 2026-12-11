//! The seams between the portable lockdown logic and the operating system.
//!
//! Every Win32 call lives behind one of these traits. The portable modules (`hider`,
//! `shell_guard`, `process_guard`, `foreground`, `clipboard`, `lockdown`, ...) only talk to the
//! traits, so their decisions are tested on any machine; `crate::win` provides the real
//! implementations. Two ports are meant to be backed by the existing `fp-core` / `fp-windows`
//! code (see `docs/claude-lockdown.md`): [`ProcessRules`] and [`SystemProbe`]. The decision of a
//! check cycle is `fp_core::checks::evaluate`, called directly.

use fp_core::clipboard::ClipboardError;
use fp_core::input_session::{HookPolicy, KeyboardEvent};
use fp_core::process_consent::AppAction;
use fp_core::process_trust::{self, Evidence, Identity, TreeNode, Trust};
use fp_core::screen::Rect;
use std::collections::{BTreeMap, BTreeSet};

/// A native window handle (`HWND` as an integer).
pub type Hwnd = isize;

/// One top-level window as seen by an enumeration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowEntry {
    pub hwnd: Hwnd,
    pub pid: u32,
    pub class: String,
    pub visible: bool,
    /// The window has a non-empty rectangle.
    pub has_area: bool,
}

/// The foreground window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForegroundInfo {
    pub hwnd: Hwnd,
    pub pid: u32,
    pub class: String,
}

/// Window, taskbar, foreground and geometry operations of the desktop the lock runs on.
///
/// Implementations must be callable from any thread and must never panic. Operations that can
/// fail return a value the caller checks; none of them blocks on the UI thread.
pub trait DesktopHost: Send + Sync {
    /// Every top-level window of the calling thread's desktop (visible or not).
    fn top_level_windows(&self) -> Vec<WindowEntry>;
    /// Pids owning an *app window* (what Alt+Tab roughly lists) on this desktop and, on the
    /// separate exam desktop, on the normal desktop too. A UWP frame window counts for the pid
    /// of its core window (see `fp_core::process_policy::window_owner_pids`).
    fn app_window_pids(&self) -> BTreeSet<u32>;

    /// Development diagnostics: how this host enumerates windows (desktop, access, counts). Empty by default.
    fn diagnose(&self) -> String {
        String::new()
    }
    /// The windows `WM_CLOSE` must go to for this process: its app windows on any desktop, or
    /// (when `include_hidden`) all its top-level unowned windows, plus UWP frames it owns.
    fn app_windows_of(&self, pid: u32, include_hidden: bool) -> Vec<Hwnd>;
    /// Is this window an *app window* (visible, unowned, not a tool window without a taskbar
    /// button, non-empty)?
    fn is_app_window(&self, hwnd: Hwnd) -> bool;

    fn is_window(&self, hwnd: Hwnd) -> bool;
    fn is_visible(&self, hwnd: Hwnd) -> bool;
    /// `SW_HIDE`.
    fn hide(&self, hwnd: Hwnd);
    /// `SW_SHOWNA`: show without activating.
    fn show_no_activate(&self, hwnd: Hwnd);
    /// `SW_SHOW`.
    fn show(&self, hwnd: Hwnd);
    /// Post `WM_CLOSE` (a polite close request) to the window.
    fn post_close(&self, hwnd: Hwnd);

    /// `Shell_TrayWnd` and `Shell_SecondaryTrayWnd` windows.
    fn taskbar_windows(&self) -> Vec<Hwnd>;

    fn foreground(&self) -> Option<ForegroundInfo>;
    /// Bring the window to the front using the foreground tricks (thread-input attach, topmost,
    /// `SwitchToThisWindow`). Returns true when it is the foreground window afterwards.
    fn force_foreground(&self, hwnd: Hwnd) -> bool;
    /// `SW_RESTORE`: from minimised or maximised to the normal place; nothing otherwise.
    fn restore(&self, hwnd: Hwnd);

    /// The rectangle the window must cover (virtual screen united with every monitor and the
    /// window's own monitor), in physical pixels.
    fn cover_target(&self, hwnd: Hwnd) -> Rect;
    fn window_rect(&self, hwnd: Hwnd) -> Option<Rect>;
    /// Place the window topmost in physical pixels without activating it.
    fn place_topmost(&self, hwnd: Hwnd, rect: Rect) -> bool;
    /// If the window is not on the current virtual desktop, move it to the desktop of the
    /// foreground window. `Some(hresult)` when a move was attempted. `None` when nothing to do
    /// or the virtual-desktop manager is not available (separate exam desktop).
    fn follow_current_virtual_desktop(&self, hwnd: Hwnd) -> Option<i32>;
    /// Inject Escape (press and release) that our own keyboard hook lets through. Used to close a
    /// shell overlay that came to the front. Returns how many key-down events were sent so the
    /// caller can discount them from the hook's injected-input counter.
    fn send_self_escape(&self) -> u64;
}

/// One running process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessEntry {
    pub pid: u32,
    pub parent_pid: u32,
    /// Executable file name, e.g. `explorer.exe`.
    pub image_name: String,
    /// Process name without extension, e.g. `explorer`.
    pub name: String,
    /// UTC ticks of the start time (the identity of the process together with the pid); 0 when
    /// it cannot be read.
    pub start_ticks: u64,
    pub session_id: Option<u32>,
    /// The executable's own `OriginalFilename` (or `InternalName`) without extension.
    pub original_name: Option<String>,
    pub description: Option<String>,
    pub product: Option<String>,
    /// What the operating system layer found out about the image (path class, Microsoft signature).
    /// Default: nothing proven.
    pub evidence: Evidence,
}

/// The identity of every listed process, by pid: system, WebView2 and FairPlay trust come only from
/// image evidence and the creation-time-checked process tree (`fp_core::process_trust`).
pub fn trust_of_processes(processes: &[ProcessEntry], me: u32) -> BTreeMap<u32, Trust> {
    let nodes: Vec<TreeNode> = processes
        .iter()
        .map(|p| TreeNode {
            pid: p.pid,
            parent_pid: p.parent_pid,
            start_ticks: p.start_ticks,
            evidence: p.evidence,
        })
        .collect();
    process_trust::resolve(&nodes, me)
}

/// Process enumeration and the polite/forced close operations.
pub trait ProcessHost: Send + Sync {
    fn my_pid(&self) -> u32;
    fn my_session(&self) -> Option<u32>;
    /// Every running process (the caller filters its own).
    fn processes(&self) -> Vec<ProcessEntry>;
    /// Start time of one process (for the window hider's polite gate); 0 when unreadable.
    fn start_ticks(&self, pid: u32) -> u64;
    /// Is the process with this exact identity (pid + start time) still running?
    fn is_running(&self, pid: u32, start_ticks: u64) -> bool;
    /// A normal close request: `WM_CLOSE` to its app windows (any desktop) and
    /// `CloseMainWindow`. Never forces anything.
    fn ask_to_close(&self, pid: u32, start_ticks: u64);
    /// Force-end the process. True when it is gone afterwards. Never called under the polite
    /// policy.
    fn terminate(&self, pid: u32, start_ticks: u64) -> bool;
}

/// The plain (policy only) decisions about a process. Backed by `fp_core::process_policy`.
pub trait ProcessRules: Send + Sync {
    /// `process_policy::decide`: Keep / Close / Kill for one process, before the polite gate.
    fn decide(
        &self,
        name: &str,
        original: Option<&str>,
        has_window: bool,
        teacher_allowed: &[String],
        extra_keep: &[String],
        identity: Identity,
    ) -> AppAction;
    /// Is this (original) name on a deny list?
    fn is_denied(&self, name: &str) -> bool;
    /// `process_policy::friendly_name`.
    fn friendly_name(
        &self,
        process: &str,
        description: Option<&str>,
        product: Option<&str>,
    ) -> String;
}

/// Monotonic millisecond clock (injected so grace periods are testable).
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> u64;
}

/// The system clock: milliseconds since the first call, never going backwards.
#[derive(Debug, Default)]
pub struct MonotonicClock;

impl Clock for MonotonicClock {
    fn now_ms(&self) -> u64 {
        use std::sync::OnceLock;
        use std::time::Instant;
        static START: OnceLock<Instant> = OnceLock::new();
        u64::try_from(START.get_or_init(Instant::now).elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

/// Displays as the checks see them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayFacts {
    pub count: u32,
    pub mirrored: bool,
    pub remote: bool,
}

/// One-off and per-cycle facts about the machine (`fp_windows::system_checks` plus the few
/// SEB-inspired lock-time checks). Unknown must be reported the safe way by the implementation
/// (a probe that fails reports the blocking value, never "fine").
pub trait SystemProbe: Send + Sync {
    /// `(is_virtual_machine, detail)`.
    fn virtual_machine(&self) -> (bool, String);
    fn displays(&self) -> DisplayFacts;
    fn on_console_session(&self) -> bool;
    /// Name of a running third-party IME broker, if any.
    fn third_party_ime(&self) -> Option<String>;
    /// The input desktop is the desktop the exam runs on.
    fn input_desktop_is_ours(&self) -> bool;
    /// Image-File-Execution-Options debugger on a lock-screen accessibility tool.
    fn accessibility_hijack(&self) -> Option<String>;
    /// Custom cursor files.
    fn custom_cursors(&self) -> Option<String>;
    /// Whether IT applied the optional machine policy (text for the `client_machine_policy` event).
    fn machine_policy_summary(&self) -> String;
}

/// A running low-level keyboard hook (session-wide). Backed by `fp_windows::keyboard`.
pub trait KeyboardPort: Send {
    /// Inject the liveness sentinel for this cycle.
    fn pulse_probe(&self);
    /// The hook really saw a probe recently (not the return value of an install).
    fn is_healthy(&self) -> bool;
    /// Stop and start again; the new hook reports unhealthy until it sees a probe.
    fn reinstall(&mut self) -> bool;
    /// Change the hook policy (copy/paste, native lock, reload) without reinstalling.
    fn set_policy(&self, policy: HookPolicy);
    /// Injected key-down events the hook saw (including our own self-sent keys).
    fn synthetic_count(&self) -> u64;
    /// Drain one queued event.
    fn next_event(&mut self) -> Option<KeyboardEvent>;
    fn stop(&mut self);
    fn stop_confirmed(&mut self) -> bool {
        self.stop();
        true
    }
}

pub trait KeyboardFactory: Send + Sync {
    /// Install the hook. `Err` when Windows refused it (nothing is left behind).
    fn start(&self, policy: HookPolicy) -> Result<Box<dyn KeyboardPort>, String>;
}

/// The advisory low-level mouse hook (injected-input counter, side/middle buttons swallowed).
pub trait MousePort: Send {
    fn synthetic_count(&self) -> u64;
    fn stop(&mut self);
    fn stop_confirmed(&mut self) -> bool {
        self.stop();
        true
    }
}

pub trait MouseFactory: Send + Sync {
    fn start(&self) -> Option<Box<dyn MousePort>>;
}

/// Clipboard primitives for the wipe guard (`fp_core::clipboard::ClipboardGuard` decides).
pub trait ClipboardHost: Send + Sync {
    /// The clipboard change counter.
    fn sequence(&self) -> Result<u32, ClipboardError>;
    /// Empty the clipboard and read the counter while it is still held, so a write that lands
    /// right after the wipe is a new change. `Err` when another window holds the clipboard.
    fn clear_and_sequence(&self) -> Result<u32, ClipboardError>;
}

/// Window capture exclusion (`SetWindowDisplayAffinity`).
pub trait CaptureHost: Send + Sync {
    fn exclude(&self, hwnd: Hwnd) -> bool;
    fn release(&self, hwnd: Hwnd) -> bool;
}

/// The window showing the exam (implemented by the shell). Methods may be called from any
/// thread; the implementation posts to its UI thread without blocking.
pub trait LockSurface: Send + Sync {
    /// Native HWND of the exam window (focus guard + capture protection).
    fn window_handle(&self) -> Hwnd;
    /// Go full-screen, borderless, topmost, covering every monitor.
    fn enter_locked_mode(&self);
    /// Return to the normal resizable window.
    fn exit_locked_mode(&self);
    /// Show the red blocking overlay; `can_close` shows "Close these apps now".
    fn show_blocking(&self, reason: &str, can_close: bool);
    fn hide_blocking(&self);
}

/// Keyboard-layout switching for Win+Space (`crate::input_language`).
pub trait InputLanguageHost: Send + Sync {
    /// Ask the focused window to take the next/previous installed input language. Returns the
    /// log text. Never panics.
    fn switch(&self, forward: bool) -> String;
}

/// Starts Microsoft accessibility tools through the shell (`crate::accessibility`).
pub trait AccessibilityLauncherHost: Send + Sync {
    fn start(&self, tool: &str) -> bool;
}

/// The HKCU registry policies (Task Manager, Win keys, lock, Game Bar, clipboard history,
/// toasts, touchpad gestures), journaled before every change. Backed by
/// `fp_windows::recovery::WindowsPolicyJournal`.
pub trait RegistryPolicy: Send + Sync {
    /// Apply the default exam policy set, journaling the true prior state first.
    fn apply_default(&self) -> Result<(), String>;
    fn apply_generation(&self, generation: u64) -> Result<(), String> {
        if generation == 0 {
            return Err("invalid lock generation".into());
        }
        self.apply_default()
    }
    /// Restore every journaled value exactly. True when nothing is left to restore; false when
    /// some entries could not be restored (they stay journaled for the next attempt).
    fn restore(&self) -> bool;
    /// A journal with entries is on disk, i.e. policies may still be applied.
    fn has_pending(&self) -> bool;
}

/// Accessibility hotkeys (Sticky/Filter/Toggle Keys) and the elevated machine policy.
pub trait SystemSettings: Send + Sync {
    /// Clear the three hotkey bits. False when Windows refused.
    fn disable_accessibility_hotkeys(&self) -> bool;
    fn restore_accessibility_hotkeys(&self) -> bool;
    /// Apply the machine-wide policy (only when elevated). True when in force.
    fn apply_machine_policy(&self) -> bool;
    fn restore_machine_policy(&self) -> bool;
    fn is_elevated(&self) -> bool;
}

/// The lock marker owned by the shell's native lock (`LockMarker` in C#).
pub trait LockMarkerProbe: Send + Sync {
    fn exists(&self) -> bool;
    fn owner_alive(&self) -> bool;
}

/// The link to the separate exam desktop host (`crate::exam_desktop`).
pub trait ExamDesktopLink: Send + Sync {
    /// This process's UI thread is on the exam desktop (no Explorer there).
    fn is_current_process_on_exam_desktop(&self) -> bool;
    /// Tell the desktop host whether the exam is LOCKED (a kernel event, not a file): while set,
    /// the host pulls the screen back if anything switches it to another desktop.
    fn set_locked(&self, locked: bool);
    /// A desktop host (and so very likely an exam app) is running in this session.
    fn host_running(&self) -> bool;
    /// Put the screen back on the normal desktop (never leave the user on an empty exam desktop).
    fn switch_back_to_default(&self);
}
