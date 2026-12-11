//! Keeps the Windows SHELL out of reach while locked (C# `ShellGuard`). The keyboard hook cannot
//! stop the mouse (taskbar, Task View button), touchpad gestures (3/4-finger Task View and
//! virtual-desktop switch) or the window simply not covering the taskbar. This guard, on its own
//! thread:
//!   1. hides the taskbar(s) and re-hides them if Explorer shows them again,
//!   2. forces the exam window to cover the whole virtual screen (physical pixels, topmost),
//!   3. if the user switches virtual desktops, moves the exam window onto the current desktop,
//!   4. closes Start / Task View / search overlays that come to the front, and hides foreign
//!      windows once a second (see [`crate::hider`]).
//!
//! The taskbar is ALWAYS restored: on stop (unlock), by [`restore_taskbars`] from the restore
//! sequence (watchdog, next launch, `--restore-only`), guarded by a flag file written BEFORE the
//! first hide.

use crate::events::{self, EventSink, LogSink};
use crate::foreground::VpnFront;
use crate::hider::{HiddenApps, WindowHider};
use crate::polite::PoliteLock;
use crate::ports::{Clock, DesktopHost, Hwnd, ProcessHost};
use fp_core::screen;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub const FLAG_FILE: &str = "taskbar-hidden.flag";
/// Pause between two turns of the loop.
pub const LOOP_INTERVAL: Duration = Duration::from_millis(120);
/// The foreign-window sweep runs every this many turns (about one second).
pub const SWEEP_EVERY: u32 = 8;
/// One Esc at a time; the foreground guard refocuses us.
pub const ESC_INTERVAL_MS: u64 = 400;
const LOG_INTERVAL_MS: u64 = 5000;

// Foreground window classes of Explorer's shell surfaces (Win10 + Win11). They can still open
// in the in-desktop fallback via a touchpad gesture, a hot corner or the hidden taskbar's hotkeys.
pub const OVERLAY_CLASSES: &[&str] = &[
    "XamlExplorerHostIslandWindow", // Win11 Task View / Alt+Tab / Snap layouts
    "MultitaskingViewFrame",        // Win10 Task View / Alt+Tab
    "TaskSwitcherWnd",              // classic Alt+Tab
    "Windows.UI.Core.CoreWindow",   // Start, Search, Action Center, Widgets (UWP shells)
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "NotifyIconOverflowWindow",
    "TopLevelWindowForOverflowXamlIsland",
];

/// How the guard runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellGuardMode {
    /// False on the separate exam desktop: Explorer (taskbar, Start, Task View, virtual
    /// desktops) does not exist there, so only the geometry fix runs.
    pub explorer_present: bool,
    /// The device-test preview: hide the taskbar and keep the window on the screen, but never
    /// hide another app's window and never send keys to a shell overlay.
    pub passive: bool,
}

/// Everything a guard turn needs.
pub struct ShellGuardParts {
    pub desktop: Arc<dyn DesktopHost>,
    pub procs: Arc<dyn ProcessHost>,
    pub clock: Arc<dyn Clock>,
    pub polite: Arc<PoliteLock>,
    pub vpn: Arc<VpnFront>,
    pub hidden_apps: Arc<HiddenApps>,
    pub event: EventSink,
    pub log: LogSink,
    pub dir: PathBuf,
    pub hwnd: Hwnd,
    pub mode: ShellGuardMode,
    /// Set by the foreground guard: hide foreign windows on the next turn.
    pub sweep_soon: Arc<AtomicBool>,
}

/// One turn at a time; separate from the thread so it is testable.
pub struct ShellGuardCore {
    p: ShellGuardParts,
    hider: WindowHider,
    hidden_once: bool,
    last_refit_log_ms: Option<u64>,
    last_esc_ms: Option<u64>,
    tick: u32,
}

impl ShellGuardCore {
    pub fn new(p: ShellGuardParts) -> Self {
        let hider = WindowHider::new(
            p.desktop.clone(),
            p.procs.clone(),
            p.polite.clone(),
            p.vpn.clone(),
            p.hidden_apps.clone(),
            p.event.clone(),
            p.log.clone(),
            p.dir.clone(),
        );
        Self {
            p,
            hider,
            hidden_once: false,
            last_refit_log_ms: None,
            last_esc_ms: None,
            tick: 0,
        }
    }

    /// One turn of the loop.
    pub fn step(&mut self) {
        if self.p.mode.explorer_present {
            self.hide_taskbars_if_visible();
            if !self.p.mode.passive {
                self.dismiss_shell_overlays();
            }
        }
        self.fit_to_virtual_screen();
        self.follow_current_desktop();
        let due = self.tick.is_multiple_of(SWEEP_EVERY); // ~1 s: hide foreign windows/overlays
        self.tick = self.tick.wrapping_add(1);
        let soon = self.p.sweep_soon.swap(false, Ordering::AcqRel);
        if !self.p.mode.passive && (due || soon) {
            self.hider.sweep();
        }
    }

    /// Show everything the hider hid (this instance).
    pub fn restore_hidden(&mut self) {
        self.hider.restore_all();
    }

    fn hide_taskbars_if_visible(&mut self) {
        for hwnd in self.p.desktop.taskbar_windows() {
            if !self.p.desktop.is_visible(hwnd) {
                continue;
            }
            // BEFORE hiding: a crash right after must still find the flag.
            let flag = self.p.dir.join(FLAG_FILE);
            let bytes = b"taskbar hidden by FairPlay\n";
            let saved = crate::journal::read(&flag, 64).is_ok_and(|saved| saved == bytes);
            if !saved && crate::journal::write(&flag, bytes).is_err() {
                (self.p.log)("shell", "taskbar journal unavailable");
                continue;
            }
            self.p.desktop.hide(hwnd);
            if !self.hidden_once {
                self.hidden_once = true;
                (self.p.log)("shell", "taskbar hidden");
            }
        }
    }

    fn dismiss_shell_overlays(&mut self) {
        let Some(front) = self.p.desktop.foreground() else {
            return;
        };
        if front.hwnd == self.p.hwnd || !OVERLAY_CLASSES.contains(&front.class.as_str()) {
            return;
        }
        let now = self.p.clock.now_ms();
        if self
            .last_esc_ms
            .is_some_and(|last| now.saturating_sub(last) < ESC_INTERVAL_MS)
        {
            return;
        }
        self.last_esc_ms = Some(now);
        self.p.desktop.send_self_escape();
        (self.p.log)(
            "shell",
            &format!(
                "closed shell overlay '{}' that came to the front",
                front.class
            ),
        );
    }

    fn fit_to_virtual_screen(&mut self) {
        if self.p.hwnd == 0 {
            return;
        }
        // The same rectangle the window itself uses (virtual screen, never less than its own
        // monitor), so the two never disagree.
        let target = self.p.desktop.cover_target(self.p.hwnd);
        if target.is_empty() {
            return;
        }
        let Some(current) = self.p.desktop.window_rect(self.p.hwnd) else {
            return;
        };
        if screen::covers(current, target) {
            return; // no gap on any edge
        }
        self.p.desktop.place_topmost(self.p.hwnd, target);
        let now = self.p.clock.now_ms();
        if self
            .last_refit_log_ms
            .is_none_or(|last| now.saturating_sub(last) > LOG_INTERVAL_MS)
        {
            self.last_refit_log_ms = Some(now);
            (self.p.log)(
                "shell",
                &format!(
                    "window refit to virtual screen {} (was {})",
                    target.short(),
                    current.short()
                ),
            );
        }
    }

    fn follow_current_desktop(&mut self) {
        if !self.p.mode.explorer_present || self.p.hwnd == 0 {
            return;
        }
        if let Some(hr) = self.p.desktop.follow_current_virtual_desktop(self.p.hwnd) {
            (self.p.log)(
                "shell",
                &format!(
                    "virtual desktop switch detected; moved exam window to current desktop (hr=0x{:X})",
                    hr as u32
                ),
            );
            (self.p.event)(
                events::VIRTUAL_DESKTOP_SWITCH,
                "exam window moved to the current virtual desktop",
            );
        }
    }
}

/// Show the taskbar again if we hid it. Safe to call any number of times, from any process.
pub fn restore_taskbars(dir: &Path, desktop: &dyn DesktopHost, log: &dyn Fn(&str, &str)) {
    let flag = dir.join(FLAG_FILE);
    let Ok(bytes) = crate::journal::read(&flag, 4096) else {
        return;
    };
    let mut complete = true;
    for hwnd in desktop.taskbar_windows() {
        desktop.show(hwnd);
        complete &= desktop.is_visible(hwnd);
    }
    if complete && crate::journal::remove_matching(&flag, &bytes).is_ok() {
        log("shell", "taskbar restored");
    }
}

/// The guard thread.
pub struct ShellGuard {
    core: Arc<Mutex<ShellGuardCore>>,
    desktop: Arc<dyn DesktopHost>,
    dir: PathBuf,
    log: LogSink,
    stop: Arc<AtomicBool>,
    wake: Option<Sender<()>>,
    done: Option<Receiver<()>>,
    thread: Option<JoinHandle<()>>,
    workers: crate::workers::Workers,
    sweep_soon: Arc<AtomicBool>,
}

impl ShellGuard {
    pub fn new(parts: ShellGuardParts) -> Self {
        let desktop = parts.desktop.clone();
        let dir = parts.dir.clone();
        let log = parts.log.clone();
        let sweep_soon = parts.sweep_soon.clone();
        Self {
            core: Arc::new(Mutex::new(ShellGuardCore::new(parts))),
            desktop,
            dir,
            log,
            stop: Arc::new(AtomicBool::new(false)),
            wake: None,
            done: None,
            thread: None,
            workers: crate::workers::Workers::default(),
            sweep_soon,
        }
    }

    pub(crate) fn with_workers(mut self, workers: crate::workers::Workers) -> Self {
        self.workers = workers;
        self
    }

    /// Hide foreign windows on the next loop turn (~120 ms) instead of the next ~1 s sweep.
    /// Called by the foreground guard when another app is in front and Windows refused to give
    /// the front back. Any thread; only sets a flag.
    pub fn sweep_soon(&self) {
        self.sweep_soon.store(true, Ordering::Release);
    }

    pub fn start(&mut self) {
        if self.thread.is_some() {
            return;
        }
        self.stop.store(false, Ordering::SeqCst);
        let (wake, wait) = mpsc::channel::<()>();
        let (done_tx, done) = mpsc::channel::<()>();
        let core = self.core.clone();
        let stop = self.stop.clone();
        let log = self.log.clone();
        self.wake = Some(wake);
        self.done = Some(done);
        let running = self.workers.begin();
        self.thread = thread::Builder::new()
            .name("FairPlay shell guard".into())
            .spawn(move || {
                let _running = running;
                while !stop.load(Ordering::SeqCst) {
                    if let Ok(mut core) = core.lock() {
                        let result = catch_unwind(AssertUnwindSafe(|| core.step()));
                        if result.is_err() {
                            log("shellguard", "turn failed");
                        }
                    }
                    if wait.recv_timeout(LOOP_INTERVAL).is_ok() {
                        break;
                    }
                }
                let _ = done_tx.send(());
            })
            .ok();
    }

    fn halt(&mut self) -> bool {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(wake) = self.wake.take() {
            let _ = wake.send(());
        }
        if self
            .thread
            .as_ref()
            .is_some_and(|worker| worker.thread().id() == thread::current().id())
        {
            return false;
        }
        let finished = self.thread.as_ref().is_none_or(JoinHandle::is_finished);
        if !finished
            && self
                .done
                .as_ref()
                .is_some_and(|done| done.recv_timeout(Duration::from_millis(1500)).is_err())
            && self
                .thread
                .as_ref()
                .is_some_and(|worker| !worker.is_finished())
        {
            return false;
        }
        self.done = None;
        if let Some(worker) = self.thread.take() {
            let _ = worker.join();
        }
        true
    }

    /// Stop hiding and show the taskbar now, without waiting for the thread: for a dying process.
    pub fn stop_and_restore_now(&self) {
        self.stop.store(true, Ordering::SeqCst);
        restore_taskbars(&self.dir, &*self.desktop, &*self.log);
    }

    /// Stop, show every hidden window and the taskbar again (unlock).
    pub fn dispose(&mut self) -> bool {
        if !self.halt() {
            return false;
        }
        if let Ok(mut core) = self.core.lock() {
            core.restore_hidden();
        }
        restore_taskbars(&self.dir, &*self.desktop, &*self.log);
        true
    }
}

impl Drop for ShellGuard {
    fn drop(&mut self) {
        if self.thread.is_some() || self.wake.is_some() {
            self.dispose();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::ForegroundInfo;
    use crate::testkit::{Events, FakeClock, FakeDesktop, FakeProcesses, entry, temp_dir};

    const OWN: Hwnd = 10;

    struct Rig {
        desktop: Arc<FakeDesktop>,
        clock: Arc<FakeClock>,
        events: Arc<Events>,
        sweep_soon: Arc<AtomicBool>,
        logs: Arc<Mutex<Vec<String>>>,
        dir: PathBuf,
        core: ShellGuardCore,
    }

    fn rig(explorer_present: bool, passive: bool) -> Rig {
        let desktop = Arc::new(FakeDesktop::new());
        desktop.with(|s| {
            s.taskbars = vec![(500, true), (501, true)];
            s.cover = crate::testkit::rect(0, 0, 1920, 1080);
            s.own_rect = Some(crate::testkit::rect(0, 0, 1920, 1080));
        });
        let procs = Arc::new(FakeProcesses::default());
        procs.add(entry(1, 0, "fairplay.exe", 10));
        procs.add(entry(100, 4, "notepad.exe", 1000));
        let clock = Arc::new(FakeClock::default());
        let events = Arc::new(Events::default());
        let sweep_soon = Arc::new(AtomicBool::new(false));
        let logs = Arc::new(Mutex::new(Vec::new()));
        let sink = logs.clone();
        let dir = temp_dir("shell");
        let core = ShellGuardCore::new(ShellGuardParts {
            desktop: desktop.clone(),
            procs,
            clock: clock.clone(),
            polite: Arc::new(PoliteLock::new()),
            vpn: Arc::new(VpnFront::new()),
            hidden_apps: Arc::new(HiddenApps::new()),
            event: events.sink(),
            log: Arc::new(move |c, m| sink.lock().unwrap().push(format!("{c}: {m}"))),
            dir: dir.clone(),
            hwnd: OWN,
            mode: ShellGuardMode {
                explorer_present,
                passive,
            },
            sweep_soon: sweep_soon.clone(),
        });
        Rig {
            desktop,
            clock,
            events,
            sweep_soon,
            logs,
            dir,
            core,
        }
    }

    #[test]
    fn taskbar_is_not_hidden_when_its_recovery_flag_cannot_be_written() {
        let mut r = rig(true, false);
        std::fs::create_dir(r.dir.join(FLAG_FILE)).unwrap();
        r.core.step();
        assert!(
            r.desktop
                .with(|state| state.taskbars.iter().all(|entry| entry.1))
        );
    }

    #[test]
    fn oversized_taskbar_evidence_is_preserved_without_restoration() {
        let r = rig(true, false);
        let path = r.dir.join(FLAG_FILE);
        let bytes = vec![b'x'; 4097];
        std::fs::write(&path, &bytes).unwrap();
        r.desktop
            .with(|state| state.taskbars.iter_mut().for_each(|entry| entry.1 = false));
        restore_taskbars(&r.dir, &*r.desktop, &|_, _| {});
        assert_eq!(std::fs::read(path).unwrap(), bytes);
        assert!(
            r.desktop
                .with(|state| state.taskbars.iter().all(|entry| !entry.1))
        );
    }

    #[test]
    fn taskbar_restore_failure_preserves_the_flag_until_visibility_is_confirmed() {
        let mut r = rig(true, false);
        r.core.step();
        r.desktop.with(|state| state.refuse_show = true);
        restore_taskbars(&r.dir, &*r.desktop, &|_, _| {});
        assert!(r.dir.join(FLAG_FILE).exists());
        r.desktop.with(|state| state.refuse_show = false);
        restore_taskbars(&r.dir, &*r.desktop, &|_, _| {});
        assert!(!r.dir.join(FLAG_FILE).exists());
        assert!(
            r.desktop
                .with(|state| state.taskbars.iter().all(|entry| entry.1))
        );
    }

    #[test]
    fn taskbars_are_hidden_flag_first_and_restored_from_the_flag() {
        let mut r = rig(true, false);
        r.core.step();
        assert!(r.desktop.with(|s| s.taskbars.iter().all(|t| !t.1)));
        assert!(r.dir.join(FLAG_FILE).exists());
        // Explorer shows it again: hidden again
        r.desktop.with(|s| s.taskbars[0].1 = true);
        r.core.step();
        assert!(r.desktop.with(|s| s.taskbars.iter().all(|t| !t.1)));
        assert_eq!(
            r.logs
                .lock()
                .unwrap()
                .iter()
                .filter(|l| *l == "shell: taskbar hidden")
                .count(),
            1
        );
        // a crash: another process restores from the flag
        restore_taskbars(&r.dir, &*r.desktop, &|_, _| {});
        assert!(r.desktop.with(|s| s.taskbars.iter().all(|t| t.1)));
        assert!(!r.dir.join(FLAG_FILE).exists());
        // idempotent, and without a flag nothing is shown or hidden
        r.desktop.with(|s| s.calls.clear());
        restore_taskbars(&r.dir, &*r.desktop, &|_, _| {});
        assert!(r.desktop.calls().is_empty());
    }

    #[test]
    fn on_the_exam_desktop_there_is_no_taskbar_work_and_no_virtual_desktop_follow() {
        let mut r = rig(false, false);
        r.desktop.with(|s| s.vdm = Some(0));
        r.core.step();
        assert!(r.desktop.with(|s| s.taskbars.iter().all(|t| t.1)));
        assert!(!r.dir.join(FLAG_FILE).exists());
        assert_eq!(r.desktop.with(|s| s.vdm), Some(0), "never asked");
    }

    #[test]
    fn overlays_that_come_to_the_front_get_one_escape_per_interval() {
        let mut r = rig(true, false);
        r.desktop.with(|s| {
            s.foreground = Some(ForegroundInfo {
                hwnd: 77,
                pid: 5,
                class: "MultitaskingViewFrame".into(),
            })
        });
        r.core.step();
        assert_eq!(r.desktop.with(|s| s.escapes), 1);
        r.clock.advance(100);
        r.core.step();
        assert_eq!(r.desktop.with(|s| s.escapes), 1, "not twice within 400 ms");
        r.clock.advance(400);
        r.core.step();
        assert_eq!(r.desktop.with(|s| s.escapes), 2);
        // our own window, or another class, gets nothing
        r.clock.advance(1000);
        r.desktop
            .with(|s| s.foreground.as_mut().unwrap().hwnd = OWN);
        r.core.step();
        r.desktop.with(|s| {
            s.foreground = Some(ForegroundInfo {
                hwnd: 78,
                pid: 5,
                class: "Notepad".into(),
            })
        });
        r.core.step();
        assert_eq!(r.desktop.with(|s| s.escapes), 2);
    }

    #[test]
    fn passive_preview_hides_the_taskbar_but_never_foreign_windows_or_sends_keys() {
        let mut r = rig(true, true);
        r.desktop.add_window(50, 100, "Notepad", true);
        r.desktop.with(|s| {
            s.foreground = Some(ForegroundInfo {
                hwnd: 77,
                pid: 5,
                class: "MultitaskingViewFrame".into(),
            })
        });
        r.core.step();
        assert!(r.desktop.with(|s| s.taskbars.iter().all(|t| !t.1)));
        assert!(r.desktop.visible(50));
        assert_eq!(r.desktop.with(|s| s.escapes), 0);
    }

    #[test]
    fn foreign_windows_are_swept_every_eighth_turn_or_on_request() {
        let mut r = rig(true, false);
        r.core.step(); // turn 0 sweeps (nothing there yet)
        r.desktop.add_window(50, 100, "Notepad", true);
        for _ in 1..SWEEP_EVERY {
            r.core.step();
            assert!(r.desktop.visible(50), "no sweep between the ticks");
        }
        r.core.step(); // turn 8
        assert!(!r.desktop.visible(50));
        r.desktop.add_window(51, 100, "Notepad", true);
        r.core.step();
        assert!(r.desktop.visible(51));
        r.sweep_soon.store(true, Ordering::SeqCst);
        r.core.step();
        assert!(!r.desktop.visible(51), "sweep_soon hides on the next turn");
        assert!(!r.sweep_soon.load(Ordering::SeqCst));
    }

    #[test]
    fn the_window_is_refitted_when_it_does_not_cover_the_screen() {
        let mut r = rig(true, false);
        r.desktop
            .with(|s| s.own_rect = Some(crate::testkit::rect(0, 0, 1920, 1032)));
        r.core.step();
        assert_eq!(
            r.desktop.with(|s| s.placed.clone()),
            vec![(OWN, crate::testkit::rect(0, 0, 1920, 1080))]
        );
        assert_eq!(
            r.logs
                .lock()
                .unwrap()
                .iter()
                .filter(|l| l.contains("refit"))
                .count(),
            1
        );
        // covered now: nothing more; a 1 px shortfall is fine
        r.desktop
            .with(|s| s.own_rect = Some(crate::testkit::rect(0, 0, 1919, 1080)));
        r.core.step();
        assert_eq!(r.desktop.with(|s| s.placed.len()), 1);
        // an empty target is ignored
        r.desktop.with(|s| {
            s.cover = fp_core::screen::Rect::default();
            s.own_rect = Some(crate::testkit::rect(0, 0, 10, 10));
        });
        r.core.step();
        assert_eq!(r.desktop.with(|s| s.placed.len()), 1);
    }

    #[test]
    fn a_virtual_desktop_switch_is_followed_and_reported() {
        let mut r = rig(true, false);
        r.desktop.with(|s| s.vdm = Some(0));
        r.core.step();
        assert!(
            r.logs
                .lock()
                .unwrap()
                .iter()
                .any(|l| l.contains("virtual desktop switch detected"))
        );
        assert_eq!(r.events.of(events::VIRTUAL_DESKTOP_SWITCH).len(), 1);
    }

    #[test]
    fn the_thread_hides_then_dispose_restores_taskbar_and_windows() {
        let r = rig(true, false);
        r.desktop.add_window(50, 100, "Notepad", true);
        let Rig {
            desktop, core, dir, ..
        } = r;
        let parts_desktop = desktop.clone();
        let mut guard = ShellGuard {
            core: Arc::new(Mutex::new(core)),
            desktop: parts_desktop,
            dir: dir.clone(),
            log: crate::events::null_log(),
            stop: Arc::new(AtomicBool::new(false)),
            wake: None,
            done: None,
            thread: None,
            workers: crate::workers::Workers::default(),
            sweep_soon: Arc::new(AtomicBool::new(false)),
        };
        guard.start();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while desktop.visible(50) && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(!desktop.visible(50));
        assert!(desktop.with(|s| s.taskbars.iter().all(|t| !t.1)));
        guard.dispose();
        assert!(desktop.visible(50));
        assert!(desktop.with(|s| s.taskbars.iter().all(|t| t.1)));
        assert!(!dir.join(FLAG_FILE).exists());
    }

    #[test]
    fn blocked_shell_worker_never_turns_bounded_stop_into_an_unbounded_core_lock() {
        let r = rig(true, false);
        let workers = crate::workers::Workers::default();
        let mut guard = ShellGuard {
            core: Arc::new(Mutex::new(r.core)),
            desktop: r.desktop,
            dir: r.dir,
            log: crate::events::null_log(),
            stop: Arc::new(AtomicBool::new(false)),
            wake: None,
            done: None,
            thread: None,
            workers: workers.clone(),
            sweep_soon: Arc::new(AtomicBool::new(false)),
        };
        let core = guard.core.clone();
        let held = core.lock().unwrap();
        guard.start();
        thread::sleep(Duration::from_millis(100));
        let began = std::time::Instant::now();
        assert!(!guard.dispose());
        assert!(began.elapsed() < Duration::from_secs(3));
        assert!(workers.active());
        drop(held);
        // The released worker runs one real turn (journal writes with write-through) before it sees the stop flag. Under
        // the disk and CPU contention of a parallel run that turn can outlast `dispose`'s own bounded wait, so the test
        // waits for the worker to finish by itself: what it proves is that the earlier bounded stop left nothing blocked.
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while workers.active() && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(!workers.active(), "the released worker never finished");
        assert!(guard.dispose());
        assert!(!workers.active());
    }
}
