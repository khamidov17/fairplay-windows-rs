use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use fp_core::{
    connect::{
        exit::{EndReason, ExitDecision, REFUSAL},
        session::*,
        wire::{ExamState, LeaveReason, PendingLeave, StateMessage, leave_message},
    },
    crypto::{sign, verify_hmac},
};
use serde_json::{Value, json};

const KEY: &[u8] = b"local-test-key";
const DEVICE: &str = "device_0123456789";
const AID: &str = "da_0123456789abcdef01234567";
const TOKEN: &str = "token_0123456789abcdef";

#[derive(Default)]
struct Memory {
    records: Vec<PendingLeave>,
    write_failure: bool,
    read_failure: bool,
    fake_success: bool,
    fail_readback: bool,
    conflict: bool,
    writes: usize,
}

#[derive(Clone, Default)]
struct Store(Arc<Mutex<Memory>>);

impl PendingLeaveStore for Store {
    fn load(&mut self) -> Result<Vec<PendingLeave>, StoreError> {
        let memory = self.0.lock().unwrap();
        if memory.read_failure {
            return Err(StoreError::Unavailable);
        }
        Ok(memory.records.clone())
    }
    fn compare_and_store(
        &mut self,
        expected: &[PendingLeave],
        replacement: &[PendingLeave],
    ) -> Result<(), StoreError> {
        let mut memory = self.0.lock().unwrap();
        if memory.write_failure {
            return Err(StoreError::Unavailable);
        }
        if memory.conflict || memory.records != expected {
            return Err(StoreError::Conflict);
        }
        memory.writes += 1;
        if !memory.fake_success {
            memory.records = replacement.to_vec();
        }
        if memory.fail_readback {
            memory.read_failure = true;
        }
        Ok(())
    }
}

fn t(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}
fn challenge(scheme: &str) -> String {
    format!(
        "fpx1.{}.{}",
        URL_SAFE_NO_PAD.encode(format!(r#"{{"o":"{scheme}://exam.example"}}"#)),
        "a".repeat(64)
    )
}
fn session(store: Store) -> ConnectSession<Store> {
    ConnectSession::new(store, DEVICE.into(), KEY.into()).unwrap()
}
fn state(request: &Request, aid: &str, state: ExamState, deadline: i64) -> Value {
    let allowed = vec!["calc.example".to_string()];
    let reason = (state == ExamState::Ended).then_some("left_before_answering");
    let message = StateMessage {
        attempt_id: aid,
        state,
        reason,
        deadline,
        server_time: 1000,
        nonce: request.nonce(),
        allowed: &allowed,
    }
    .message();
    json!({"state":state, "reason":reason, "deadline":deadline,"server_time":1000,"nonce":request.nonce(),"allowed":allowed,"proofs":[sign(KEY,&message)]})
}
fn bytes(value: Value) -> Vec<u8> {
    serde_json::to_vec(&value).unwrap()
}
fn create(session: &mut ConnectSession<Store>, scheme: &str, now: u64, initial: ExamState) {
    let request = session
        .begin_create(
            &format!("{scheme}://exam.example/quiz?id=3%2B4&x=a+b"),
            &challenge(scheme),
            1_000_000_000_000 + now as i64 * 1000,
            t(now),
        )
        .unwrap();
    let mut answer = state(&request, AID, initial, 2000);
    answer["attempt_id"] = json!(AID);
    answer["attempt_token"] = json!(TOKEN);
    answer["reentry"] = json!(true);
    session
        .complete_create(&request, Some(201), &bytes(answer), t(now))
        .unwrap();
}
fn locked(store: Store, initial: ExamState) -> ConnectSession<Store> {
    let mut session = session(store);
    create(&mut session, "https", 0, initial);
    assert!(
        session
            .lock_established(session.generation(), t(0))
            .unwrap()
            .is_none()
    );
    session
}
fn pending(aid: &str) -> PendingLeave {
    PendingLeave {
        attempt_id: aid.into(),
        attempt_token: TOKEN.into(),
        reason: LeaveReason::Offline,
        at: 123,
    }
}
fn offline_request(session: &mut ConnectSession<Store>, now: u64) -> Request {
    let confirmation = session.begin_confirmation(t(now)).unwrap();
    session
        .begin_leave(&confirmation, 1_000_000_000_000 + now as i64 * 1000, t(now))
        .unwrap()
}

#[test]
fn http_and_https_create_lock_ticket_progress_and_signed_submission_flow() {
    for scheme in ["http", "https"] {
        let store = Store::default();
        let mut session = session(store.clone());
        create(&mut session, scheme, 0, ExamState::Started);
        assert_eq!(session.phase(), Phase::AwaitingLock);
        assert!(matches!(
            session.begin_ticket(1_000_001, t(0)),
            Err(SessionError::NotLocked)
        ));
        assert_eq!(session.allowed(), ["calc.example"]);
        assert!(session.reentry());
        assert!(
            session
                .lock_established(session.generation(), t(1))
                .unwrap()
                .is_none()
        );
        let ticket = session.begin_ticket(1_000_002, t(1)).unwrap();
        assert_eq!(ticket.bearer(), TOKEN);
        assert_eq!(ticket.device_id(), DEVICE);
        assert_eq!(ticket.body().unwrap()["locked"], true);
        let TicketOutcome::Load(url) = session
            .complete_ticket(
                &ticket,
                Some(200),
                &bytes(json!({"ticket":"ticket_0123456789"})),
                t(1),
            )
            .unwrap()
        else {
            panic!("ticket")
        };
        assert_eq!(
            url.as_str(),
            format!("{scheme}://exam.example/quiz?id=3%2B4&x=a+b&fp_ticket=ticket_0123456789")
        );
        let poll = session.begin_poll(1_000_003, t(1)).unwrap();
        assert_eq!(poll.method(), "GET");
        assert!(poll.beat().is_some());
        assert!(
            session
                .complete_poll(
                    &poll,
                    Some(200),
                    &bytes(state(&poll, AID, ExamState::Progress, 2000)),
                    t(1)
                )
                .unwrap()
                .is_none()
        );
        assert_eq!(
            session.decision(t(2)).unwrap(),
            ExitDecision::Refuse(REFUSAL)
        );
        assert!(matches!(
            session.begin_poll(1_000_004, t(5)),
            Err(SessionError::NotReady)
        ));
        let poll2 = session.begin_poll(1_000_005, t(6)).unwrap();
        let release = session
            .complete_poll(
                &poll2,
                Some(200),
                &bytes(state(&poll2, AID, ExamState::Submitted, 2000)),
                t(6),
            )
            .unwrap()
            .unwrap();
        assert_eq!(release.reason(), EndReason::Submitted);
        assert!(session.is_current_release(&release));
        assert_eq!(session.phase(), Phase::Releasing);
        assert!(session.evaluate(t(6)).unwrap().is_none());
        assert!(matches!(
            session.begin_create("https://exam.example", &challenge("https"), 1_000_006, t(6)),
            Err(SessionError::Busy)
        ));
        assert!(matches!(
            session.complete_poll(&poll, Some(429), b"", t(6)),
            Err(SessionError::Stale)
        ));
        assert!(matches!(
            session.complete_ticket(&ticket, Some(500), b"", t(6)),
            Err(SessionError::Stale)
        ));
        session.confirm_released(&release).unwrap();
        assert!(!session.is_current_release(&release));
        assert!(matches!(
            session.confirm_released(&release),
            Err(SessionError::Stale)
        ));
        assert!(store.0.lock().unwrap().records.is_empty());
    }
}

#[test]
fn invalid_creation_never_requests_lock_and_foreign_controller_responses_are_stale() {
    let mut session1 = session(Store::default());
    let mut session2 = session(Store::default());
    let first = session1
        .begin_create(
            "https://exam.example",
            &challenge("https"),
            1_000_000_000_000,
            t(0),
        )
        .unwrap();
    let second = session2
        .begin_create(
            "https://exam.example",
            &challenge("https"),
            1_000_000_000_000,
            t(0),
        )
        .unwrap();
    let mut answer = state(&first, AID, ExamState::Started, 2000);
    answer["attempt_id"] = json!(AID);
    answer["attempt_token"] = json!(TOKEN);
    assert!(matches!(
        session2.complete_create(&first, Some(200), &bytes(answer.clone()), t(0)),
        Err(SessionError::Stale)
    ));
    answer["proofs"] = json!([]);
    assert_eq!(
        session1.complete_create(&first, Some(200), &bytes(answer), t(0)),
        Err(SessionError::InvalidReply)
    );
    assert_eq!(session1.phase(), Phase::Idle);
    assert!(matches!(
        session1.lock_established(session1.generation(), t(0)),
        Err(SessionError::Stale)
    ));
    assert_eq!(
        session2.complete_create(&second, Some(429), b"", t(0)),
        Err(SessionError::InvalidReply)
    );
    assert!(matches!(
        session1.begin_create("http://evil.example", &challenge("https"), 1_000_001, t(1)),
        Err(SessionError::InvalidInput)
    ));
}

#[test]
fn old_attempt_generation_and_nonce_cannot_change_reused_attempt_state_or_busy_clock() {
    let mut session = locked(Store::default(), ExamState::Started);
    let old_poll = session.begin_poll(1_000_001, t(0)).unwrap();
    let release = session
        .complete_poll(
            &old_poll,
            Some(200),
            &bytes(state(&old_poll, AID, ExamState::Submitted, 2000)),
            t(1),
        )
        .unwrap()
        .unwrap();
    session.confirm_released(&release).unwrap();
    create(&mut session, "https", 2, ExamState::Progress);
    session
        .lock_established(session.generation(), t(2))
        .unwrap();
    assert!(matches!(
        session.complete_poll(&old_poll, Some(429), b"", t(55)),
        Err(SessionError::Stale)
    ));
    let current = session.begin_poll(1_055_000, t(55)).unwrap();
    let mut wrong_echo = state(&current, AID, ExamState::Submitted, 2000);
    wrong_echo["nonce"] = json!("different_nonce");
    assert!(
        session
            .complete_poll(&current, Some(200), &bytes(wrong_echo), t(55))
            .unwrap()
            .is_none()
    );
    assert_eq!(session.decision(t(62)).unwrap(), ExitDecision::LeaveOffline);
    assert!(!session.is_current_release(&release));
}

#[test]
fn confirmation_waits_ten_seconds_rechecks_progress_and_cancel_invalidates_token() {
    let mut session = locked(Store::default(), ExamState::Started);
    let confirmation = session.begin_confirmation(t(0)).unwrap();
    assert_eq!(confirmation.earliest(), t(10));
    assert!(matches!(
        session.begin_leave(&confirmation, 1_009_000, t(9)),
        Err(SessionError::NotReady)
    ));
    let poll = session.begin_poll(1_009_001, t(9)).unwrap();
    session
        .complete_poll(
            &poll,
            Some(200),
            &bytes(state(&poll, AID, ExamState::Progress, 2000)),
            t(9),
        )
        .unwrap();
    assert!(matches!(
        session.begin_leave(&confirmation, 1_010_000, t(10)),
        Err(SessionError::Refused)
    ));
    let offline = session.begin_confirmation(t(69)).unwrap();
    session.cancel_confirmation();
    assert!(matches!(
        session.begin_leave(&offline, 1_069_000, t(69)),
        Err(SessionError::Stale)
    ));
}

#[test]
fn offline_confirmation_cannot_skip_countdown_after_fresh_started_response() {
    let mut session = locked(Store::default(), ExamState::Started);
    let confirmation = session.begin_confirmation(t(60)).unwrap();
    assert_eq!(confirmation.earliest(), t(60));
    let poll = session.begin_poll(1_060_000, t(60)).unwrap();
    session
        .complete_poll(
            &poll,
            Some(200),
            &bytes(state(&poll, AID, ExamState::Started, 2000)),
            t(60),
        )
        .unwrap();
    assert!(matches!(
        session.begin_leave(&confirmation, 1_060_001, t(60)),
        Err(SessionError::Refused)
    ));
    let fresh = session.begin_confirmation(t(60)).unwrap();
    assert_eq!(fresh.earliest(), t(70));
}

#[test]
fn offline_persistence_failure_and_false_success_never_authorize_release() {
    for fake_success in [false, true] {
        let store = Store::default();
        let mut session = locked(store.clone(), ExamState::Progress);
        {
            let mut memory = store.0.lock().unwrap();
            memory.write_failure = !fake_success;
            memory.fake_success = fake_success;
        }
        let leave = offline_request(&mut session, 60);
        let result = session.complete_leave(&leave, None, b"", 1060, t(61));
        assert!(matches!(result, Err(SessionError::Store(_))));
        assert_eq!(session.phase(), Phase::Locked);
        assert!(store.0.lock().unwrap().records.is_empty());
        {
            let mut memory = store.0.lock().unwrap();
            memory.write_failure = false;
            memory.fake_success = false;
        }
        let retry = offline_request(&mut session, 62);
        let LeaveOutcome::Released(release) = session
            .complete_leave(&retry, None, b"", 1062, t(63))
            .unwrap()
        else {
            panic!("release")
        };
        assert_eq!(release.reason(), EndReason::LeftOffline);
        assert_eq!(store.0.lock().unwrap().records[0].at, 1062);
        assert_eq!(session.phase(), Phase::Releasing);
        session.confirm_released(&release).unwrap();
        assert!(matches!(
            session.begin_create(
                "https://exam.example",
                &challenge("https"),
                1_064_000,
                t(64)
            ),
            Err(SessionError::PendingLeaves)
        ));
    }
}

#[test]
fn pending_replay_blocks_new_attempts_until_serial_delivery_and_durable_deletion_complete() {
    let store = Store::default();
    store.0.lock().unwrap().records = vec![pending(AID), pending("da_second_attempt_01234567")];
    let mut session = session(store.clone());
    let first = session
        .begin_pending_delivery(2_000_000, t(0))
        .unwrap()
        .unwrap();
    assert_eq!(first.path(), format!("api/device/attempts/{AID}/leave"));
    assert!(matches!(
        session.begin_pending_delivery(2_000_001, t(0)),
        Err(SessionError::Busy)
    ));
    assert!(matches!(
        session.begin_create("https://exam.example", &challenge("https"), 2_000_001, t(0)),
        Err(SessionError::PendingLeaves)
    ));
    session
        .complete_pending_delivery(&first, Some(200), t(1))
        .unwrap();
    assert_eq!(store.0.lock().unwrap().records.len(), 1);
    assert!(matches!(
        session.begin_create("https://exam.example", &challenge("https"), 2_001_000, t(1)),
        Err(SessionError::PendingLeaves)
    ));
    let second = session
        .begin_pending_delivery(2_001_000, t(1))
        .unwrap()
        .unwrap();
    session
        .complete_pending_delivery(&second, Some(409), t(2))
        .unwrap();
    assert!(store.0.lock().unwrap().records.is_empty());
    assert!(
        session
            .begin_pending_delivery(2_002_000, t(2))
            .unwrap()
            .is_none()
    );
    assert!(
        session
            .begin_create("https://exam.example", &challenge("https"), 2_002_001, t(2))
            .is_ok()
    );
    assert!(matches!(
        session.complete_pending_delivery(&first, Some(200), t(2)),
        Err(SessionError::Stale)
    ));
}

#[test]
fn replay_retains_unacknowledged_records_and_signs_each_delivery_with_fresh_time() {
    let store = Store::default();
    store.0.lock().unwrap().records = vec![pending(AID)];
    let mut queue = PendingQueue::new(store.clone()).unwrap();
    let mut previous_ts = 0;
    let mut previous_nonce = String::new();
    for (i, status) in [None, Some(429), Some(500), Some(401)]
        .into_iter()
        .enumerate()
    {
        let request = queue
            .begin_delivery(DEVICE, KEY, 2_000_000 - i as i64, t(i as u64))
            .unwrap()
            .unwrap();
        let body = request.body().unwrap();
        let ts = body["ts"].as_i64().unwrap();
        assert!(ts > previous_ts);
        assert_ne!(request.nonce(), previous_nonce);
        assert!(verify_hmac(
            KEY,
            &leave_message(AID, DEVICE, ts, LeaveReason::Offline),
            body["signature"].as_str().unwrap()
        ));
        assert_ne!(ts, 123);
        previous_ts = ts;
        previous_nonce = request.nonce().into();
        queue
            .complete_delivery(&request, status, t(i as u64))
            .unwrap();
        assert_eq!(store.0.lock().unwrap().records.len(), 1);
        assert!(!queue.can_start().unwrap());
    }
}

#[test]
fn stale_replay_ack_does_not_delete_replaced_record_and_write_failures_retain_queue() {
    let store = Store::default();
    store.0.lock().unwrap().records = vec![pending(AID)];
    let mut queue = PendingQueue::new(store.clone()).unwrap();
    let request = queue
        .begin_delivery(DEVICE, KEY, 2_000_000, t(0))
        .unwrap()
        .unwrap();
    let mut replacement = pending(AID);
    replacement.attempt_token = "rotated_token_0123456789".into();
    queue.persist(replacement.clone()).unwrap();
    queue.complete_delivery(&request, Some(200), t(1)).unwrap();
    assert!(store.0.lock().unwrap().records == vec![replacement]);
    let second = queue
        .begin_delivery(DEVICE, KEY, 2_001_000, t(1))
        .unwrap()
        .unwrap();
    store.0.lock().unwrap().write_failure = true;
    assert_eq!(
        queue.complete_delivery(&second, Some(409), t(2)),
        Err(SessionError::Store(StoreError::Unavailable))
    );
    assert!(!queue.can_start().unwrap());
    assert_eq!(store.0.lock().unwrap().records.len(), 1);
}

#[test]
fn corrupt_full_or_conflicting_pending_store_fails_closed_without_dropping_old_exits() {
    let store = Store::default();
    store.0.lock().unwrap().records = vec![pending("bad")];
    assert!(matches!(
        PendingQueue::new(store.clone()),
        Err(SessionError::Store(StoreError::InvalidData))
    ));
    store.0.lock().unwrap().records = vec![pending(AID), pending(AID)];
    assert!(matches!(
        PendingQueue::new(store.clone()),
        Err(SessionError::Store(StoreError::InvalidData))
    ));
    store.0.lock().unwrap().records = (0..MAX_PENDING_LEAVES)
        .map(|i| pending(&format!("da_attempt_{i:016}")))
        .collect();
    let mut queue = PendingQueue::new(store.clone()).unwrap();
    assert_eq!(queue.persist(pending(AID)), Err(SessionError::Capacity));
    assert_eq!(store.0.lock().unwrap().records.len(), MAX_PENDING_LEAVES);
    let replace = pending("da_attempt_0000000000000000");
    queue.persist(replace).unwrap();
    assert_eq!(store.0.lock().unwrap().records.len(), MAX_PENDING_LEAVES);
    store.0.lock().unwrap().records.clear();
    store.0.lock().unwrap().conflict = true;
    assert_eq!(
        queue.persist(pending(AID)),
        Err(SessionError::Store(StoreError::Conflict))
    );
    assert!(store.0.lock().unwrap().records.is_empty());
    store.0.lock().unwrap().read_failure = true;
    assert_eq!(
        queue.can_start(),
        Err(SessionError::Store(StoreError::Unavailable))
    );
}

#[test]
fn before_answering_leave_requires_signed_ack_and_conflict_or_busy_keeps_lock() {
    for status in [None, Some(409), Some(429)] {
        let store = Store::default();
        let mut session = locked(store.clone(), ExamState::Started);
        let confirmation = session.begin_confirmation(t(0)).unwrap();
        let request = session
            .begin_leave(&confirmation, 1_010_000, t(10))
            .unwrap();
        let result = session
            .complete_leave(&request, status, b"", 1010, t(10))
            .unwrap();
        assert!(matches!(
            (status, result),
            (None, LeaveOutcome::Unreachable)
                | (Some(409), LeaveOutcome::Refused)
                | (Some(429), LeaveOutcome::Busy)
        ));
        assert_eq!(session.phase(), Phase::Locked);
        assert!(store.0.lock().unwrap().records.is_empty());
    }
    let store = Store::default();
    let mut session = locked(store.clone(), ExamState::Started);
    let confirmation = session.begin_confirmation(t(0)).unwrap();
    let poll = session.begin_poll(1_001_000, t(1)).unwrap();
    let leave = session
        .begin_leave(&confirmation, 1_010_000, t(10))
        .unwrap();
    assert!(matches!(
        session.complete_poll(&poll, Some(429), b"", t(10)),
        Err(SessionError::Stale)
    ));
    let answer = bytes(state(&leave, AID, ExamState::Ended, 2000));
    let LeaveOutcome::Released(release) = session
        .complete_leave(&leave, Some(200), &answer, 1011, t(11))
        .unwrap()
    else {
        panic!("release")
    };
    assert_eq!(release.reason(), EndReason::LeftBeforeAnswering);
    assert!(store.0.lock().unwrap().records.is_empty());
}

#[test]
fn ticket_retries_are_bounded_delayed_and_never_release_reused_progress_attempt() {
    let mut session = locked(Store::default(), ExamState::Progress);
    for (i, status) in [None, Some(429), Some(500)].into_iter().enumerate() {
        let now = i as u64 * 2;
        let request = session
            .begin_ticket(1_000_000_000_000 + now as i64 * 1000, t(now))
            .unwrap();
        assert!(matches!(
            session.begin_ticket(1_000_001 + now as i64 * 1000, t(now)),
            Err(SessionError::Busy)
        ));
        let result = session
            .complete_ticket(&request, status, b"", t(now))
            .unwrap();
        if i < 2 {
            assert_eq!(result, TicketOutcome::RetryAt(t(now + 2)));
            assert!(matches!(
                session.begin_ticket(1_000_002 + now as i64 * 1000, t(now + 1)),
                Err(SessionError::NotReady)
            ));
        } else {
            assert_eq!(result, TicketOutcome::Failed);
        }
        assert_eq!(session.phase(), Phase::Locked);
    }
    assert!(matches!(
        session.begin_ticket(1_010_000, t(10)),
        Err(SessionError::NotReady)
    ));
    session.reopen_ticket().unwrap();
    let request = session.begin_ticket(1_010_001, t(10)).unwrap();
    assert_eq!(
        session
            .complete_ticket(
                &request,
                Some(200),
                &bytes(json!({"ticket_url":"https://evil.example/"})),
                t(10)
            )
            .unwrap(),
        TicketOutcome::Failed
    );
    assert_eq!(
        session.decision(t(10)).unwrap(),
        ExitDecision::Refuse(REFUSAL)
    );
}

#[test]
fn expired_and_oversized_signed_responses_do_not_authorize_release_or_refresh_contact() {
    let mut session = locked(Store::default(), ExamState::Progress);
    let poll = session.begin_poll(1_000_000_000_000, t(0)).unwrap();
    assert!(
        session
            .complete_poll(
                &poll,
                Some(200),
                &bytes(state(&poll, AID, ExamState::Submitted, 2000)),
                t(8)
            )
            .unwrap()
            .is_none()
    );
    let poll2 = session.begin_poll(1_013_000, t(13)).unwrap();
    let mut answer = state(&poll2, AID, ExamState::Submitted, 2000);
    answer["padding"] = json!("x".repeat(MAX_RESPONSE_BYTES));
    assert!(
        session
            .complete_poll(&poll2, Some(200), &bytes(answer), t(13))
            .unwrap()
            .is_none()
    );
    assert_eq!(session.decision(t(60)).unwrap(), ExitDecision::LeaveOffline);
    assert!(matches!(
        session.begin_poll(1_012_000, t(12)),
        Err(SessionError::Clock)
    ));
    let store = Store::default();
    store.0.lock().unwrap().records = vec![pending(AID)];
    let mut queue = PendingQueue::new(store.clone()).unwrap();
    let delivery = queue
        .begin_delivery(DEVICE, KEY, 1_000_000_000_000, t(0))
        .unwrap()
        .unwrap();
    queue
        .complete_delivery(&delivery, Some(200), t(10))
        .unwrap();
    assert_eq!(store.0.lock().unwrap().records.len(), 1);
}

#[test]
fn failed_native_lock_preparation_records_early_leave_before_abandoning_attempt() {
    let store = Store::default();
    let mut session = session(store.clone());
    create(&mut session, "https", 0, ExamState::Started);
    store.0.lock().unwrap().write_failure = true;
    assert_eq!(
        session.abandon_before_lock(1000, t(1)),
        Err(SessionError::Store(StoreError::Unavailable))
    );
    assert_eq!(session.phase(), Phase::AwaitingLock);
    store.0.lock().unwrap().write_failure = false;
    session.abandon_before_lock(1000, t(1)).unwrap();
    assert_eq!(session.phase(), Phase::Idle);
    assert_eq!(
        store.0.lock().unwrap().records[0].reason,
        LeaveReason::BeforeAnswering
    );
}

#[test]
fn initial_signed_deadline_survives_lock_delay_without_poll_and_release_fires_once() {
    let mut session = session(Store::default());
    let request = session
        .begin_create(
            "https://exam.example",
            &challenge("https"),
            1_000_000_000_000,
            t(0),
        )
        .unwrap();
    let mut answer = state(&request, AID, ExamState::Progress, 1005);
    answer["attempt_id"] = json!(AID);
    answer["attempt_token"] = json!(TOKEN);
    session
        .complete_create(&request, Some(201), &bytes(answer), t(1))
        .unwrap();
    let release = session
        .lock_established(session.generation(), t(6))
        .unwrap()
        .unwrap();
    assert_eq!(release.reason(), EndReason::TimeLimit);
    assert!(session.evaluate(t(7)).unwrap().is_none());
}

#[test]
fn signed_started_leave_never_claims_server_recorded_leave_for_either_reason() {
    for offline in [false, true] {
        let store = Store::default();
        let mut session = locked(store.clone(), ExamState::Started);
        let start = if offline { 60 } else { 0 };
        let sent = if offline { 60 } else { 10 };
        let confirmation = session.begin_confirmation(t(start)).unwrap();
        let request = session
            .begin_leave(&confirmation, 1_000_000_060_000, t(sent))
            .unwrap();
        let result = session
            .complete_leave(
                &request,
                Some(200),
                &bytes(state(&request, AID, ExamState::Started, 2000)),
                1060,
                t(sent),
            )
            .unwrap();
        assert!(matches!(result, LeaveOutcome::Refused));
        assert_eq!(session.phase(), Phase::Locked);
        assert!(store.0.lock().unwrap().records.is_empty());
        assert_eq!(
            session.decision(t(sent)).unwrap(),
            ExitDecision::ConfirmThenLeave { seconds: 10 }
        );
    }
}

#[test]
fn successful_write_with_unreadable_readback_stays_locked_and_retry_preserves_pending_exit() {
    let store = Store::default();
    let mut session = locked(store.clone(), ExamState::Progress);
    store.0.lock().unwrap().fail_readback = true;
    let request = offline_request(&mut session, 60);
    assert!(matches!(
        session.complete_leave(&request, None, b"", 1060, t(60)),
        Err(SessionError::Store(StoreError::Unavailable))
    ));
    assert_eq!(session.phase(), Phase::Locked);
    assert_eq!(store.0.lock().unwrap().records.len(), 1);
    {
        let mut memory = store.0.lock().unwrap();
        memory.fail_readback = false;
        memory.read_failure = false;
    }
    let retry = offline_request(&mut session, 61);
    assert!(matches!(
        session
            .complete_leave(&retry, None, b"", 1061, t(61))
            .unwrap(),
        LeaveOutcome::Released(_)
    ));
    assert_eq!(store.0.lock().unwrap().records.len(), 1);
    assert_eq!(store.0.lock().unwrap().records[0].at, 1061);
}

#[test]
fn pending_replay_timestamp_advances_past_live_leave_even_when_wall_clock_repeats() {
    let mut session = locked(Store::default(), ExamState::Progress);
    let request = offline_request(&mut session, 60);
    let first_ts = request.body().unwrap()["ts"].as_i64().unwrap();
    let first_signature = request.body().unwrap()["signature"].clone();
    let LeaveOutcome::Released(release) = session
        .complete_leave(&request, None, b"", 1060, t(60))
        .unwrap()
    else {
        panic!("release")
    };
    session.confirm_released(&release).unwrap();
    let replay = session
        .begin_pending_delivery(first_ts, t(60))
        .unwrap()
        .unwrap();
    assert!(replay.body().unwrap()["ts"].as_i64().unwrap() > first_ts);
    assert_ne!(replay.body().unwrap()["signature"], first_signature);
}
