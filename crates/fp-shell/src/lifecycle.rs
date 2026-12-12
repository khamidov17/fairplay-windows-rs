use std::time::{Duration, Instant};

#[derive(Debug, Default)]
pub struct BrowserLifecycle {
    environment_pending: bool,
    controller_pending: bool,
    exit_required: bool,
    exited: bool,
    cleanup_pending: usize,
    first_note: Option<Instant>,
    trace: Vec<(u64, &'static str)>,
}

impl BrowserLifecycle {
    /// Keeps the order and timing of the lifecycle events (milliseconds since the first one) so a shutdown that
    /// does not settle reports what happened, not only where it stopped.
    fn note(&mut self, event: &'static str) {
        let first = *self.first_note.get_or_insert_with(Instant::now);
        if self.trace.len() < 32 {
            self.trace.push((first.elapsed().as_millis() as u64, event));
        }
    }

    /// The recorded events as `ms:event` pairs.
    pub fn trace_text(&self) -> String {
        let events: Vec<String> = self
            .trace
            .iter()
            .map(|(ms, event)| format!("{ms}:{event}"))
            .collect();
        format!("exited={} trace=[{}]", self.exited, events.join(", "))
    }

    pub fn environment_requested(&mut self) {
        self.note("environment requested");
        self.environment_pending = true;
        self.exit_required = true;
        self.exited = false;
    }

    pub fn environment_completed(&mut self) {
        self.note("environment completed");
        self.environment_pending = false;
    }

    pub fn controller_requested(&mut self) {
        self.note("controller requested");
        self.controller_pending = true;
        self.exit_required = true;
        self.exited = false;
    }

    pub fn controller_callback_started(&mut self) {
        self.note("controller callback started");
        self.controller_pending = true;
    }

    pub fn controller_completed(&mut self) {
        self.note("controller completed");
        self.controller_pending = false;
    }

    pub fn browser_exited(&mut self) {
        self.note("browser exited");
        self.exited = true;
    }

    pub fn cleanup_requested(&mut self) {
        self.cleanup_pending += 1;
    }

    pub fn cleanup_completed(&mut self) {
        self.cleanup_pending = self.cleanup_pending.saturating_sub(1);
    }

    pub fn settled(&self) -> bool {
        self.cleanup_pending == 0
            && !self.environment_pending
            && !self.controller_pending
            && (!self.exit_required || self.exited)
    }

    /// Every callback has completed and only the browser's exit is outstanding.
    pub fn exit_awaited(&self) -> bool {
        self.exit_required && !self.exited && !self.callbacks_pending()
    }

    /// The runtime's own process list stayed empty while the exit event never came.
    fn inferred_exit(&mut self) {
        self.note("browser exit inferred from an empty process list");
        self.exited = true;
    }

    pub fn callbacks_pending(&self) -> bool {
        self.environment_pending || self.controller_pending || self.cleanup_pending != 0
    }

    pub fn pending_stage(&self) -> &'static str {
        if self.environment_pending {
            "environment completion"
        } else if self.controller_pending {
            "controller completion"
        } else if self.cleanup_pending != 0 {
            "private profile deletion"
        } else if self.exit_required && !self.exited {
            "browser process exit"
        } else {
            "none"
        }
    }
}

/// How long the browser process may take to exit once every callback has completed. After the profile delete the
/// browser removes the profile folder before it exits; measured on GitHub windows-latest: 1 to 3 s typical and one
/// exit that had not finished after 6.6 s, which the former 5 s budget turned into a failed screen check (code 21).
const BROWSER_EXIT_BUDGET: Duration = Duration::from_secs(15);

/// How long the runtime's process list must stay empty before that counts as the browser having exited when the
/// `BrowserProcessExited` event has not been raised. Measured on GitHub windows-latest (run 48852376040): two
/// browsers whose controller took 6.6 s and 7.2 s to complete on a starved runner reported an empty process list
/// ("processes=0") and never raised the event, so shutdown waited out the whole 15 s exit budget and failed. The
/// event is still preferred; this only ends a wait the runtime has already answered.
const EMPTY_PROCESS_LIST_GRACE: Duration = Duration::from_secs(2);

/// Infers a missed browser-exit event from an empty runtime process list.
#[derive(Debug, Default)]
pub struct ExitWitness {
    empty_since: Option<Instant>,
}

impl ExitWitness {
    /// `count` is the number of runtime processes the environment reports (`None` when it cannot be asked).
    /// Returns true when this call recorded the exit.
    pub fn observe(
        &mut self,
        lifecycle: &mut BrowserLifecycle,
        count: Option<u32>,
        now: Instant,
    ) -> bool {
        if !lifecycle.exit_awaited() || count != Some(0) {
            self.empty_since = None;
            return false;
        }
        let since = *self.empty_since.get_or_insert(now);
        if now.saturating_duration_since(since) >= EMPTY_PROCESS_LIST_GRACE {
            lifecycle.inferred_exit();
            return true;
        }
        false
    }
}

impl ExitWitness {
    /// Like [`observe`](Self::observe), with what the operating system says about the browser process itself
    /// (`Some(true)` alive, `Some(false)` gone, `None` not watched). An empty runtime process list is only
    /// the runtime's own bookkeeping: measured on GitHub windows-latest (runs 48931986141 and 48931995243) it
    /// is empty while the browser is still flushing and deleting the profile and exits seconds later, so a live
    /// process vetoes the inference, and a process that is gone ends the wait without the event.
    pub fn observe_process(
        &mut self,
        lifecycle: &mut BrowserLifecycle,
        count: Option<u32>,
        process_alive: Option<bool>,
        now: Instant,
    ) -> bool {
        match process_alive {
            Some(true) => {
                self.empty_since = None;
                false
            }
            Some(false) => {
                if !lifecycle.exit_awaited() {
                    return false;
                }
                lifecycle.note("browser process observed gone");
                lifecycle.exited = true;
                true
            }
            None => self.observe(lifecycle, count, now),
        }
    }
}

/// The browser process of an environment, watched through a process handle.
#[cfg(windows)]
pub struct BrowserProcess(windows::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl BrowserProcess {
    /// The environment's browser process (the runtime lists it while any view exists), or `None` while the
    /// list is empty or the process cannot be opened.
    pub fn open(
        environment: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Environment,
    ) -> Option<Self> {
        use webview2_com::Microsoft::Web::WebView2::Win32::*;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
        };
        use windows::core::Interface;
        let environment = environment.cast::<ICoreWebView2Environment8>().ok()?;
        let processes = unsafe { environment.GetProcessInfos().ok()? };
        let mut count = 0;
        unsafe { processes.Count(&mut count).ok()? };
        for index in 0..count.min(64) {
            let process = unsafe { processes.GetValueAtIndex(index).ok()? };
            let mut kind = COREWEBVIEW2_PROCESS_KIND::default();
            let mut pid = 0;
            unsafe {
                process.Kind(&mut kind).ok()?;
                process.ProcessId(&mut pid).ok()?;
            }
            if kind != COREWEBVIEW2_PROCESS_KIND_BROWSER || pid <= 0 {
                continue;
            }
            let handle: HANDLE = unsafe {
                OpenProcess(
                    PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
                    false,
                    pid as u32,
                )
            }
            .ok()?;
            return Some(Self(handle));
        }
        None
    }

    /// Ends the browser process (its child processes follow it).
    pub fn terminate(&self) -> bool {
        unsafe { windows::Win32::System::Threading::TerminateProcess(self.0, 1) }.is_ok()
    }

    pub fn alive(&self) -> bool {
        use windows::Win32::Foundation::WAIT_OBJECT_0;
        use windows::Win32::System::Threading::WaitForSingleObject;
        unsafe { WaitForSingleObject(self.0, 0) != WAIT_OBJECT_0 }
    }
}

#[cfg(windows)]
impl Drop for BrowserProcess {
    fn drop(&mut self) {
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(self.0) };
    }
}

pub struct ShutdownBudget {
    started: Duration,
    exit_started: Option<Duration>,
}

impl ShutdownBudget {
    pub fn new(now: Duration) -> Self {
        Self {
            started: now,
            exit_started: None,
        }
    }

    pub fn expired(&mut self, lifecycle: &BrowserLifecycle, now: Duration) -> bool {
        if lifecycle.settled() {
            return false;
        }
        if lifecycle.callbacks_pending() {
            now.saturating_sub(self.started) >= Duration::from_secs(30)
        } else {
            let exit_started = *self.exit_started.get_or_insert(now);
            now.saturating_sub(exit_started) >= BROWSER_EXIT_BUDGET
        }
    }
}

/// The number of runtime processes the environment reports, `None` when it cannot be asked.
#[cfg(windows)]
pub fn process_count(
    environment: Option<&webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Environment>,
) -> Option<u32> {
    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    use windows::core::Interface;
    let environment = environment?.cast::<ICoreWebView2Environment8>().ok()?;
    let processes = unsafe { environment.GetProcessInfos().ok()? };
    let mut count = 0;
    unsafe { processes.Count(&mut count).ok()? };
    Some(count)
}

/// CPU time and disk bytes of each runtime process (first few), to tell a busy browser from a blocked one.
#[cfg(windows)]
pub fn process_activity(
    environment: Option<&webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Environment>,
) -> String {
    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    use windows::Win32::Foundation::{CloseHandle, FILETIME};
    use windows::Win32::System::Threading::{
        GetProcessIoCounters, GetProcessTimes, IO_COUNTERS, OpenProcess,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::core::Interface;
    let Some(environment) = environment else {
        return "activity=none".into();
    };
    let snapshot = (|| -> windows::core::Result<String> {
        let environment = environment.cast::<ICoreWebView2Environment8>()?;
        let processes = unsafe { environment.GetProcessInfos()? };
        let mut count = 0;
        unsafe { processes.Count(&mut count)? };
        let mut entries = Vec::new();
        for index in 0..count.min(8) {
            let process = unsafe { processes.GetValueAtIndex(index)? };
            let mut pid = 0;
            let mut kind = COREWEBVIEW2_PROCESS_KIND::default();
            unsafe {
                process.ProcessId(&mut pid)?;
                process.Kind(&mut kind)?;
            }
            let handle =
                unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid as u32) };
            let detail = match handle {
                Ok(handle) => {
                    let (mut created, mut exited, mut kernel, mut user) = (
                        FILETIME::default(),
                        FILETIME::default(),
                        FILETIME::default(),
                        FILETIME::default(),
                    );
                    let mut io = IO_COUNTERS::default();
                    let cpu = unsafe {
                        GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user)
                    }
                    .map(|()| {
                        let ticks = |time: FILETIME| {
                            ((u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime))
                                / 10_000
                        };
                        ticks(kernel) + ticks(user)
                    });
                    let bytes = unsafe { GetProcessIoCounters(handle, &mut io) }
                        .map(|()| (io.ReadTransferCount, io.WriteTransferCount));
                    unsafe {
                        let _ = CloseHandle(handle);
                    }
                    format!("cpu_ms={cpu:?} io_rw={bytes:?}")
                }
                Err(error) => format!("open failed {:?}", error.code()),
            };
            entries.push(format!("{pid}:{} {detail}", kind.0));
        }
        Ok(format!("activity=[{}]", entries.join(" | ")))
    })();
    snapshot.unwrap_or_else(|error| format!("activity_query={:?}", error.code()))
}

#[cfg(windows)]
pub fn process_snapshot(
    environment: Option<&webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Environment>,
) -> String {
    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    use windows::core::Interface;
    let Some(environment) = environment else {
        return "environment=none".into();
    };
    let snapshot = (|| -> windows::core::Result<String> {
        let environment = environment.cast::<ICoreWebView2Environment8>()?;
        let processes = unsafe { environment.GetProcessInfos()? };
        let mut count = 0;
        unsafe { processes.Count(&mut count)? };
        let mut entries = Vec::new();
        for index in 0..count.min(4) {
            let process = unsafe { processes.GetValueAtIndex(index)? };
            let mut pid = 0;
            let mut kind = COREWEBVIEW2_PROCESS_KIND::default();
            unsafe {
                process.ProcessId(&mut pid)?;
                process.Kind(&mut kind)?;
            }
            entries.push(format!("{pid}:{}", kind.0));
        }
        Ok(format!(
            "processes={count} pid:kind=[{}]",
            entries.join(",")
        ))
    })();
    snapshot.unwrap_or_else(|error| format!("process_query={:?}", error.code()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_process_list_ends_the_exit_wait_only_after_the_grace_and_only_when_nothing_else_is_pending()
     {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut state = BrowserLifecycle::default();
        let mut witness = ExitWitness::default();
        state.environment_requested();
        state.environment_completed();
        state.controller_requested();
        // a controller callback is still pending: never inferred
        assert!(!witness.observe(&mut state, Some(0), at(0)));
        assert!(!witness.observe(&mut state, Some(0), at(5_000)));
        state.controller_completed();
        // processes alive, or the list unreadable: the clock does not run
        assert!(!witness.observe(&mut state, Some(3), at(5_000)));
        assert!(!witness.observe(&mut state, None, at(5_500)));
        assert!(!witness.observe(&mut state, Some(0), at(6_000)));
        assert!(!witness.observe(&mut state, Some(0), at(7_900)));
        // a process reappearing restarts the grace
        assert!(!witness.observe(&mut state, Some(1), at(7_950)));
        assert!(!witness.observe(&mut state, Some(0), at(8_000)));
        assert!(!state.settled());
        assert!(witness.observe(&mut state, Some(0), at(10_000)));
        assert!(state.settled());
        assert!(!witness.observe(&mut state, Some(0), at(20_000)));
    }

    #[test]
    fn a_live_browser_process_vetoes_the_empty_list_and_a_gone_one_ends_the_wait() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut state = BrowserLifecycle::default();
        let mut witness = ExitWitness::default();
        state.environment_requested();
        state.environment_completed();
        state.controller_requested();
        state.controller_completed();
        // the list is empty for far longer than the grace, but the process is still there
        assert!(!witness.observe_process(&mut state, Some(0), Some(true), at(0)));
        assert!(!witness.observe_process(&mut state, Some(0), Some(true), at(30_000)));
        assert!(!state.settled());
        // not watched: the old inference still applies
        assert!(!witness.observe_process(&mut state, Some(0), None, at(31_000)));
        assert!(witness.observe_process(&mut state, Some(0), None, at(33_100)));
        assert!(state.settled());
        // gone without the event and with a non-empty list
        let mut state = BrowserLifecycle::default();
        let mut witness = ExitWitness::default();
        state.environment_requested();
        state.environment_completed();
        assert!(witness.observe_process(&mut state, Some(3), Some(false), at(0)));
        assert!(state.settled());
        // a process that is gone never settles a pending callback
        let mut state = BrowserLifecycle::default();
        state.environment_requested();
        assert!(!witness.observe_process(&mut state, Some(0), Some(false), at(0)));
        assert!(!state.settled());
    }

    #[test]
    fn late_controller_callback_preserves_observed_browser_exit() {
        let mut state = BrowserLifecycle::default();
        state.environment_requested();
        state.environment_completed();
        state.browser_exited();
        assert!(state.settled());
        state.controller_callback_started();
        assert!(state.callbacks_pending());
        assert!(!state.settled());
        state.controller_completed();
        assert!(state.settled());
    }

    #[test]
    fn browser_exit_waits_for_all_profile_cleanup_completions() {
        let mut state = BrowserLifecycle::default();
        state.cleanup_requested();
        state.cleanup_requested();
        state.browser_exited();
        assert!(!state.settled());
        assert!(state.callbacks_pending());
        assert_eq!(state.pending_stage(), "private profile deletion");
        state.cleanup_completed();
        assert!(!state.settled());
        state.cleanup_completed();
        assert!(state.settled());
    }

    #[test]
    fn early_close_requires_controller_completion_and_browser_exit() {
        let mut state = BrowserLifecycle::default();
        assert!(state.settled());
        state.environment_requested();
        assert!(!state.settled());
        assert_eq!(state.pending_stage(), "environment completion");
        state.environment_completed();
        assert!(!state.settled());
        state.controller_requested();
        assert_eq!(state.pending_stage(), "controller completion");
        state.controller_completed();
        assert!(!state.settled());
        assert_eq!(state.pending_stage(), "browser process exit");
        state.browser_exited();
        assert!(state.settled());
        assert_eq!(state.pending_stage(), "none");
    }

    #[test]
    fn exit_before_pending_callback_does_not_authorize_cleanup() {
        let mut state = BrowserLifecycle::default();
        state.environment_requested();
        state.browser_exited();
        assert!(!state.settled());
        state.environment_completed();
        state.controller_requested();
        assert!(!state.settled());
        state.browser_exited();
        assert!(!state.settled());
        state.controller_completed();
        assert!(state.settled());
    }

    #[test]
    fn failed_creation_without_observed_exit_remains_uncertain() {
        let mut state = BrowserLifecycle::default();
        state.environment_requested();
        state.environment_completed();
        assert!(!state.settled());
        assert_eq!(state.pending_stage(), "browser process exit");
    }

    #[test]
    fn cold_early_close_gets_initialization_budget_then_bounded_exit_wait() {
        let mut state = BrowserLifecycle::default();
        state.environment_requested();
        let mut budget = ShutdownBudget::new(Duration::ZERO);
        assert!(!budget.expired(&state, Duration::from_secs(6)));
        state.environment_completed();
        state.controller_requested();
        assert!(!budget.expired(&state, Duration::from_secs(29)));
        state.controller_completed();
        assert!(!budget.expired(&state, Duration::from_secs(29)));
        assert!(!budget.expired(&state, Duration::from_secs(43)));
        assert!(budget.expired(&state, Duration::from_secs(44)));
        assert!(!state.settled());
        state.browser_exited();
        assert!(!budget.expired(&state, Duration::from_secs(45)));
        assert!(state.settled());
    }

    #[test]
    fn normal_close_and_never_completed_creation_keep_separate_bounds() {
        let mut state = BrowserLifecycle::default();
        state.environment_requested();
        let mut pending = ShutdownBudget::new(Duration::ZERO);
        assert!(pending.expired(&state, Duration::from_secs(30)));
        state.environment_completed();
        state.controller_requested();
        state.controller_completed();
        let mut closing = ShutdownBudget::new(Duration::ZERO);
        assert!(!closing.expired(&state, Duration::ZERO));
        assert!(!closing.expired(&state, Duration::from_secs(5)));
        assert!(closing.expired(&state, Duration::from_secs(15)));
        assert!(!state.settled());
    }

    #[test]
    fn late_controller_creation_gets_a_bounded_shutdown_callback_budget() {
        let mut state = BrowserLifecycle::default();
        state.controller_requested();
        let mut budget = ShutdownBudget::new(Duration::from_secs(3_600));
        assert!(!budget.expired(&state, Duration::from_secs(3_600)));
        assert!(!budget.expired(&state, Duration::from_secs(3_629)));
        assert!(budget.expired(&state, Duration::from_secs(3_630)));
    }

    #[test]
    fn initialization_timeout_does_not_restart_when_shutdown_begins_late() {
        let mut state = BrowserLifecycle::default();
        state.environment_requested();
        let mut budget = ShutdownBudget::new(Duration::ZERO);
        assert!(budget.expired(&state, Duration::from_secs(30)));
        state.environment_completed();
        state.controller_requested();
        state.controller_completed();
        assert!(!budget.expired(&state, Duration::from_secs(30)));
        assert!(!budget.expired(&state, Duration::from_secs(44)));
        assert!(budget.expired(&state, Duration::from_secs(45)));
    }
}
