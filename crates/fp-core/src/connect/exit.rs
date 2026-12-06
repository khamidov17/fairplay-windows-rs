use std::time::Duration;

use super::wire::{ExamState, LeaveReason, VerifiedStatus};

pub const CONFIRM_SECONDS: u64 = 10;
pub const UNREACHABLE_SECONDS: u64 = 60;
pub const REFUSAL: &str = "Hand in on the website and FairPlay unlocks by itself.";
pub const WAITING: &str = "FairPlay is still checking this exam. Try again in a moment, or wait up to a minute and Exit works.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndReason {
    Submitted,
    Ended,
    TimeLimit,
    LeftBeforeAnswering,
    LeftOffline,
}

impl EndReason {
    pub fn leave_reason(self) -> Option<LeaveReason> {
        match self {
            Self::LeftBeforeAnswering => Some(LeaveReason::BeforeAnswering),
            Self::LeftOffline => Some(LeaveReason::Offline),
            _ => None,
        }
    }
    fn from_server(reason: Option<&str>) -> Self {
        match reason {
            Some("time_limit") => Self::TimeLimit,
            Some("left_before_answering") => Self::LeftBeforeAnswering,
            Some("left_offline") => Self::LeftOffline,
            _ => Self::Ended,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitDecision {
    ConfirmThenLeave { seconds: u64 },
    Refuse(&'static str),
    Unlock(EndReason),
    LeaveOffline,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StateReply {
    Signed(VerifiedStatus),
    Busy,
    Unreachable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LeaveReply {
    Signed(VerifiedStatus),
    Conflict,
    Busy,
    Unreachable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LeaveDecision {
    Left,
    Refused,
    Busy,
    Unreachable,
}

pub struct ExamRun {
    status: Option<VerifiedStatus>,
    received_at: Option<Duration>,
    locked_at: Duration,
    busy_at: Option<Duration>,
    leave_recorded: bool,
}

impl ExamRun {
    pub fn new(locked_at: Duration, initial: Option<(VerifiedStatus, Duration)>) -> Self {
        let (status, received_at) = match initial {
            Some((s, t)) => (Some(s), Some(t)),
            None => (None, None),
        };
        Self {
            status,
            received_at,
            locked_at,
            busy_at: None,
            leave_recorded: false,
        }
    }
    pub fn status(&self) -> Option<&VerifiedStatus> {
        self.status.as_ref()
    }
    pub fn status_received_at(&self) -> Option<Duration> {
        self.received_at
    }
    pub fn leave_recorded(&self) -> bool {
        self.leave_recorded
    }
    pub fn receive(&mut self, reply: StateReply, now: Duration) {
        match reply {
            StateReply::Signed(s) => {
                self.status = Some(s);
                self.received_at = Some(now);
            }
            StateReply::Busy => self.busy_at = Some(now),
            StateReply::Unreachable => {}
        }
    }
    pub fn decision(&self, now: Duration) -> ExitDecision {
        if let Some(s) = &self.status {
            if s.state() == ExamState::Submitted {
                return ExitDecision::Unlock(EndReason::Submitted);
            }
            if s.state() == ExamState::Ended {
                return ExitDecision::Unlock(EndReason::from_server(s.reason()));
            }
            if let Some(received_at) = self.received_at {
                let elapsed = now.saturating_sub(received_at).as_secs();
                let remaining = s.deadline().saturating_sub(s.server_time()).max(0) as u64;
                if elapsed >= remaining {
                    return ExitDecision::Unlock(EndReason::TimeLimit);
                }
            }
        }
        let contact = self
            .received_at
            .unwrap_or(self.locked_at)
            .max(self.busy_at.unwrap_or_default());
        if now.saturating_sub(contact) >= Duration::from_secs(UNREACHABLE_SECONDS) {
            return ExitDecision::LeaveOffline;
        }
        match self.status.as_ref().map(VerifiedStatus::state) {
            Some(ExamState::Started) => ExitDecision::ConfirmThenLeave {
                seconds: CONFIRM_SECONDS,
            },
            Some(ExamState::Progress) => ExitDecision::Refuse(REFUSAL),
            _ => ExitDecision::Refuse(WAITING),
        }
    }
    pub fn receive_leave(
        &mut self,
        requested: LeaveReason,
        reply: LeaveReply,
        now: Duration,
    ) -> LeaveDecision {
        match reply {
            LeaveReply::Conflict => LeaveDecision::Refused,
            LeaveReply::Busy => {
                self.busy_at = Some(now);
                LeaveDecision::Busy
            }
            LeaveReply::Unreachable => {
                if requested == LeaveReason::Offline {
                    LeaveDecision::Left
                } else {
                    LeaveDecision::Unreachable
                }
            }
            LeaveReply::Signed(s) => {
                let terminal = matches!(s.state(), ExamState::Submitted | ExamState::Ended);
                self.receive(StateReply::Signed(s), now);
                if !terminal {
                    LeaveDecision::Refused
                } else {
                    self.leave_recorded = true;
                    LeaveDecision::Left
                }
            }
        }
    }
}
