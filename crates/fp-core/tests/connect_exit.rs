use fp_core::{
    connect::{exit::*, wire::*},
    crypto::sign,
};
use serde_json::json;
use std::time::Duration;

fn time(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}
fn status(
    state: ExamState,
    reason: Option<&str>,
    deadline: i64,
    server_time: i64,
) -> VerifiedStatus {
    let message = StateMessage {
        attempt_id: "attempt_123",
        state,
        reason,
        deadline,
        server_time,
        nonce: "nonce_123",
        allowed: &[],
    }
    .message();
    let raw = json!({ "state": state, "reason": reason, "deadline": deadline, "server_time": server_time, "proofs": [sign(b"key", &message)] });
    verified_status(&raw, "attempt_123", "nonce_123", b"key").unwrap()
}

#[test]
fn no_signed_state_means_wait_then_offline_exit_at_exact_boundary() {
    let mut run = ExamRun::new(time(100), None);
    assert_eq!(run.decision(time(159)), ExitDecision::Refuse(WAITING));
    run.receive(StateReply::Unreachable, time(159));
    assert_eq!(run.decision(time(160)), ExitDecision::LeaveOffline);
    assert_eq!(run.decision(time(1)), ExitDecision::Refuse(WAITING));
}

#[test]
fn started_requires_ten_second_confirmation_and_progress_refuses() {
    let mut run = ExamRun::new(
        time(100),
        Some((status(ExamState::Started, None, 2000, 1000), time(100))),
    );
    assert_eq!(
        run.decision(time(101)),
        ExitDecision::ConfirmThenLeave { seconds: 10 }
    );
    run.receive(
        StateReply::Signed(status(ExamState::Progress, None, 2000, 1001)),
        time(101),
    );
    assert_eq!(run.decision(time(102)), ExitDecision::Refuse(REFUSAL));
    assert_eq!(run.decision(time(161)), ExitDecision::LeaveOffline);
}

#[test]
fn busy_is_contact_but_cannot_change_progress_or_signed_deadline() {
    let mut run = ExamRun::new(
        time(100),
        Some((status(ExamState::Progress, None, 1100, 1000), time(100))),
    );
    run.receive(StateReply::Busy, time(159));
    assert_eq!(run.decision(time(160)), ExitDecision::Refuse(REFUSAL));
    assert_eq!(run.decision(time(199)), ExitDecision::Refuse(REFUSAL));
    assert_eq!(
        run.decision(time(200)),
        ExitDecision::Unlock(EndReason::TimeLimit)
    );
}

#[test]
fn initial_verified_creation_deadline_survives_all_poll_failures() {
    let mut run = ExamRun::new(
        time(100),
        Some((status(ExamState::Progress, None, 1050, 1000), time(99))),
    );
    run.receive(StateReply::Unreachable, time(110));
    assert_eq!(run.decision(time(148)), ExitDecision::Refuse(REFUSAL));
    assert_eq!(
        run.decision(time(149)),
        ExitDecision::Unlock(EndReason::TimeLimit)
    );
}

#[test]
fn a_signed_site_extension_replaces_the_old_deadline_and_still_expires_offline() {
    let mut run = ExamRun::new(
        time(100),
        Some((status(ExamState::Progress, None, 1020, 1000), time(100))),
    );
    run.receive(
        StateReply::Signed(status(ExamState::Progress, None, 1060, 1010)),
        time(110),
    );
    assert_eq!(run.decision(time(120)), ExitDecision::Refuse(REFUSAL));
    run.receive(StateReply::Unreachable, time(121));
    assert_eq!(run.decision(time(159)), ExitDecision::Refuse(REFUSAL));
    assert_eq!(
        run.decision(time(160)),
        ExitDecision::Unlock(EndReason::TimeLimit)
    );
}

#[test]
fn signed_endings_take_priority_over_offline_and_deadline() {
    for (state, reason, expected) in [
        (ExamState::Submitted, None, EndReason::Submitted),
        (ExamState::Ended, Some("time_limit"), EndReason::TimeLimit),
        (
            ExamState::Ended,
            Some("left_offline"),
            EndReason::LeftOffline,
        ),
        (
            ExamState::Ended,
            Some("left_before_answering"),
            EndReason::LeftBeforeAnswering,
        ),
        (ExamState::Ended, None, EndReason::Ended),
    ] {
        let run = ExamRun::new(time(0), Some((status(state, reason, 1, 10), time(0))));
        assert_eq!(run.decision(time(1000)), ExitDecision::Unlock(expected));
    }
}

#[test]
fn leave_conflict_and_busy_never_unlock_and_offline_requires_persistence() {
    let mut run = ExamRun::new(time(0), None);
    assert_eq!(
        run.receive_leave(
            LeaveReason::BeforeAnswering,
            LeaveReply::Unreachable,
            time(100)
        ),
        LeaveDecision::Unreachable
    );
    assert!(!run.leave_recorded());
    assert_eq!(
        run.receive_leave(LeaveReason::Offline, LeaveReply::Unreachable, time(100)),
        LeaveDecision::Left
    );
    assert!(!run.leave_recorded());
    assert_eq!(
        run.receive_leave(LeaveReason::Offline, LeaveReply::Conflict, time(100)),
        LeaveDecision::Refused
    );
    assert_eq!(
        run.receive_leave(LeaveReason::Offline, LeaveReply::Busy, time(100)),
        LeaveDecision::Busy
    );
    assert_eq!(run.decision(time(101)), ExitDecision::Refuse(WAITING));
    assert_eq!(
        run.receive_leave(
            LeaveReason::BeforeAnswering,
            LeaveReply::Signed(status(ExamState::Progress, None, 2000, 1000)),
            time(101)
        ),
        LeaveDecision::Refused
    );
    assert!(!run.leave_recorded());
    assert_eq!(
        run.receive_leave(
            LeaveReason::BeforeAnswering,
            LeaveReply::Signed(status(
                ExamState::Ended,
                Some("left_before_answering"),
                2000,
                1000
            )),
            time(102)
        ),
        LeaveDecision::Left
    );
    assert!(run.leave_recorded());
}
