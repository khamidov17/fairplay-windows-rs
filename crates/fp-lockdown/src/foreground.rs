//! Keeps the exam window frontmost and topmost (C# `ForegroundGuard`) and the one exception to
//! "nothing else in front": the Cisco VPN GUI while the native lock's VPN window is open
//! (C# `VpnFront`).

use crate::ports::{Clock, DesktopHost, Hwnd};
use fp_core::foreground::{self, Decision, ForegroundPolicy, Observation};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// How often the guard re-asserts the window.
pub const TICK: Duration = Duration::from_millis(foreground::POLL_INTERVAL_MS);
/// `other_app_foreground` is emitted at most once per distinct target process, and at most once
/// per interval for the same one, instead of every tick.
pub const REPORT_INTERVAL_MS: u64 = foreground::REPORT_INTERVAL_MS;

type PidCheck = Arc<dyn Fn(u32) -> bool + Send + Sync>;

/// The exception to "nothing else in front": while the native lock's VPN window is open, the
/// shell sets a check of the exact, signed VPN GUI process. Anything else stays covered.
#[derive(Default)]
pub struct VpnFront {
    may_hold: RwLock<Option<PidCheck>>,
}

impl VpnFront {
    pub fn new() -> Self {
        Self::default()
    }

    /// Install (or with `None` remove) the check. It must be cheap and thread-safe.
    pub fn set(&self, check: Option<PidCheck>) {
        *self.may_hold.write().unwrap_or_else(|e| e.into_inner()) = check;
    }

    /// May this process stay in front? False when no check is installed or the check fails.
    pub fn holds(&self, pid: u32) -> bool {
        let Some(check) = self
            .may_hold
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        else {
            return false;
        };
        catch_unwind(AssertUnwindSafe(|| check(pid))).unwrap_or(false)
    }
}

/// Decision core of the guard; one `tick` is one 300 ms turn. Separate from the thread so it is
/// testable.
pub struct ForegroundCore {
    host: Arc<dyn DesktopHost>,
    clock: Arc<dyn Clock>,
    vpn: Arc<VpnFront>,
    hwnd: Hwnd,
    my_pid: u32,
    on_other_foreground: Box<dyn Fn(&str) + Send + Sync>,
    on_reclaim_failed: Option<Box<dyn Fn() + Send + Sync>>,
    policy: ForegroundPolicy,
}

impl ForegroundCore {
    /// `on_reclaim_failed`: called (cheap, non-blocking) when another process's window is still
    /// in front after the foreground tricks, i.e. Windows' foreground-lock rules refused us. The
    /// caller hides that window at once instead of on its next sweep, so typing never goes to an
    /// app behind the lock.
    pub fn new(
        host: Arc<dyn DesktopHost>,
        clock: Arc<dyn Clock>,
        vpn: Arc<VpnFront>,
        hwnd: Hwnd,
        my_pid: u32,
        on_other_foreground: Box<dyn Fn(&str) + Send + Sync>,
        on_reclaim_failed: Option<Box<dyn Fn() + Send + Sync>>,
    ) -> Self {
        Self {
            host,
            clock,
            vpn,
            hwnd,
            my_pid,
            on_other_foreground,
            on_reclaim_failed,
            policy: ForegroundPolicy::default(),
        }
    }

    /// One turn. The decision (leave alone, reclaim, report once per process) is
    /// `fp_core::foreground::ForegroundPolicy`; this only observes and acts.
    pub fn tick(&mut self) {
        let foreground = self.host.foreground();
        let observation = match &foreground {
            Some(front) if front.hwnd == self.hwnd => Observation::ExamWindow,
            Some(front) if front.pid == self.my_pid => Observation::OwnProcess,
            Some(front) if self.vpn.holds(front.pid) => Observation::TrustedVpn,
            Some(front) => Observation::OtherProcess(front.pid),
            None => Observation::NoWindow,
        };
        let Decision::Reclaim { report_pid } =
            self.policy.observe(observation, self.clock.now_ms())
        else {
            return;
        };
        if let Some(pid) = report_pid {
            (self.on_other_foreground)(&format!("pid={pid}"));
        }
        let reclaimed = self.host.force_foreground(self.hwnd);
        if !reclaimed
            && let Some(front) = foreground
            && let Some(failed) = &self.on_reclaim_failed
        {
            let current = self.host.foreground().map_or(0, |now| now.hwnd);
            if foreground::reclaim_failed(front.hwnd as usize, current as usize, reclaimed) {
                failed();
            }
        }
    }

    /// Restore the window from minimised or maximised (never maximise: the lock covers the WHOLE
    /// virtual screen, placed in physical pixels) and take the foreground.
    pub fn bring_to_front(&self) {
        self.host.restore(self.hwnd);
        self.host.force_foreground(self.hwnd);
    }
}

/// The running guard thread.
pub struct ForegroundGuard {
    core: Arc<Mutex<ForegroundCore>>,
    stop: Arc<AtomicBool>,
    wake: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
    workers: crate::workers::Workers,
}

impl ForegroundGuard {
    pub fn new(core: ForegroundCore) -> Self {
        Self {
            core: Arc::new(Mutex::new(core)),
            stop: Arc::new(AtomicBool::new(false)),
            wake: None,
            thread: None,
            workers: crate::workers::Workers::default(),
        }
    }

    pub(crate) fn with_workers(mut self, workers: crate::workers::Workers) -> Self {
        self.workers = workers;
        self
    }

    pub fn bring_to_front(&self) {
        if let Ok(core) = self.core.lock() {
            core.bring_to_front();
        }
    }

    pub fn start(&mut self) {
        if !self.stop_thread() {
            return;
        }
        self.stop.store(false, Ordering::SeqCst);
        let (wake, wait): (Sender<()>, Receiver<()>) = mpsc::channel();
        let core = self.core.clone();
        let stop = self.stop.clone();
        self.wake = Some(wake);
        let running = self.workers.begin();
        self.thread = thread::Builder::new()
            .name("FairPlay foreground guard".into())
            .spawn(move || {
                let _running = running;
                while !stop.load(Ordering::SeqCst) {
                    if wait.recv_timeout(TICK).is_ok() {
                        break;
                    }
                    if let Ok(mut core) = core.lock() {
                        let _ = catch_unwind(AssertUnwindSafe(|| core.tick()));
                    }
                }
            })
            .ok();
    }

    fn stop_thread(&mut self) -> bool {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(wake) = self.wake.take() {
            let _ = wake.send(());
        }
        if let Some(worker) = self.thread.as_ref() {
            if worker.thread().id() == thread::current().id() {
                return false;
            }
            let deadline = std::time::Instant::now() + Duration::from_millis(1500);
            while !worker.is_finished() {
                if std::time::Instant::now() >= deadline {
                    return false;
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
        if let Some(worker) = self.thread.take() {
            let _ = worker.join();
        }
        true
    }

    pub fn stop(&mut self) -> bool {
        self.stop_thread()
    }
}

impl Drop for ForegroundGuard {
    fn drop(&mut self) {
        self.stop_thread();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::ForegroundInfo;
    use crate::testkit::{FakeClock, FakeDesktop};
    use std::sync::atomic::{AtomicUsize, Ordering};

    const OWN: Hwnd = 10;

    struct Rig {
        host: Arc<FakeDesktop>,
        clock: Arc<FakeClock>,
        vpn: Arc<VpnFront>,
        core: ForegroundCore,
        reports: Arc<Mutex<Vec<String>>>,
        failed: Arc<AtomicUsize>,
    }

    fn rig() -> Rig {
        let host = Arc::new(FakeDesktop::new());
        let clock = Arc::new(FakeClock::default());
        let vpn = Arc::new(VpnFront::new());
        let reports = Arc::new(Mutex::new(Vec::new()));
        let failed = Arc::new(AtomicUsize::new(0));
        let (r, f) = (reports.clone(), failed.clone());
        let core = ForegroundCore::new(
            host.clone(),
            clock.clone(),
            vpn.clone(),
            OWN,
            1,
            Box::new(move |d| r.lock().unwrap().push(d.into())),
            Some(Box::new(move || {
                f.fetch_add(1, Ordering::SeqCst);
            })),
        );
        Rig {
            host,
            clock,
            vpn,
            core,
            reports,
            failed,
        }
    }

    fn front(host: &FakeDesktop, hwnd: Hwnd, pid: u32) {
        host.with(|s| {
            s.foreground = Some(ForegroundInfo {
                hwnd,
                pid,
                class: "X".into(),
            })
        });
    }

    #[test]
    fn own_window_in_front_does_nothing() {
        let mut r = rig();
        front(&r.host, OWN, 1);
        r.core.tick();
        assert!(r.host.calls().is_empty() && r.reports.lock().unwrap().is_empty());
    }

    #[test]
    fn same_process_window_is_never_fought() {
        let mut r = rig();
        front(&r.host, 99, 1);
        r.core.tick();
        assert!(r.host.calls().is_empty());
    }

    #[test]
    fn other_app_is_reported_throttled_and_reclaimed() {
        let mut r = rig();
        r.host.with(|s| s.force_ok = true);
        front(&r.host, 99, 7);
        r.core.tick();
        assert_eq!(*r.reports.lock().unwrap(), vec!["pid=7".to_owned()]);
        assert_eq!(r.host.calls(), vec![format!("force {OWN}")]);
        // the same pid within the interval is not re-reported
        front(&r.host, 99, 7);
        r.clock.advance(1000);
        r.core.tick();
        assert_eq!(r.reports.lock().unwrap().len(), 1);
        // after the interval it is
        front(&r.host, 99, 7);
        r.clock.advance(REPORT_INTERVAL_MS + 1);
        r.core.tick();
        assert_eq!(r.reports.lock().unwrap().len(), 2);
        // a different pid at once
        front(&r.host, 98, 8);
        r.core.tick();
        assert_eq!(r.reports.lock().unwrap().len(), 3);
        assert_eq!(r.failed.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn refused_foreground_triggers_the_reclaim_failed_callback() {
        let mut r = rig();
        r.host.with(|s| s.force_ok = false);
        front(&r.host, 99, 7);
        r.core.tick();
        assert_eq!(r.failed.load(Ordering::SeqCst), 1);
        // the other window went away meanwhile: not a failure
        r.host.with(|s| s.foreground = None);
        r.core.tick();
        assert_eq!(r.failed.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn vpn_gui_may_hold_the_front_and_nothing_else() {
        let mut r = rig();
        r.vpn.set(Some(Arc::new(|pid| pid == 42)));
        front(&r.host, 99, 42);
        r.core.tick();
        assert!(r.host.calls().is_empty() && r.reports.lock().unwrap().is_empty());
        front(&r.host, 98, 43);
        r.core.tick();
        assert_eq!(*r.reports.lock().unwrap(), vec!["pid=43".to_owned()]);
        // a panicking check holds nothing
        r.vpn.set(Some(Arc::new(|_| panic!("boom"))));
        assert!(!r.vpn.holds(42));
        r.vpn.set(None);
        assert!(!r.vpn.holds(42));
    }

    #[test]
    fn bring_to_front_restores_never_maximises() {
        let r = rig();
        r.core.bring_to_front();
        assert_eq!(
            r.host.calls(),
            vec![format!("restore {OWN}"), format!("force {OWN}")]
        );
    }

    #[test]
    fn guard_thread_runs_and_stops() {
        let r = rig();
        r.host.with(|s| s.force_ok = true);
        front(&r.host, 99, 7);
        let mut guard = ForegroundGuard::new(r.core);
        guard.start();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while r.reports.lock().unwrap().is_empty() && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        guard.stop();
        assert!(!r.reports.lock().unwrap().is_empty());
    }

    #[test]
    fn blocked_foreground_stop_is_bounded_and_retains_completion_fence() {
        let r = rig();
        let workers = crate::workers::Workers::default();
        let mut guard = ForegroundGuard::new(r.core).with_workers(workers.clone());
        let core = guard.core.clone();
        let held = core.lock().unwrap();
        guard.start();
        thread::sleep(TICK + Duration::from_millis(100));
        let began = std::time::Instant::now();
        assert!(!guard.stop());
        assert!(began.elapsed() < Duration::from_secs(3));
        assert!(workers.active());
        drop(held);
        assert!(guard.stop());
        assert!(!workers.active());
    }
}
