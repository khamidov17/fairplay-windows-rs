//! The leave dialog of the native exam and the exit code. The code is checked on this PC against the
//! signed verifier saved at the start: it never needs the network. See the "Native flow notes" in `oj.rs`.

use crate::api::*;
use crate::app::{App, button};
use crate::ports::BoxedNative;
use fp_core::native_lock::{AttemptResult, MAX_WRONG, Monotonic, NativeExitEngine};
use fp_core::native_trust::VerifierTrust;

const LEAVE_BODY: &str = "To leave the exam, enter the 6-digit exit code from your invigilator. Leaving without the code is not possible; your PC unlocks by itself when DKU OJ confirms the hand-in.";

impl App {
    /// The leave dialog (the toolbar's Leave, the emergency shortcut, a close request). One at a time.
    pub(crate) fn oj_leave_dialog(&mut self, note: Option<String>) {
        let Some(exam) = self.oj.exam.as_ref() else {
            return;
        };
        if exam.releasing || exam.leave_dialog.is_some_and(|id| self.dialog_open(id)) {
            return;
        }
        let body = match note {
            Some(note) => format!("{note}\n\n{LEAVE_BODY}"),
            None => LEAVE_BODY.to_owned(),
        };
        let mut spec = crate::app::notice_dialog("Leave the exam", &body);
        spec.kind = DialogKind::NativeLeave;
        spec.buttons = vec![button("stay", "Stay in the exam"), button("leave", "Leave")];
        spec.default_button = Some("stay".into());
        spec.input = Some(DialogInput {
            label: "Exit code".into(),
            secret: false,
            max_len: 6,
        });
        let id = self.ask(spec, |app, result| app.oj_leave_answered(result));
        if let Some(exam) = self.oj.exam.as_mut() {
            exam.leave_dialog = Some(id);
        }
    }

    fn oj_leave_answered(&mut self, result: DialogResult) {
        if let Some(exam) = self.oj.exam.as_mut() {
            exam.leave_dialog = None;
        }
        if result.button.as_deref() != Some("leave") {
            return;
        }
        let typed = result.text.unwrap_or_default();
        match self.oj_try_exit_code(typed.trim()) {
            AttemptResult::Accepted => self.oj_exit_code_accepted(),
            other => {
                let note = self.oj_attempt_text(other);
                self.oj_leave_dialog(Some(note));
            }
        }
    }

    pub(crate) fn oj_exit_code_accepted(&mut self) {
        let Some(exam) = self.oj.exam.as_mut() else {
            return;
        };
        if exam.releasing {
            return;
        }
        exam.releasing = true;
        let generation = self.lock_generation();
        let abort = self
            .oj
            .exam
            .as_ref()
            .and_then(|exam| exam.session.binding())
            .map(|binding| binding.session.clone())
            .zip(self.oj.gateway.clone());
        if let Some((session, gateway)) = abort {
            self.spawn(
                move || gateway.prepare_abort(&session),
                move |app, _| app.oj_complete_exit_code(generation),
            );
            self.after(std::time::Duration::from_secs(2), move |app| {
                app.oj_complete_exit_code(generation)
            });
        } else {
            self.oj_complete_exit_code(generation);
        }
    }

    fn oj_complete_exit_code(&mut self, generation: u64) {
        if self.lock_generation() != generation
            || self.lock_owner() != Some(crate::lockctl::LockOwner::Native)
        {
            return;
        }
        if !self.oj_release("native exit code accepted") {
            self.oj_leave_dialog(Some(
                "The PC could not be released just now. Try the code again.".into(),
            ));
        }
    }

    /// One attempt. The engine counts it before it compares (5 wrong, then a 5-minute wait; an hourly cap).
    fn oj_try_exit_code(&mut self, typed: &str) -> AttemptResult {
        let Some(exam) = self.oj.exam.as_ref() else {
            return AttemptResult::NoLock;
        };
        let (Some(signing), Ok(store)) = (exam.signing_key, self.p.stores.native_lock()) else {
            return AttemptResult::StoreUnavailable;
        };
        let device_id = self.p.identity.device_id();
        let now_ms = self.p.clock.wall_ms();
        let mono = Monotonic {
            boot: self.p.system.boot_session().unwrap_or_default(),
            seconds: self.now().as_secs_f64(),
        };
        let identity = exam.identity.as_ref();
        let trust = VerifierTrust {
            signing_key: &signing,
            device_id: &device_id,
            policy_key: identity.map(|i| &i.policy_key),
            fingerprint: identity.map(|i| i.fingerprint.as_str()),
            now_seconds: now_ms / 1000,
            session: Some(&exam.session),
        };
        NativeExitEngine::new(BoxedNative(store))
            .attempt(typed, now_ms, &mono, |state| trust.trusts(state))
    }

    fn oj_attempt_text(&self, result: AttemptResult) -> String {
        match result {
            AttemptResult::Wrong { remaining } => {
                format!("That code is not right. {remaining} more tries before a {} minute wait.", 5)
            }
            AttemptResult::Wait { until_ms } => {
                let seconds = ((until_ms - self.p.clock.wall_ms()) / 1000).max(1);
                format!(
                    "Too many wrong codes ({MAX_WRONG}). Try again in {} min {} s.",
                    seconds / 60,
                    seconds % 60
                )
            }
            AttemptResult::Malformed => "The exit code is exactly 6 digits.".to_owned(),
            AttemptResult::Untrusted => {
                "This PC cannot check an exit code right now. Ask your instructor to release your PC in DKU OJ.".to_owned()
            }
            AttemptResult::ClockNotAdvanced => "Wait a moment before trying again.".to_owned(),
            AttemptResult::Stale | AttemptResult::NoLock | AttemptResult::StoreUnavailable => {
                "The exit record on this PC could not be read. Try again, or ask your instructor.".to_owned()
            }
            AttemptResult::Accepted => String::new(),
        }
    }
}
