//! Claim, recover, renew and the signed state poll; the release on a signed receipt; the deadline
//! failsafe; the watchdog keeper. See the "Native flow notes" in `oj.rs`.

use crate::api::*;
use crate::app::App;
use crate::lockctl::LockOwner;
use crate::oj_gateway::{OjReply, OjRequest};
use crate::oj_setup::unit_random;
use crate::ports::NetFailure;
use fp_core::deadline::{self, Step};
use fp_core::native_lock::{Binding, NativeLockState};
use fp_core::native_schedule::{
    Kind, Outcome, POLICY_WINDOW, Pace, PollPlan, RENEW_INTERVAL, RetryAfter, is_overloaded,
};
use fp_core::native_trust::{
    ContextError, ContextState, NativeSession, Request, SessionError, verify_live,
};
use fp_modes::native_request::{self as nr, FailureKind, NetworkFailureKind};
use fp_session::poll::release_retry_delay;
use fp_session::release::{ReleaseAction, decide};
use std::time::Duration;

const KEEPER_EVERY: Duration = Duration::from_secs(3);
const CLOCK_OFF_TEXT: &str = "This PC's clock does not match DKU OJ's. Set the date and time automatically. Your PC remains locked.";
const CLOSED_EXAM_TEXT: &str =
    "This exam is closed. Ask your instructor to reopen it, or choose another assignment.";

/// One request in flight.
pub(crate) struct Sent {
    lock_generation: u64,
    lock_id: String,
    path: String,
    request: Request,
    joining: bool,
    state_get: bool,
    reports_unclean: bool,
}

/// What an answer decided for the schedule and the status line.
struct Done {
    fixed: Option<f64>,
    outcome: Outcome,
    status: Option<(String, bool)>,
}

impl App {
    // ---- scheduling ----

    /// The first poll comes after one renew interval with jitter; a restored claim or binding goes first.
    pub(crate) fn oj_schedule_first(&mut self) {
        let urgent = self
            .oj
            .exam
            .as_ref()
            .is_some_and(|e| e.session.binding().is_some() || e.contest.is_some());
        let wait = if urgent {
            Duration::from_millis(500)
        } else {
            fp_core::native_schedule::interval(Pace::Renew, unit_random()).unwrap_or(RENEW_INTERVAL)
        };
        self.oj_set_poll_timer(wait);
    }

    fn oj_set_poll_timer(&mut self, wait: Duration) {
        if let Some(old) = self.oj.exam.as_mut().and_then(|e| e.poll_timer.take()) {
            self.cancel(old);
        }
        if self.oj.exam.is_none() {
            return;
        }
        let timer = self.after(wait, |app| app.oj_poll());
        if let Some(exam) = self.oj.exam.as_mut() {
            exam.poll_timer = Some(timer);
        }
    }

    /// The network came back: ask again soon (unless a request is already out).
    pub(crate) fn oj_poll_soon(&mut self) {
        if self.oj.exam.as_ref().is_some_and(|e| !e.in_flight) {
            self.oj_set_poll_timer(Duration::from_millis(500));
        }
    }

    fn oj_schedule(&mut self, kind: Kind, outcome: Outcome, fixed: Option<f64>) {
        let Some(exam) = self.oj.exam.as_mut() else {
            return;
        };
        let wait = match fixed {
            Some(seconds) => Duration::from_secs_f64(seconds.max(0.0)),
            None => {
                let pace = if exam.session.on_hold() {
                    Pace::Hold
                } else if exam.session.binding().is_some() {
                    exam.poll.bound_pace()
                } else {
                    Pace::Renew
                };
                exam.renew
                    .next(
                        PollPlan::schedule_outcome(kind, outcome),
                        pace,
                        unit_random(),
                    )
                    .unwrap_or(RENEW_INTERVAL)
            }
        };
        self.oj_set_poll_timer(wait);
    }

    /// A timer: pick what to ask and ask it.
    pub(crate) fn oj_poll(&mut self) {
        let now = self.now();
        let Some(exam) = self.oj.exam.as_mut() else {
            return;
        };
        exam.poll_timer = None;
        if self.lock_owner() != Some(LockOwner::Native) {
            return;
        }
        let exam = self.oj.exam.as_ref().expect("checked above");
        let next = if let Some(contest) = exam.claims.due(exam.contest.is_some()) {
            Some((format!("claim/{contest}"), true))
        } else if let Some(binding) = exam.session.binding() {
            let path = if exam.poll.next(now) == Kind::State {
                PollPlan::state_path(&binding.session)
            } else {
                format!("session/{}/renew", binding.session)
            };
            Some((path, false))
        } else {
            exam.contest
                .as_ref()
                .map(|contest| (format!("recover/{contest}"), true))
        };
        let sent = next.is_some_and(|(path, joining)| self.oj_request(path, joining, false));
        if !sent {
            self.oj_schedule(Kind::Renew, Outcome::Other, None);
        }
    }

    // ---- a claim from the page ----

    /// The student opened an exam in DKU OJ (`/contest/<id>/fairplay-launch`).
    pub(crate) fn oj_begin_claim(&mut self, contest: String) {
        let Some(exam) = self.oj.exam.as_mut() else {
            return;
        };
        exam.lock_conflict = false;
        exam.claims.opened(&contest);
        if exam.session.begin_claim(&contest).is_err() {
            return;
        }
        exam.contest = Some(contest.clone());
        // Saved BEFORE the claim goes out: if the OJ accepts it and the reply is lost, a restart can still
        // recover it. It names the contest only and can never release.
        let pending = contest.clone();
        self.oj_update_saved(move |state| {
            if state.contest.is_some() {
                return false;
            }
            state.contest = Some(pending);
            true
        });
        self.oj_request(format!("claim/{contest}"), true, false);
    }

    pub(crate) fn oj_update_saved(&mut self, change: impl FnOnce(&mut NativeLockState) -> bool) {
        let Ok(store) = self.p.stores.native_lock() else {
            return;
        };
        let mut store = crate::ports::BoxedNative(store);
        use fp_core::native_lock::NativeLockStore;
        if let Ok(Some(mut state)) = store.load()
            && change(&mut state)
            && store.save(state).is_err()
        {
            self.log("oj", "the native lock record could not be updated");
        }
    }

    // ---- one request ----

    /// False when nothing was sent and nothing is pending, so the caller must schedule the next try.
    pub(crate) fn oj_request(&mut self, path: String, joining: bool, chained: bool) -> bool {
        if self.lock_owner() != Some(LockOwner::Native) {
            return false;
        }
        let Some(gateway) = self.oj.gateway.clone() else {
            return false;
        };
        let lock_generation = self.lock_generation();
        let Some(exam) = self.oj.exam.as_mut() else {
            return false;
        };
        if !chained && exam.in_flight {
            return true;
        }
        if exam.identity.is_none() {
            exam.identity = gateway.identity();
        }
        if exam.identity.is_none() {
            return false;
        }
        let Ok(request) = exam.session.request() else {
            return false;
        };
        if !chained {
            exam.in_flight = true;
        }
        let state_get = PollPlan::is_state_path(&path);
        let reports_unclean = path.starts_with("recover/") && exam.unclean;
        let lock_id = nr::sends_lock(&path).then_some(exam.lock_id.as_str());
        let call = OjRequest {
            path: format!(
                "api/fairplay/native/{path}{}",
                if state_get {
                    format!("?nonce={}", request.nonce())
                } else {
                    String::new()
                }
            ),
            post: !state_get,
            body: (!state_get).then(|| nr::body(request.nonce(), reports_unclean, lock_id)),
        };
        let sent = Sent {
            lock_generation,
            lock_id: exam.lock_id.clone(),
            path,
            request,
            joining,
            state_get,
            reports_unclean,
        };
        self.spawn(
            move || gateway.send(call),
            move |app, result| app.oj_answer(sent, result),
        );
        true
    }

    fn oj_answer(&mut self, sent: Sent, result: Result<OjReply, NetFailure>) {
        if !self.oj_owns_lock()
            || sent.lock_generation != self.lock_generation()
            || self.oj.exam.as_ref().is_none_or(|exam| {
                exam.lock_id != sent.lock_id || !exam.session.is_current_request(&sent.request)
            })
        {
            return;
        }
        if result.is_ok() || matches!(&result, Err(NetFailure::Tls)) {
            self.oj_vpn_answered();
        }
        let mut done = Done {
            fixed: None,
            outcome: Outcome::Other,
            status: None,
        };
        let handed_on = match result {
            Err(failure) => {
                self.oj_failed_call(&sent, failure, &mut done);
                false
            }
            Ok(reply) if (200..300).contains(&reply.status) => {
                self.oj_signed_answer(&sent, &reply, &mut done)
            }
            Ok(reply) => self.oj_refused_answer(&sent, &reply, &mut done),
        };
        if handed_on {
            return;
        }
        let Some(exam) = self.oj.exam.as_mut() else {
            return;
        };
        exam.in_flight = false;
        if let Some((text, error)) = done.status.take() {
            self.oj_status(text, error);
        }
        let kind = if sent.state_get {
            Kind::State
        } else {
            Kind::Renew
        };
        self.oj_schedule(kind, done.outcome, done.fixed);
    }

    fn oj_failed_call(&mut self, sent: &Sent, failure: NetFailure, done: &mut Done) {
        done.outcome = Outcome::Overloaded(None);
        let kind = match failure {
            NetFailure::Tls => NetworkFailureKind::Tls,
            NetFailure::Timeout => NetworkFailureKind::Timeout,
            NetFailure::Unreachable => NetworkFailureKind::Network,
            _ => NetworkFailureKind::Other,
        };
        if let Some(exam) = self.oj.exam.as_mut() {
            if sent.state_get {
                exam.poll.state_failed(None);
            } else if sent.path.ends_with("/renew") {
                exam.poll.renew_failed();
            }
        }
        if kind == NetworkFailureKind::Tls {
            done.fixed = Some(30.0);
        }
        done.status = Some((nr::notice_for(kind).to_owned(), true));
    }

    /// The OJ answered with a refusal or an error. Nothing here can release or change the lock.
    fn oj_refused_answer(&mut self, sent: &Sent, reply: &OjReply, done: &mut Done) -> bool {
        let status = reply.status;
        done.outcome = if is_overloaded(Some(status), false) {
            Outcome::Overloaded(reply.retry_after.as_deref().and_then(RetryAfter::parse))
        } else {
            Outcome::Other
        };
        let Some(exam) = self.oj.exam.as_mut() else {
            return false;
        };
        if sent.state_get {
            // The light GET is only an early look: a refusal of it says nothing new. Not offered by this
            // OJ: renew only, starting now.
            if exam.poll.state_failed(Some(status)) {
                done.fixed = Some(0.05);
            }
            return false;
        }
        if sent.path.ends_with("/renew") {
            exam.poll.renew_failed();
        }
        let body = Some(reply.body.as_str());
        match nr::classify(&sent.path, Some(status), body) {
            FailureKind::LockConflict => {
                exam.lock_conflict = true;
                self.oj_clear_pending_contest();
                done.status = Some((nr::LOCK_CONFLICT_TEXT.to_owned(), true));
                return false;
            }
            FailureKind::OpenerRefusal => {
                if let Some(refusal) = nr::parse_opener_refusal(&sent.path, Some(status), body) {
                    self.oj_clear_pending_contest();
                    self.oj_forget_refused(sent);
                    done.status = Some((refusal.text.clone(), true));
                    done.outcome = Outcome::Other;
                    done.fixed = refusal.fixed_delay_seconds();
                    return false;
                }
            }
            FailureKind::Recover => {
                if let Some(contest) = exam.contest.clone()
                    && self.oj_request(format!("recover/{contest}"), sent.joining, true)
                {
                    return true;
                }
            }
            FailureKind::Other => {}
        }
        if nr::is_bare_refusal(&sent.path, Some(status), body) {
            done.status = Some((
                format!("DKU OJ answered HTTP {status}. Your PC remains locked."),
                true,
            ));
        } else if let Some(notice) = nr::failure_notice(&sent.path, Some(status), body) {
            done.status = Some((notice, true));
        }
        if (400..500).contains(&status) && nr::sends_lock(&sent.path) {
            done.fixed = Some(30.0);
            self.oj_forget_refused(sent);
        }
        false
    }

    /// A definitive refusal ended the claim: the pending contest goes, unless a binding was saved.
    fn oj_clear_pending_contest(&mut self) {
        self.oj_update_saved(|state| {
            if state.contest.is_some() && state.binding.is_none() {
                state.contest = None;
                true
            } else {
                false
            }
        });
    }

    /// A refused claim is forgotten (so another exam can start) unless a binding exists; the same exam is
    /// tried again slowly.
    fn oj_forget_refused(&mut self, sent: &Sent) {
        let Some(exam) = self.oj.exam.as_mut() else {
            return;
        };
        if !(sent.path.starts_with("claim/") || sent.path.starts_with("recover/")) {
            return;
        }
        let contest = exam.contest.clone().unwrap_or_default();
        let _ = exam
            .claims
            .refused(&mut exam.session, &sent.request, &contest);
        if exam.session.binding().is_none() {
            exam.contest = None;
        }
    }

    /// A 2xx answer: only a context that passes signature, nonce, device, lock and binding gets in.
    fn oj_signed_answer(&mut self, sent: &Sent, reply: &OjReply, done: &mut Done) -> bool {
        let now = self.p.clock.server_ms() / 1000;
        let mono_now = self.now();
        let mono = mono_now.as_millis() as u64;
        let Some(exam) = self.oj.exam.as_mut() else {
            return false;
        };
        let Some(identity) = exam.identity.clone() else {
            return false;
        };
        let binding = exam.session.binding().cloned();
        let live = match verify_live(
            &reply.body,
            &identity.policy_key,
            &sent.request,
            &identity.fingerprint,
            binding.as_ref(),
            now,
        ) {
            Ok(live) => live,
            Err(error) => {
                let text = if error == ContextError::ClockWindow {
                    CLOCK_OFF_TEXT
                } else {
                    nr::UNVERIFIED_TEXT
                };
                done.status = Some((text.to_owned(), true));
                return false;
            }
        };
        let had_binding = binding.is_some();
        let state = live.context().state();
        let accepted = exam.session.accept(live, now);
        if let Err(error) = accepted {
            done.status = refusal_status(had_binding, state, error);
            return false;
        }
        // Accepted: from here the context is trusted.
        let (contest, bound) = exam
            .session
            .binding()
            .map(|b| (Some(b.contest.clone()), Some(b.clone())))
            .unwrap_or((exam.contest.clone(), None));
        exam.contest = contest.clone();
        exam.claims.resolved();
        let _ = exam.failsafe.observe(&exam.session, mono);
        if sent.path.ends_with("/renew") {
            exam.poll.renew_succeeded(mono_now);
        }
        if sent.state_get {
            exam.poll.state_succeeded();
        }
        if let Some(context) = exam.session.accepted_context() {
            let expires = context
                .context()
                .expires()
                .max(now + POLICY_WINDOW.as_secs() as i64);
            exam.policy.apply_context(context.context(), expires);
        }
        let marks_recovered = sent.reports_unclean;
        if marks_recovered {
            exam.unclean = false;
        }
        done.outcome = Outcome::Success;
        done.status = Some((String::new(), false));
        let envelope = reply.body.clone();
        self.oj_persist(contest, bound, envelope, marks_recovered);
        self.oj_apply_hold();
        if self.oj.exam.as_ref().is_some_and(|exam| exam.held_view) {
            done.status = Some((crate::oj_hold::HOLD_TEXT.into(), false));
        }
        self.oj_close_forbidden_tabs();
        self.oj_reconcile_references();
        let Some(exam) = self.oj.exam.as_mut() else {
            return false;
        };
        match decide(&accepted, sent.joining, had_binding) {
            ReleaseAction::ReleaseToFirstScreen => {
                self.log(
                    "oj",
                    format!("signed {state:?} receipt for this session: releasing"),
                );
                if self.oj_release("signed OJ release") {
                    return true;
                }
                // Refused: keep asking, never stop scheduling.
                let Some(exam) = self.oj.exam.as_mut() else {
                    return true;
                };
                exam.release_failures += 1;
                done.fixed = Some(release_retry_delay(exam.release_failures));
            }
            ReleaseAction::ClosedExamNotice => {
                exam.session = NativeSession::restore(None, None, Some(&exam.lock_id))
                    .unwrap_or_else(|_| {
                        NativeSession::new(None).expect("an empty session is valid")
                    });
                exam.contest = None;
                done.status = Some((CLOSED_EXAM_TEXT.to_owned(), false));
            }
            ReleaseAction::None => {}
        }
        false
    }

    fn oj_persist(
        &mut self,
        contest: Option<String>,
        binding: Option<Binding>,
        envelope: String,
        recovered: bool,
    ) {
        self.oj_update_saved(move |state| {
            let mut changed = false;
            if state.contest != contest {
                state.contest = contest;
                changed = true;
            }
            if state.binding != binding {
                state.binding = binding;
                changed = true;
            }
            if state.last_context.as_deref() != Some(envelope.as_str()) {
                state.last_context = Some(envelope);
                changed = true;
            }
            if recovered && state.unclean {
                state.unclean = false;
                changed = true;
            }
            changed
        });
    }

    // ---- release ----

    /// The end of a native exam by an authorised path: the lock and the helper go (`release_lock`), then the
    /// saved record, the timers and the views. False when the lock did not release (nothing else changes).
    pub(crate) fn oj_release(&mut self, reason: &'static str) -> bool {
        self.oj_vpn_end(false);
        let Some(exam) = self.oj.exam.as_mut() else {
            return false;
        };
        exam.releasing = true;
        self.release_lock(reason);
        if self.lock_owner().is_some() || self.p.lock.is_locked() {
            if let Some(exam) = self.oj.exam.as_mut() {
                exam.releasing = false;
            }
            if !self.p.lock.is_locked() {
                let generation = self.lock_generation();
                self.after(Duration::from_secs(1), move |app| {
                    if app.lock_generation() == generation
                        && app.lock_owner() == Some(LockOwner::Native)
                    {
                        app.oj_release(reason);
                    }
                });
            }
            return false;
        }
        self.oj_clear_saved();
        let Some(mut exam) = self.oj.exam.take() else {
            return true;
        };
        for timer in [exam.poll_timer.take(), exam.keeper_timer.take()]
            .into_iter()
            .flatten()
        {
            self.cancel(timer);
        }
        if let Some(dialog) = exam.leave_dialog.take() {
            self.dismiss(dialog);
        }
        for view in exam.tabs.keys() {
            self.close_view(*view, false);
        }
        self.oj.starting = false;
        self.emit(UiCommand::SetToolbar(ToolbarState::default()));
        self.emit(UiCommand::WindowMode {
            locked: false,
            preview: false,
        });
        self.site_show_start(None);
        true
    }

    // ---- deadline failsafe ----

    /// The signed exam deadline: after it (plus the grace) the app asks the OJ once a minute whether the
    /// exam was extended, and releases when the hard bound passes or no extension is possible.
    pub(crate) fn oj_failsafe_tick(&mut self) {
        let mono = self.now().as_millis() as u64;
        if self.lock_owner() != Some(LockOwner::Native) {
            return;
        }
        let Some(exam) = self.oj.exam.as_mut() else {
            return;
        };
        if exam.releasing {
            return;
        }
        let step = exam.failsafe.next(&exam.session, mono);
        let session = exam.session.binding().map(|b| b.session.clone());
        match step {
            Ok(Step::Probe) => {
                if let Some(session) = session {
                    self.oj_request(format!("session/{session}/renew"), false, false);
                }
            }
            Ok(Step::Release) => {
                self.log("oj", format!("failsafe: {}", deadline::REASON));
                self.oj_release(deadline::REASON);
            }
            Ok(Step::Wait) | Err(_) => {}
        }
    }

    // ---- watchdog keeper ----

    pub(crate) fn oj_keeper_start(&mut self) {
        let timer = self.after(KEEPER_EVERY, |app| app.oj_keeper());
        if let Some(exam) = self.oj.exam.as_mut() {
            exam.keeper_timer = Some(timer);
        }
    }

    /// A stopped helper is started again, so killing it first and the app second cannot end the lock.
    fn oj_keeper(&mut self) {
        let Some(exam) = self.oj.exam.as_mut() else {
            return;
        };
        exam.keeper_timer = None;
        if exam.releasing {
            return;
        }
        if self.lock_owner() == Some(LockOwner::Native) && !self.p.helper.is_running() {
            let generation = self.lock_generation();
            match self.p.helper.start(generation) {
                Ok(()) => self.log(
                    "lock",
                    "the native lock's helper was stopped; started again",
                ),
                Err(error) => self.log(
                    "lock",
                    format!("the native lock's helper could not start again: {error:?}"),
                ),
            }
            self.handle(Event::GuardEvent {
                kind: "client_watchdog_missing".into(),
                detail: "native lock watchdog was stopped; started again".into(),
            });
        }
        self.arm_exam_restart();
        self.oj_keeper_start();
    }
}

/// What the student is told when a verified answer was refused by the session.
fn refusal_status(
    had_binding: bool,
    state: ContextState,
    error: SessionError,
) -> Option<(String, bool)> {
    let terminal = matches!(
        state,
        ContextState::Completed | ContextState::Released | ContextState::Rejected
    );
    if had_binding && (state == ContextState::Rejected || error == SessionError::Rejected) {
        Some((nr::REJECTED_TEXT.to_owned(), true))
    } else if !had_binding && terminal {
        Some((nr::UNMATCHED_RECEIPT_TEXT.to_owned(), true))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::Rig;
    use fp_lockdown::lockdown::LockOptions;

    fn exam(rig: &mut Rig, lock_id: &str) {
        rig.app
            .begin_lock(LockOwner::Native, LockOptions::default())
            .unwrap();
        rig.app.oj_open_exam(lock_id.into(), None, None, false);
        let exam = rig.app.oj.exam.as_mut().unwrap();
        exam.session.begin_claim("new-contest").unwrap();
        exam.contest = Some("new-contest".into());
        exam.in_flight = true;
    }

    fn request(rig: &mut Rig) -> Sent {
        let lock_generation = rig.app.lock_generation();
        let exam = rig.app.oj.exam.as_mut().unwrap();
        Sent {
            lock_generation,
            lock_id: exam.lock_id.clone(),
            path: "claim/new-contest".into(),
            request: exam.session.request().unwrap(),
            joining: true,
            state_get: false,
            reports_unclean: false,
        }
    }

    #[test]
    fn stale_unsigned_completion_cannot_clear_the_next_exam_or_change_its_poll() {
        for failure in [
            Err(NetFailure::Unreachable),
            Ok(OjReply {
                status: 409,
                body: r#"{"error":"This lock belongs to another exam"}"#.into(),
                retry_after: None,
            }),
        ] {
            let mut rig = Rig::new();
            exam(&mut rig, "ABCD2345");
            let sent = request(&mut rig);
            assert!(rig.app.oj_release("test signed release"));
            exam(&mut rig, "ABCD2346");
            let _current = request(&mut rig);
            let timer = rig.app.oj.exam.as_ref().unwrap().poll_timer;
            rig.app.oj_answer(sent, failure);
            let current = rig.app.oj.exam.as_ref().unwrap();
            assert!(current.in_flight);
            assert_eq!(current.contest.as_deref(), Some("new-contest"));
            assert_eq!(current.poll_timer, timer);
            assert!(!current.lock_conflict);
            assert!(current.status.is_none());
        }
    }

    #[test]
    fn superseded_request_in_the_same_lock_cannot_change_in_flight_state() {
        let mut rig = Rig::new();
        exam(&mut rig, "ABCD2345");
        let old = request(&mut rig);
        let current = request(&mut rig);
        let timer = rig.app.oj.exam.as_ref().unwrap().poll_timer;
        rig.app.oj_answer(old, Err(NetFailure::Timeout));
        let exam = rig.app.oj.exam.as_ref().unwrap();
        assert!(exam.in_flight && exam.session.is_current_request(&current.request));
        assert_eq!(exam.poll_timer, timer);
        assert!(exam.status.is_none());
    }
}
