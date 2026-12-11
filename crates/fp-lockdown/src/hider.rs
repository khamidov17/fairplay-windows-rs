//! Window hiding while locked (C# `WindowHider`), adapted from Safe Exam Browser's
//! ApplicationMonitor: hides every visible top-level window that does not belong to FairPlay
//! (our process and its children, e.g. the WebView2 browser processes). This catches what the
//! foreground guard cannot: always-on-top overlays, transparent "cheat" windows and apps that
//! never take focus. This class only hides; closing windowed apps that nobody allowed is the
//! process guard's job, which counts the app windows hidden here as windows.
//!
//! Under the polite policy a window of a program the student did not agree to is never hidden,
//! only reported once ("kept open by the student: ..."). On the separate exam desktop
//! `EnumWindows` only sees that desktop, so this is a cheap backstop; on the normal desktop
//! (fallback) it is a main defence.
//!
//! Every hidden window is recorded in a file BEFORE it is hidden and shown again on unlock, by
//! the watchdog, at next launch or by `--restore-only` ([`restore_from_file`]).

use crate::events::{self, EventSink, LogSink};
use crate::foreground::VpnFront;
use crate::polite::{PoliteLock, kept_open_text};
use crate::ports::{DesktopHost, Hwnd, ProcessHost, trust_of_processes};
use fp_core::process_consent::ProcessId;
use fp_core::process_trust::Trust;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub const FILE_NAME: &str = "hidden-windows.json";

/// Pids whose APP windows we hid. A hidden window is no longer visible, so without this the
/// process guard would treat the app as background and never close it. Shared between the hider
/// and the process guard for the life of one lock.
#[derive(Debug, Default)]
pub struct HiddenApps(Mutex<BTreeSet<u32>>);

impl HiddenApps {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn insert(&self, pid: u32) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).insert(pid);
    }
    pub fn contains(&self, pid: u32) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&pid)
    }
    pub fn clear(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

// Processes whose windows are never touched: shell hosts (re-showing a hidden Start/Search
// CoreWindow on unlock would pop it open: the overlay closer handles those with Esc), system
// UI, and Microsoft accessibility / input tools a student may need. The name alone is not enough:
// only a Microsoft-signed image in a system folder is exempt (`Trust::MicrosoftSystem`); a program
// merely called explorer.exe is hidden like any other.
const NEVER_HIDE_PROCESSES: &[&str] = &[
    "explorer.exe",
    "dwm.exe",
    "csrss.exe",
    "winlogon.exe",
    "logonui.exe",
    "lockapp.exe",
    "startmenuexperiencehost.exe",
    "searchhost.exe",
    "searchapp.exe",
    "shellexperiencehost.exe",
    "shellhost.exe",
    "textinputhost.exe",
    "tabtip.exe",
    "ctfmon.exe",
    "osk.exe",
    "magnify.exe",
    "narrator.exe",
    "sethc.exe",
    "consent.exe",
];

// File Explorer folder windows ARE hidden even though explorer.exe is otherwise exempt.
const ALWAYS_HIDE_CLASSES: &[&str] = &["CabinetWClass", "ExploreWClass"];

const NEVER_HIDE_CLASSES: &[&str] = &[
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
];

/// Names of Cisco programs that must never be allowed in front, whatever started them
/// (C# `VpnPolicy.IsCiscoImageName`).
pub fn is_cisco_image_name(exe_name: &str) -> bool {
    let base = exe_name.rsplit(['\\', '/']).next().unwrap_or(exe_name);
    let stem = base.rsplit_once('.').map_or(base, |(stem, _)| stem);
    let n = stem.to_lowercase();
    matches!(
        n.as_str(),
        "csc_ui"
            | "vpnui"
            | "vpndownloader"
            | "vpnagent"
            | "acuninstallhost"
            | "uninstall"
            | "dart"
            | "acwebhelper"
            | "acsocktun"
            | "aciseagent"
    ) || n.starts_with("cisco")
        || n.starts_with("anyconnect")
        || n.starts_with("csc_")
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
struct Recorded {
    hwnd: i64,
    pid: u32,
    class: String,
}

pub struct WindowHider {
    desktop: Arc<dyn DesktopHost>,
    procs: Arc<dyn ProcessHost>,
    polite: Arc<PoliteLock>,
    vpn: Arc<VpnFront>,
    hidden_apps: Arc<HiddenApps>,
    event: EventSink,
    log: LogSink,
    dir: PathBuf,
    hidden: BTreeMap<Hwnd, Recorded>,
    persisted: Option<Vec<u8>>,
    reported_pids: HashSet<u32>,
    failed_reported: HashSet<Hwnd>,
    kept_reported: HashSet<u32>,
}

impl WindowHider {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        desktop: Arc<dyn DesktopHost>,
        procs: Arc<dyn ProcessHost>,
        polite: Arc<PoliteLock>,
        vpn: Arc<VpnFront>,
        hidden_apps: Arc<HiddenApps>,
        event: EventSink,
        log: LogSink,
        dir: PathBuf,
    ) -> Self {
        Self {
            desktop,
            procs,
            polite,
            vpn,
            hidden_apps,
            event,
            log,
            dir,
            hidden: BTreeMap::new(),
            persisted: None,
            reported_pids: HashSet::new(),
            failed_reported: HashSet::new(),
            kept_reported: HashSet::new(),
        }
    }

    pub fn hidden_count(&self) -> usize {
        self.hidden.len()
    }

    /// One sweep. Call about once a second.
    pub fn sweep(&mut self) {
        let processes = self.procs.processes();
        let my_pid = self.procs.my_pid();
        let image_of: BTreeMap<u32, (&str, u32)> = processes
            .iter()
            .map(|p| (p.pid, (p.image_name.as_str(), p.parent_pid)))
            .collect();
        // Identity, not names: our own tree is found by parent pid AND creation time, and a system
        // exemption needs a verified Microsoft image.
        let trust = trust_of_processes(&processes, my_pid);
        let mut ours = our_tree(my_pid, &trust);
        // A Cisco program started by the VPN client is never "ours": only the exact GUI the
        // budget allows stays visible.
        ours.retain(|&pid| {
            pid == my_pid
                || image_of
                    .get(&pid)
                    .is_none_or(|(exe, _)| !is_cisco_image_name(exe))
        });

        for window in self.desktop.top_level_windows() {
            if !window.visible {
                continue;
            }
            let pid = window.pid;
            if pid == 0 || ours.contains(&pid) || self.vpn.holds(pid) {
                continue;
            }
            let exe = image_of.get(&pid).map_or("", |(exe, _)| *exe).to_owned();
            let class = window.class.as_str();
            let exempt_exe = NEVER_HIDE_PROCESSES.contains(&exe.to_lowercase().as_str())
                && trust.get(&pid) == Some(&Trust::MicrosoftSystem);
            if exempt_exe && !ALWAYS_HIDE_CLASSES.contains(&class) {
                continue;
            }
            if NEVER_HIDE_CLASSES.contains(&class) || !window.has_area {
                continue;
            }

            if self.polite.is_polite() {
                let id = ProcessId {
                    pid,
                    started_ticks: self.procs.start_ticks(pid),
                };
                if !self.polite.may_hide_window(id) {
                    if self.kept_reported.insert(pid) {
                        (self.event)(events::PROCESS_BLOCKED, &kept_open_text(&exe));
                    }
                    continue;
                }
            }
            let recorded = Recorded {
                hwnd: window.hwnd as i64,
                pid,
                class: class.to_owned(),
            };
            if self.hidden.get(&window.hwnd) != Some(&recorded) {
                let previous = self.hidden.insert(window.hwnd, recorded);
                if !self.persist() {
                    if let Some(previous) = previous {
                        self.hidden.insert(window.hwnd, previous);
                    } else {
                        self.hidden.remove(&window.hwnd);
                    }
                    if self.failed_reported.insert(window.hwnd) {
                        (self.event)(
                            events::CLIENT_WINDOW_HIDE_FAILED,
                            "window journal unavailable",
                        );
                    }
                    continue;
                }
            }
            if !self.journal_owned() {
                if self.failed_reported.insert(window.hwnd) {
                    (self.event)(
                        events::CLIENT_WINDOW_HIDE_FAILED,
                        "window journal unavailable",
                    );
                }
                continue;
            }
            if self.desktop.is_app_window(window.hwnd) {
                self.hidden_apps.insert(pid);
            }
            self.desktop.hide(window.hwnd);

            if self.desktop.is_visible(window.hwnd) {
                // Typically an elevated window (UIPI). Report once per window; it stays covered
                // by our topmost window and the foreground guard.
                if self.failed_reported.insert(window.hwnd) {
                    (self.event)(
                        events::CLIENT_WINDOW_HIDE_FAILED,
                        &format!("{exe} ({class})"),
                    );
                }
            } else if self.reported_pids.insert(pid) {
                (self.event)(events::CLIENT_WINDOW_HIDDEN, &format!("{exe} ({class})"));
            }
        }
    }

    /// Show everything we hid (this instance).
    pub fn restore_all(&mut self) {
        let expected = self.persisted.clone();
        self.hidden.retain(|&hwnd, recorded| {
            if !self.desktop.is_window(hwnd) || !same_window(&*self.desktop, hwnd, recorded) {
                return false;
            }
            self.desktop.show_no_activate(hwnd);
            !self.desktop.is_visible(hwnd)
        });
        self.hidden_apps.clear();
        if let Some(expected) = expected {
            let path = self.dir.join(FILE_NAME);
            if self.hidden.is_empty() {
                if crate::journal::remove_matching(&path, &expected).is_ok() {
                    self.persisted = None;
                }
            } else if crate::journal::read(&path, 256 * 1024).ok().as_ref() == Some(&expected) {
                let _ = self.persist();
            }
        }
        (self.log)("shell", "hidden window restoration attempted");
    }

    fn journal_owned(&self) -> bool {
        let path = self.dir.join(FILE_NAME);
        match &self.persisted {
            Some(expected) => {
                crate::journal::read(&path, 256 * 1024).ok().as_ref() == Some(expected)
            }
            None => matches!(
                std::fs::symlink_metadata(&path),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound
            ),
        }
    }

    fn persist(&mut self) -> bool {
        let path = self.dir.join(FILE_NAME);
        if !self.journal_owned() {
            return false;
        }
        let entries: Vec<&Recorded> = self.hidden.values().collect();
        let Ok(json) = serde_json::to_vec(&entries) else {
            return false;
        };
        if crate::journal::write(&path, &json).is_err() {
            return false;
        }
        self.persisted = Some(json);
        true
    }
}

/// The recorded window is still the same window: handle values are reused by Windows, so the
/// owning pid and class must still match (a reused handle is left alone).
fn same_window(desktop: &dyn DesktopHost, hwnd: Hwnd, recorded: &Recorded) -> bool {
    desktop
        .top_level_windows()
        .iter()
        .find(|w| w.hwnd == hwnd)
        .is_some_and(|w| w.pid == recorded.pid && w.class == recorded.class)
}

/// FairPlay's own processes: this process, its verified descendants (parent pid and creation time
/// checked) and the WebView2 runtime processes among them.
fn our_tree(my_pid: u32, trust: &BTreeMap<u32, Trust>) -> BTreeSet<u32> {
    let mut ours: BTreeSet<u32> = trust
        .iter()
        .filter(|(_, trust)| trust.is_ours())
        .map(|(&pid, _)| pid)
        .collect();
    ours.insert(my_pid);
    ours
}

/// Show windows recorded by a locked run that died. Safe to call any time, from any process.
/// Understands the C# format (`[handle, ...]`) too. Returns how many windows were shown again.
pub fn restore_from_file(dir: &Path, desktop: &dyn DesktopHost) -> usize {
    let path = dir.join(FILE_NAME);
    let Ok(bytes) = crate::journal::read(&path, 256 * 1024) else {
        return 0;
    };
    let mut shown = 0;
    let mut incomplete = false;
    let current = desktop.top_level_windows();
    if let Ok(entries) = serde_json::from_slice::<Vec<Recorded>>(&bytes) {
        for entry in &entries {
            let hwnd = entry.hwnd as Hwnd;
            if current
                .iter()
                .any(|w| w.hwnd == hwnd && w.pid == entry.pid && w.class == entry.class)
            {
                desktop.show_no_activate(hwnd);
                if desktop.is_visible(hwnd) {
                    shown += 1;
                } else {
                    incomplete = true;
                }
            }
        }
    } else if let Ok(handles) = serde_json::from_slice::<Vec<i64>>(&bytes) {
        for handle in handles {
            let hwnd = handle as Hwnd;
            if desktop.is_window(hwnd) {
                desktop.show_no_activate(hwnd);
                if desktop.is_visible(hwnd) {
                    shown += 1;
                } else {
                    incomplete = true;
                }
            }
        }
    } else {
        return 0;
    }
    if !incomplete {
        let _ = crate::journal::remove_matching(&path, &bytes);
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{
        Events, FakeDesktop, FakeProcesses, entry, system_entry, temp_dir, webview_entry,
    };
    use fp_core::process_consent::{ClosePolicy, PreLockChoice};

    struct Rig {
        desktop: Arc<FakeDesktop>,
        procs: Arc<FakeProcesses>,
        polite: Arc<PoliteLock>,
        vpn: Arc<VpnFront>,
        apps: Arc<HiddenApps>,
        events: Arc<Events>,
        dir: PathBuf,
        hider: WindowHider,
    }

    fn rig() -> Rig {
        let desktop = Arc::new(FakeDesktop::new());
        let procs = Arc::new(FakeProcesses::default());
        procs.add(entry(1, 0, "fairplay.exe", 10));
        procs.add(webview_entry(2, 1, 20));
        procs.add(webview_entry(3, 2, 30));
        procs.add(entry(100, 4, "notepad.exe", 1000));
        procs.add(system_entry(200, 4, "explorer.exe", 2000));
        let polite = Arc::new(PoliteLock::new());
        let vpn = Arc::new(VpnFront::new());
        let apps = Arc::new(HiddenApps::new());
        let events = Arc::new(Events::default());
        let dir = temp_dir("hider");
        let hider = WindowHider::new(
            desktop.clone(),
            procs.clone(),
            polite.clone(),
            vpn.clone(),
            apps.clone(),
            events.sink(),
            crate::events::null_log(),
            dir.clone(),
        );
        Rig {
            desktop,
            procs,
            polite,
            vpn,
            apps,
            events,
            dir,
            hider,
        }
    }

    #[test]
    fn unavailable_journal_keeps_the_window_visible_and_does_not_mark_it_hidden() {
        let mut r = rig();
        r.desktop.add_window(50, 100, "Notepad", true);
        std::fs::create_dir(r.dir.join(FILE_NAME)).unwrap();
        r.hider.sweep();
        assert!(r.desktop.visible(50));
        assert!(!r.apps.contains(100));
        assert_eq!(r.hider.hidden_count(), 0);
        std::fs::remove_dir(r.dir.join(FILE_NAME)).unwrap();
        r.hider.sweep();
        assert!(!r.desktop.visible(50));
        let records: Vec<Recorded> =
            serde_json::from_slice(&std::fs::read(r.dir.join(FILE_NAME)).unwrap()).unwrap();
        assert_eq!(records.len(), 1);
    }

    #[test]
    fn reused_window_handle_is_rejournaled_before_hiding_and_restored() {
        for crash in [false, true] {
            let mut r = rig();
            r.desktop.add_window(50, 100, "Notepad", true);
            r.hider.sweep();
            r.desktop.with(|state| {
                state.windows[0].entry.pid = 555;
                state.windows[0].entry.class = "Replacement".into();
                state.windows[0].entry.visible = true;
            });
            r.hider.sweep();
            assert!(!r.desktop.visible(50));
            let records: Vec<Recorded> =
                serde_json::from_slice(&std::fs::read(r.dir.join(FILE_NAME)).unwrap()).unwrap();
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].pid, 555);
            assert_eq!(records[0].class, "Replacement");
            if crash {
                assert_eq!(restore_from_file(&r.dir, &*r.desktop), 1);
            } else {
                r.hider.restore_all();
            }
            assert!(r.desktop.visible(50));
            assert!(!r.dir.join(FILE_NAME).exists());
        }
    }

    #[test]
    fn reused_window_stays_visible_when_rejournaling_fails() {
        let mut r = rig();
        r.desktop.add_window(50, 100, "Notepad", true);
        r.hider.sweep();
        r.desktop.with(|state| {
            state.windows[0].entry.pid = 555;
            state.windows[0].entry.visible = true;
        });
        std::fs::remove_file(r.dir.join(FILE_NAME)).unwrap();
        std::fs::create_dir(r.dir.join(FILE_NAME)).unwrap();
        r.hider.sweep();
        assert!(r.desktop.visible(50));
        assert!(!r.apps.contains(555));
        assert_eq!(r.hider.hidden[&50].pid, 100);
        std::fs::remove_dir(r.dir.join(FILE_NAME)).unwrap();
        std::fs::write(r.dir.join(FILE_NAME), r.hider.persisted.as_ref().unwrap()).unwrap();
        r.hider.sweep();
        assert!(!r.desktop.visible(50));
        r.hider.restore_all();
        assert!(r.desktop.visible(50));
    }

    #[test]
    fn reappearing_window_is_not_hidden_after_journal_authority_is_lost() {
        for deleted in [false, true] {
            let mut r = rig();
            r.desktop.add_window(50, 100, "Notepad", true);
            r.hider.sweep();
            r.desktop
                .with(|state| state.windows[0].entry.visible = true);
            let path = r.dir.join(FILE_NAME);
            if deleted {
                std::fs::remove_file(&path).unwrap();
            } else {
                std::fs::write(&path, b"changed evidence").unwrap();
            }
            r.hider.sweep();
            assert!(r.desktop.visible(50));
            if deleted {
                assert!(!path.exists());
            } else {
                assert_eq!(std::fs::read(path).unwrap(), b"changed evidence");
            }
        }
    }

    #[test]
    fn sweep_preserves_unowned_or_changed_recovery_evidence() {
        for prior_sweep in [false, true] {
            let mut r = rig();
            if prior_sweep {
                r.desktop.add_window(49, 100, "Notepad", true);
                r.hider.sweep();
            }
            let path = r.dir.join(FILE_NAME);
            std::fs::write(&path, b"other recovery evidence").unwrap();
            r.desktop.add_window(50, 100, "Notepad", true);
            r.hider.sweep();
            assert!(r.desktop.visible(50));
            assert_eq!(std::fs::read(&path).unwrap(), b"other recovery evidence");
            r.hider.restore_all();
            assert_eq!(std::fs::read(&path).unwrap(), b"other recovery evidence");
        }
    }

    #[test]
    fn refused_window_restoration_keeps_the_journal_for_a_later_retry() {
        let mut r = rig();
        r.desktop.add_window(50, 100, "Notepad", true);
        r.hider.sweep();
        r.desktop.with(|state| state.refuse_show = true);
        r.hider.restore_all();
        assert_eq!(r.hider.hidden_count(), 1);
        assert_eq!(restore_from_file(&r.dir, &*r.desktop), 0);
        assert!(r.dir.join(FILE_NAME).exists());
        r.desktop.with(|state| state.refuse_show = false);
        assert_eq!(restore_from_file(&r.dir, &*r.desktop), 1);
        assert!(!r.dir.join(FILE_NAME).exists());
        assert!(r.desktop.visible(50));
    }

    #[test]
    fn hides_foreign_windows_and_records_before_hiding() {
        let mut r = rig();
        r.desktop.add_window(50, 100, "Notepad", true);
        r.hider.sweep();
        assert!(!r.desktop.visible(50));
        assert!(r.dir.join(FILE_NAME).exists());
        assert!(
            r.apps.contains(100),
            "an APP window hidden still counts as a window"
        );
        assert_eq!(
            r.events.of(events::CLIENT_WINDOW_HIDDEN),
            vec!["notepad.exe (Notepad)"]
        );
        // a second sweep does not re-report
        r.desktop.add_window(51, 100, "Notepad", true);
        r.hider.sweep();
        assert_eq!(r.events.of(events::CLIENT_WINDOW_HIDDEN).len(), 1);
    }

    #[test]
    fn never_touches_our_own_tree_the_shell_or_the_desktop() {
        let mut r = rig();
        r.desktop.add_window(60, 1, "Own", true);
        r.desktop.add_window(61, 2, "Chrome_WidgetWin_1", false);
        r.desktop.add_window(62, 3, "Chrome_WidgetWin_1", false);
        r.desktop.add_window(63, 200, "Shell_TrayWnd", false);
        r.desktop.add_window(64, 200, "Progman", false);
        r.desktop
            .add_window(65, 200, "Windows.UI.Core.CoreWindow", false);
        r.desktop.add_window(66, 100, "WorkerW", false);
        r.hider.sweep();
        for h in 60..=66 {
            assert!(r.desktop.visible(h), "window {h} must stay visible");
        }
    }

    #[test]
    fn a_program_merely_named_like_a_system_process_is_not_exempt() {
        let mut r = rig();
        // not Microsoft-signed / not in a system folder: no evidence at all
        r.procs.add(entry(300, 4, "explorer.exe", 3000));
        r.procs.add(entry(301, 4, "osk.exe", 3001));
        r.desktop.add_window(310, 300, "FakeShell", true);
        r.desktop.add_window(311, 301, "OSKMainClass", true);
        // a genuine one is left alone
        r.procs.add(system_entry(302, 4, "osk.exe", 3002));
        r.desktop.add_window(312, 302, "OSKMainClass", true);
        r.hider.sweep();
        assert!(!r.desktop.visible(310));
        assert!(!r.desktop.visible(311));
        assert!(r.desktop.visible(312));
    }

    #[test]
    fn our_tree_needs_the_creation_time_of_the_parent() {
        let mut r = rig();
        // pid 5 claims parent 1 but started BEFORE it: the parent pid was reused, not ours
        r.procs.add(entry(5, 1, "helper.exe", 5));
        // a webview2 look-alike whose parent is not ours
        r.procs.add(webview_entry(6, 4, 3000));
        // a child of ours without a readable start time
        r.procs.add(entry(7, 1, "unreadable.exe", 0));
        // a real child of ours
        r.procs.add(entry(8, 1, "child.exe", 40));
        for (hwnd, pid) in [(81, 5), (82, 6), (83, 7), (84, 8)] {
            r.desktop.add_window(hwnd, pid, "Window", true);
        }
        r.hider.sweep();
        assert!(!r.desktop.visible(81));
        assert!(!r.desktop.visible(82));
        assert!(!r.desktop.visible(83));
        assert!(r.desktop.visible(84));
    }

    #[test]
    fn explorer_folder_windows_are_hidden_but_not_the_shell() {
        let mut r = rig();
        r.desktop.add_window(70, 200, "CabinetWClass", true);
        r.desktop.add_window(71, 200, "ExploreWClass", true);
        r.desktop.add_window(72, 200, "SomethingElse", true);
        r.hider.sweep();
        assert!(!r.desktop.visible(70) && !r.desktop.visible(71));
        assert!(r.desktop.visible(72));
    }

    #[test]
    fn invisible_empty_and_ownerless_windows_are_skipped() {
        let mut r = rig();
        r.desktop.add_window(80, 100, "A", true);
        r.desktop.with(|s| s.windows[0].entry.visible = false);
        r.desktop.add_window(81, 100, "B", true);
        r.desktop.with(|s| s.windows[1].entry.has_area = false);
        r.desktop.add_window(82, 0, "C", true);
        r.hider.sweep();
        assert!(r.desktop.calls().is_empty());
    }

    #[test]
    fn a_window_that_cannot_be_hidden_is_reported_once() {
        let mut r = rig();
        r.desktop.add_window(90, 100, "Elevated", true);
        r.desktop.with(|s| s.windows[0].unhideable = true);
        r.hider.sweep();
        r.hider.sweep();
        assert_eq!(
            r.events.of(events::CLIENT_WINDOW_HIDE_FAILED),
            vec!["notepad.exe (Elevated)"]
        );
        assert!(r.events.of(events::CLIENT_WINDOW_HIDDEN).is_empty());
    }

    #[test]
    fn the_vpn_gui_and_only_it_stays_visible() {
        let mut r = rig();
        r.procs.add(entry(300, 4, "csc_ui.exe", 3000));
        r.procs.add(entry(301, 4, "vpnui.exe", 3001));
        r.vpn.set(Some(Arc::new(|pid| pid == 300)));
        r.desktop.add_window(95, 300, "Cisco", true);
        r.desktop.add_window(96, 301, "Cisco", true);
        r.hider.sweep();
        assert!(r.desktop.visible(95) && !r.desktop.visible(96));
    }

    #[test]
    fn a_cisco_child_of_the_shell_is_not_ours() {
        let mut r = rig();
        r.procs.add(entry(310, 1, "vpnui.exe", 3100));
        r.desktop.add_window(97, 310, "Cisco", true);
        r.hider.sweep();
        assert!(!r.desktop.visible(97));
        assert!(
            is_cisco_image_name("C:\\x\\AnyConnectFoo.exe") && !is_cisco_image_name("notepad.exe")
        );
    }

    #[test]
    fn polite_never_hides_an_unagreed_window_and_reports_once() {
        let mut r = rig();
        r.polite.set_policy(ClosePolicy::Polite);
        r.desktop.add_window(50, 100, "Notepad", true);
        r.hider.sweep();
        r.hider.sweep();
        assert!(r.desktop.visible(50) && r.desktop.calls().is_empty());
        assert_eq!(
            r.events.of(events::PROCESS_BLOCKED),
            vec!["kept open by the student: notepad.exe"]
        );
        assert!(!r.dir.join(FILE_NAME).exists());
    }

    #[test]
    fn polite_hides_after_consent_but_never_a_process_with_an_unreadable_identity() {
        let mut r = rig();
        r.polite.set_policy(ClosePolicy::Polite);
        let agreed = crate::polite::AppInWay {
            id: ProcessId {
                pid: 100,
                started_ticks: 1000,
            },
            name: "Notepad".into(),
        };
        r.polite.record(PreLockChoice::CloseListed, &[agreed]);
        r.desktop.add_window(50, 100, "Notepad", true);
        r.hider.sweep();
        assert!(!r.desktop.visible(50));
        // an app that started after the question is covered by the same answer
        r.procs.remove(100);
        r.procs.add(entry(100, 4, "calc.exe", 9999));
        r.desktop.add_window(51, 100, "Calc", true);
        r.hider.sweep();
        assert!(!r.desktop.visible(51));
        // an identity that cannot be read is never acted on
        r.procs.add(entry(102, 4, "paint.exe", 0));
        r.desktop.add_window(52, 102, "Paint", true);
        r.hider.sweep();
        assert!(r.desktop.visible(52));
    }

    #[test]
    fn restore_all_preserves_a_replaced_journal() {
        for refuse_show in [false, true] {
            let mut r = rig();
            r.desktop.add_window(50, 100, "Notepad", true);
            r.hider.sweep();
            r.desktop.with(|state| state.refuse_show = refuse_show);
            std::fs::write(r.dir.join(FILE_NAME), b"changed evidence").unwrap();
            r.hider.restore_all();
            assert_eq!(
                std::fs::read(r.dir.join(FILE_NAME)).unwrap(),
                b"changed evidence"
            );
        }
    }

    #[test]
    fn restore_all_shows_everything_and_deletes_the_record() {
        let mut r = rig();
        r.desktop.add_window(50, 100, "Notepad", true);
        r.hider.sweep();
        assert!(!r.desktop.visible(50));
        r.hider.restore_all();
        assert!(r.desktop.visible(50));
        assert!(!r.dir.join(FILE_NAME).exists() && !r.apps.contains(100));
        assert_eq!(r.hider.hidden_count(), 0);
    }

    #[test]
    fn restore_from_file_after_a_crash_shows_the_same_windows_only() {
        let mut r = rig();
        r.desktop.add_window(50, 100, "Notepad", true);
        r.desktop.add_window(51, 100, "Notepad", true);
        r.hider.sweep();
        drop(r.hider); // the process died: nothing restored in memory
        // handle 51 was reused by an unrelated window of another process
        r.desktop.with(|s| {
            s.windows
                .iter_mut()
                .find(|w| w.entry.hwnd == 51)
                .unwrap()
                .entry
                .pid = 555
        });
        let shown = restore_from_file(&r.dir, &*r.desktop);
        assert_eq!(shown, 1);
        assert!(r.desktop.visible(50) && !r.desktop.visible(51));
        assert!(!r.dir.join(FILE_NAME).exists());
        assert_eq!(restore_from_file(&r.dir, &*r.desktop), 0);
    }

    #[test]
    fn restore_from_file_reads_the_legacy_handle_list_and_survives_garbage() {
        let r = rig();
        r.desktop.add_window(50, 100, "Notepad", true);
        r.desktop.with(|s| s.windows[0].entry.visible = false);
        std::fs::write(r.dir.join(FILE_NAME), "[50, 9999]").unwrap();
        assert_eq!(restore_from_file(&r.dir, &*r.desktop), 1);
        assert!(r.desktop.visible(50));
        std::fs::write(r.dir.join(FILE_NAME), "not json").unwrap();
        assert_eq!(restore_from_file(&r.dir, &*r.desktop), 0);
        assert_eq!(std::fs::read(r.dir.join(FILE_NAME)).unwrap(), b"not json");
    }
}
