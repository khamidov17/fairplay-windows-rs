//! The lock of the managed flow: locking, the pre-exam lock, the signed hand-in check, the only unlocks,
//! the lock markers and the leftovers of a dead run. See the notes in `server.rs`.

use crate::app::App;
use crate::lockctl::LockOwner;
use crate::ports::NetFailure;
use crate::server::{iso, kinds};
use fp_core::crypto::signing;
use fp_core::http::ApiResponse;
use fp_core::managed_session::{HandInResult, ReleaseReason, RequestId};
use fp_lockdown::lockdown::LockOptions;
use fp_session::bridge::{self, types};
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::time::Duration;
use url::Url;

const MARKER: &str = "locked.marker";
const PRE_MARKER: &str = "prelock.marker";
const CLEAN: &str = "unlock.clean";
/// While the student waits for the server to agree to the hand-in, it is asked again this often.
const HAND_IN_RETRY: Duration = Duration::from_secs(3);
/// A beat that says the session is gone starts the hand-in check at most this often.
const GONE_CHECK_EVERY: Duration = Duration::from_secs(10);

/// `LockMarker` of the C# app (System.Text.Json, property names as they are).
#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct Marker {
    server_url: String,
    attempt_id: String,
    token: String,
    session: String,
    owner_pid: u32,
    owner_start_ticks: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    lock_generation: Option<u64>,
}

fn lock_reason(reason: ReleaseReason) -> &'static str {
    match reason {
        ReleaseReason::Submitted => "hand-in confirmed: submitted",
        ReleaseReason::Gone => "hand-in confirmed: attempt gone",
        ReleaseReason::Moved => "hand-in confirmed: attempt moved",
        ReleaseReason::Invigilator => "invigilator exit code accepted",
    }
}

impl App {
    // ---- locking ----

    /// `ExecuteLock`: the exam lock. The helper answers ready first; a refusal changes nothing.
    pub(crate) fn server_execute_lock(&mut self) {
        let options = LockOptions {
            allow_copy_paste: false,
            native_lock: false,
            reload_allowed: false,
        };
        let commands = match self.begin_lock(LockOwner::Managed, options) {
            Ok(()) => {
                self.server_sync();
                if let Some(managed) = self.srv.managed.as_mut() {
                    let _ = managed.begin_lock();
                }
                self.srv.retry_next = None;
                if let Some(skew) = self.p.clock.skew_seconds() {
                    self.server_guard(
                        kinds::CLOCK_SKEW,
                        &format!("{skew} s (info only, server time is used)"),
                    );
                }
                self.srv.session.lock_result(true)
            }
            Err(refusal) => {
                self.log("lock", format!("the exam lock was refused: {refusal:?}"));
                if let Some(text) = refusal.student_text() {
                    self.notice(text, true);
                }
                self.srv.session.lock_result(false)
            }
        };
        self.server_run(commands);
    }

    /// `ExecutePreLock`: the lock before the exam started (no attempt, no beat).
    pub(crate) fn server_execute_pre_lock(&mut self, origin: &str) {
        self.srv.pre_lock_exam = Url::parse(origin)
            .ok()
            .and_then(|u| fp_modes::navigation::start_page_exam_id(u.path()));
        let commands = match self.begin_lock(LockOwner::PreLock, LockOptions::default()) {
            Ok(()) => self.srv.session.pre_lock_result(true),
            Err(refusal) => {
                self.log(
                    "lock",
                    format!("the pre-exam lock was refused: {refusal:?}"),
                );
                if let Some(text) = refusal.student_text() {
                    self.notice(text, true);
                }
                self.srv.pre_lock_exam = None;
                self.srv.session.pre_lock_result(false)
            }
        };
        self.server_run(commands);
    }

    /// `ExecutePreUnlock`: the student leaves the pre-exam lock (no exam happened).
    pub(crate) fn server_pre_unlock(&mut self) {
        if self.lock_owner() != Some(LockOwner::PreLock) {
            self.log("lock", "preunlock: the pre-exam lock is not held here");
            return;
        }
        self.srv.retry_next = None;
        self.release_lock("pre-exam lock left by the student");
        if self.lock_held() {
            if !self.p.lock.is_locked() {
                let generation = self.lock_generation();
                self.after(Duration::from_secs(1), move |app| {
                    if app.lock_generation() == generation {
                        app.server_pre_unlock();
                    }
                });
            }
            return;
        }
        self.server_clean_unlock("");
        self.server_remove_marker(MARKER);
        let mut commands = self.srv.session.pre_unlock_done();
        self.srv.session.settle_event_queue(false, &mut commands);
        self.srv.teacher.clear();
        self.server_run(commands);
    }

    // ---- the signed hand-in check ----

    /// The page's "unlock", or the beat's "submitted": ask the server whether the attempt was handed in.
    pub(crate) fn server_request_unlock(&mut self, start_retry: bool) {
        if !self.p.lock.is_locked() {
            self.server_send(json!({"type": types::UNLOCKED}));
            return;
        }
        if !self.server_holds_lock() {
            return;
        }
        if start_retry && self.srv.retry_next.is_none() {
            self.srv.retry_next = Some(self.now() + HAND_IN_RETRY);
        }
        self.server_hand_in(true);
    }

    /// One hand-in check. `notify`: tell the page when it is not confirmed (the retries stay silent).
    pub(crate) fn server_hand_in(&mut self, notify: bool) {
        if self.srv.unlock_busy {
            return;
        }
        let now = self.srv_ms();
        let begun = self
            .srv
            .managed
            .as_mut()
            .and_then(|managed| managed.begin_hand_in(now).ok());
        let Some(request) = begun else {
            if notify {
                self.server_send(json!({"type": types::UNLOCK_PENDING, "reason": "not_submitted"}));
            }
            return;
        };
        self.srv.unlock_busy = true;
        let id = request.id;
        let generation = self.lock_generation();
        self.srv_http(request.request, move |app, result| {
            if app.lock_generation() == generation && app.lock_owner() == Some(LockOwner::Managed) {
                app.server_hand_in_done(id, result, notify);
            }
        });
    }

    fn server_hand_in_done(
        &mut self,
        id: RequestId,
        result: Result<ApiResponse, NetFailure>,
        notify: bool,
    ) {
        self.srv.unlock_busy = false;
        let (status, body, _) = crate::server_net::split(result);
        let now = self.srv_ms();
        let Some(managed) = self.srv.managed.as_mut() else {
            return;
        };
        let outcome = managed.complete_hand_in(id, now, status, &body);
        if !self.p.lock.is_locked() {
            return;
        }
        let mut reason = "not_submitted";
        match outcome {
            Ok(HandInResult::Confirmed(permit)) => {
                let accepted = self
                    .srv
                    .managed
                    .as_ref()
                    .is_some_and(|managed| managed.accepts_release(&permit));
                if accepted && self.lock_owner() == Some(LockOwner::Managed) {
                    self.log("lock", format!("hand-in check -> {:?}", permit.reason()));
                    self.server_unlock_exam(lock_reason(permit.reason()), false);
                    return;
                }
                self.log(
                    "lock",
                    "hand-in confirmed for another lock: nothing released",
                );
            }
            Ok(HandInResult::Unreachable) => reason = "offline",
            Ok(HandInResult::NotYet) | Err(_) => {}
        }
        self.log("lock", format!("hand-in check -> {reason}"));
        if notify {
            self.server_send(json!({"type": types::UNLOCK_PENDING, "reason": reason}));
        }
    }

    /// A beat said the attempt was handed in (or the session is gone, at most every 10 s).
    pub(crate) fn server_beat_status(&mut self, status: &str) {
        if !self.p.lock.is_locked() || !self.server_holds_lock() {
            return;
        }
        if status == "session_gone" {
            let now = self.now();
            if self
                .srv
                .last_gone_check
                .is_some_and(|last| now.saturating_sub(last) < GONE_CHECK_EVERY)
            {
                return;
            }
            self.srv.last_gone_check = Some(now);
        } else if status != "submitted" {
            return;
        }
        if status == "submitted" && self.external_active() {
            self.external_status_closed(false);
            return;
        }
        self.server_request_unlock(false);
    }

    /// The silent retries of the hand-in check (called from the tick).
    pub(crate) fn server_retry_tick(&mut self) {
        let Some(due) = self.srv.retry_next else {
            return;
        };
        if !self.p.lock.is_locked() || !self.server_holds_lock() {
            self.srv.retry_next = None;
            return;
        }
        let now = self.now();
        if now >= due && !self.srv.unlock_busy {
            self.srv.retry_next = Some(now + HAND_IN_RETRY);
            self.server_hand_in(false);
        }
    }

    // ---- the unlock ----

    /// The authorised end of an exam lock. `reason` names the authority; `invigilator`: a verified
    /// invigilator exit (the page is told it was exited and leaves the exam screen).
    pub(crate) fn server_unlock_exam(&mut self, reason: &'static str, invigilator: bool) {
        if self.lock_owner() != Some(LockOwner::Managed) {
            self.log(
                "lock",
                "unlock refused: the managed exam does not hold the lock",
            );
            return;
        }
        let attempt = self
            .srv
            .session
            .binding
            .current()
            .map(|exam| exam.attempt_id.clone())
            .or_else(|| self.srv.session.binding.locked_attempt().map(str::to_owned));
        self.release_lock(reason);
        if self.lock_held() {
            if !self.p.lock.is_locked() {
                let generation = self.lock_generation();
                self.after(Duration::from_secs(1), move |app| {
                    if app.lock_generation() == generation {
                        app.server_unlock_exam(reason, invigilator);
                    }
                });
            }
            return;
        }
        self.srv.retry_next = None;
        self.srv.unlock_busy = false;
        if let Some(id) = self.srv.exit_dialog.take() {
            self.dismiss(id);
        }
        self.srv.exit_busy = false;
        self.srv.session.set_exit_flow_active(false);
        // A last beat that says "unlocked", before the exam is forgotten.
        self.server_last_beat();
        let mut commands = self.srv.session.unlocked();
        if let Some(managed) = self.srv.managed.as_mut() {
            managed.clear_exam();
        }
        self.srv.managed_bound = false;
        self.srv.offline.reset();
        self.server_refresh_key();
        self.srv.teacher.clear();
        self.srv.last_approval = None;
        self.srv.session.settle_event_queue(false, &mut commands);
        self.server_clean_unlock(attempt.as_deref().unwrap_or(""));
        self.server_remove_marker(MARKER);
        self.server_remove_marker(PRE_MARKER);
        let generic_abort = self.generic_abort_on_unlock();
        if self.external_active() && !generic_abort {
            self.generic_external_released();
        }
        self.canvas_clear(false);
        self.box_close();
        self.server_run(commands);
        if invigilator {
            let commands = self
                .srv
                .session
                .send_to_page(bridge::exited_message(attempt.as_deref()));
            self.server_run(commands);
            if !generic_abort {
                self.after(Duration::from_secs(1), |app| app.server_leave_exam_screen());
            }
        }
    }

    /// After an invigilator exit the page normally leaves by itself; otherwise go to the student home.
    fn server_leave_exam_screen(&mut self) {
        if self.lock_held() {
            return;
        }
        let Some(view) = self.srv.view.filter(|v| self.views.contains_key(v)) else {
            return;
        };
        let Some(home) = bridge::student_home(self.cfg.server_url()) else {
            return;
        };
        let at_home = self.views.get(&view).is_some_and(|info| {
            Url::parse(&info.source)
                .is_ok_and(|u| u.path().trim_end_matches('/') == home.path().trim_end_matches('/'))
        });
        if !at_home {
            self.view_command(
                view,
                crate::api::UiCommand::Navigate {
                    view,
                    url: home.to_string(),
                },
            );
        }
    }

    // ---- markers ----

    fn server_marker(&mut self, with_exam: bool) -> Option<Marker> {
        let Some(owner) = self
            .p
            .system
            .process_identity()
            .filter(|owner| owner.pid != 0 && owner.creation_ticks > 0)
        else {
            self.log(
                "lock",
                "the managed marker could not obtain this process identity",
            );
            return None;
        };
        let exam = self.srv.session.binding.current().filter(|_| with_exam);
        Some(Marker {
            server_url: self.cfg.server_url().to_string(),
            attempt_id: exam.map(|e| e.attempt_id.clone()).unwrap_or_default(),
            token: exam.map(|e| e.token.clone()).unwrap_or_default(),
            session: exam.map(|e| e.session.clone()).unwrap_or_default(),
            owner_pid: owner.pid,
            owner_start_ticks: owner.creation_ticks,
            lock_generation: with_exam.then_some(self.lock_generation()),
        })
    }

    /// `locked.marker`: written while an exam lock is held, also for an offline start (no attempt yet), so
    /// the watchdog guards this run.
    pub(crate) fn server_write_marker(&mut self) {
        if let Some(marker) = self.server_marker(true) {
            self.server_store_marker(MARKER, &marker);
        }
    }

    /// `prelock.marker`: before the pre-exam lock engages. It carries no attempt, token or session.
    pub(crate) fn server_write_pre_marker(&mut self) {
        if let Some(marker) = self.server_marker(false) {
            self.server_store_marker(PRE_MARKER, &marker);
        }
    }

    fn server_store_marker(&mut self, name: &str, marker: &Marker) {
        let written = serde_json::to_vec(marker)
            .map_err(std::io::Error::other)
            .and_then(|bytes| self.p.state.write(name, &bytes));
        if let Err(error) = written {
            // A failed marker write must not abort the lock.
            self.log("lock", format!("{name} could not be written: {error}"));
        }
    }

    pub(crate) fn server_remove_marker(&mut self, name: &str) {
        if let Err(error) = self.p.state.remove(name) {
            self.log("lock", format!("{name} could not be removed: {error}"));
        }
    }

    /// The signed clean-unlock sentinel, written before the marker goes: the watchdog can tell an
    /// authorised unlock from a student deleting the marker.
    fn server_clean_unlock(&mut self, attempt: &str) {
        let mut nonce = [0u8; 16];
        OsRng.fill_bytes(&mut nonce);
        let nonce = hex::encode(nonce);
        let seconds = self.p.clock.wall_ms().div_euclid(1000);
        let signature = signing::sign(
            self.cfg.app_key(),
            &format!("unlock-clean|{attempt}|{nonce}|{seconds}"),
        );
        let content = format!("{nonce}|{seconds}|{signature}");
        if let Err(error) = self.p.state.write(CLEAN, content.as_bytes()) {
            self.log("lock", format!("{CLEAN} could not be written: {error}"));
        }
    }

    // ---- startup ----

    /// Startup: what a dead run left behind. A `locked.marker` means it died while locked for an exam: the
    /// kill is reported once and the marker removed; a `prelock.marker` is removed silently. The managed exam
    /// is never locked again here (the watchdog restored the machine; the student starts again from the
    /// exam page), so this never resumes a lock.
    pub(crate) fn server_resume_marker(&mut self) -> bool {
        if let Some(timer) = self.srv.marker_recovery_timer.take() {
            self.cancel(timer);
        }
        let exam = match self.p.state.read(MARKER) {
            Ok(bytes) => bytes,
            Err(_) => {
                self.server_retry_marker_recovery();
                return false;
            }
        };
        let pre = match self.p.state.read(PRE_MARKER) {
            Ok(bytes) => bytes,
            Err(_) => {
                self.server_retry_marker_recovery();
                return false;
            }
        };
        if exam.is_none() && pre.is_none() {
            self.srv.marker_recovery_pending = false;
            return false;
        }
        if self.lock_held() || self.oj_active() {
            self.server_retry_marker_recovery();
            return false;
        }
        if let Some(bytes) = exam {
            let Ok(marker) = serde_json::from_slice::<Marker>(&bytes) else {
                self.log("lock", "the unreadable managed marker is retained");
                self.server_retry_marker_recovery();
                return false;
            };
            if !marker.attempt_id.is_empty() || !marker.token.is_empty() {
                let digest = Sha256::digest(&bytes).into();
                let event = fp_core::outbox::Event {
                    attempt_id: marker.attempt_id,
                    token: marker.token,
                    session: (!marker.session.is_empty()).then_some(marker.session),
                    kind: kinds::PREVIOUS_RUN_KILLED.to_owned(),
                    detail: "FairPlay ended while locked last time".into(),
                    client_time: iso(self.p.clock.server_ms()),
                };
                if !self.server_record_recovered_marker(digest, event) {
                    self.server_retry_marker_recovery();
                    return false;
                }
            }
            if self.p.state.read(MARKER).ok().flatten().as_deref() != Some(bytes.as_slice())
                || self.p.state.remove(MARKER).is_err()
                || self.p.state.read(MARKER).ok() != Some(None)
            {
                self.server_retry_marker_recovery();
                return false;
            }
        }
        if pre.is_some()
            && (self.p.state.remove(PRE_MARKER).is_err()
                || self.p.state.read(PRE_MARKER).ok() != Some(None))
        {
            self.server_retry_marker_recovery();
            return false;
        }
        self.srv.marker_recovery_pending = false;
        false
    }

    fn server_retry_marker_recovery(&mut self) {
        self.srv.marker_recovery_pending = true;
        if self.srv.marker_recovery_timer.is_some() {
            return;
        }
        let generation = self.lock_generation();
        self.srv.marker_recovery_timer = Some(self.after(Duration::from_secs(5), move |app| {
            app.srv.marker_recovery_timer = None;
            if app.lock_generation() == generation {
                app.server_resume_marker();
            }
        }));
    }

    /// The text of a time for the logs (kept here so the clock is read in one place).
    #[allow(dead_code)]
    fn server_now_text(&self) -> String {
        iso(self.p.clock.server_ms())
    }
}
