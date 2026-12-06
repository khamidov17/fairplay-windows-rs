//! The attempt the app is bound to (the pure part of AppSession.cs: SetExam, BeginLock,
//! AcceptsRelock, EndLock, ClearExam). Networking (beats, offline key) stays in the shell.

use fp_core::crypto::signing::is_safe_token;

#[derive(Clone, PartialEq, Eq)]
pub struct Exam {
    pub attempt_id: String,
    pub token: String,
    pub session: String,
}

impl std::fmt::Debug for Exam {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Exam")
            .field("attempt_id", &self.attempt_id)
            .field("token", &"<hidden>")
            .field("session", &self.session)
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetOutcome {
    /// Malformed, or another attempt while locked: nothing changed.
    Refused,
    Accepted {
        /// Attempt or session differs from before (or there was none): the offline key and beats restart.
        moved: bool,
        /// `moved`, or only the token was refreshed: the beat loop restarts.
        changed: bool,
    },
}

impl SetOutcome {
    pub fn accepted(self) -> bool {
        !matches!(self, Self::Refused)
    }
}

#[derive(Debug, Default)]
pub struct ExamBinding {
    current: Option<Exam>,
    locked: bool,
    locked_attempt: Option<String>,
}

fn token_ok(token: &str) -> bool {
    // C# compares UTF-16 length; the page never sends non-ASCII tokens, and a non-ASCII one is
    // refused by the length bound at the latest.
    !token.is_empty() && token.encode_utf16().count() < 4000 && !token.contains('\n')
}

impl ExamBinding {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn current(&self) -> Option<&Exam> {
        self.current.as_ref()
    }

    pub fn locked_attempt(&self) -> Option<&str> {
        self.locked_attempt.as_deref()
    }

    /// An attempt is attached or the lock is bound to one.
    pub fn is_bound(&self) -> bool {
        self.current.is_some() || self.locked_attempt.is_some()
    }

    /// Attach the attempt. While locked the attempt is frozen: an offline-start lock adopts the
    /// first one, any later different attempt is refused.
    pub fn set_exam(
        &mut self,
        attempt: Option<&str>,
        token: Option<&str>,
        session: Option<&str>,
    ) -> SetOutcome {
        let (Some(attempt), Some(token), Some(session)) = (attempt, token, session) else {
            return SetOutcome::Refused;
        };
        if !is_safe_token(attempt, 3, 32) || !is_safe_token(session, 8, 64) || !token_ok(token) {
            return SetOutcome::Refused;
        }
        if self.locked {
            match &self.locked_attempt {
                None => self.locked_attempt = Some(attempt.to_owned()),
                Some(bound) if bound != attempt => return SetOutcome::Refused,
                Some(_) => {}
            }
        }
        let moved = self
            .current
            .as_ref()
            .is_none_or(|c| c.attempt_id != attempt || c.session != session);
        let changed = moved || self.current.as_ref().is_some_and(|c| c.token != token);
        self.current = Some(Exam {
            attempt_id: attempt.to_owned(),
            token: token.to_owned(),
            session: session.to_owned(),
        });
        SetOutcome::Accepted { moved, changed }
    }

    /// The lockdown engaged: freeze the attempt (none yet for an offline-start lock).
    pub fn begin_lock(&mut self) {
        self.locked = true;
        self.locked_attempt = self.current.as_ref().map(|c| c.attempt_id.clone());
    }

    /// A lock message while already locked may be acknowledged only for the locked attempt.
    pub fn accepts_relock(&self, attempt: Option<&str>) -> bool {
        !self.locked
            || attempt.is_none()
            || self.locked_attempt.is_none()
            || attempt == self.locked_attempt.as_deref()
    }

    pub fn end_lock(&mut self) {
        self.locked = false;
        self.locked_attempt = None;
    }

    pub fn clear_exam(&mut self) {
        self.current = None;
        self.locked = false;
        self.locked_attempt = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "att-001";
    const S: &str = "session-0001";

    #[test]
    fn rejects_malformed() {
        let mut b = ExamBinding::new();
        assert!(!b.set_exam(None, Some("t"), Some(S)).accepted());
        assert!(!b.set_exam(Some(A), None, Some(S)).accepted());
        assert!(!b.set_exam(Some(A), Some("t"), None).accepted());
        assert!(!b.set_exam(Some("ab"), Some("t"), Some(S)).accepted());
        assert!(
            !b.set_exam(Some(&"a".repeat(33)), Some("t"), Some(S))
                .accepted()
        );
        assert!(!b.set_exam(Some("bad id"), Some("t"), Some(S)).accepted());
        assert!(!b.set_exam(Some(A), Some("t"), Some("short")).accepted());
        assert!(!b.set_exam(Some(A), Some(""), Some(S)).accepted());
        assert!(!b.set_exam(Some(A), Some("a\nb"), Some(S)).accepted());
        assert!(
            !b.set_exam(Some(A), Some(&"x".repeat(4000)), Some(S))
                .accepted()
        );
        assert!(b.current().is_none());
        assert!(
            b.set_exam(Some(A), Some(&"x".repeat(3999)), Some(S))
                .accepted()
        );
    }

    #[test]
    fn moved_and_changed() {
        let mut b = ExamBinding::new();
        assert_eq!(
            b.set_exam(Some(A), Some("t1"), Some(S)),
            SetOutcome::Accepted {
                moved: true,
                changed: true
            }
        );
        assert_eq!(
            b.set_exam(Some(A), Some("t2"), Some(S)),
            SetOutcome::Accepted {
                moved: false,
                changed: true
            }
        );
        assert_eq!(
            b.set_exam(Some(A), Some("t2"), Some(S)),
            SetOutcome::Accepted {
                moved: false,
                changed: false
            }
        );
        assert_eq!(
            b.set_exam(Some(A), Some("t2"), Some("session-0002")),
            SetOutcome::Accepted {
                moved: true,
                changed: true
            }
        );
    }

    #[test]
    fn locked_attempt_is_frozen() {
        let mut b = ExamBinding::new();
        b.set_exam(Some(A), Some("t"), Some(S));
        b.begin_lock();
        assert_eq!(b.locked_attempt(), Some(A));
        assert!(!b.set_exam(Some("att-002"), Some("t"), Some(S)).accepted());
        assert_eq!(b.current().unwrap().attempt_id, A);
        // the same attempt may rotate its session while locked
        assert!(
            b.set_exam(Some(A), Some("t"), Some("session-0002"))
                .accepted()
        );
        assert!(b.accepts_relock(Some(A)));
        assert!(!b.accepts_relock(Some("att-002")));
        assert!(b.accepts_relock(None));
    }

    #[test]
    fn offline_start_adopts_first_attempt() {
        let mut b = ExamBinding::new();
        b.begin_lock();
        assert!(b.locked_attempt().is_none());
        assert!(!b.is_bound());
        assert!(b.accepts_relock(Some("att-009")));
        assert!(b.set_exam(Some(A), Some("t"), Some(S)).accepted());
        assert_eq!(b.locked_attempt(), Some(A));
        assert!(b.is_bound());
        assert!(!b.set_exam(Some("att-002"), Some("t"), Some(S)).accepted());
    }

    #[test]
    fn unlocked_accepts_anything() {
        let mut b = ExamBinding::new();
        b.set_exam(Some(A), Some("t"), Some(S));
        assert!(b.accepts_relock(Some("att-002")));
        assert!(b.set_exam(Some("att-002"), Some("t"), Some(S)).accepted());
    }

    #[test]
    fn end_lock_and_clear() {
        let mut b = ExamBinding::new();
        b.set_exam(Some(A), Some("t"), Some(S));
        b.begin_lock();
        b.end_lock();
        assert!(b.locked_attempt().is_none());
        assert!(b.current().is_some());
        assert!(b.set_exam(Some("att-002"), Some("t"), Some(S)).accepted());
        b.begin_lock();
        b.clear_exam();
        assert!(b.current().is_none() && !b.is_bound());
        assert!(b.accepts_relock(Some("att-003")));
    }

    #[test]
    fn debug_hides_the_token() {
        let mut b = ExamBinding::new();
        b.set_exam(Some(A), Some("secret-token"), Some(S));
        assert!(!format!("{:?}", b.current()).contains("secret-token"));
    }
}
