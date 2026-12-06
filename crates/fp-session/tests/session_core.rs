//! Ports of the PreLock, BatteryScript, LoadOutcome, BlockingScreen, ExamRelease, IdentityRenewal,
//! ClaimRetry, release-poll, hand-in, OfflineExit and ExitCodeInput checks of the C# test suite.

use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signer, SigningKey};
use fp_core::native_lock::Binding;
use fp_core::native_trust::{NativeSession, SessionAction, SessionError, verify_live};
use fp_session::blocking::*;
use fp_session::exit::*;
use fp_session::load::*;
use fp_session::poll::*;
use fp_session::release::*;
use fp_session::{battery, device_test};
use serde_json::{Value, json};
use std::cell::Cell;
use std::time::{Duration, Instant};

// ---------------- PreLock ----------------

#[test]
fn prelock_requests() {
    use fp_session::prelock::*;
    assert_eq!(on_pre_lock(false, false), Request::LockNow);
    assert_eq!(on_pre_lock(false, true), Request::LockNow);
    assert_eq!(on_pre_lock(true, true), Request::AlreadyPreLocked);
    assert_eq!(on_pre_lock(true, false), Request::AlreadyExamLocked);
}

#[test]
fn preunlock_rules() {
    use fp_session::prelock::*;
    assert!(may_pre_unlock(true, true, false, false));
    assert!(!may_pre_unlock(true, false, false, false));
    assert!(!may_pre_unlock(true, true, true, false));
    assert!(!may_pre_unlock(true, true, false, true));
    assert!(!may_pre_unlock(false, true, false, false));
    assert_eq!(
        on_pre_unlock(true, true, false, false),
        PreUnlockReply::Unlock
    );
    assert_eq!(
        on_pre_unlock(false, false, false, false),
        PreUnlockReply::NotLocked
    );
    assert_eq!(
        on_pre_unlock(false, true, false, false),
        PreUnlockReply::NotLocked
    );
    assert_eq!(
        on_pre_unlock(true, false, false, false),
        PreUnlockReply::Refuse
    );
    assert_eq!(
        on_pre_unlock(true, true, true, false),
        PreUnlockReply::Refuse
    );
    assert_eq!(
        on_pre_unlock(true, true, false, true),
        PreUnlockReply::Refuse
    );
}

#[test]
fn leftover_classification() {
    use fp_session::prelock::*;
    assert_eq!(classify(false, false, false), Leftover::None);
    assert_eq!(classify(true, true, true), Leftover::ExamLock);
    assert_eq!(classify(false, true, true), Leftover::PreLock);
    assert_eq!(classify(false, false, true), Leftover::JournalOnly);
    assert!(!reports_killed(Leftover::PreLock) && !reports_killed(Leftover::None));
    assert!(reports_killed(Leftover::ExamLock) && reports_killed(Leftover::JournalOnly));
}

#[test]
fn watchdog_rounds() {
    use WatchdogStep::*;
    use fp_session::prelock::*;
    assert_eq!(
        on_watchdog_round(true, false, false, false, false),
        RestoreOnly
    );
    assert_eq!(on_watchdog_round(true, true, false, false, false), Watch);
    assert_eq!(
        on_watchdog_round(true, true, true, true, false),
        ExitQuietly
    );
    assert_eq!(
        on_watchdog_round(true, false, true, true, false),
        ExitQuietly
    );
    assert_eq!(
        on_watchdog_round(true, false, false, true, false),
        ExitQuietly
    );
    assert_eq!(
        on_watchdog_round(true, true, false, true, true),
        ExitQuietly
    );
    assert_eq!(
        on_watchdog_round(true, true, false, false, true),
        ExitQuietly
    );
    assert_eq!(
        on_watchdog_round(false, true, false, true, true),
        CleanUnlock
    );
    assert_eq!(
        on_watchdog_round(false, false, true, true, false),
        ReportKill
    );
    assert_eq!(
        on_watchdog_round(false, false, false, false, false),
        ReportKill
    );
    assert_eq!(
        on_watchdog_round(false, true, false, true, false),
        MarkerRemoved
    );
    assert_eq!(on_watchdog_round(false, true, true, true, false), Watch);
}

// ---------------- BatteryScript ----------------

const EV: &str = "window.dispatchEvent(new Event('fairplay-battery'));";

#[test]
fn battery_scripts() {
    assert_eq!(
        battery::script(42, true).unwrap(),
        format!("window.fairplayBattery={{level:0.42,charging:true}};{EV}")
    );
    assert_eq!(
        battery::script(100, false).unwrap(),
        format!("window.fairplayBattery={{level:1,charging:false}};{EV}")
    );
    assert_eq!(
        battery::script(0, false).unwrap(),
        format!("window.fairplayBattery={{level:0,charging:false}};{EV}")
    );
    assert_eq!(
        battery::script(7, false).unwrap(),
        format!("window.fairplayBattery={{level:0.07,charging:false}};{EV}")
    );
    assert!(
        battery::script(255, true).is_none()
            && battery::script(101, false).is_none()
            && battery::script(-1, false).is_none()
    );
    assert!(battery::script(55, false).unwrap().contains("level:0.55,"));
    assert!(
        battery::script(30, false)
            .unwrap()
            .contains("level:0.3,charging:false")
    );
    assert!(battery::script(50, false).unwrap().contains("level:0.5,"));
}

#[test]
fn battery_power_status() {
    assert!(battery::for_power_status(1, 128, 100).is_none());
    assert!(battery::for_power_status(1, 128 | 8, 50).is_none());
    assert!(battery::for_power_status(1, 255, 50).is_none());
    assert!(battery::for_power_status(0, 1, 255).is_none());
    assert!(
        battery::for_power_status(1, 8, 80)
            .unwrap()
            .contains("charging:true")
    );
    assert!(
        battery::for_power_status(0, 2, 30)
            .unwrap()
            .contains("level:0.3,charging:false")
    );
    assert!(
        battery::for_power_status(255, 0, 30)
            .unwrap()
            .contains("charging:false")
    );
}

// ---------------- LoadOutcome ----------------

#[test]
fn load_classification() {
    for status in [200, 401, 403, 404, 500, 503] {
        assert_eq!(classify(true, status, NavError::None), LoadResult::Loaded);
        assert_eq!(classify(false, status, NavError::None), LoadResult::Loaded);
        assert_eq!(classify(false, status, NavError::Other), LoadResult::Loaded);
    }
    assert_eq!(classify(false, 404, NavError::Network), LoadResult::Loaded);
    assert_eq!(
        classify(false, 0, NavError::Network),
        LoadResult::NetworkFailure
    );
    assert_eq!(classify(false, 0, NavError::Tls), LoadResult::TlsFailure);
    assert_eq!(classify(false, 0, NavError::Canceled), LoadResult::Ignore);
    assert_eq!(classify(false, 0, NavError::Other), LoadResult::Ignore);
    assert_eq!(classify(false, 0, NavError::None), LoadResult::Ignore);
    assert_eq!(classify(true, 0, NavError::None), LoadResult::Loaded);
}

#[test]
fn vpn_adapter_detection() {
    let cisco = AdapterInfo::new(
        "Ethernet 2",
        "Cisco AnyConnect Secure Mobility Client Virtual Miniport Adapter for Windows x64",
        true,
        true,
    );
    assert!(vpn_connected(std::slice::from_ref(&cisco)));
    assert!(vpn_connected(&[AdapterInfo::new(
        "Cisco Secure Client",
        "Cisco Secure Client Virtual Adapter",
        true,
        true
    )]));
    assert!(!vpn_connected(&[AdapterInfo {
        up: false,
        ..cisco.clone()
    }]));
    assert!(!vpn_connected(&[AdapterInfo {
        has_address: false,
        ..cisco
    }]));
    assert!(!vpn_connected(&[AdapterInfo::new(
        "Wi-Fi",
        "Intel(R) Wi-Fi 6 AX201",
        true,
        true
    )]));
    assert!(!vpn_connected(&[]));
}

#[test]
fn tab_titles() {
    assert_eq!(
        tab_title(Some("Home - DKU Online Judge"), Some("x"), true),
        "Home - DKU Online Judge"
    );
    assert_eq!(
        tab_title(Some(&"a".repeat(40)), None, false),
        "a".repeat(28)
    );
    assert_eq!(
        tab_title(Some(""), Some("ref.example"), false),
        "ref.example"
    );
    assert_eq!(tab_title(Some("  "), None, true), "University");
    assert_eq!(tab_title(None, None, false), "New tab");
}

#[test]
fn load_failure_sources() {
    assert!(clears(AnswerSource::MainFrameNavigation) && clears(AnswerSource::MainFrameResponse));
    assert!(
        !clears(AnswerSource::NativeApi)
            && !clears(AnswerSource::SubResource)
            && !clears(AnswerSource::SecondaryTab)
    );
    for s in [
        AnswerSource::MainFrameNavigation,
        AnswerSource::MainFrameResponse,
        AnswerSource::NativeApi,
        AnswerSource::SubResource,
        AnswerSource::SecondaryTab,
    ] {
        assert!(proves_reachable(s));
    }
}

// ---------------- BlockingScreen ----------------

#[test]
fn blocking_screen_looks() {
    assert_eq!(look_for(false, None), Look::Alert);
    assert_eq!(look_for(false, Some(Duration::from_secs(1))), Look::Alert);
    assert_eq!(look_for(true, Some(Duration::ZERO)), Look::Hidden);
    assert_eq!(
        look_for(true, Some(RELOCK_SETTLE - Duration::from_millis(1))),
        Look::Hidden
    );
    assert_eq!(look_for(true, Some(RELOCK_SETTLE)), Look::Calm);
    assert_eq!(look_for(true, None), Look::Calm);
    assert_eq!(display_text(Look::Hidden, "VM detected"), "");
    assert!(display_text(Look::Calm, "VM detected").contains(RELEASE_MESSAGE));
    assert_eq!(display_text(Look::Alert, "VM detected"), "VM detected");
}

#[test]
fn calm_text_never_mentions_a_code() {
    let raw = format!("Close: Notepad\nVM detected{STUCK_HINT}");
    let calm = calm_text(&raw);
    let lower = calm.to_lowercase();
    assert!(raw.contains("Invigilator: Ctrl+Alt+E"));
    assert!(!lower.contains("code") && !calm.contains("Ctrl+Alt+E") && !lower.contains("digit"));
    assert!(calm.ends_with(RELEASE_MESSAGE) && calm.starts_with("Close: Notepad\nVM detected"));
}

// ---------------- ExamRelease ----------------

const NOW: i64 = 1_790_000_000;
const DEVICE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SESSION_ID: &str = "45410b9a-d2b3-41f0-b807-55a91ae2c817";
const LOCK: &str = "K7QM3XPA";

fn key() -> SigningKey {
    SigningKey::from_bytes(&[42; 32])
}
fn saved() -> Binding {
    Binding {
        session: SESSION_ID.into(),
        device: DEVICE.into(),
        user: "7".into(),
        contest: "exam".into(),
    }
}
fn envelope(nonce: &str, state: &str, session: &str) -> String {
    let v: Value = json!({"v":2,"nonce":nonce,"expires":NOW+30,"session":session,"device":DEVICE,"user":"7",
        "contest":"exam","participation":"12","state":state,"lease_until":NOW,"lock":LOCK});
    let bytes = serde_json::to_vec(&v).unwrap();
    json!({"payload":STANDARD.encode(&bytes),"signature":STANDARD.encode(key().sign(&bytes).to_bytes())}).to_string()
}
/// Accept a signed answer of `state` for `session_id` into `session`.
fn answer(
    session: &mut NativeSession,
    state: &str,
    session_id: &str,
    tamper: bool,
) -> Result<SessionAction, SessionError> {
    let req = session.request().unwrap();
    let mut env = envelope(req.nonce(), state, session_id);
    if tamper {
        env = env.replace("\"signature\":\"", "\"signature\":\"AA");
    }
    let live = verify_live(
        &env,
        &key().verifying_key().to_bytes(),
        &req,
        DEVICE,
        session.binding(),
        NOW,
    )
    .map_err(|_| SessionError::Rejected)?;
    session.accept(live, NOW)
}
fn restoring(binding: Option<Binding>) -> NativeSession {
    NativeSession::restore(Some("exam"), binding, Some(LOCK)).unwrap()
}

#[test]
fn verified_terminal_answers_release() {
    for state in ["released", "completed"] {
        let mut s = restoring(Some(saved()));
        let r = answer(&mut s, state, SESSION_ID, false);
        assert_eq!(
            decide(&r, false, true),
            ReleaseAction::ReleaseToFirstScreen,
            "{state}"
        );
    }
}

#[test]
fn forged_or_foreign_answers_do_nothing() {
    let mut s = restoring(Some(saved()));
    let forged = answer(&mut s, "released", SESSION_ID, true);
    assert!(forged.is_err());
    assert_eq!(decide(&forged, false, true), ReleaseAction::None);
    let mut other = restoring(Some(saved()));
    let foreign = answer(
        &mut other,
        "released",
        "3f2b6c1e-8d0a-4c55-9d7b-0a1b2c3d4e5f",
        false,
    );
    assert!(foreign.is_err());
    assert_eq!(decide(&foreign, false, true), ReleaseAction::None);
}

#[test]
fn terminal_without_binding_does_nothing() {
    let mut s = restoring(None);
    let r = answer(&mut s, "released", SESSION_ID, false);
    assert_eq!(r, Err(SessionError::TerminalWithoutBinding));
    assert_eq!(decide(&r, false, false), ReleaseAction::None);
}

#[test]
fn active_and_rejected_never_release() {
    let mut live = restoring(Some(saved()));
    let active = answer(&mut live, "active", SESSION_ID, false);
    assert_eq!(active, Ok(SessionAction::RetainLock));
    assert_eq!(decide(&active, false, true), ReleaseAction::None);
    let rejected = answer(&mut live, "rejected", SESSION_ID, false);
    assert_eq!(rejected, Err(SessionError::Rejected));
    assert_eq!(decide(&rejected, false, true), ReleaseAction::None);
}

#[test]
fn a_browser_that_only_joined_gets_the_closed_exam_notice() {
    let mut s = NativeSession::restore(Some("exam"), Some(saved()), Some(LOCK)).unwrap();
    let r = answer(&mut s, "released", SESSION_ID, false);
    assert_eq!(decide(&r, true, false), ReleaseAction::ClosedExamNotice);
    assert_eq!(decide(&r, true, true), ReleaseAction::ReleaseToFirstScreen);
}

#[test]
fn a_stale_expected_lock_refuses_and_a_current_one_accepts() {
    // The release signed with the newest lock id must be accepted by a session that follows it.
    let mut stale = NativeSession::restore(Some("exam"), Some(saved()), Some("WXYZ6789")).unwrap();
    assert_eq!(
        answer(&mut stale, "released", SESSION_ID, false),
        Err(SessionError::LockMismatch)
    );
    let mut fresh = NativeSession::restore(Some("exam"), Some(saved()), Some(LOCK)).unwrap();
    assert_eq!(
        answer(&mut fresh, "released", SESSION_ID, false),
        Ok(SessionAction::ReleaseToFirstScreen)
    );
}

// ---------------- IdentityRenewal / ClaimRetry ----------------

#[test]
fn renewal_thresholds() {
    let t = 1_000_000i64;
    let h = 3600.0;
    let at = |hours: f64| t + (hours * h) as i64;
    assert!(renewal_due(at(23.9), t, PREPARE_RENEW_BEFORE_SECONDS));
    assert!(!renewal_due(at(24.1), t, PREPARE_RENEW_BEFORE_SECONDS));
    assert!(renewal_due(at(-1.0), t, PREPARE_RENEW_BEFORE_SECONDS));
}

#[test]
fn identity_renewal_single_flight_and_backoff() {
    let t = 1_000_000i64;
    let at = |hours: f64| t + (hours * 3600.0) as i64;
    let mut r = IdentityRenewal::new();
    assert!(!r.should_start(0.0, at(6.1), t));
    assert!(r.should_start(0.0, at(5.9), t));
    r.started();
    assert!(!r.should_start(0.0, at(5.9), t));
    r.failed(0.0);
    assert!(!r.should_start(0.0, at(5.0), t));
    assert!(!r.should_start(29.0, at(5.0), t));
    assert!(r.should_start(31.0, at(5.0), t));
    r.started();
    r.failed(31.0);
    assert!(!r.should_start(31.0 + 59.0, at(5.0), t));
    assert!(r.should_start(31.0 + 61.0, at(5.0), t));
    let mut clock = 92.0;
    for _ in 0..12 {
        r.started();
        r.failed(clock);
    }
    let before = clock;
    clock += 899.0;
    assert!(!r.should_start(clock, at(5.0), t));
    assert!(r.should_start(before + 901.0, at(5.0), t));
    r.started();
    r.succeeded();
    assert!(r.failures() == 0 && !r.in_flight() && !r.should_start(0.0, at(24.0 * 7.0), t));
}

#[test]
fn claim_retry_forgets_refusals_but_never_a_saved_binding() {
    let mut s = NativeSession::new(Some(LOCK)).unwrap();
    let mut retry = ClaimRetry::new();
    s.begin_claim("wrong-exam").unwrap();
    assert!(
        s.begin_claim("right-exam").is_err(),
        "a pending claim blocks any other exam"
    );
    let req = s.request().unwrap();
    retry.refused(&mut s, &req, "wrong-exam").unwrap();
    assert!(
        s.begin_claim("right-exam").is_ok(),
        "the contest was forgotten"
    );
    retry.opened("right-exam");
    assert!(retry.retry().is_none() && retry.due(false).is_none());

    let mut again = NativeSession::new(Some(LOCK)).unwrap();
    let mut r2 = ClaimRetry::new();
    again.begin_claim("exam-b").unwrap();
    let req = again.request().unwrap();
    r2.refused(&mut again, &req, "exam-b").unwrap();
    assert_eq!(r2.due(false), Some("exam-b"));
    again.begin_claim("exam-b").unwrap();
    assert!(
        r2.due(true).is_none(),
        "only while no other claim is in progress"
    );
    r2.opened("exam-b");
    assert_eq!(r2.retry(), Some("exam-b"));
    r2.resolved();
    assert!(r2.retry().is_none() && r2.due(false).is_none());

    let mut bound = NativeSession::restore(Some("exam"), Some(saved()), Some(LOCK)).unwrap();
    let mut r3 = ClaimRetry::new();
    let req = bound.request().unwrap();
    r3.refused(&mut bound, &req, "exam").unwrap();
    assert!(bound.binding().is_some() && r3.retry().is_none());
}

// ---------------- poll plan / schedule ----------------

#[test]
fn poll_plan_renews_every_twenty_seconds() {
    let mut plan = NativePollPlan::new();
    assert_eq!(plan.next(100.0), PollKind::Renew);
    plan.renew_succeeded(100.0);
    assert_eq!(plan.next(105.0), PollKind::State);
    assert_eq!(plan.next(119.9), PollKind::State);
    assert_eq!(plan.next(120.0), PollKind::Renew);
    assert_eq!(
        plan.next(50.0),
        PollKind::Renew,
        "a clock that went back renews"
    );
    assert!(!plan.state_failed(Some(503)) && !plan.state_failed(None));
    assert_eq!(plan.next(105.0), PollKind::State);
    assert_eq!(plan.bound_pace(), Pace::Watch);
    assert!(plan.state_failed(Some(405)));
    assert_eq!(plan.next(101.0), PollKind::Renew);
    assert_eq!(plan.bound_pace(), Pace::Renew);
    assert!(NativePollPlan::new().state_failed(Some(501)));
}

#[test]
fn poll_plan_three_404s() {
    let mut p = NativePollPlan::new();
    p.renew_succeeded(0.0);
    assert!(!p.state_failed(Some(404)) && !p.state_failed(Some(404)));
    assert_eq!(p.next(5.0), PollKind::State);
    assert!(p.state_failed(Some(404)));
    assert_eq!(p.next(5.0), PollKind::Renew);
    let mut q = NativePollPlan::new();
    q.state_failed(Some(404));
    q.state_failed(Some(404));
    q.state_succeeded();
    assert!(!q.state_failed(Some(404)) && !q.state_failed(Some(404)) && q.state_failed(Some(404)));
    let mut r = NativePollPlan::new();
    r.state_failed(Some(404));
    r.state_failed(Some(404));
    r.state_failed(Some(503));
    assert!(!r.state_failed(Some(404)) && !r.state_unsupported());
}

#[test]
fn state_path_is_the_session_itself() {
    assert_eq!(NativePollPlan::state_path("abc"), "session/abc");
    assert!(NativePollPlan::is_state_path("session/abc"));
    assert!(!NativePollPlan::is_state_path("session/abc/renew"));
    assert!(!NativePollPlan::is_state_path("claim/x"));
}

#[test]
fn a_failed_renew_stays_due_until_a_verified_one() {
    let mut lease = NativePollPlan::new();
    lease.renew_succeeded(0.0);
    assert_eq!(lease.next(10.0), PollKind::State);
    assert_eq!(lease.next(20.0), PollKind::Renew);
    lease.renew_failed();
    assert_eq!(lease.next(21.0), PollKind::Renew);
    assert_eq!(lease.next(22.5), PollKind::Renew);
    lease.renew_failed();
    assert_eq!(lease.next(25.0), PollKind::Renew);
    lease.renew_succeeded(26.0);
    assert_eq!(lease.next(30.0), PollKind::State);
    assert_eq!(lease.next(46.0), PollKind::Renew);
    assert_eq!(NativePollPlan::new().next(5.0), PollKind::Renew);
}

#[test]
fn backoff_ignores_state_successes() {
    let mut bo = NativeRenewSchedule::new(|| 0.5);
    let busy = Outcome::Overloaded(None);
    bo.next(
        NativePollPlan::schedule_outcome(PollKind::Renew, busy),
        Pace::Watch,
    );
    bo.next(
        NativePollPlan::schedule_outcome(PollKind::Renew, busy),
        Pace::Watch,
    );
    bo.next(
        NativePollPlan::schedule_outcome(PollKind::State, Outcome::Success),
        Pace::Watch,
    );
    assert_eq!(bo.failures(), 2);
    bo.next(
        NativePollPlan::schedule_outcome(PollKind::State, busy),
        Pace::Watch,
    );
    assert_eq!(bo.failures(), 3);
    bo.next(
        NativePollPlan::schedule_outcome(PollKind::Renew, Outcome::Success),
        Pace::Watch,
    );
    assert_eq!(bo.failures(), 0);
    assert_eq!(
        NativePollPlan::schedule_outcome(PollKind::State, busy),
        busy
    );
}

#[test]
fn schedule_intervals_and_jitter() {
    let r = Cell::new(0.5);
    let mut sch = NativeRenewSchedule::new(|| r.get());
    assert_eq!(sch.interval(Pace::Renew), 20.0);
    assert_eq!(sch.interval(Pace::Hold), 10.0);
    assert_eq!(sch.interval(Pace::Watch), 5.0);
    r.set(0.0);
    let low = sch.interval(Pace::Renew);
    assert_eq!(NativeRenewSchedule::new(|| 0.0).interval(Pace::Watch), 4.0);
    r.set(1.0);
    let high = sch.interval(Pace::Renew);
    assert_eq!(NativeRenewSchedule::new(|| 1.0).interval(Pace::Watch), 6.0);
    assert!((low - 16.0).abs() < 1e-9 && (high - 24.0).abs() < 1e-9);
    // 300 students: 60 questions a second, 15 of them renews, 45 read-only
    assert_eq!(300.0 / WATCH_INTERVAL, 60.0);
    assert_eq!(300.0 / RENEW_INTERVAL, 15.0);
}

#[test]
fn schedule_backoff_sequence() {
    let mut sch = NativeRenewSchedule::new(|| 0.5);
    let over = Outcome::Overloaded(None);
    let waits: Vec<f64> = (0..6).map(|_| sch.next(over, Pace::Renew)).collect();
    assert_eq!(waits, [1.5, 3.0, 6.0, 12.0, 22.5, 22.5]);
    assert_eq!(sch.next(Outcome::Other, Pace::Renew), 20.0);
    assert_eq!(sch.failures(), 6);
    assert_eq!(sch.next(Outcome::Success, Pace::Renew), 20.0);
    assert_eq!(sch.failures(), 0);
    assert_eq!(sch.next(Outcome::Overloaded(Some(25.0)), Pace::Renew), 25.0);
    assert_eq!(
        sch.next(Outcome::Overloaded(Some(600.0)), Pace::Renew),
        30.0
    );
    assert!(sch.next(Outcome::Overloaded(Some(0.5)), Pace::Renew) >= 3.0);
}

#[test]
fn overload_classification_and_retry_after() {
    assert!(NativeRenewSchedule::<fn() -> f64>::is_overloaded(
        Some(429),
        false
    ));
    assert!(NativeRenewSchedule::<fn() -> f64>::is_overloaded(
        Some(503),
        false
    ));
    assert!(NativeRenewSchedule::<fn() -> f64>::is_overloaded(
        None, false
    ));
    assert!(NativeRenewSchedule::<fn() -> f64>::is_overloaded(
        Some(200),
        true
    ));
    assert!(!NativeRenewSchedule::<fn() -> f64>::is_overloaded(
        Some(403),
        false
    ));
    assert!(!NativeRenewSchedule::<fn() -> f64>::is_overloaded(
        Some(409),
        false
    ));
    type S = NativeRenewSchedule<fn() -> f64>;
    assert_eq!(S::parse_retry_after(Some(" 12 ")), Some(12.0));
    assert_eq!(S::parse_retry_after(Some("-1")), None);
    assert_eq!(
        S::parse_retry_after(Some("Wed, 21 Oct 2026 07:28:00 GMT")),
        None
    );
    assert_eq!(S::parse_retry_after(Some("NaN")), None);
    assert_eq!(S::parse_retry_after(Some("inf")), None);
    assert_eq!(S::parse_retry_after(None), None);
    assert_eq!(S::policy_expiry(130, 100), 190);
    assert_eq!(S::policy_expiry(300, 100), 300);
}

#[test]
fn twenty_refused_requests_are_spread_over_four_minutes() {
    let mut flood = NativeRenewSchedule::new(|| 0.0);
    let total: f64 = (0..20)
        .map(|_| flood.next(Outcome::Overloaded(None), Pace::Renew))
        .sum();
    assert!(total >= 240.0, "{total}");
}

// ---------------- hand-in check ----------------

const LEAVE: &str = "https://oj.example/contest/fp1/leave";

#[test]
fn hand_in_page_recognition() {
    let l = HandInCheck::looks_like_hand_in;
    assert!(l(Some(LEAVE), None, Some("fp1")));
    assert!(l(
        Some("https://oj.example/contest/fp1/leave/"),
        Some(""),
        Some("fp1")
    ));
    assert!(l(
        Some("https://oj.example/x"),
        Some("Exam submitted - DKU OJ"),
        Some("fp1")
    ));
    assert!(l(None, Some("Hand-in not complete"), None));
    assert!(!l(
        Some("https://oj.example/contest/fp2/leave"),
        None,
        Some("fp1")
    ));
    assert!(!l(
        Some("https://oj.example/contest/fp1/"),
        Some("fp1 - DKU OJ"),
        Some("fp1")
    ));
    assert!(!l(Some("not a url"), None, Some("fp1")));
    assert!(HandInCheck::says_not_complete(Some("Hand-in not complete")));
    assert!(!HandInCheck::says_not_complete(Some("Exam submitted")));
}

#[test]
fn hand_in_progress_and_timeout() {
    let mut h = HandInCheck::new();
    assert!(h.state() == HandInPhase::Idle && h.text().is_empty());
    assert!(h.begin(0.0) && h.checking() && h.text() == CHECKING_TEXT);
    assert!(!h.begin(1.0));
    assert_eq!(h.next_delay(), 0.0);
    assert!(!h.answered(None, 0.1));
    assert_eq!(h.next_delay(), 2.0);
    assert!(!h.answered(Some("active"), 2.0));
    assert_eq!(h.next_delay(), 5.0);
    assert!(!h.answered(Some("active"), 7.0));
    assert_eq!(h.next_delay(), 3.0);
    assert!(h.checking() && h.text() == CHECKING_TEXT);
    assert!(!h.answered(None, 30.0) && h.checking());
    assert!(!h.answered(Some("finishing"), 40.0) && h.checking() && h.text() == RECEIVING_TEXT);
    assert!(h.answered(Some("completed"), 41.0));
    assert!(h.state() == HandInPhase::Idle && h.text().is_empty());

    let mut t = HandInCheck::new();
    t.begin(0.0);
    assert!(!t.answered(Some("active"), 59.0) && t.checking());
    assert!(!t.answered(Some("active"), 60.0));
    assert!(t.state() == HandInPhase::Failed && t.text() == TIMEOUT_TEXT);
    assert!(
        t.answered(Some("released"), 90.0),
        "a late release still releases"
    );

    let mut once = HandInCheck::new();
    once.begin(0.0);
    assert!(!once.answered(Some("active"), 59.9) && once.checking());
    assert!(!once.answered(Some("active"), 60.0) && once.state() == HandInPhase::Failed);
}

#[test]
fn hand_in_retry_and_reset() {
    let mut r = HandInCheck::new();
    r.begin(0.0);
    r.answered(None, 61.0);
    assert!(r.state() == HandInPhase::Failed && r.begin(62.0) && r.checking());
    assert!(r.text() == CHECKING_TEXT && r.next_delay() == 0.0);
    let mut n = HandInCheck::new();
    n.begin(0.0);
    n.not_complete();
    assert!(n.state() == HandInPhase::Failed && n.text() == REFUSED_TEXT);
    n.reset();
    assert!(n.state() == HandInPhase::Idle && n.text().is_empty() && n.asked() == 0);
}

#[test]
fn hand_in_never_unlocks_on_its_own_say_so() {
    assert!(!HandInCheck::new().answered(Some("active"), 0.0));
    assert!(!HandInCheck::new().answered(Some("rejected"), 0.0));
    assert!(!HandInCheck::new().answered(None, 0.0));
}

#[test]
fn hand_in_pages() {
    let mut pg = HandInCheck::new();
    assert_eq!(
        pg.page(Some(LEAVE), Some(""), Some("fp1"), 0.0),
        HandInSignal::Started
    );
    assert!(pg.checking());
    assert_eq!(
        pg.page(
            Some(LEAVE),
            Some("Checking your answers - DKU OJ"),
            Some("fp1"),
            1.0
        ),
        HandInSignal::None
    );
    assert!(pg.checking() && pg.page_checking());
    assert!(!pg.answered(Some("active"), 61.0) && !pg.answered(None, 120.0) && pg.checking());
    assert!(pg.text() != TIMEOUT_TEXT && pg.text() != REFUSED_TEXT);
    assert_eq!(
        pg.page(
            Some(LEAVE),
            Some("Hand-in not complete"),
            Some("fp1"),
            130.0
        ),
        HandInSignal::Failed
    );
    assert!(pg.state() == HandInPhase::Failed && pg.text() == REFUSED_TEXT && !pg.page_checking());
    assert!(pg.answered(Some("completed"), 140.0));

    let mut es = HandInCheck::new();
    assert_eq!(
        es.page(
            Some("https://oj.example/x"),
            Some("Exam submitted"),
            Some("fp1"),
            0.0
        ),
        HandInSignal::Started
    );
    assert!(!es.page_checking());
    assert_eq!(
        HandInCheck::new().page(
            Some("https://oj.example/y"),
            Some("Checking your answers"),
            Some("fp1"),
            0.0
        ),
        HandInSignal::Started
    );

    let mut back = HandInCheck::new();
    back.begin(0.0);
    back.answered(Some("active"), 61.0);
    assert_eq!(
        back.page(
            Some(LEAVE),
            Some("Checking your answers"),
            Some("fp1"),
            62.0
        ),
        HandInSignal::Started
    );
    assert!(back.checking() && back.text() == CHECKING_TEXT);
    assert_eq!(
        back.page(Some(LEAVE), Some("Hand-in not complete"), Some("fp1"), 63.0),
        HandInSignal::Failed
    );
    assert_eq!(
        back.page(
            Some("https://oj.example/contest/fp1/"),
            Some("fp1 - DKU OJ"),
            Some("fp1"),
            64.0
        ),
        HandInSignal::Left
    );
    assert_eq!(back.state(), HandInPhase::Idle);

    let mut d = HandInCheck::new();
    d.page(Some(LEAVE), Some("Hand-in not complete"), Some("fp1"), 0.0);
    assert_eq!(
        d.page(Some(LEAVE), Some("Hand-in not complete"), Some("fp1"), 1.0),
        HandInSignal::None
    );

    let mut retry = HandInCheck::new();
    retry.page(Some(LEAVE), Some("Hand-in not complete"), Some("fp1"), 0.0);
    assert_eq!(
        retry.page(Some(LEAVE), Some("Exam submitted"), Some("fp1"), 5.0),
        HandInSignal::Started
    );
    assert!(retry.checking() && retry.text() == CHECKING_TEXT);
    let mut retry2 = HandInCheck::new();
    retry2.page(Some(LEAVE), Some("Hand-in not complete"), Some("fp1"), 0.0);
    assert_eq!(
        retry2.page(Some(LEAVE), Some("Checking your answers"), Some("fp1"), 5.0),
        HandInSignal::Started
    );

    let mut keep = HandInCheck::new();
    keep.page(Some(LEAVE), Some("Hand-in not complete"), Some("fp1"), 0.0);
    assert_eq!(
        keep.page(Some(LEAVE), Some(""), Some("fp1"), 5.0),
        HandInSignal::None
    );
    assert_eq!(keep.state(), HandInPhase::Failed);

    assert_eq!(
        HandInCheck::new().page(
            Some("https://oj.example/contest/fp2/leave"),
            Some(""),
            Some("fp1"),
            0.0
        ),
        HandInSignal::None
    );
}

// ---------------- device practice route ----------------

#[test]
fn practice_routes() {
    use device_test::*;
    assert_eq!(
        practice_for_address(true, true, Some("/student/device-test")),
        PracticeVerdict::Allow
    );
    assert_eq!(
        practice_for_address(true, true, Some("/student/device-test/")),
        PracticeVerdict::Allow
    );
    assert_eq!(
        practice_for_address(true, true, Some("/student/login")),
        PracticeVerdict::EndToHome
    );
    assert_eq!(
        practice_for_address(true, true, Some("/student")),
        PracticeVerdict::EndToHome
    );
    assert_eq!(
        practice_for_address(true, false, Some("/student/device-test")),
        PracticeVerdict::EndToHome
    );
    assert_eq!(
        practice_for_address(true, true, None),
        PracticeVerdict::EndToHome
    );
    assert_eq!(
        practice_for_address(false, true, Some("/student/login")),
        PracticeVerdict::Allow
    );
    assert!(practice_starts_preview(
        true,
        false,
        true,
        true,
        Some("/student/device-test")
    ));
    assert!(!practice_starts_preview(
        true,
        true,
        true,
        true,
        Some("/student/device-test")
    ));
    assert!(!practice_starts_preview(
        true,
        false,
        true,
        true,
        Some("/student/login")
    ));
    assert!(!practice_starts_preview(
        false,
        false,
        true,
        true,
        Some("/student/device-test")
    ));
    assert!(!practice_starts_preview(
        true,
        false,
        false,
        true,
        Some("/student/device-test")
    ));
    assert!(!practice_starts_preview(
        true,
        false,
        true,
        false,
        Some("/student/device-test")
    ));
    let mut p = DevicePractice::new();
    let token = p.begin();
    assert!(p.end() && !p.end() && !p.gave_up(token, false));
    let t2 = p.begin();
    assert!(!p.gave_up(token, false) && p.gave_up(t2, false) && !p.gave_up(t2, true));
}

// ---------------- diagnostics ----------------

#[test]
fn poll_log_limiter() {
    let mut log = PollLogLimiter::new();
    assert!(log.should_log("state: http=200 state=active", 0.0));
    assert!(!log.should_log("state: http=200 state=active", 5.0));
    assert!(!log.should_log("state: http=200 state=active", 55.0));
    assert!(log.should_log("state: http=200 state=active", 60.0));
    assert!(log.should_log("state: http=503", 61.0));
    assert!(log.should_log("state: http=200 state=active", 62.0));
    assert!(
        log.should_log("state: http=200 state=active", 10.0),
        "a clock that went back writes"
    );
}

#[test]
fn release_retry_and_watchdog() {
    assert_eq!(
        [1, 2, 3, 4, 99, 0].map(release_retry_delay),
        [2.0, 5.0, 10.0, 30.0, 30.0, 2.0]
    );
    assert_eq!(poll_watchdog(false, true, true), WatchdogAction::Poll);
    assert_eq!(
        poll_watchdog(false, false, true),
        WatchdogAction::WaitForOwnership
    );
    assert_eq!(poll_watchdog(true, true, true), WatchdogAction::Stop);
    assert_eq!(poll_watchdog(true, false, true), WatchdogAction::Stop);
    assert_eq!(poll_watchdog(false, true, false), WatchdogAction::Stop);
}

// ---------------- OfflineExit / ExitCodeInput ----------------

fn key32() -> Option<Vec<u8>> {
    Some(vec![7u8; 32])
}

#[test]
fn offline_exit_flow() {
    let mut oe = OfflineExit::new(key32, None);
    let code = fp_core::crypto::signing::offline_exit_code(&[7u8; 32], &oe.challenge());
    assert_eq!(oe.check("00000000"), OfflineResult::Wrong);
    assert_eq!(oe.check(&code), OfflineResult::Ok);
    assert_eq!(oe.challenge().len(), 8);
    assert_eq!(oe.challenge_for_display().len(), 9);
    assert_eq!(&oe.challenge_for_display()[4..5], "-");
}

#[test]
fn offline_exit_accepts_the_code_with_spaces_and_dashes() {
    let mut oe = OfflineExit::new(key32, None);
    let code = fp_core::crypto::signing::offline_exit_code(&[7u8; 32], &oe.challenge());
    let spaced = format!(" {}-{} ", &code[..4], &code[4..]);
    assert_eq!(oe.check(&spaced), OfflineResult::Ok);
}

#[test]
fn offline_lockout_after_five_and_release_after_five_minutes() {
    let base = Instant::now();
    let offset = Cell::new(Duration::ZERO);
    let mut oe = OfflineExit::with_clock(key32, None, || base + offset.get());
    for _ in 0..4 {
        assert_eq!(oe.check("00000000"), OfflineResult::Wrong);
    }
    assert_eq!(oe.check("00000000"), OfflineResult::TooMany);
    assert_eq!(oe.lockout_seconds_left(), 300);
    // while locked even the right code is refused
    let code = fp_core::crypto::signing::offline_exit_code(&[7u8; 32], &oe.challenge());
    offset.set(Duration::from_secs(10));
    assert_eq!(oe.check(&code), OfflineResult::TooMany);
    assert_eq!(oe.lockout_seconds_left(), 290);
    offset.set(Duration::from_secs(301));
    assert_eq!(oe.lockout_seconds_left(), 0);
    assert_eq!(oe.check(&code), OfflineResult::Ok);
}

#[test]
fn offline_unavailable_and_dev_code() {
    assert_eq!(
        OfflineExit::new(|| None, None).check("12345678"),
        OfflineResult::Unavailable
    );
    assert!(!OfflineExit::new(|| None, None).is_available());
    assert!(OfflineExit::new(|| None, Some("0000")).is_available());
    assert_eq!(
        OfflineExit::new(|| None, Some("0000")).check("0000"),
        OfflineResult::Ok
    );
    assert!(
        !OfflineExit::new(|| None, Some("")).is_available(),
        "an empty dev code is none"
    );
    let mut o = OfflineExit::new(key32, None);
    o.reset();
    assert!(o.is_available());
}

#[test]
fn exit_code_input_validation() {
    let n = ONLINE_LENGTH;
    assert_eq!(normalize(Some("  123 456\n")), "123456");
    assert_eq!(normalize(Some("123-456")), "123456");
    assert_eq!(validate(Some(" 123456 "), n, false), Problem::None);
    assert_eq!(validate(Some("   "), n, false), Problem::Empty);
    assert_eq!(validate(None, n, false), Problem::Empty);
    assert_eq!(validate(Some("12345"), n, false), Problem::WrongLength);
    assert_eq!(validate(Some("1234567"), n, false), Problem::WrongLength);
    assert_eq!(validate(Some("12a456"), n, false), Problem::NotDigits);
    assert_eq!(
        validate(Some("\u{661}\u{662}\u{663}\u{664}\u{665}\u{666}"), n, false),
        Problem::NotDigits
    );
    assert_eq!(validate(Some("0000"), n, false), Problem::WrongLength);
    assert_eq!(validate(Some("0000"), n, true), Problem::None);
    assert_eq!(
        validate(Some("12345678"), OFFLINE_LENGTH, false),
        Problem::None
    );
    assert_eq!(
        validate(Some("123456"), OFFLINE_LENGTH, false),
        Problem::WrongLength
    );
    assert_eq!(
        validate(Some("0000"), OFFLINE_LENGTH, true),
        Problem::WrongLength
    );
    assert!(describe(Problem::None, n).is_none());
    assert!(describe(Problem::WrongLength, n).unwrap().contains('6'));
}

#[test]
fn exit_wait_text() {
    assert_eq!(wait_text(Some(45)), "45 seconds");
    assert_eq!(wait_text(Some(1)), "1 second");
    assert_eq!(wait_text(Some(60)), "1 minute");
    assert_eq!(wait_text(Some(90)), "1 minute 30 seconds");
    assert_eq!(wait_text(Some(300)), "5 minutes");
    assert_eq!(wait_text(None), "5 minutes");
    assert_eq!(wait_text(Some(0)), "5 minutes");
    assert_eq!(wait_text(Some(999_999)), "60 minutes");
}

#[test]
fn exit_outcomes() {
    let ok = from_online(ExitKind::Ok, None);
    let wrong = from_online(ExitKind::Wrong, None);
    let many = from_online(ExitKind::TooMany, Some(90));
    let down = from_online(ExitKind::Unreachable, None);
    assert!(ok.unlocked);
    for o in [
        &wrong,
        &many,
        &down,
        &from_online(ExitKind::ServerError, None),
        &from_online(ExitKind::NoSession, None),
    ] {
        assert!(!o.unlocked, "only Ok unlocks");
    }
    assert!(!wrong.go_offline && wrong.wait_seconds == 0 && wrong.message.is_some());
    assert!(many.wait_seconds == 90 && many.message.unwrap().contains("1 minute 30 seconds"));
    assert!(down.go_offline && !down.unlocked);
    assert_eq!(from_offline(OfflineResult::TooMany, 120).wait_seconds, 120);
    assert!(!from_offline(OfflineResult::Wrong, 0).unlocked);
    assert!(!from_offline(OfflineResult::Unavailable, 0).unlocked);
    assert!(from_offline(OfflineResult::Ok, 0).unlocked);
}

#[test]
fn exit_digit_filter() {
    let n = ONLINE_LENGTH;
    assert_eq!(digits_only(Some("12a3-4 5678"), n), "123456");
    assert_eq!(digits_only(Some("\u{661}\u{662}"), n), "");
    assert_eq!(digits_only(None, n), "");
    assert!(
        can_submit(Some("123456"), n) && !can_submit(Some("12345"), n) && !can_submit(Some(""), n)
    );
}
