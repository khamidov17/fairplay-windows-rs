//! Closes apps that must not run during an exam and reports those that remain (C#
//! `ProcessGuard`). The plain decision (Keep / Close / Kill) comes from [`ProcessRules`]
//! (`fp_core::process_policy`); the polite gate from [`PoliteLock`].
//!
//! DKU policy (owner decision 2026-10-22): while locked, every WINDOWED app that is not Windows
//! or the shell, a VPN client, an accessibility tool, FairPlay's own processes or an app the
//! teacher allowed for this exam is CLOSED: first politely (`WM_CLOSE` to its windows), then
//! force-killed when it is still alive after [`POLITE_CLOSE_GRACE_MS`] (a hidden "Save
//! changes?" dialog must not keep it alive). Denied apps (remote control, screen sharing, AI
//! overlays) are killed at once. Windowless (background) processes that are not denied are left
//! running. An app that cannot be closed (for example one running as administrator) stays on the
//! blocking screen and is reported.
//!
//! Polite policy (connected website exam): nothing is closed without the student's yes. Only the
//! apps agreed on the question before the lock are asked to quit, once, and NEVER forced or
//! killed; everything else that would have been closed or killed is only reported once as
//! "kept open by the student: name". Polite never produces a blocking screen.

use crate::events::{self, EventSink};
use crate::hider::HiddenApps;
use crate::polite::{AppInWay, PoliteLock, kept_open_text};
use crate::ports::{
    Clock, DesktopHost, ProcessEntry, ProcessHost, ProcessRules, trust_of_processes,
};
use fp_core::process_consent::{AppAction, ProcessId, ProcessMove};
use fp_core::process_trust::Identity;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

pub use fp_core::checks::{
    OVERLAY_GRACE_MS, POLITE_CLOSE_GRACE_MS, RELAUNCH_WINDOW_MS, grace_start, past_overlay_grace,
};
/// How soon the guard wants to run again while an app is being closed (an exit must clear the
/// blocking screen now, not on the next 3 s tick).
pub const EXIT_POLL_MS: u64 = 250;

/// The result of one sweep.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Finding {
    /// Apps that must show the blocking screen now (sorted, de-duplicated).
    pub still_running: Vec<String>,
    /// Apps asked to close less than [`OVERLAY_GRACE_MS`] ago: no screen yet.
    pub pending: Vec<String>,
    /// Run the next sweep no later than this many ms from now (`None`: the regular tick is enough).
    pub next_wake_ms: Option<u64>,
}

/// One running process and what the policy says about it (no action taken).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub pid: u32,
    pub start_ticks: u64,
    /// Name shown for a denied app; `name (original)` when the file was renamed.
    pub name: String,
    pub friendly: String,
    pub action: AppAction,
    pub own_session: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PreflightApps {
    pub close: Vec<String>,
    pub foreign: Vec<String>,
    pub blocked: Vec<String>,
}

pub fn preflight_apps(entries: &[Entry]) -> PreflightApps {
    let names = |accept: &dyn Fn(&Entry) -> bool| {
        let mut names: Vec<String> = entries
            .iter()
            .filter(|entry| accept(entry))
            .map(|entry| entry.friendly.trim().to_owned())
            .filter(|name| !name.is_empty())
            .collect();
        names.sort_by_key(|name| name.to_lowercase());
        names.dedup_by_key(|name| name.to_lowercase());
        names
    };
    PreflightApps {
        close: names(&|entry| entry.own_session && entry.action == AppAction::Close),
        foreign: names(&|entry| !entry.own_session && entry.action == AppAction::Kill),
        blocked: names(&|entry| entry.own_session && entry.action == AppAction::Kill),
    }
}

struct Closing {
    asked_at: u64,
}

#[derive(Default)]
struct State {
    reported: HashSet<String>,
    closing: HashMap<(u32, u64), Closing>,
    asked_by_name: HashMap<String, (u64, u64)>,
    disposed: bool,
    /// The processes that were running when the first sweep of this lock began (pid + start time).
    baseline: Baseline,
}

/// The pre-lock process baseline and what one enumeration found that is not in it.
#[derive(Default)]
struct Baseline {
    known: Option<HashSet<(u32, u64)>>,
    /// Unverified windowless processes of our session that were not in the baseline, of the last
    /// enumeration: `(friendly name, detail)`.
    newcomers: Vec<(String, String)>,
}

type SleepFn = Arc<dyn Fn(u64) + Send + Sync>;
type TeacherFn = Arc<dyn Fn() -> Vec<String> + Send + Sync>;

pub struct ProcessGuard {
    procs: Arc<dyn ProcessHost>,
    desktop: Arc<dyn DesktopHost>,
    rules: Arc<dyn ProcessRules>,
    polite: Arc<PoliteLock>,
    clock: Arc<dyn Clock>,
    event: EventSink,
    hidden_apps: Arc<HiddenApps>,
    extra_keep: Vec<String>,
    teacher_allowed: TeacherFn,
    sleep: SleepFn,
    state: Mutex<State>,
}

impl ProcessGuard {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        procs: Arc<dyn ProcessHost>,
        desktop: Arc<dyn DesktopHost>,
        rules: Arc<dyn ProcessRules>,
        polite: Arc<PoliteLock>,
        clock: Arc<dyn Clock>,
        event: EventSink,
        hidden_apps: Arc<HiddenApps>,
        extra_keep: Vec<String>,
        teacher_allowed: TeacherFn,
    ) -> Self {
        Self {
            procs,
            desktop,
            rules,
            polite,
            clock,
            event,
            hidden_apps,
            extra_keep,
            teacher_allowed,
            sleep: Arc::new(|ms| std::thread::sleep(std::time::Duration::from_millis(ms))),
            state: Mutex::new(State::default()),
        }
    }

    /// Replace the sleeper `quit_apps` waits with (tests advance a fake clock instead).
    pub fn with_sleeper(mut self, sleep: SleepFn) -> Self {
        self.sleep = sleep;
        self
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn report_once(&self, state: &mut State, key: &str, detail: &str) {
        if state.reported.insert(key.to_owned()) {
            (self.event)(events::PROCESS_BLOCKED, detail);
        }
    }

    /// What the policy says about every running process except this one.
    fn enumerate(&self, allowed: &[String], baseline: &mut Baseline) -> Vec<Entry> {
        let me = self.procs.my_pid();
        let my_session = self.procs.my_session();
        let windowed = self.desktop.app_window_pids();
        let mut entries = Vec::new();
        let processes = self.procs.processes();
        let trust = trust_of_processes(&processes, me);
        // The first enumeration is the baseline: everything running then is accepted as it is. Only
        // what appears later can be a newcomer.
        let known = baseline.known.get_or_insert_with(|| {
            processes
                .iter()
                .map(|p| (p.pid, p.start_ticks))
                .collect::<HashSet<_>>()
        });
        baseline.newcomers.clear();
        for p in &processes {
            if p.pid == me || p.name.is_empty() {
                continue;
            }
            // Identity from the executable's own version resource (OriginalFilename), not only
            // its file name: a renamed AnyDesk is still AnyDesk.
            let has_window = windowed.contains(&p.pid) || self.hidden_apps.contains(p.pid);
            let trust = trust.get(&p.pid).copied().unwrap_or_default();
            // A process whose start time cannot be read cannot be matched against the baseline:
            // it is a newcomer only when it was not known by pid either.
            let newcomer = !known.contains(&(p.pid, p.start_ticks))
                && p.session_id == my_session
                && p.start_ticks != 0;
            let identity = Identity { trust, newcomer };
            let action = self.rules.decide(
                &p.name,
                p.original_name.as_deref(),
                has_window,
                allowed,
                &self.extra_keep,
                identity,
            );
            if newcomer && !has_window && !trust.is_verified() && action == AppAction::Close {
                baseline.newcomers.push((
                    self.rules.friendly_name(
                        &p.name,
                        p.description.as_deref(),
                        p.product.as_deref(),
                    ),
                    p.name.clone(),
                ));
            }
            entries.push(self.entry_of(p, action, my_session));
        }
        entries
    }

    fn entry_of(&self, p: &ProcessEntry, action: AppAction, my_session: Option<u32>) -> Entry {
        let mut shown = p.name.clone();
        if action == AppAction::Kill
            && let Some(original) = p.original_name.as_deref()
            && !original.eq_ignore_ascii_case(&p.name)
            && self.rules.is_denied(original)
        {
            shown = format!("{} ({original})", p.name);
        }
        Entry {
            pid: p.pid,
            start_ticks: p.start_ticks,
            name: shown,
            friendly: self.rules.friendly_name(
                &p.name,
                p.description.as_deref(),
                p.product.as_deref(),
            ),
            action,
            own_session: p.session_id == my_session,
        }
    }

    /// One sweep while locked. Returns the names of apps that still need closing (shown on the
    /// blocking screen). `force`: the "Close these apps now" button: apps that were asked
    /// politely are force-killed now instead of after the grace period (never under polite).
    /// `report_only`: "Check this PC": list denied apps without closing anything.
    pub fn sweep(&self, force: bool, report_only: bool) -> Finding {
        let allowed = (self.teacher_allowed)();
        let polite = self.polite.is_polite();
        let mut still = Vec::new();
        let mut pending = Vec::new();
        let mut next_overlay: Option<u64> = None;
        let mut state = self.state();
        if state.disposed {
            return Finding::default();
        }
        let now = self.clock.now_ms();
        let mut baseline = std::mem::take(&mut state.baseline);
        let entries = self.enumerate(&allowed, &mut baseline);
        for (friendly, name) in std::mem::take(&mut baseline.newcomers) {
            // A background process that was not running when the lock began and cannot prove it is a
            // Microsoft system or FairPlay process: reported, then handled like an app in the way.
            self.report_once(
                &mut state,
                &format!("newcomer:{}", name.to_lowercase()),
                &format!("unverified background process: {friendly}"),
            );
        }
        state.baseline = baseline;
        let mut seen: HashSet<(u32, u64)> = HashSet::new();

        for e in &entries {
            let key = (e.pid, e.start_ticks);
            seen.insert(key);
            let id = ProcessId {
                pid: e.pid,
                started_ticks: e.start_ticks,
            };

            // Only act on processes in our own session. A denied app in another signed-in
            // user's session can't be killed from here and must not block the exam for ever:
            // report it so the invigilator can act, then move on.
            if !e.own_session {
                if e.action == AppAction::Kill && !report_only {
                    self.report_once(&mut state, &e.name, &format!("other session: {}", e.name));
                }
                continue;
            }

            if polite && !report_only && e.action != AppAction::Keep {
                // Nothing is closed without the student's yes; an agreed app is asked once and
                // never forced (never in `still`: no red screen).
                if self.polite.decide(e.action, id) != ProcessMove::AskToClose {
                    self.report_once(
                        &mut state,
                        &format!("kept:{}", e.friendly),
                        &kept_open_text(&e.friendly),
                    );
                    continue;
                }
                if let std::collections::hash_map::Entry::Vacant(slot) = state.closing.entry(key) {
                    self.procs.ask_to_close(e.pid, e.start_ticks);
                    slot.insert(Closing { asked_at: now });
                    self.report_once(
                        &mut state,
                        &format!("close:{}", e.friendly),
                        &format!("closed: {}", e.friendly),
                    );
                }
                let asked_at = state.closing.get(&key).map_or(now, |c| c.asked_at);
                if self.procs.is_running(e.pid, e.start_ticks)
                    && now.saturating_sub(asked_at) >= POLITE_CLOSE_GRACE_MS
                {
                    self.report_once(
                        &mut state,
                        &format!("kept:{}", e.friendly),
                        &kept_open_text(&e.friendly),
                    );
                }
                continue;
            }

            if e.action == AppAction::Kill {
                if report_only {
                    still.push(e.name.clone());
                    continue;
                }
                self.report_once(&mut state, &e.name, &e.name);
                if !self.procs.terminate(e.pid, e.start_ticks) {
                    // A denied app we cannot close is a real threat: keep blocking and report.
                    self.report_once(
                        &mut state,
                        &format!("killfail:{}", e.name),
                        &format!("could not close: {}", e.name),
                    );
                    still.push(e.name.clone());
                }
                continue;
            }

            if e.action != AppAction::Close || report_only {
                continue;
            }

            // Windowed, nobody allowed it: close politely, then force after the grace period.
            if !state.closing.contains_key(&key) {
                self.procs.ask_to_close(e.pid, e.start_ticks);
                let prior = state.asked_by_name.get(&e.name.to_lowercase()).copied();
                let asked = grace_start(prior, now);
                state.closing.insert(key, Closing { asked_at: asked });
                self.report_once(
                    &mut state,
                    &format!("close:{}", e.friendly),
                    &format!("closed: {}", e.friendly),
                );
            }
            let asked_at = state.closing.get(&key).map_or(now, |c| c.asked_at);
            state
                .asked_by_name
                .insert(e.name.to_lowercase(), (asked_at, now));
            if !self.procs.is_running(e.pid, e.start_ticks) {
                continue;
            }

            if force || now.saturating_sub(asked_at) >= POLITE_CLOSE_GRACE_MS {
                if self.procs.terminate(e.pid, e.start_ticks) {
                    self.report_once(
                        &mut state,
                        &format!("forced:{}", e.friendly),
                        &format!("force-closed: {}", e.friendly),
                    );
                } else {
                    // Typically an app running as administrator: a normal user can't close it.
                    self.report_once(
                        &mut state,
                        &format!("killfail:{}", e.friendly),
                        &format!("could not close: {}", e.friendly),
                    );
                    still.push(e.friendly.clone());
                }
                continue;
            }
            if force || past_overlay_grace(asked_at, now) {
                still.push(e.friendly.clone());
            } else {
                pending.push(e.friendly.clone());
                let left = OVERLAY_GRACE_MS.saturating_sub(now.saturating_sub(asked_at));
                next_overlay = Some(next_overlay.map_or(left, |n| n.min(left)));
            }
        }

        // Forget processes that are gone.
        state.closing.retain(|k, _| seen.contains(k));
        state
            .asked_by_name
            .retain(|_, (_, last)| now.saturating_sub(*last) <= RELAUNCH_WINDOW_MS);

        // When to look again: right after the overlay grace, right after the polite grace (so
        // the force-kill does not wait for the regular tick) and quickly while an app is being
        // closed (so its exit clears the blocking screen at once).
        let mut wake: Option<u64> = None;
        let mut want = |ms: u64| wake = Some(wake.map_or(ms, |w| w.min(ms)));
        if let Some(left) = next_overlay {
            want(left.saturating_add(100));
        }
        for (&(pid, start), closing) in &state.closing {
            if self.procs.is_running(pid, start) {
                want(
                    (closing.asked_at + POLITE_CLOSE_GRACE_MS + 150)
                        .saturating_sub(now)
                        .min(EXIT_POLL_MS),
                );
            }
        }

        still.sort_by_key(|s| s.to_lowercase());
        still.dedup();
        pending.sort_by_key(|s| s.to_lowercase());
        pending.dedup();
        Finding {
            still_running: still,
            pending,
            next_wake_ms: wake,
        }
    }

    /// What the policy says about every running process, with the given allowed list. Changes
    /// nothing.
    pub fn scan(&self, allowed: &[String]) -> Vec<Entry> {
        let state = self.state();
        if state.disposed {
            return Vec::new();
        }
        drop(state);
        // Listing only: nothing is a newcomer (the baseline is the lock's own, not this call's).
        self.enumerate(allowed, &mut Baseline::default())
    }

    /// The apps the lock would close (the question before the lock under the polite policy):
    /// windowed, in this session, not allowed. One per process, sorted by name.
    pub fn apps_in_the_way(&self, allowed: &[String]) -> Vec<AppInWay> {
        let found: Vec<AppInWay> = self
            .scan(allowed)
            .into_iter()
            .filter(|e| e.own_session && e.action == AppAction::Close)
            .map(|e| AppInWay {
                id: ProcessId {
                    pid: e.pid,
                    started_ticks: e.start_ticks,
                },
                name: e.friendly,
            })
            .collect();
        crate::polite::listing(&found)
    }

    /// The page's "quitApps" (before the lock): close exactly the apps the lock would close with
    /// `allowed`: politely, then (DKU only) force after the grace period, and return the friendly
    /// names of those still alive after `total_ms`.
    pub fn quit_apps(&self, allowed: &[String], total_ms: u64) -> Vec<String> {
        let polite = self.polite.is_polite();
        let mut targets: Vec<(u32, u64, String)> = Vec::new();
        {
            let mut state = self.state();
            if state.disposed {
                return Vec::new();
            }
            for e in self.enumerate(allowed, &mut Baseline::default()) {
                let id = ProcessId {
                    pid: e.pid,
                    started_ticks: e.start_ticks,
                };
                if e.own_session
                    && e.action == AppAction::Close
                    && (!polite || self.polite.decide(e.action, id) == ProcessMove::AskToClose)
                {
                    self.procs.ask_to_close(e.pid, e.start_ticks);
                    self.report_once(
                        &mut state,
                        &format!("close:{}", e.friendly),
                        &format!("closed: {}", e.friendly),
                    );
                    targets.push((e.pid, e.start_ticks, e.friendly));
                }
            }
        }
        let alive = |t: &(u32, u64, String)| self.procs.is_running(t.0, t.1);
        let started = self.clock.now_ms();
        let elapsed = || self.clock.now_ms().saturating_sub(started);
        while elapsed() < POLITE_CLOSE_GRACE_MS && targets.iter().any(alive) {
            (self.sleep)(100);
        }
        // The polite policy never forces: an app that does not close stays open and is
        // reported below.
        if !polite {
            for target in targets.iter().filter(|t| alive(t)) {
                if self.procs.terminate(target.0, target.1) {
                    let mut state = self.state();
                    self.report_once(
                        &mut state,
                        &format!("forced:{}", target.2),
                        &format!("force-closed: {}", target.2),
                    );
                }
            }
        }
        while elapsed() < total_ms && targets.iter().any(alive) {
            (self.sleep)(100);
        }
        let still: BTreeSet<(String, String)> = targets
            .iter()
            .filter(|t| alive(t))
            .map(|t| (t.2.to_lowercase(), t.2.clone()))
            .collect();
        let mut state = self.state();
        let names: Vec<String> = still.into_iter().map(|(_, name)| name).collect();
        for name in &names {
            if polite {
                self.report_once(&mut state, &format!("kept:{name}"), &kept_open_text(name));
            } else {
                self.report_once(
                    &mut state,
                    &format!("killfail:{name}"),
                    &format!("could not close: {name}"),
                );
            }
        }
        names
    }

    pub fn dispose(&self) {
        let mut state = self.state();
        state.disposed = true;
        state.closing.clear();
        state.asked_by_name.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{
        Events, FakeClock, FakeDesktop, FakeProcesses, FakeRules, entry, system_entry,
        webview_entry,
    };
    use fp_core::process_consent::{ClosePolicy, PreLockChoice};
    use std::sync::atomic::Ordering;

    #[test]
    fn preflight_distinguishes_local_close_local_denial_and_foreign_denial() {
        let sample = |friendly: &str, action, own_session| Entry {
            pid: 42,
            start_ticks: 1,
            name: friendly.into(),
            friendly: friendly.into(),
            action,
            own_session,
        };
        let result = preflight_apps(&[
            sample(" Editor ", AppAction::Close, true),
            sample("editor", AppAction::Close, true),
            sample("Remote", AppAction::Kill, true),
            sample("Foreign", AppAction::Kill, false),
            sample("Foreign editor", AppAction::Close, false),
        ]);
        assert_eq!(result.close, ["Editor"]);
        assert_eq!(result.blocked, ["Remote"]);
        assert_eq!(result.foreign, ["Foreign"]);
    }

    struct Rig {
        procs: Arc<FakeProcesses>,
        desktop: Arc<FakeDesktop>,
        clock: Arc<FakeClock>,
        events: Arc<Events>,
        polite: Arc<PoliteLock>,
        guard: ProcessGuard,
    }

    fn rig() -> Rig {
        let procs = Arc::new(FakeProcesses::default());
        procs.add(entry(1, 0, "fairplay.exe", 10));
        let desktop = Arc::new(FakeDesktop::new());
        let clock = Arc::new(FakeClock::default());
        clock.0.store(100_000, Ordering::SeqCst);
        let events = Arc::new(Events::default());
        let polite = Arc::new(PoliteLock::new());
        let c = clock.clone();
        let guard = ProcessGuard::new(
            procs.clone(),
            desktop.clone(),
            Arc::new(FakeRules),
            polite.clone(),
            clock.clone(),
            events.sink(),
            Arc::new(HiddenApps::new()),
            vec![],
            Arc::new(Vec::new),
        )
        .with_sleeper(Arc::new(move |ms| c.advance(ms)));
        Rig {
            procs,
            desktop,
            clock,
            events,
            polite,
            guard,
        }
    }

    fn windowed(r: &Rig, pid: u32, image: &str, start: u64) {
        r.procs.add(entry(pid, 4, image, start));
        r.desktop
            .add_window(i64::from(pid) as isize, pid, "App", true);
    }

    fn blocked(r: &Rig) -> Vec<String> {
        r.events.of(events::PROCESS_BLOCKED)
    }

    #[test]
    fn dku_windowed_app_is_asked_then_forced_after_the_grace() {
        let r = rig();
        windowed(&r, 100, "notepad.exe", 1000);
        let f = r.guard.sweep(false, false);
        assert_eq!(r.procs.asked(), vec![100]);
        assert!(f.still_running.is_empty(), "no red screen at once");
        assert_eq!(f.pending, vec!["notepad"]);
        assert_eq!(blocked(&r), vec!["closed: notepad"]);
        // after the overlay grace the screen shows, still no force
        r.clock.advance(OVERLAY_GRACE_MS);
        let f = r.guard.sweep(false, false);
        assert_eq!(f.still_running, vec!["notepad"]);
        assert!(r.procs.killed().is_empty());
        // after the polite grace it is force-closed
        r.clock.advance(POLITE_CLOSE_GRACE_MS - OVERLAY_GRACE_MS);
        let f = r.guard.sweep(false, false);
        assert_eq!(r.procs.killed(), vec![100]);
        assert!(f.still_running.is_empty());
        assert_eq!(
            blocked(&r),
            vec!["closed: notepad", "force-closed: notepad"]
        );
        // the asked-once rule: the same process is never asked twice
        assert_eq!(r.procs.asked(), vec![100]);
    }

    #[test]
    fn an_app_that_exits_on_its_own_after_the_request_is_left_alone() {
        let r = rig();
        windowed(&r, 100, "notepad.exe", 1000);
        r.procs.exit_on_close.lock().unwrap().insert(100);
        let f = r.guard.sweep(false, false);
        assert!(f.still_running.is_empty() && f.pending.is_empty() && f.next_wake_ms.is_none());
        assert!(r.procs.killed().is_empty());
    }

    #[test]
    fn the_close_now_button_forces_at_once_under_dku() {
        let r = rig();
        windowed(&r, 100, "notepad.exe", 1000);
        r.guard.sweep(false, false);
        r.clock.advance(100);
        let f = r.guard.sweep(true, false);
        assert_eq!(r.procs.killed(), vec![100]);
        assert!(f.still_running.is_empty());
    }

    #[test]
    fn an_unkillable_windowed_app_stays_on_the_blocking_screen_and_is_reported() {
        let r = rig();
        windowed(&r, 100, "elevated.exe", 1000);
        r.procs.unkillable.lock().unwrap().insert(100);
        r.guard.sweep(false, false);
        r.clock.advance(POLITE_CLOSE_GRACE_MS);
        let f = r.guard.sweep(false, false);
        assert_eq!(f.still_running, vec!["elevated"]);
        assert!(blocked(&r).contains(&"could not close: elevated".to_owned()));
        // reported once, not on every sweep
        r.guard.sweep(false, false);
        assert_eq!(
            blocked(&r)
                .iter()
                .filter(|d| d.starts_with("could not"))
                .count(),
            1
        );
    }

    #[test]
    fn windowless_and_system_apps_are_left_running() {
        let r = rig();
        r.procs.add(entry(100, 4, "backgroundsvc.exe", 1000));
        windowed(&r, 200, "explorer.exe", 2000);
        let f = r.guard.sweep(false, false);
        assert!(r.procs.asked().is_empty() && f.still_running.is_empty());
    }

    #[test]
    fn a_hidden_app_window_still_counts_as_a_window() {
        let r = rig();
        r.procs.add(entry(100, 4, "notepad.exe", 1000));
        let apps = Arc::new(HiddenApps::new());
        apps.insert(100);
        let guard = ProcessGuard::new(
            r.procs.clone(),
            r.desktop.clone(),
            Arc::new(FakeRules),
            r.polite.clone(),
            r.clock.clone(),
            r.events.sink(),
            apps,
            vec![],
            Arc::new(Vec::new),
        );
        guard.sweep(false, false);
        assert_eq!(r.procs.asked(), vec![100]);
    }

    #[test]
    fn teacher_allowed_apps_are_left_alone_and_the_list_is_read_every_sweep() {
        let r = rig();
        windowed(&r, 100, "calc.exe", 1000);
        let allowed = Arc::new(Mutex::new(vec!["calc".to_owned()]));
        let a = allowed.clone();
        let guard = ProcessGuard::new(
            r.procs.clone(),
            r.desktop.clone(),
            Arc::new(FakeRules),
            r.polite.clone(),
            r.clock.clone(),
            r.events.sink(),
            Arc::new(HiddenApps::new()),
            vec![],
            Arc::new(move || a.lock().unwrap().clone()),
        );
        guard.sweep(false, false);
        assert!(r.procs.asked().is_empty());
        allowed.lock().unwrap().clear();
        guard.sweep(false, false);
        assert_eq!(r.procs.asked(), vec![100]);
    }

    #[test]
    fn a_denied_app_is_killed_at_once_even_without_a_window() {
        let r = rig();
        r.procs.add(entry(100, 4, "anydesk.exe", 1000));
        let f = r.guard.sweep(false, false);
        assert_eq!(r.procs.killed(), vec![100]);
        assert!(f.still_running.is_empty());
        assert_eq!(blocked(&r), vec!["anydesk"]);
    }

    #[test]
    fn a_denied_app_that_cannot_be_killed_blocks_and_is_reported() {
        let r = rig();
        r.procs.add(entry(100, 4, "teamviewer.exe", 1000));
        r.procs.unkillable.lock().unwrap().insert(100);
        let f = r.guard.sweep(false, false);
        assert_eq!(f.still_running, vec!["teamviewer"]);
        assert_eq!(
            blocked(&r),
            vec!["teamviewer", "could not close: teamviewer"]
        );
    }

    #[test]
    fn a_renamed_denied_app_is_shown_with_its_original_name() {
        let r = rig();
        let mut e = entry(100, 4, "notes.exe", 1000);
        e.original_name = Some("AnyDesk".into());
        r.procs.add(e);
        r.guard.sweep(false, false);
        assert_eq!(r.procs.killed(), vec![100]);
        assert_eq!(blocked(&r), vec!["notes (AnyDesk)"]);
    }

    #[test]
    fn another_session_is_reported_when_denied_and_never_acted_on() {
        let r = rig();
        let mut e = entry(100, 4, "anydesk.exe", 1000);
        e.session_id = Some(7);
        r.procs.add(e);
        let mut w = entry(101, 4, "notepad.exe", 1001);
        w.session_id = Some(7);
        r.procs.add(w);
        r.desktop.add_window(101, 101, "App", true);
        let f = r.guard.sweep(false, false);
        assert!(r.procs.killed().is_empty() && r.procs.asked().is_empty());
        assert!(f.still_running.is_empty());
        assert_eq!(blocked(&r), vec!["other session: anydesk"]);
    }

    #[test]
    fn report_only_lists_denied_apps_and_closes_nothing() {
        let r = rig();
        r.procs.add(entry(100, 4, "anydesk.exe", 1000));
        windowed(&r, 101, "notepad.exe", 1001);
        let f = r.guard.sweep(false, true);
        assert_eq!(f.still_running, vec!["anydesk"]);
        assert!(
            r.procs.killed().is_empty() && r.procs.asked().is_empty() && blocked(&r).is_empty()
        );
    }

    #[test]
    fn a_relaunched_app_continues_the_grace_of_the_earlier_process() {
        let r = rig();
        windowed(&r, 100, "stubborn.exe", 1000);
        r.guard.sweep(false, false);
        r.clock.advance(2_500);
        r.guard.sweep(false, false);
        // the app restarts itself (new pid, new start time)
        r.procs.remove(100);
        windowed(&r, 101, "stubborn.exe", 1100);
        r.clock.advance(600);
        r.guard.sweep(false, false);
        assert_eq!(r.procs.killed(), vec![101], "the grace was not restarted");
        assert_eq!(grace_start(Some((5, 8)), 9_000), 5);
        assert_eq!(
            grace_start(Some((5, 8)), 8 + RELAUNCH_WINDOW_MS),
            8 + RELAUNCH_WINDOW_MS
        );
        assert_eq!(grace_start(None, 7), 7);
    }

    #[test]
    fn wake_times_follow_the_overlay_and_polite_grace() {
        let r = rig();
        windowed(&r, 100, "notepad.exe", 1000);
        let f = r.guard.sweep(false, false);
        assert_eq!(
            f.next_wake_ms,
            Some(EXIT_POLL_MS.min(OVERLAY_GRACE_MS + 100))
        );
        r.procs.remove(100);
        r.desktop.with(|s| s.windows.clear());
        let f = r.guard.sweep(false, false);
        assert_eq!(f.next_wake_ms, None);
    }

    // ---- background newcomers (hardening 2026-12-11) ----

    #[test]
    fn a_windowless_unverified_newcomer_is_reported_and_asked_but_the_baseline_is_accepted() {
        let r = rig();
        // running before the lock: part of the baseline, however unknown
        r.procs.add(entry(90, 4, "oldhelper.exe", 900));
        r.guard.sweep(false, false);
        assert!(r.procs.asked().is_empty());
        // started after the lock began
        r.procs.add(entry(91, 4, "svchost.exe", 1_000));
        r.guard.sweep(false, false);
        assert_eq!(r.procs.asked(), vec![91]);
        assert_eq!(
            blocked(&r),
            vec!["unverified background process: svchost", "closed: svchost"]
        );
        // reported once, not on every sweep
        r.guard.sweep(false, false);
        assert_eq!(
            blocked(&r)
                .iter()
                .filter(|d| d.starts_with("unverified"))
                .count(),
            1
        );
    }

    #[test]
    fn a_verified_or_windowed_or_other_session_newcomer_is_not_a_background_finding() {
        let r = rig();
        r.guard.sweep(false, false);
        r.procs.add(system_entry(92, 4, "svchost.exe", 2_000));
        r.procs.add(webview_entry(93, 1, 2_100));
        r.procs.add(entry(94, 1, "mychild.exe", 2_200));
        let mut foreign = entry(95, 4, "other.exe", 2_300);
        foreign.session_id = Some(7);
        r.procs.add(foreign);
        r.guard.sweep(false, false);
        assert!(r.procs.asked().is_empty() && r.procs.killed().is_empty());
        assert!(blocked(&r).is_empty());
    }

    #[test]
    fn under_the_polite_policy_a_newcomer_is_only_asked_after_the_students_yes() {
        let r = rig();
        r.polite.set_policy(ClosePolicy::Polite);
        r.guard.sweep(false, false);
        r.procs.add(entry(96, 4, "dropper.exe", 3_000));
        r.guard.sweep(false, false);
        assert!(r.procs.asked().is_empty() && r.procs.killed().is_empty());
        assert!(blocked(&r).contains(&"unverified background process: dropper".to_owned()));
        let f = r.guard.sweep(false, false);
        assert!(f.still_running.is_empty());
        assert!(r.procs.killed().is_empty());
    }

    // ---- polite ----

    fn agree(r: &Rig, pid: u32, start: u64, name: &str) {
        r.polite.set_policy(ClosePolicy::Polite);
        r.polite.record(
            PreLockChoice::CloseListed,
            &[AppInWay {
                id: ProcessId {
                    pid,
                    started_ticks: start,
                },
                name: name.into(),
            }],
        );
    }

    #[test]
    fn polite_without_consent_only_reports_once_and_never_blocks() {
        let r = rig();
        r.polite.set_policy(ClosePolicy::Polite);
        windowed(&r, 100, "notepad.exe", 1000);
        r.procs.add(entry(101, 4, "anydesk.exe", 1001));
        for _ in 0..3 {
            let f = r.guard.sweep(false, false);
            assert!(f.still_running.is_empty() && f.pending.is_empty());
            r.clock.advance(5_000);
        }
        assert!(r.procs.killed().is_empty() && r.procs.asked().is_empty());
        let mut got = blocked(&r);
        got.sort();
        assert_eq!(
            got,
            vec![
                "kept open by the student: anydesk",
                "kept open by the student: notepad"
            ]
        );
    }

    #[test]
    fn polite_agreed_app_is_asked_once_and_never_forced() {
        let r = rig();
        windowed(&r, 100, "notepad.exe", 1000);
        agree(&r, 100, 1000, "notepad");
        let f = r.guard.sweep(false, false);
        assert_eq!(r.procs.asked(), vec![100]);
        assert!(f.still_running.is_empty());
        r.clock.advance(POLITE_CLOSE_GRACE_MS + 1);
        r.guard.sweep(true, false); // even the force button never forces under polite
        r.guard.sweep(false, false);
        assert_eq!(r.procs.asked(), vec![100], "asked once");
        assert!(r.procs.killed().is_empty(), "polite never kills");
        let mut got = blocked(&r);
        got.sort();
        assert_eq!(
            got,
            vec!["closed: notepad", "kept open by the student: notepad",],
            "the app that ignored the request is reported, never forced"
        );
    }

    #[test]
    fn polite_app_started_after_the_lock_is_asked_to_quit_once_and_never_forced() {
        // Owner decision 2026-12-07: apps are closed, never kept. The answer covers an app that
        // starts while the lock is on, also when no app was in the way (no question was asked).
        let r = rig();
        r.polite.set_policy(ClosePolicy::Polite);
        r.polite.record(PreLockChoice::NothingInTheWay, &[]);
        assert!(r.guard.sweep(false, false).still_running.is_empty());
        assert!(r.procs.asked().is_empty());
        windowed(&r, 200, "calc.exe", 2000);
        r.clock.advance(1_000);
        let f = r.guard.sweep(false, false);
        assert_eq!(
            r.procs.asked(),
            vec![200],
            "asked to quit at the next sweep"
        );
        assert!(
            f.still_running.is_empty(),
            "polite never shows the blocking screen"
        );
        r.clock.advance(POLITE_CLOSE_GRACE_MS + 1);
        r.guard.sweep(true, false);
        r.guard.sweep(false, false);
        assert_eq!(r.procs.asked(), vec![200], "asked once");
        assert!(r.procs.killed().is_empty());
        let mut got = blocked(&r);
        got.sort();
        assert_eq!(got, vec!["closed: calc", "kept open by the student: calc"]);
    }

    #[test]
    fn polite_a_denied_app_started_after_the_lock_is_asked_never_killed() {
        let r = rig();
        r.polite.set_policy(ClosePolicy::Polite);
        r.polite.record(PreLockChoice::NothingInTheWay, &[]);
        r.procs.add(entry(300, 4, "anydesk.exe", 3000));
        r.guard.sweep(false, false);
        assert_eq!(r.procs.asked(), vec![300]);
        assert!(r.procs.killed().is_empty());
    }

    #[test]
    fn polite_nothing_in_the_way_refused_with_a_listed_app_stays_hands_off() {
        let r = rig();
        windowed(&r, 100, "notepad.exe", 1000);
        r.polite.set_policy(ClosePolicy::Polite);
        r.polite.record(
            PreLockChoice::NothingInTheWay,
            &[AppInWay {
                id: ProcessId {
                    pid: 100,
                    started_ticks: 1000,
                },
                name: "notepad".into(),
            }],
        );
        r.guard.sweep(false, false);
        assert!(r.procs.asked().is_empty() && r.procs.killed().is_empty());
        assert_eq!(blocked(&r), vec!["kept open by the student: notepad"]);
    }

    #[test]
    fn polite_never_kills_a_denied_app_even_when_agreed() {
        let r = rig();
        r.procs.add(entry(100, 4, "anydesk.exe", 1000));
        agree(&r, 100, 1000, "anydesk");
        r.guard.sweep(false, false);
        assert!(r.procs.killed().is_empty());
        assert_eq!(r.procs.asked(), vec![100]);
    }

    #[test]
    fn polite_a_process_with_an_unreadable_start_time_is_never_acted_on() {
        let r = rig();
        windowed(&r, 100, "calc.exe", 0);
        agree(&r, 100, 1000, "notepad");
        r.guard.sweep(false, false);
        assert!(r.procs.asked().is_empty());
        assert_eq!(blocked(&r), vec!["kept open by the student: calc"]);
    }

    #[test]
    fn polite_a_process_that_exits_is_not_reported_as_kept() {
        let r = rig();
        windowed(&r, 100, "notepad.exe", 1000);
        r.procs.exit_on_close.lock().unwrap().insert(100);
        agree(&r, 100, 1000, "notepad");
        r.guard.sweep(false, false);
        r.clock.advance(POLITE_CLOSE_GRACE_MS + 1);
        r.guard.sweep(false, false);
        assert_eq!(blocked(&r), vec!["closed: notepad"]);
    }

    // ---- quit_apps / scan ----

    #[test]
    fn quit_apps_dku_asks_then_forces_and_reports_survivors() {
        let r = rig();
        windowed(&r, 100, "notepad.exe", 1000);
        windowed(&r, 101, "stuck.exe", 1001);
        r.procs.unkillable.lock().unwrap().insert(101);
        r.procs.exit_on_close.lock().unwrap().insert(100);
        let still = r.guard.quit_apps(&[], 10_000);
        assert_eq!(r.procs.asked(), vec![100, 101]);
        assert_eq!(still, vec!["stuck"]);
        assert!(blocked(&r).contains(&"could not close: stuck".to_owned()));
    }

    #[test]
    fn quit_apps_forces_what_ignores_the_request() {
        let r = rig();
        windowed(&r, 100, "notepad.exe", 1000);
        let still = r.guard.quit_apps(&[], 10_000);
        assert_eq!(r.procs.killed(), vec![100]);
        assert!(still.is_empty());
        assert!(blocked(&r).contains(&"force-closed: notepad".to_owned()));
    }

    #[test]
    fn quit_apps_polite_asks_the_listed_apps_and_never_forces() {
        let r = rig();
        windowed(&r, 100, "notepad.exe", 1000);
        windowed(&r, 101, "calc.exe", 1001);
        agree(&r, 100, 1000, "notepad");
        let still = r.guard.quit_apps(&[], 6_000);
        assert_eq!(r.procs.asked(), vec![100, 101]);
        assert!(r.procs.killed().is_empty());
        assert_eq!(still, vec!["calc", "notepad"]);
        assert!(blocked(&r).contains(&"kept open by the student: notepad".to_owned()));
    }

    #[test]
    fn quit_apps_polite_without_an_answer_asks_nothing() {
        let r = rig();
        windowed(&r, 100, "notepad.exe", 1000);
        r.polite.set_policy(ClosePolicy::Polite);
        assert!(r.guard.quit_apps(&[], 1_000).is_empty());
        assert!(r.procs.asked().is_empty() && r.procs.killed().is_empty());
    }

    #[test]
    fn apps_in_the_way_lists_the_windowed_unallowed_apps_sorted_once() {
        let r = rig();
        windowed(&r, 100, "zebra.exe", 1000);
        windowed(&r, 101, "alpha.exe", 1001);
        windowed(&r, 102, "explorer.exe", 1002);
        r.procs.add(entry(103, 4, "service.exe", 1003));
        let list = r.guard.apps_in_the_way(&[]);
        assert_eq!(
            list.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
            vec!["alpha", "zebra"]
        );
        assert!(r.procs.asked().is_empty(), "the scan changes nothing");
        assert!(
            r.guard
                .scan(&["alpha".into()])
                .iter()
                .any(|e| e.name == "alpha" && e.action == AppAction::Keep)
        );
    }

    #[test]
    fn readiness_blocked_list_only_warns_about_denied_apps_in_this_session() {
        let entries = [
            Entry {
                pid: 1,
                start_ticks: 1,
                name: "local.exe".into(),
                friendly: "Local app".into(),
                action: AppAction::Kill,
                own_session: true,
            },
            Entry {
                pid: 2,
                start_ticks: 2,
                name: "remote.exe".into(),
                friendly: "Other user app".into(),
                action: AppAction::Kill,
                own_session: false,
            },
            Entry {
                pid: 3,
                start_ticks: 3,
                name: "document.exe".into(),
                friendly: "Document".into(),
                action: AppAction::Close,
                own_session: true,
            },
        ];
        let found = preflight_apps(&entries);
        assert_eq!(found.blocked, ["Local app"]);
        assert_eq!(found.foreign, ["Other user app"]);
        assert_eq!(found.close, ["Document"]);
    }

    #[test]
    fn a_disposed_guard_does_nothing() {
        let r = rig();
        windowed(&r, 100, "notepad.exe", 1000);
        r.guard.dispose();
        assert_eq!(r.guard.sweep(false, false), Finding::default());
        assert!(r.guard.scan(&[]).is_empty() && r.guard.quit_apps(&[], 1000).is_empty());
        assert!(r.procs.asked().is_empty());
    }
}
