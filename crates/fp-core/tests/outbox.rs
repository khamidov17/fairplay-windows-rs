use fp_core::outbox::*;
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Default)]
struct State {
    snapshot: Snapshot,
    fail_save: bool,
    fail_after_save: bool,
    fail_readback: bool,
    fail_next_read: bool,
}

#[derive(Clone, Default)]
struct Memory(Rc<RefCell<State>>);

impl Store for Memory {
    fn load(&mut self) -> Result<Snapshot, Error> {
        let mut state = self.0.borrow_mut();
        if state.fail_next_read {
            state.fail_next_read = false;
            return Err(Error::Unavailable);
        }
        Ok(state.snapshot.clone())
    }
    fn compare_and_store(
        &mut self,
        expected: &Snapshot,
        replacement: &Snapshot,
    ) -> Result<(), Error> {
        let mut state = self.0.borrow_mut();
        if state.fail_save {
            return Err(Error::NotDurable);
        }
        if &state.snapshot != expected {
            return Err(Error::Conflict);
        }
        state.snapshot = replacement.clone();
        if state.fail_after_save {
            return Err(Error::NotDurable);
        }
        if state.fail_readback {
            state.fail_next_read = true;
        }
        Ok(())
    }
}

fn event(aid: &str, kind: &str) -> Event {
    Event {
        attempt_id: aid.into(),
        token: "token-one".into(),
        session: Some("session-one".into()),
        kind: kind.into(),
        detail: "detail".into(),
        client_time: "2026-12-06T00:00:00Z".into(),
    }
}

fn done(outbox: &mut Outbox<Memory>, status: Option<u16>, now: i64) -> Outcome {
    let request = outbox.next_request(now).unwrap().unwrap();
    outbox
        .complete(request, status, None, now, |_| None)
        .unwrap()
}

#[test]
fn queue_is_durable_before_send_and_acknowledgments_are_durable_before_counting_delivery() {
    let memory = Memory::default();
    let mut outbox = Outbox::open(memory.clone()).unwrap();
    outbox
        .enqueue(event("a1", "other_app_foreground"), 0)
        .unwrap();
    outbox.enqueue(event("a1", "extra_display"), 0).unwrap();
    assert_eq!(memory.0.borrow().snapshot.pending(), 2);
    assert_eq!(done(&mut outbox, Some(200), 0).delivered, 2);
    assert_eq!(Outbox::open(memory).unwrap().pending(), 0);
}

#[test]
fn rate_limit_retry_and_transient_failures_keep_events_across_restart() {
    let memory = Memory::default();
    let mut outbox = Outbox::open(memory.clone()).unwrap();
    outbox.enqueue(event("a1", "remote_session"), 0).unwrap();
    for now in [0, 8000, 16000] {
        let request = outbox.next_request(now).unwrap().unwrap();
        let outcome = outbox
            .complete(request, Some(429), Some(7), now, |_| None)
            .unwrap();
        assert_eq!(outcome.retry_at, Some(now + 7000));
        assert!(outbox.next_request(now + 6999).unwrap().is_none());
        outbox = Outbox::open(memory.clone()).unwrap();
        assert!(outbox.next_request(now + 6999).unwrap().is_none());
    }
    assert_eq!(done(&mut outbox, Some(200), 24_000).delivered, 1);
    for (index, status) in [None, Some(408), Some(500), Some(503), Some(302)]
        .into_iter()
        .enumerate()
    {
        let now = 30_000 + index as i64 * 10_000;
        outbox.enqueue(event("a1", "network"), now).unwrap();
        assert_eq!(done(&mut outbox, status, now).retry_at, Some(now + 5000));
        assert_eq!(outbox.pending(), 1);
        assert_eq!(done(&mut outbox, Some(200), now + 5000).delivered, 1);
    }
}

#[test]
fn rate_limit_backoff_is_clamped_to_one_second_through_one_hour() {
    for (hint, expected) in [
        (Some(0), 1000),
        (Some(1), 1000),
        (Some(99999), 3_600_000),
        (None, 5000),
    ] {
        let mut outbox = Outbox::open(Memory::default()).unwrap();
        outbox.enqueue(event("a1", "network"), 0).unwrap();
        let request = outbox.next_request(0).unwrap().unwrap();
        assert_eq!(
            outbox
                .complete(request, Some(429), hint, 0, |_| None)
                .unwrap()
                .retry_at,
            Some(expected)
        );
    }
}

#[test]
fn permanent_failed_batch_is_retried_individually_and_drops_only_bad_events() {
    let mut outbox = Outbox::open(Memory::default()).unwrap();
    for kind in ["good-a", "bad", "good-b"] {
        outbox.enqueue(event("a1", kind), 0).unwrap();
    }
    let batch = outbox.next_request(0).unwrap().unwrap();
    assert_eq!(batch.count(), 3);
    assert_eq!(
        outbox
            .complete(batch, Some(422), None, 0, |_| None)
            .unwrap(),
        Outcome::default()
    );
    for (kind, status) in [("good-a", 200), ("bad", 422), ("good-b", 200)] {
        let one = outbox.next_request(0).unwrap().unwrap();
        assert_eq!(one.count(), 1);
        let body: serde_json::Value = serde_json::from_slice(&one.body()).unwrap();
        assert_eq!(body["events"][0]["type"], kind);
        let outcome = outbox
            .complete(one, Some(status), None, 0, |_| None)
            .unwrap();
        assert_eq!(outcome.delivered, usize::from(status == 200));
        assert_eq!(outcome.discarded, usize::from(status != 200));
    }
    assert_eq!(outbox.pending(), 0);
}

#[test]
fn auth_refresh_is_bound_to_request_attempt_and_stuck_credentials_get_five_tries() {
    let mut outbox = Outbox::open(Memory::default()).unwrap();
    outbox.enqueue(event("attempt-a", "network"), 0).unwrap();
    outbox.enqueue(event("attempt-b", "network"), 0).unwrap();
    let request = outbox.next_request(0).unwrap().unwrap();
    let outcome = outbox
        .complete(request, Some(401), None, 0, |aid| {
            assert_eq!(aid, "attempt-a");
            Some("fresh-token-a".into())
        })
        .unwrap();
    assert!(outcome.refreshed);
    let request = outbox.next_request(0).unwrap().unwrap();
    assert_eq!(request.token(), "fresh-token-a");
    outbox
        .complete(request, Some(200), None, 0, |_| None)
        .unwrap();
    for retry in 0..MAX_AUTH_ATTEMPTS {
        let request = outbox
            .next_request(i64::from(retry) * 5000)
            .unwrap()
            .unwrap();
        assert_eq!(request.attempt_id(), "attempt-b");
        assert_eq!(request.token(), "token-one");
        outbox
            .complete(request, Some(401), None, i64::from(retry) * 5000, |_| None)
            .unwrap();
        assert_eq!(outbox.pending(), usize::from(retry + 1 < MAX_AUTH_ATTEMPTS));
    }
}

#[test]
fn shortcuts_coalesce_for_ten_seconds_without_crossing_attempt_or_session() {
    let mut outbox = Outbox::open(Memory::default()).unwrap();
    for i in 0..25 {
        outbox
            .enqueue(event("a1", "blocked_shortcut"), i * 300)
            .unwrap();
    }
    assert_eq!(outbox.pending(), 1);
    assert!(outbox.next_request(9999).unwrap().is_none());
    let request = outbox.next_request(10_000).unwrap().unwrap();
    let body: serde_json::Value = serde_json::from_slice(&request.body()).unwrap();
    assert_eq!(body["events"][0]["detail"], "detail (x25 in 10 s)");
    assert_eq!(body["events"][0]["client_time"], "2026-12-06T00:00:00Z");
    assert!(body.get("token").is_none());
    outbox
        .complete(request, Some(200), None, 10_000, |_| None)
        .unwrap();
    outbox
        .enqueue(event("a1", "blocked_shortcut"), 11_000)
        .unwrap();
    outbox
        .enqueue(event("a2", "blocked_shortcut"), 11_000)
        .unwrap();
    let mut another_session = event("a1", "blocked_shortcut");
    another_session.session = Some("session-two".into());
    outbox.enqueue(another_session, 11_000).unwrap();
    assert_eq!(outbox.pending(), 3);
}

#[test]
fn batches_never_mix_credentials_and_due_entries_are_sent_oldest_first() {
    let mut outbox = Outbox::open(Memory::default()).unwrap();
    outbox.enqueue(event("a1", "blocked_shortcut"), 0).unwrap();
    for _ in 0..21 {
        outbox.enqueue(event("a1", "network"), 0).unwrap();
    }
    let mut rotated = event("a1", "network");
    rotated.token = "new-token".into();
    outbox.enqueue(rotated, 0).unwrap();
    assert_eq!(done(&mut outbox, Some(200), 0).delivered, 20);
    assert_eq!(done(&mut outbox, Some(200), 0).delivered, 1);
    let request = outbox.next_request(0).unwrap().unwrap();
    assert_eq!(request.token(), "new-token");
    outbox
        .complete(request, Some(200), None, 0, |_| None)
        .unwrap();
    assert_eq!(outbox.pending(), 1);
}

#[test]
fn enqueue_during_network_request_survives_ack_and_only_one_request_is_active() {
    let memory = Memory::default();
    let mut outbox = Outbox::open(memory.clone()).unwrap();
    outbox.enqueue(event("a1", "first"), 0).unwrap();
    let request = outbox.next_request(0).unwrap().unwrap();
    assert!(matches!(outbox.next_request(0), Err(Error::Busy)));
    outbox.enqueue(event("a1", "second"), 0).unwrap();
    assert_eq!(
        outbox
            .complete(request, Some(200), None, 0, |_| None)
            .unwrap()
            .delivered,
        1
    );
    let mut reopened = Outbox::open(memory).unwrap();
    let request = reopened.next_request(0).unwrap().unwrap();
    let body: serde_json::Value = serde_json::from_slice(&request.body()).unwrap();
    assert_eq!(body["events"][0]["type"], "second");
}

#[test]
fn capacity_favors_shortcut_eviction_and_never_mutates_in_flight_entries() {
    let mut outbox = Outbox::open(Memory::default()).unwrap();
    outbox.enqueue(event("a1", "blocked_shortcut"), 0).unwrap();
    for _ in 1..MAX_ENTRIES {
        outbox.enqueue(event("a1", "network"), 0).unwrap();
    }
    let request = outbox.next_request(0).unwrap().unwrap();
    assert_eq!(outbox.enqueue(event("a1", "latest"), 0).unwrap(), 1);
    assert_eq!(outbox.pending(), MAX_ENTRIES);
    assert_eq!(
        outbox
            .complete(request, Some(200), None, 0, |_| None)
            .unwrap()
            .delivered,
        20
    );
    assert_eq!(outbox.pending(), MAX_ENTRIES - 20);
}

#[test]
fn save_readback_and_conflict_failures_never_report_durable_success_and_require_reload() {
    for failure in 0..3 {
        let memory = Memory::default();
        let mut outbox = Outbox::open(memory.clone()).unwrap();
        {
            let mut state = memory.0.borrow_mut();
            state.fail_save = failure == 0;
            state.fail_after_save = failure == 1;
            state.fail_readback = failure == 2;
        }
        assert_eq!(
            outbox.enqueue(event("a1", "network"), 0),
            Err(Error::NotDurable)
        );
        assert!(matches!(outbox.next_request(0), Err(Error::ReloadRequired)));
        {
            let mut state = memory.0.borrow_mut();
            state.fail_save = false;
            state.fail_after_save = false;
            state.fail_readback = false;
        }
        outbox.reload().unwrap();
        assert_eq!(outbox.pending(), usize::from(failure != 0));
    }
    let memory = Memory::default();
    let mut stale = Outbox::open(memory.clone()).unwrap();
    let mut current = Outbox::open(memory.clone()).unwrap();
    current.enqueue(event("current", "network"), 0).unwrap();
    assert_eq!(
        stale.enqueue(event("stale", "network"), 0),
        Err(Error::Conflict)
    );
    assert_eq!(memory.0.borrow().snapshot.pending(), 1);
}

#[test]
fn failed_ack_persistence_keeps_event_and_stale_requests_cannot_ack_after_reload() {
    let memory = Memory::default();
    let mut outbox = Outbox::open(memory.clone()).unwrap();
    outbox.enqueue(event("a1", "network"), 0).unwrap();
    let request = outbox.next_request(0).unwrap().unwrap();
    memory.0.borrow_mut().fail_save = true;
    assert_eq!(
        outbox.complete(request, Some(200), None, 0, |_| None),
        Err(Error::NotDurable)
    );
    assert_eq!(memory.0.borrow().snapshot.pending(), 1);
    memory.0.borrow_mut().fail_save = false;
    outbox.reload().unwrap();
    let stale = outbox.next_request(0).unwrap().unwrap();
    outbox.reload().unwrap();
    let fresh = outbox.next_request(0).unwrap().unwrap();
    assert_eq!(
        outbox.complete(stale, Some(200), None, 0, |_| None),
        Err(Error::Stale)
    );
    assert_eq!(
        outbox
            .complete(fresh, Some(200), None, 0, |_| None)
            .unwrap()
            .delivered,
        1
    );
}

#[test]
fn decoding_and_admission_are_strict_bounded_and_debug_never_prints_credentials() {
    let mut invalid = event("a1", "network");
    invalid.token = "secret\r\nHeader: injected".into();
    let mut outbox = Outbox::open(Memory::default()).unwrap();
    assert_eq!(outbox.enqueue(invalid, 0), Err(Error::InvalidData));
    assert!(Snapshot::decode(b"{}").is_err());
    assert!(Snapshot::decode(&vec![b' '; MAX_JSON_BYTES + 1]).is_err());
    let memory = Memory::default();
    let mut outbox = Outbox::open(memory.clone()).unwrap();
    outbox.enqueue(event("a1", "network"), 0).unwrap();
    let snapshot = &memory.0.borrow().snapshot;
    assert!(!format!("{snapshot:?}").contains("token-one"));
    let mut value: serde_json::Value = serde_json::from_slice(&snapshot.encode().unwrap()).unwrap();
    for name in ["version", "next_id"] {
        let old = value[name].clone();
        value[name] = 0.into();
        assert!(Snapshot::decode(&serde_json::to_vec(&value).unwrap()).is_err());
        value[name] = old;
    }
    value["entries"][0]["auth"] = 5.into();
    assert!(Snapshot::decode(&serde_json::to_vec(&value).unwrap()).is_err());
}

#[test]
fn full_length_session_tokens_survive_queue_and_attempt_bound_reauthorization() {
    let memory = Memory::default();
    let mut outbox = Outbox::open(memory.clone()).unwrap();
    let mut input = event("a1", "network");
    input.token = "x".repeat(3999);
    input.detail = "y".repeat(2048);
    outbox.enqueue(input, 0).unwrap();
    let request = outbox.next_request(0).unwrap().unwrap();
    assert_eq!(request.token().len(), 3999);
    let fresh = "z".repeat(3999);
    assert!(
        outbox
            .complete(request, Some(401), None, 0, |_| Some(fresh.clone()))
            .unwrap()
            .refreshed
    );
    drop(outbox);
    let mut reopened = Outbox::open(memory).unwrap();
    let request = reopened.next_request(0).unwrap().unwrap();
    assert_eq!(request.token(), fresh);
    let mut invalid = event("a1", "network");
    invalid.token = "x".repeat(4000);
    assert_eq!(reopened.enqueue(invalid, 0), Err(Error::InvalidData));
    assert_eq!(
        reopened
            .complete(request, Some(200), None, 0, |_| None)
            .unwrap()
            .delivered,
        1
    );
}

fn notice(episode: u64) -> fp_core::watchdog_report::NoticeId {
    fp_core::watchdog_report::NoticeId {
        owner: fp_core::recovery::Owner {
            pid: 45,
            creation_filetime: 67,
            generation: 89,
        },
        episode,
    }
}

#[test]
fn refresh_preserves_inflight_request_when_watchdog_appends_and_complete_keeps_notice() {
    let memory = Memory::default();
    let mut app = Outbox::open(memory.clone()).unwrap();
    app.enqueue(event("a1", "network"), 0).unwrap();
    let request = app.next_request(0).unwrap().unwrap();
    let report = event("a1", fp_core::watchdog_report::MISSING_KIND);
    let snapshot = memory
        .0
        .borrow()
        .snapshot
        .record_watchdog_notice(notice(1), report.clone(), 15_000)
        .unwrap();
    memory.0.borrow_mut().snapshot = snapshot;
    assert_eq!(
        app.enqueue(event("a1", "focus_lost"), 0),
        Err(Error::Conflict)
    );
    app.refresh().unwrap();
    app.enqueue(event("a1", "focus_lost"), 0).unwrap();
    assert_eq!(
        app.complete(request, Some(200), None, 0, |_| None)
            .unwrap()
            .delivered,
        1
    );
    assert_eq!(memory.0.borrow().snapshot.pending(), 2);
    assert_eq!(
        memory.0.borrow().snapshot.watchdog_event(notice(1)),
        Some(report)
    );
}

#[test]
fn refresh_preserves_permanent_batch_split_and_refuses_changed_inflight_authority() {
    let memory = Memory::default();
    let mut app = Outbox::open(memory.clone()).unwrap();
    app.enqueue(event("a1", "network"), 0).unwrap();
    app.enqueue(event("a1", "focus_lost"), 0).unwrap();
    assert_eq!(done(&mut app, Some(422), 0), Outcome::default());
    app.refresh().unwrap();
    let request = app.next_request(0).unwrap().unwrap();
    assert_eq!(request.count(), 1);
    let mut json: serde_json::Value =
        serde_json::from_slice(&memory.0.borrow().snapshot.encode().unwrap()).unwrap();
    json["entries"][0]["event"]["token"] = "replacement-token".into();
    memory.0.borrow_mut().snapshot = Snapshot::decode(&serde_json::to_vec(&json).unwrap()).unwrap();
    assert_eq!(app.refresh(), Err(Error::Conflict));
    assert_eq!(
        app.complete(request, Some(200), None, 0, |_| None),
        Err(Error::Conflict)
    );
    assert_eq!(memory.0.borrow().snapshot.pending(), 2);
}

#[test]
fn watchdog_reservation_expires_and_exact_ack_preserves_other_events_and_receipt() {
    let memory = Memory::default();
    let mut app = Outbox::open(memory.clone()).unwrap();
    app.enqueue(event("other", "network"), 0).unwrap();
    let id = notice(1);
    let report = event("a1", id.kind());
    let snapshot = memory
        .0
        .borrow()
        .snapshot
        .record_watchdog_notice(id, report.clone(), 15_000)
        .unwrap();
    memory.0.borrow_mut().snapshot = snapshot;
    app.refresh().unwrap();
    assert_eq!(done(&mut app, Some(200), 0).delivered, 1);
    assert!(app.next_request(14_999).unwrap().is_none());
    let mut forged = report.clone();
    forged.token = "different".into();
    assert_eq!(
        memory
            .0
            .borrow()
            .snapshot
            .finish_watchdog_notice(id, &forged, true, 10_000),
        Err(Error::Conflict)
    );
    let sent = memory
        .0
        .borrow()
        .snapshot
        .finish_watchdog_notice(id, &report, true, 10_000)
        .unwrap();
    assert_eq!(sent.pending(), 0);
    assert_eq!(
        sent.record_watchdog_notice(id, report.clone(), 0).unwrap(),
        sent
    );
    let expired = memory.0.borrow().snapshot.clone();
    memory.0.borrow_mut().snapshot = expired;
    app.refresh().unwrap();
    assert_eq!(app.next_request(15_000).unwrap().unwrap().count(), 1);
}

#[test]
fn watchdog_failure_releases_reservation_and_missing_episodes_do_not_suppress_crash() {
    let first = notice(1);
    let event_one = event("a1", first.kind());
    let snapshot = Snapshot::default()
        .record_watchdog_notice(first, event_one.clone(), 15_000)
        .unwrap();
    let retriable = snapshot
        .finish_watchdog_notice(first, &event_one, false, 500)
        .unwrap();
    let second = notice(2);
    let retriable = retriable
        .record_watchdog_notice(second, event("a1", second.kind()), 0)
        .unwrap();
    let killed = notice(0);
    let retriable = retriable
        .record_watchdog_notice(killed, event("a1", killed.kind()), 0)
        .unwrap();
    assert_eq!(retriable.pending(), 3);
    assert_eq!(retriable.watchdog_missing_episode(first.owner), 2);
    assert_eq!(
        retriable
            .record_watchdog_notice(first, event_one, 0)
            .unwrap(),
        retriable
    );
    let memory = Memory::default();
    memory.0.borrow_mut().snapshot = retriable;
    let mut app = Outbox::open(memory).unwrap();
    assert_eq!(app.next_request(500).unwrap().unwrap().count(), 1);
}

#[test]
fn concurrent_ack_and_append_do_not_cancel_unrelated_inflight_app_event() {
    let memory = Memory::default();
    let mut app = Outbox::open(memory.clone()).unwrap();
    app.enqueue(event("a1", "network"), 0).unwrap();
    let id = notice(1);
    let report = event("a1", id.kind());
    let snapshot = memory
        .0
        .borrow()
        .snapshot
        .record_watchdog_notice(id, report.clone(), 15_000)
        .unwrap();
    memory.0.borrow_mut().snapshot = snapshot;
    app.refresh().unwrap();
    let request = app.next_request(0).unwrap().unwrap();
    assert_eq!(request.count(), 1);
    let snapshot = memory
        .0
        .borrow()
        .snapshot
        .finish_watchdog_notice(id, &report, true, 100)
        .unwrap();
    memory.0.borrow_mut().snapshot = snapshot;
    assert_eq!(
        app.complete(request, Some(200), None, 100, |_| None)
            .unwrap()
            .delivered,
        1
    );
    assert_eq!(app.pending(), 0);
}

#[test]
fn corrupted_notice_identity_and_conflicting_missing_episode_are_refused() {
    let id = notice(1);
    let report = event("a1", id.kind());
    let snapshot = Snapshot::default()
        .record_watchdog_notice(id, report.clone(), 0)
        .unwrap();
    let mut changed = report.clone();
    changed.token = "changed-token".to_owned();
    assert_eq!(
        snapshot.record_watchdog_notice(id, changed, 0),
        Err(Error::Conflict)
    );
    let mut json: serde_json::Value = serde_json::from_slice(&snapshot.encode().unwrap()).unwrap();
    let mut duplicate = json["entries"][0].clone();
    duplicate["id"] = 2.into();
    json["entries"].as_array_mut().unwrap().push(duplicate);
    json["next_id"] = 3.into();
    assert_eq!(
        Snapshot::decode(&serde_json::to_vec(&json).unwrap()),
        Err(Error::InvalidData)
    );
    let mut json: serde_json::Value = serde_json::from_slice(&snapshot.encode().unwrap()).unwrap();
    json["entries"][0]["watchdog"]["episode"] = 0.into();
    assert_eq!(
        Snapshot::decode(&serde_json::to_vec(&json).unwrap()),
        Err(Error::InvalidData)
    );
}

#[test]
fn ordinary_queue_pressure_never_evicts_durable_watchdog_evidence() {
    let memory = Memory::default();
    let template = Snapshot::default()
        .record_watchdog_notice(notice(1), event("a1", notice(1).kind()), 0)
        .unwrap();
    let mut json: serde_json::Value = serde_json::from_slice(&template.encode().unwrap()).unwrap();
    let original = json["entries"][0].clone();
    json["entries"] = (1..=MAX_ENTRIES)
        .map(|index| {
            let mut entry = original.clone();
            entry["id"] = index.into();
            entry["watchdog"]["episode"] = index.into();
            entry
        })
        .collect::<Vec<_>>()
        .into();
    json["next_id"] = (MAX_ENTRIES + 1).into();
    json["last_watchdog_missing"]["episode"] = MAX_ENTRIES.into();
    memory.0.borrow_mut().snapshot = Snapshot::decode(&serde_json::to_vec(&json).unwrap()).unwrap();
    let mut app = Outbox::open(memory.clone()).unwrap();
    assert_eq!(app.enqueue(event("other", "network"), 0), Ok(1));
    assert_eq!(memory.0.borrow().snapshot.pending(), MAX_ENTRIES);
    assert!(
        memory
            .0
            .borrow()
            .snapshot
            .watchdog_event(notice(1))
            .is_some()
    );
    assert!(
        memory
            .0
            .borrow()
            .snapshot
            .watchdog_event(notice(MAX_ENTRIES as u64))
            .is_some()
    );
}
