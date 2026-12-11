//! Start of a DKU OJ exam and the relock after a crash. See the "Native flow notes" in `oj.rs`.

use crate::api::*;
use crate::app::{App, button};
use crate::config::APP_VERSION;
use crate::lockctl::{LockOwner, LockRefusal};
use crate::oj::{Exam, Tab};
use crate::oj_gateway::OjIdentity;
use crate::ports::{BoxedNative, DisplayFacts, NetFailure};
use base64::{Engine, engine::general_purpose::STANDARD};
use fp_core::crypto::device;
use fp_core::crypto::native_exit::{self, ServerSecretRequest, SignedVerifierReply};
use fp_core::deadline::DeadlineFailsafe;
use fp_core::http::{ApiRequest, Method};
use fp_core::native_lock::{Binding, NativeLockState, NativeLockStore, Relaunch, relaunch};
use fp_core::native_schedule::{POLICY_WINDOW, PollPlan, RenewSchedule};
use fp_core::native_trust::{NativeSession, VerifierTrust, verify_stored};
use fp_core::process_consent::PreLockChoice;
use fp_lockdown::lockdown::LockOptions;
use fp_lockdown::polite::AppInWay;
use fp_modes::{ModePolicy, TabKind};
use fp_session::release::ClaimRetry;
use rand_core::{OsRng, RngCore};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

const UNLOCKED: &str = "Your PC is unlocked.";
const ESCROW_ATTEMPTS: u32 = 3;
const QUIT_APPS_FOR: Duration = Duration::from_secs(8);
const RELOCK_RETRY: Duration = Duration::from_secs(3);
const REGISTER_GIVE_UP: u32 = 8;

pub(crate) fn unit_random() -> f64 {
    (OsRng.next_u64() >> 11) as f64 / (1u64 << 53) as f64
}

/// What the server answered to the escrow request.
pub(crate) enum Escrow {
    Done(Box<SignedVerifierReply>),
    /// No answer, or the server was busy: worth trying again.
    Retry,
    /// The server (or its signature) refused: do not try again.
    Refused,
}

impl App {
    // ---- start ----

    pub(crate) fn oj_start(&mut self) {
        if self.oj_active() || self.lock_held() {
            self.notice("An exam is already running on this PC.", true);
            return;
        }
        if !self.update_exam_allowed() {
            return;
        }
        let Some(signing) = self.cfg.native_trust().map(|t| *t.signing_public_key) else {
            return self.oj_refuse_start("This copy of FairPlay cannot start a DKU OJ exam.");
        };
        let Some(gateway) = self.oj.gateway.clone() else {
            return self.oj_refuse_start(
                "This copy of FairPlay has no DKU OJ identity, so it cannot start the exam.",
            );
        };
        self.oj.starting = true;
        self.notice("Preparing the DKU OJ device identity…", false);
        let generation = self.lock_generation();
        self.spawn(move || gateway.prepare(), move |app, result| {
            if !app.oj.starting || app.oj.exam.is_some() || app.lock_held() || app.lock_generation() != generation { return; }
            app.oj.starting = false;
            match result {
                Ok(identity) => app.oj_start_prepared(signing, identity),
                Err(_) => app.oj_refuse_start("The DKU OJ device identity could not be prepared. Check the connection and try again."),
            }
        });
    }

    fn oj_start_prepared(&mut self, signing: [u8; 32], identity: OjIdentity) {
        if !self.update_exam_allowed() {
            return;
        }
        let DisplayFacts {
            count,
            mirrored,
            remote,
            console,
        } = self.p.system.displays();
        if count != 1 || mirrored || remote || !console {
            return self.oj_refuse_start(
                "The exam needs exactly one screen, on this PC itself: no second or mirrored screen and no remote session.",
            );
        }
        if self.oj_saved_state().is_some() {
            return self
                .oj_refuse_start("An earlier DKU OJ exam on this PC has not been released yet.");
        }
        self.oj.starting = true;
        let apps = self.p.lock.apps_in_the_way();
        let mut body = String::from(
            "FairPlay will lock this PC for your DKU OJ exam. Only the exam browser will be available until the exam is released.",
        );
        if !apps.is_empty() {
            body.push_str("\n\nThese apps are open and will be closed. Save your work first:\n");
            for app in &apps {
                body.push_str("\u{2022} ");
                body.push_str(&app.name);
                body.push('\n');
            }
        }
        let mut spec = crate::app::notice_dialog("Before you begin", &body);
        spec.kind = DialogKind::Question;
        spec.buttons = vec![button("cancel", "Cancel"), button("lock", "Lock my PC")];
        spec.default_button = Some("cancel".into());
        self.ask(spec, move |app, result| {
            if result.button.as_deref() == Some("lock") {
                app.oj_close_apps(apps, signing, identity);
            } else {
                app.oj.starting = false;
            }
        });
    }

    /// A start that never reached the lock: nothing changed.
    fn oj_refuse_start(&mut self, why: &str) {
        self.notice(format!("{why} {UNLOCKED}"), true);
    }

    fn oj_close_apps(&mut self, apps: Vec<AppInWay>, signing: [u8; 32], identity: OjIdentity) {
        let choice = if apps.is_empty() {
            PreLockChoice::NothingInTheWay
        } else {
            PreLockChoice::CloseListed
        };
        self.p.lock.polite_prepare(choice, &apps);
        let lock = self.p.lock.clone();
        let close = !apps.is_empty();
        self.spawn(
            move || {
                if close {
                    lock.quit_apps(QUIT_APPS_FOR)
                } else {
                    Vec::new()
                }
            },
            move |app, left| {
                if !left.is_empty() {
                    app.log("oj", format!("apps still open: {left:?}"));
                }
                app.oj_new_escrow(signing, identity);
            },
        );
    }

    fn oj_new_escrow(&mut self, signing: [u8; 32], identity: OjIdentity) {
        let Ok(lock_id) = native_exit::new_lock_id() else {
            return self.oj_start_failed(None, "A secure exam code could not be made on this PC.");
        };
        self.oj_escrow_attempt(signing, identity, lock_id, 1);
    }

    fn oj_escrow_attempt(
        &mut self,
        signing: [u8; 32],
        identity: OjIdentity,
        lock_id: String,
        attempt: u32,
    ) {
        let id = lock_id.clone();
        let again = identity.clone();
        self.oj_escrow_call(signing, &lock_id, move |app, result| match result {
            Escrow::Done(reply) => app.oj_escrow_done(identity, id, *reply),
            Escrow::Retry if attempt < ESCROW_ATTEMPTS => {
                let wait = Duration::from_secs_f64(1.0 + 4.0 * unit_random());
                app.after(wait, move |app| app.oj_escrow_attempt(signing, again, id, attempt + 1));
            }
            Escrow::Retry => app.oj_start_failed(
                None,
                "FairPlay could not reach its server to prepare the exit code. Check the network and try again.",
            ),
            Escrow::Refused => app.oj_start_failed(None, "The FairPlay server did not accept this exam lock."),
        });
    }

    /// Ask the server to make the exit secret and sign the verifier for `lock_id`. Used by a start and by
    /// the later registration of a saved lock (the server treats the same id and device as the same lock).
    pub(crate) fn oj_escrow_call(
        &mut self,
        signing: [u8; 32],
        lock_id: &str,
        then: impl FnOnce(&mut App, Escrow) + Send + 'static,
    ) {
        let device_id = self.p.identity.device_id();
        let proof = self.p.identity.key().and_then(|key| {
            device::prove(key, &native_exit::lock_message(lock_id, &device_id)).ok()
        });
        let Ok(body) = ServerSecretRequest::new(self.cfg.app_key(), lock_id, &device_id, proof)
            .map_err(|_| ())
            .and_then(|request| serde_json::to_vec(&request).map_err(|_| ()))
        else {
            return then(self, Escrow::Refused);
        };
        let mut request = ApiRequest::new(Method::Post, "api/native-exit/locks", APP_VERSION);
        request.body = zeroize::Zeroizing::new(body);
        let lock_id = lock_id.to_owned();
        self.http(request, move |app, result| {
            let answer = match result {
                Err(NetFailure::Tls | NetFailure::Refused) => Escrow::Refused,
                Err(_) => Escrow::Retry,
                Ok(response) if response.status == 201 => {
                    match SignedVerifierReply::parse(&String::from_utf8_lossy(&response.body)) {
                        Ok(reply) if reply.verifies_signature(&signing, &lock_id, &device_id) => {
                            Escrow::Done(Box::new(reply))
                        }
                        _ => Escrow::Refused,
                    }
                }
                Ok(response) if response.status == 429 || response.status >= 500 => Escrow::Retry,
                Ok(_) => Escrow::Refused,
            };
            then(app, answer)
        });
    }

    fn oj_escrow_done(
        &mut self,
        identity: OjIdentity,
        lock_id: String,
        reply: SignedVerifierReply,
    ) {
        let device_id = self.p.identity.device_id();
        let now_ms = self.p.clock.wall_ms();
        let Ok(mut state) = NativeLockState::new(lock_id.clone(), now_ms) else {
            return self.oj_start_failed(None, "A secure exam code could not be made on this PC.");
        };
        state.verifier = Some(reply.verifier);
        state.verifier_signature = Some(STANDARD.encode(reply.signature));
        state.verifier_created = reply.created;
        state.device = Some(device_id);
        state.boot = self.p.system.boot_session();
        if !self.oj_save_and_read_back(&state) {
            return self.oj_start_failed(
                Some(&lock_id),
                "FairPlay could not keep the exit record safely on this PC.",
            );
        }
        match self.begin_lock(
            LockOwner::Native,
            LockOptions {
                native_lock: true,
                ..Default::default()
            },
        ) {
            Ok(()) => {
                self.oj.starting = false;
                self.oj_open_exam(lock_id, Some(identity), None, false);
            }
            Err(LockRefusal::HelperNotReady) => self.oj_start_failed(
                Some(&lock_id),
                "FairPlay's safety helper did not start, so the exam cannot be locked.",
            ),
            Err(LockRefusal::Busy) => self.oj_start_failed(
                Some(&lock_id),
                "Another exam is already running on this PC.",
            ),
            Err(LockRefusal::Refused) => self.oj_start_failed(
                Some(&lock_id),
                "Windows did not allow the exam lock to start.",
            ),
            Err(refusal @ (LockRefusal::KeyboardHook | LockRefusal::NoExamScreen)) => {
                self.oj_start_failed(Some(&lock_id), refusal.student_text().unwrap_or_default())
            }
        }
    }

    /// Save the record and read it back; the lock starts only when the readback matches.
    fn oj_save_and_read_back(&mut self, state: &NativeLockState) -> bool {
        let Ok(store) = self.p.stores.native_lock() else {
            return false;
        };
        let mut store = BoxedNative(store);
        if store.save(state.clone()).is_err() {
            return false;
        }
        matches!(store.load(), Ok(Some(saved))
            if saved.lock_id == state.lock_id
                && saved.verifier == state.verifier
                && saved.verifier_signature == state.verifier_signature
                && saved.device == state.device)
    }

    /// Anything that goes wrong before the lock: the saved record of this attempt goes, the PC was never
    /// locked, and the student is told.
    fn oj_start_failed(&mut self, saved_lock: Option<&str>, why: &str) {
        self.oj.starting = false;
        if let Some(lock_id) = saved_lock {
            self.oj_clear_saved_of(lock_id);
        }
        self.notice(format!("{why} {UNLOCKED}"), true);
    }

    pub(crate) fn oj_clear_saved_of(&mut self, lock_id: &str) {
        if self
            .oj_saved_state()
            .is_some_and(|saved| saved.lock_id == lock_id)
        {
            self.oj_clear_saved();
        }
    }

    pub(crate) fn oj_clear_saved(&mut self) {
        for attempt in 0..2 {
            match self.p.stores.clear_native_lock() {
                Ok(()) => return,
                Err(error) => self.log(
                    "oj",
                    format!("the saved lock record could not be cleared ({attempt}): {error}"),
                ),
            }
        }
    }

    // ---- the exam ----

    /// The lock is held: make the session, the policy and the views, and start polling and keeping.
    pub(crate) fn oj_open_exam(
        &mut self,
        lock_id: String,
        identity: Option<OjIdentity>,
        restored: Option<(String, Binding, Option<String>)>,
        unclean: bool,
    ) {
        let clock = self.p.clock.clone();
        let mut policy = ModePolicy::new(
            true,
            self.cfg.is_dev(),
            Arc::new(move || clock.server_ms() / 1000),
        );
        let (contest, binding, last) = match restored {
            Some((contest, binding, last)) => (Some(contest), Some(binding), last),
            None => (None, None, None),
        };
        let session = match NativeSession::restore(contest.as_deref(), binding, Some(&lock_id)) {
            Ok(session) => session,
            Err(_) => NativeSession::restore(None, None, Some(&lock_id))
                .expect("a lock id the app made is valid"),
        };
        let contest = session.binding().map(|b| b.contest.clone()).or(contest);
        let now = self.p.clock.server_ms() / 1000;
        if let (Some(envelope), Some(identity)) = (last.as_deref(), identity.as_ref())
            && let Ok(stored) = verify_stored(
                envelope,
                &identity.policy_key,
                &identity.fingerprint,
                now,
                native_exit::VERIFIER_HARD_MAX_SECONDS,
            )
        {
            policy.apply_context(
                stored.context(),
                stored
                    .context()
                    .expires()
                    .max(now + POLICY_WINDOW.as_secs() as i64),
            );
        }
        let start = policy.university().start().to_string();
        let failsafe = DeadlineFailsafe::new(&session);
        let signing = self.cfg.native_trust().map(|t| *t.signing_public_key);
        let main = self.open_view(ViewKind::OjNative, ProfileKind::University);
        let mut tabs = BTreeMap::new();
        tabs.insert(
            main,
            Tab {
                kind: TabKind::Main,
                requested: Some(start.clone()),
            },
        );
        let vpn_used = self
            .oj_saved_state()
            .filter(|saved| saved.lock_id == lock_id)
            .map_or(0.0, |saved| saved.vpn_used);
        self.oj.exam = Some(Exam {
            references: crate::oj_tabs::References::default(),
            held_view: false,
            vpn: crate::vpn::VpnState::new(vpn_used),
            session,
            policy,
            failsafe,
            poll: PollPlan::default(),
            renew: RenewSchedule::default(),
            claims: ClaimRetry::new(),
            lock_id,
            identity,
            signing_key: signing,
            contest,
            tabs,
            main,
            active: main,
            in_flight: false,
            poll_timer: None,
            keeper_timer: None,
            unclean,
            release_failures: 0,
            status: None,
            releasing: false,
            leave_dialog: None,
            clock_text: None,
            lock_conflict: false,
        });
        self.emit(UiCommand::WindowMode {
            locked: true,
            preview: false,
        });
        self.view_command(main, UiCommand::ShowView { view: main });
        self.view_command(
            main,
            UiCommand::Navigate {
                view: main,
                url: start,
            },
        );
        self.oj_vpn_init();
        self.oj_toolbar();
        self.oj_keeper_start();
        self.oj_schedule_first();
        if unclean {
            self.oj_prepare_resumed_identity();
        }
    }

    fn oj_prepare_resumed_identity(&mut self) {
        if !self.oj_owns_lock() {
            return;
        }
        let Some(gateway) = self.oj.gateway.clone() else {
            return;
        };
        let Some(exam) = self.oj.exam.as_ref() else {
            return;
        };
        let lock_id = exam.lock_id.clone();
        let generation = self.lock_generation();
        self.spawn(move || gateway.prepare(), move |app, result| {
            if !app.oj_owns_lock() || app.lock_generation() != generation || app.oj.exam.as_ref().is_none_or(|exam| exam.lock_id != lock_id) { return; }
            match result {
                Ok(identity) => {
                    let Some(exam) = app.oj.exam.as_mut() else { return; };
                    if exam.identity.as_ref().is_some_and(|previous| previous.fingerprint != identity.fingerprint || previous.policy_key != identity.policy_key) {
                        app.oj_status("The native identity changed. Your PC stays locked; contact your instructor.".into(), true);
                        return;
                    }
                    exam.identity = Some(identity);
                    let view = exam.main;
                    if !exam.session.on_hold() && !exam.held_view { app.view_command(view, UiCommand::Reload { view }); }
                    app.oj_poll_soon();
                }
                Err(_) => {
                    app.oj_status("The DKU OJ identity or connection could not be restored yet. This PC stays locked; retrying…".into(), true);
                    app.after(Duration::from_secs(30), move |app| {
                        if app.lock_generation() == generation && app.oj.exam.as_ref().is_some_and(|exam| exam.lock_id == lock_id) { app.oj_prepare_resumed_identity(); }
                    });
                }
            }
        });
    }

    // ---- crash relock ----

    /// At startup, before anything is shown: a saved native lock locks the PC again and reopens the
    /// exam with the saved claim and binding. True when a lock was resumed.
    pub(crate) fn oj_resume_saved_lock(&mut self) -> bool {
        if self.oj_active() {
            return true;
        }
        let state = self.oj_saved_state();
        let relock_requested = std::mem::take(&mut self.oj.relock_requested);
        if state.is_none() && !relock_requested {
            return false;
        }
        let identity = self.oj.gateway.as_ref().and_then(|g| g.identity());
        let device_id = self.p.identity.device_id();
        let signing = self.cfg.native_trust().map(|t| *t.signing_public_key);
        let now_ms = self.p.clock.wall_ms();
        let boot = self.p.system.boot_session();
        let trusts = |candidate: &NativeLockState| {
            signing.as_ref().is_some_and(|key| {
                VerifierTrust {
                    signing_key: key,
                    device_id: &device_id,
                    policy_key: identity.as_ref().map(|i| &i.policy_key),
                    fingerprint: identity.as_ref().map(|i| i.fingerprint.as_str()),
                    now_seconds: now_ms / 1000,
                    session: None,
                }
                .trusts(candidate)
            })
        };
        match relaunch(
            state.as_ref(),
            relock_requested,
            now_ms,
            boot.as_deref(),
            trusts,
        ) {
            Ok(Relaunch::Normal) => false,
            Ok(Relaunch::Rebooted(old)) => {
                self.log(
                    "oj",
                    format!(
                        "saved native lock {} is from before a restart: cleared",
                        old.lock_id
                    ),
                );
                self.oj_clear_saved();
                false
            }
            Ok(Relaunch::Relock {
                state,
                verifier_trusted,
            }) => {
                self.oj.starting = true;
                self.oj_relock(*state, verifier_trusted, identity);
                true
            }
            Err(_) => {
                self.oj.starting = true;
                if let Some(state) = state {
                    self.log(
                        "oj",
                        "the saved native lock is invalid: it is kept and locks again",
                    );
                    self.oj_relock(state, false, identity);
                } else {
                    self.log(
                        "oj",
                        "native crash recovery could not create a lock identifier; retrying",
                    );
                    self.oj.relock_requested = true;
                    self.after(RELOCK_RETRY, |app| {
                        app.oj.starting = false;
                        app.oj_resume_saved_lock();
                    });
                }
                true
            }
        }
    }

    fn oj_relock(
        &mut self,
        mut state: NativeLockState,
        verifier_trusted: bool,
        identity: Option<OjIdentity>,
    ) {
        match self.begin_lock(
            LockOwner::Native,
            LockOptions {
                native_lock: true,
                ..Default::default()
            },
        ) {
            Ok(()) => {
                self.oj.starting = false;
                state.unclean = true;
                if let Ok(store) = self.p.stores.native_lock() {
                    if BoxedNative(store).save(state.clone()).is_err() {
                        self.log(
                            "oj",
                            "the recovered native lock could not be saved; the lock remains held",
                        );
                    }
                } else {
                    self.log(
                        "oj",
                        "the recovered native lock store is unavailable; the lock remains held",
                    );
                }
                let restored = state
                    .binding
                    .clone()
                    .zip(state.contest.clone())
                    .map(|(binding, contest)| (contest, binding, state.last_context.clone()));
                let lock_id = state.lock_id.clone();
                self.oj_open_exam(lock_id.clone(), identity, restored, true);
                if let Some(exam) = self.oj.exam.as_mut()
                    && exam.contest.is_none()
                    && let Some(contest) = state.contest.clone()
                    && exam.session.begin_claim(&contest).is_ok()
                {
                    exam.contest = Some(contest);
                }
                if !verifier_trusted {
                    self.oj_register_saved(lock_id, 0);
                }
            }
            Err(refusal) => {
                // The machine must not be left open because the lock could not start this second: keep
                // asking. Nothing is shown to the student but this line.
                self.log(
                    "lock",
                    format!("the saved native lock could not start yet: {refusal:?}"),
                );
                self.notice("FairPlay is restoring your exam lock\u{2026}", false);
                self.after(RELOCK_RETRY, move |app| {
                    app.oj_relock(state, verifier_trusted, identity)
                });
            }
        }
    }

    /// A saved verifier this PC cannot trust is registered again (the server accepts the same id and
    /// device again and signs a fresh verifier); slowly, and given up after a few refusals.
    fn oj_register_saved(&mut self, lock_id: String, failures: u32) {
        let Some(signing) = self.cfg.native_trust().map(|t| *t.signing_public_key) else {
            return;
        };
        if self.oj.exam.as_ref().is_none_or(|e| e.lock_id != lock_id)
            || failures >= REGISTER_GIVE_UP
        {
            return;
        }
        let id = lock_id.clone();
        self.oj_escrow_call(signing, &lock_id, move |app, result| match result {
            Escrow::Done(reply) => app.oj_adopt_verifier(&id, *reply),
            Escrow::Retry | Escrow::Refused => {
                let wait = Duration::from_secs(30u64 << failures.min(5));
                app.after(wait, move |app| app.oj_register_saved(id, failures + 1));
            }
        });
    }

    fn oj_adopt_verifier(&mut self, lock_id: &str, reply: SignedVerifierReply) {
        let Ok(store) = self.p.stores.native_lock() else {
            return;
        };
        let mut store = BoxedNative(store);
        let Ok(Some(mut state)) = store.load() else {
            return;
        };
        if state.lock_id != lock_id {
            return;
        }
        state.verifier = Some(reply.verifier);
        state.verifier_signature = Some(STANDARD.encode(reply.signature));
        state.verifier_created = reply.created;
        state.device = Some(self.p.identity.device_id());
        let _ = store.save(state);
    }
}
