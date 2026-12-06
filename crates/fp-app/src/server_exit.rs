//! The invigilator's emergency exit of the managed flow (Ctrl+Alt+E): the online code the server checks,
//! the offline code the app checks against the exam key, and the pre-exam lock that simply unlocks.

use crate::api::*;
use crate::app::{App, button};
use crate::lockctl::LockOwner;
use crate::ports::NetFailure;
use crate::server::kinds;
use fp_core::http::ApiResponse;
use fp_core::managed_session::{ExitResult, RequestId};
use fp_session::exit::{self, ExitKind, OFFLINE_LENGTH, ONLINE_LENGTH, OfflineResult, Problem};
use fp_session::prelock;

const TITLE: &str = "Invigilator exit";

impl App {
    /// Ctrl+Alt+E, or the page's "exitPrompt".
    pub(crate) fn server_prompt_exit(&mut self) {
        // A running device test ends first (a preview just stops; anything else is abandoned and the
        // exit goes on).
        if self.srv.session.device_test().is_running() {
            let previewing = self.p.lock.is_previewing();
            let commands = self
                .srv
                .session
                .end_device_test_now(fp_session::device_test::EndReason::Leave);
            self.server_run(commands);
            if previewing {
                return;
            }
        }
        if self.oj_active() || !self.server_holds_lock() {
            return;
        }
        if !self.p.lock.is_locked() || self.srv.exit_busy {
            return;
        }
        let session = &self.srv.session;
        if prelock::may_pre_unlock(
            session.is_locked(),
            session.is_pre_locked(),
            session.exam_bound(),
            self.external_active(),
        ) {
            self.log("exit", "Ctrl+Alt+E in the pre-exam lock: unlocked");
            self.server_pre_unlock();
            return;
        }
        self.log("exit", "Ctrl+Alt+E: invigilator exit dialog opened");
        self.srv.exit_busy = true;
        self.srv.session.set_exit_flow_active(true);
        self.server_show_online_exit(None);
    }

    fn server_end_exit_flow(&mut self) {
        self.srv.exit_busy = false;
        self.srv.exit_dialog = None;
        self.srv.session.set_exit_flow_active(false);
    }

    fn exit_spec(body: String, length: usize, offline: bool) -> DialogSpec {
        let mut buttons = vec![button("submit", "Exit")];
        if !offline {
            buttons.push(button("offline", "No connection? Use the offline code"));
        }
        buttons.push(button("cancel", "Back to the exam"));
        DialogSpec {
            kind: DialogKind::ExitCode,
            title: TITLE.into(),
            body,
            buttons,
            default_button: Some("submit".into()),
            input: Some(DialogInput {
                label: if offline {
                    "Invigilator's 8-digit code".into()
                } else {
                    "Invigilator's 6-digit code".into()
                },
                secret: false,
                max_len: length + 1,
            }),
            checks: Vec::new(),
            countdown_seconds: None,
        }
    }

    fn server_show_online_exit(&mut self, message: Option<String>) {
        if !self.p.lock.is_locked() {
            self.server_end_exit_flow();
            return;
        }
        let mut body =
            String::from("Ask the invigilator for the 6-digit exit code and type it here.");
        if let Some(message) = message {
            body = format!("{message}\n\n{body}");
        }
        let spec = Self::exit_spec(body, ONLINE_LENGTH, false);
        let id = self.ask(spec, |app, result| app.server_online_answer(result));
        self.srv.exit_dialog = Some(id);
    }

    fn server_online_answer(&mut self, result: DialogResult) {
        self.srv.exit_dialog = None;
        match result.button.as_deref() {
            Some("offline") => self.server_show_offline_exit(None),
            Some("submit") => {
                let code = result.text.unwrap_or_default();
                let problem = exit::validate(Some(&code), ONLINE_LENGTH, self.cfg.is_dev());
                if problem != Problem::None {
                    let message = exit::describe(problem, ONLINE_LENGTH);
                    self.server_show_online_exit(message);
                    return;
                }
                self.server_check_online(&code);
            }
            _ => self.server_end_exit_flow(),
        }
    }

    fn server_check_online(&mut self, code: &str) {
        let now = self.srv_ms();
        let digits = exit::normalize(Some(code));
        let begun = self
            .srv
            .managed
            .as_mut()
            .and_then(|managed| managed.begin_exit_code(now, &digits).ok());
        let Some(request) = begun else {
            self.server_exit_refused(exit::from_online(ExitKind::NoSession, None));
            return;
        };
        let id = request.id;
        let generation = self.lock_generation();
        self.srv_http(request.request, move |app, result| {
            if app.lock_generation() == generation && app.lock_owner() == Some(LockOwner::Managed) {
                app.server_online_done(id, result);
            }
        });
    }

    fn server_online_done(&mut self, id: RequestId, result: Result<ApiResponse, NetFailure>) {
        let (status, body, retry_after) = crate::server_net::split(result);
        let now = self.srv_ms();
        let Some(managed) = self.srv.managed.as_mut() else {
            self.server_end_exit_flow();
            return;
        };
        let answer = managed.complete_exit_code(id, now, status, &body, retry_after);
        if !self.p.lock.is_locked() {
            self.server_end_exit_flow();
            return;
        }
        let kind = match answer {
            Ok(ExitResult::Accepted(permit)) => {
                let accepted = self
                    .srv
                    .managed
                    .as_ref()
                    .is_some_and(|managed| managed.accepts_release(&permit));
                if accepted && self.lock_owner() == Some(LockOwner::Managed) {
                    self.log("exit", "online exit code accepted");
                    self.server_unlock_exam("invigilator exit code accepted", true);
                    self.server_end_exit_flow();
                    return;
                }
                ExitKind::Wrong
            }
            Ok(ExitResult::Wrong) => ExitKind::Wrong,
            Ok(ExitResult::TooMany(_)) => ExitKind::TooMany,
            Ok(ExitResult::Unreachable) => ExitKind::Unreachable,
            Ok(ExitResult::ServerError) => ExitKind::ServerError,
            Err(_) => ExitKind::NoSession,
        };
        let wait = match answer_wait(kind, retry_after) {
            0 => None,
            seconds => Some(seconds),
        };
        self.log("exit", format!("online exit code result: {kind:?}"));
        self.server_exit_refused(exit::from_online(kind, wait));
    }

    fn server_exit_refused(&mut self, outcome: exit::ExitOutcome) {
        if outcome.go_offline {
            self.server_show_offline_exit(outcome.message);
        } else {
            self.server_show_online_exit(outcome.message);
        }
    }

    fn server_show_offline_exit(&mut self, message: Option<String>) {
        if !self.p.lock.is_locked() {
            self.server_end_exit_flow();
            return;
        }
        if !self.srv.offline.is_available() {
            let id = self.ask(
                crate::app::notice_dialog(
                    TITLE,
                    "Offline exit is not available: this PC never reached the exam server for this exam. \
                     If you must end it here, restart the PC. Answers are saved on it.",
                ),
                |app, _| app.server_end_exit_flow(),
            );
            self.srv.exit_dialog = Some(id);
            return;
        }
        let pc_code = self.srv.offline.challenge_for_display();
        let mut body = format!(
            "Tell the invigilator this PC code: {pc_code}\nThen type the 8-digit code they give you."
        );
        if let Some(message) = message {
            body = format!("{message}\n\n{body}");
        }
        let spec = Self::exit_spec(body, OFFLINE_LENGTH, true);
        let id = self.ask(spec, |app, result| app.server_offline_answer(result));
        self.srv.exit_dialog = Some(id);
    }

    fn server_offline_answer(&mut self, result: DialogResult) {
        self.srv.exit_dialog = None;
        if result.button.as_deref() != Some("submit") {
            self.server_end_exit_flow();
            return;
        }
        let code = result.text.unwrap_or_default();
        let problem = exit::validate(Some(&code), OFFLINE_LENGTH, false);
        if problem != Problem::None {
            let message = exit::describe(problem, OFFLINE_LENGTH);
            self.server_show_offline_exit(message);
            return;
        }
        let checked = self.srv.offline.check(&code);
        self.log("exit", format!("offline exit code result: {checked:?}"));
        match checked {
            OfflineResult::Ok => {
                self.server_guard(kinds::OFFLINE_EXIT, "offline invigilator code accepted")
            }
            OfflineResult::Wrong => {
                self.server_guard(kinds::OFFLINE_EXIT_REJECTED, "wrong offline code")
            }
            OfflineResult::TooMany => {
                self.server_guard(kinds::OFFLINE_EXIT_REJECTED, "too many wrong offline codes")
            }
            OfflineResult::Unavailable => {}
        }
        let left = i64::try_from(self.srv.offline.lockout_seconds_left()).unwrap_or(0);
        let outcome = exit::from_offline(checked, left);
        if outcome.unlocked {
            self.server_unlock_exam("offline invigilator code accepted", true);
            self.server_end_exit_flow();
        } else {
            self.server_show_offline_exit(outcome.message);
        }
    }
}

/// The wait the server asked for after too many wrong codes (0: none given).
fn answer_wait(kind: ExitKind, retry_after: Option<u32>) -> i64 {
    match (kind, retry_after) {
        (ExitKind::TooMany, Some(seconds)) => i64::from(seconds),
        _ => 0,
    }
}
