//! Leaving a website exam gently (GentleLeave.cs, QuitCopy.cs, QuitSheet, ExamSiteData): cover the
//! page for 60 seconds so anything just sent can finish, then close the view and wipe the exam
//! site's data. A marker on disk lets the next start finish an interrupted leave instead of
//! relocking. The state machine is sans-IO: it returns [`LeaveEffect`]s and is driven by
//! [`GentleLeave::timer_elapsed`] and [`GentleLeave::wipe_done`].

use fp_core::connect::generic::{Action, PRACTICE_WAIT, Setup};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const COVER_SECONDS: f64 = 60.0;
pub const WIPE_LIMIT_SECONDS: f64 = 10.0;
pub const COVER_TEXT: &str =
    "Leaving the exam. The page stays open for a minute so nothing you sent is lost.";

// ---------------------------------------------------------------- quit copy and sheets

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SheetKind {
    AskTeacher,
    LeaveWait,
    LeaveWarning,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuitChoice {
    KeepWorking,
    Leave,
    EnterExitCode,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuitSheet {
    pub kind: SheetKind,
    pub title: &'static str,
    pub text: &'static str,
    pub buttons: Vec<&'static str>,
    pub choices: Vec<QuitChoice>,
    pub wait_seconds: u64,
}

impl QuitSheet {
    /// The sheet the policy's action asks for; None for an action that shows none.
    pub fn make(action: Action) -> Option<Self> {
        match action {
            Action::AskTeacher => Some(Self {
                kind: SheetKind::AskTeacher,
                title: "Ask your teacher",
                text: "You cannot leave this exam on your own. Your teacher can release this PC from FairPlay, or give you an exit code. Your work stays as it is.",
                buttons: vec!["Keep working", "Enter exit code"],
                choices: vec![QuitChoice::KeepWorking, QuitChoice::EnterExitCode],
                wait_seconds: 0,
            }),
            Action::LeaveAfterWait => Some(Self {
                kind: SheetKind::LeaveWait,
                title: "Leave this exam?",
                text: "The page stays open for a minute so nothing you already sent is lost. Then this PC unlocks.",
                buttons: vec!["Keep working", "Leave"],
                choices: vec![QuitChoice::KeepWorking, QuitChoice::Leave],
                wait_seconds: PRACTICE_WAIT.as_secs(),
            }),
            Action::LeaveWithWarning => Some(Self {
                kind: SheetKind::LeaveWarning,
                title: "Leave this exam?",
                text: "Leaving is recorded with the time. Make sure you submitted on the website first. The page stays open for a minute, then this PC unlocks.",
                buttons: vec!["Keep working", "Leave"],
                choices: vec![QuitChoice::KeepWorking, QuitChoice::Leave],
                wait_seconds: 0,
            }),
            Action::Stay | Action::LeaveProven => None,
        }
    }
}

pub fn quit_button_label(setup: Setup) -> &'static str {
    if setup.quit_action() == Action::AskTeacher {
        "Ask teacher. You cannot leave this exam on your own."
    } else {
        "Quit the exam"
    }
}

pub fn quit_button_help(setup: Setup) -> &'static str {
    if setup.quit_action() == Action::AskTeacher {
        "Ask your teacher to release this PC, or enter the exit code."
    } else {
        "Leave the exam and unlock this PC."
    }
}

// ---------------------------------------------------------------- marker store

#[derive(Clone, Debug, PartialEq)]
pub struct Marker {
    pub attempt_id: String,
    pub hosts: Vec<String>,
    pub started_at: f64,
}

pub trait LeaveMarkerStore {
    fn save(&mut self, marker: &Marker);
    fn load(&self) -> Option<Marker>;
    fn clear(&mut self);
}

#[derive(Debug, Default)]
pub struct MemoryLeaveMarker {
    pub value: Option<Marker>,
}

impl LeaveMarkerStore for MemoryLeaveMarker {
    fn save(&mut self, marker: &Marker) {
        self.value = Some(marker.clone());
    }
    fn load(&self) -> Option<Marker> {
        self.value.clone()
    }
    fn clear(&mut self) {
        self.value = None;
    }
}

#[derive(Serialize, Deserialize)]
struct MarkerFile {
    #[serde(rename = "attemptId")]
    attempt_id: String,
    hosts: Vec<String>,
    #[serde(rename = "startedAt")]
    started_at: f64,
}

/// The marker as a JSON file, written through a temp file and renamed. A failed write is ignored
/// (the leave still runs); a damaged file reads as no marker.
#[derive(Debug)]
pub struct FileLeaveMarkerStore {
    path: PathBuf,
}

impl FileLeaveMarkerStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }
    pub fn path(&self) -> &PathBuf {
        &self.path
    }
}

impl LeaveMarkerStore for FileLeaveMarkerStore {
    fn save(&mut self, m: &Marker) {
        let file = MarkerFile {
            attempt_id: m.attempt_id.clone(),
            hosts: m.hosts.clone(),
            started_at: m.started_at,
        };
        let Ok(json) = serde_json::to_string(&file) else {
            return;
        };
        if let Some(dir) = self.path.parent()
            && !dir.as_os_str().is_empty()
            && std::fs::create_dir_all(dir).is_err()
        {
            return;
        }
        let mut tmp = self.path.clone().into_os_string();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, &self.path);
        }
    }
    fn load(&self) -> Option<Marker> {
        let text = std::fs::read_to_string(&self.path).ok()?;
        let f: MarkerFile = serde_json::from_str(&text).ok()?;
        Some(Marker {
            attempt_id: f.attempt_id,
            hosts: f.hosts,
            started_at: f.started_at,
        })
    }
    fn clear(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

// ---------------------------------------------------------------- the gentle leave

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeavePhase {
    Idle,
    Covering,
    Finished,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LeaveEffect {
    ShowCover,
    CloseView,
    /// Delete the site data of these hosts, then call [`GentleLeave::wipe_done`]. Always comes after
    /// the 10 s limit timer is started, so a wipe that answers at once cancels it.
    Wipe(Vec<String>),
    /// (Re)start the single leave timer; its expiry is [`GentleLeave::timer_elapsed`].
    StartTimer(f64),
    CancelTimer,
    Finished,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Cover,
    WipeLimit,
}

pub struct GentleLeave<S: LeaveMarkerStore> {
    store: S,
    phase: LeavePhase,
    hosts: Vec<String>,
    stage: Option<Stage>,
    recovered_attempt: Option<String>,
}

impl<S: LeaveMarkerStore> GentleLeave<S> {
    pub fn new(store: S) -> Self {
        Self {
            store,
            phase: LeavePhase::Idle,
            hosts: Vec::new(),
            stage: None,
            recovered_attempt: None,
        }
    }
    pub fn phase(&self) -> LeavePhase {
        self.phase
    }
    pub fn store(&self) -> &S {
        &self.store
    }
    pub fn into_store(self) -> S {
        self.store
    }
    /// The attempt of an interrupted leave found by [`Self::finish_after_crash`].
    pub fn recovered_attempt(&self) -> Option<&str> {
        self.recovered_attempt.as_deref()
    }

    /// Cover now, close and wipe after 60 seconds. False when a leave is already running.
    pub fn begin(
        &mut self,
        attempt_id: &str,
        hosts: &[String],
        now_seconds: f64,
    ) -> Option<Vec<LeaveEffect>> {
        if self.phase != LeavePhase::Idle {
            return None;
        }
        self.phase = LeavePhase::Covering;
        self.hosts = hosts.to_vec();
        self.store.save(&Marker {
            attempt_id: attempt_id.to_owned(),
            hosts: hosts.to_vec(),
            started_at: now_seconds,
        });
        self.stage = Some(Stage::Cover);
        Some(vec![
            LeaveEffect::ShowCover,
            LeaveEffect::StartTimer(COVER_SECONDS),
        ])
    }

    /// The leave timer ran out: the cover time is over, or the wipe took too long.
    pub fn timer_elapsed(&mut self) -> Vec<LeaveEffect> {
        if self.phase != LeavePhase::Covering {
            return Vec::new();
        }
        match self.stage.take() {
            Some(Stage::Cover) => {
                self.stage = Some(Stage::WipeLimit);
                // The engine may never answer: ending the leave must not depend on it.
                vec![
                    LeaveEffect::CloseView,
                    LeaveEffect::StartTimer(WIPE_LIMIT_SECONDS),
                    LeaveEffect::Wipe(self.hosts.clone()),
                ]
            }
            Some(Stage::WipeLimit) => self.end(),
            None => Vec::new(),
        }
    }

    /// The wipe finished (or failed): the leave ends.
    pub fn wipe_done(&mut self) -> Vec<LeaveEffect> {
        if self.stage != Some(Stage::WipeLimit) {
            return Vec::new();
        }
        self.end()
    }

    fn end(&mut self) -> Vec<LeaveEffect> {
        if self.phase != LeavePhase::Covering {
            return Vec::new();
        }
        self.stage = None;
        self.phase = LeavePhase::Finished;
        self.store.clear();
        vec![LeaveEffect::CancelTimer, LeaveEffect::Finished]
    }

    /// The app was killed during a cover: finish the leave at the next start. No second cover, no
    /// 60 s wait and never a relock. None when there is nothing to recover or a leave has begun.
    pub fn finish_after_crash(&mut self) -> Option<Vec<LeaveEffect>> {
        if self.phase != LeavePhase::Idle {
            return None;
        }
        let m = self.store.load()?;
        self.phase = LeavePhase::Covering;
        self.hosts = m.hosts.clone();
        self.recovered_attempt = Some(m.attempt_id);
        self.stage = Some(Stage::WipeLimit);
        Some(vec![
            LeaveEffect::CloseView,
            LeaveEffect::StartTimer(WIPE_LIMIT_SECONDS),
            LeaveEffect::Wipe(m.hosts),
        ])
    }

    /// Stop the timer only (the view is going away); the marker stays so the next start finishes it.
    pub fn cancel_timer_only(&mut self) -> Vec<LeaveEffect> {
        self.stage = None;
        vec![LeaveEffect::CancelTimer]
    }
}

// ---------------------------------------------------------------- exam site data

/// Should a stored site-data record (by display name) be removed when leaving? The exam hosts and
/// their parent domains go; the FairPlay server's own record and its parents stay.
pub fn should_remove_site_data(
    display_name: &str,
    exam_hosts: &[String],
    server_host: &str,
) -> bool {
    let d = display_name.trim_matches([' ', '\t']).to_lowercase();
    let d = d.strip_prefix('.').unwrap_or(&d);
    if d.is_empty() {
        return false;
    }
    let server = server_host.to_lowercase();
    if !server.is_empty() && (d == server || server.ends_with(&format!(".{d}"))) {
        return false;
    }
    exam_hosts.iter().any(|h| {
        let host = h.to_lowercase();
        let host = host.trim_matches('.');
        host == d || host.ends_with(&format!(".{d}"))
    })
}
