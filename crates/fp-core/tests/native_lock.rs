use std::sync::atomic::{AtomicUsize, Ordering};

use fp_core::{
    crypto::native_exit::{Verifier, derive_verifier},
    native_lock::*,
};

const T0: i64 = 1_800_000_000_000;

fn mono(seconds: f64) -> Monotonic {
    Monotonic {
        boot: "boot-1".to_owned(),
        seconds,
    }
}
fn at(seconds: f64) -> i64 {
    T0 + (seconds * 1000.0) as i64
}
fn state(code: &str) -> NativeLockState {
    let mut state = NativeLockState::new("K7QM3XPA".to_owned(), T0).unwrap();
    state.verifier = Some(Verifier {
        salt: [0; 16],
        iterations: 2000,
        hash: *derive_verifier(code, &state.lock_id, &[0; 16], 2000).unwrap(),
    });
    state
}

#[derive(Default)]
struct Store {
    state: Option<NativeLockState>,
    fail_saves: bool,
    fail_reads: bool,
    saves: usize,
}

impl NativeLockStore for Store {
    fn load(&mut self) -> Result<Option<NativeLockState>, StoreError> {
        if self.fail_reads {
            Err(StoreError)
        } else {
            Ok(self.state.clone())
        }
    }
    fn save(&mut self, state: NativeLockState) -> Result<(), StoreError> {
        self.saves += 1;
        if self.fail_saves {
            return Err(StoreError);
        }
        self.state = Some(state);
        Ok(())
    }
}
fn engine(state: NativeLockState) -> NativeExitEngine<Store> {
    NativeExitEngine::new(Store {
        state: Some(state),
        ..Store::default()
    })
}
fn stored(engine: &NativeExitEngine<Store>) -> NativeLockState {
    engine.with_store(|s| s.state.clone().unwrap()).unwrap()
}
fn attempt(engine: &NativeExitEngine<Store>, code: &str, seconds: f64) -> AttemptResult {
    engine.attempt(code, at(seconds), &mono(seconds), |_| true)
}
fn ledger(offsets: impl Iterator<Item = i64>) -> Option<String> {
    format_guess_log(
        offsets
            .map(|n| GuessStamp {
                wall_seconds: T0 / 1000 + n,
                boot: "boot-1".to_owned(),
                mono_seconds: n as f64,
            })
            .collect(),
    )
}

#[test]
fn malformed_missing_untrusted_and_unavailable_states_never_count_or_accept() {
    let engine = engine(state("123456"));
    for bad in ["12345", "1234567", "12345a", "１２３４５６", "123 456"] {
        assert_eq!(attempt(&engine, bad, 0.0), AttemptResult::Malformed);
    }
    assert_eq!(
        engine.attempt("123456", T0, &mono(0.0), |_| false),
        AttemptResult::Untrusted
    );
    assert_eq!(stored(&engine).attempts, 0);
    engine.with_store(|s| s.fail_reads = true).unwrap();
    assert_eq!(
        attempt(&engine, "123456", 0.0),
        AttemptResult::StoreUnavailable
    );
    engine
        .with_store(|s| {
            s.fail_reads = false;
            s.state = None;
        })
        .unwrap();
    assert_eq!(attempt(&engine, "123456", 0.0), AttemptResult::NoLock);
}

#[test]
fn five_wrong_codes_wait_five_minutes_even_for_the_correct_code() {
    let engine = engine(state("123456"));
    for n in 0..4 {
        assert_eq!(
            attempt(&engine, "000000", n as f64),
            AttemptResult::Wrong { remaining: 4 - n }
        );
    }
    assert_eq!(
        attempt(&engine, "000000", 4.0),
        AttemptResult::Wait {
            until_ms: at(304.0)
        }
    );
    assert_eq!(stored(&engine).attempts, 5);
    assert_eq!(
        attempt(&engine, "123456", 303.999),
        AttemptResult::Wait {
            until_ms: at(304.0)
        }
    );
    assert_eq!(stored(&engine).attempts, 5);
    assert_eq!(attempt(&engine, "123456", 304.0), AttemptResult::Accepted);
    let saved = stored(&engine);
    assert_eq!(saved.attempts, 6);
    assert_eq!(saved.wrong, 0);
    assert!(saved.until_ms.is_none() && saved.wait_mono.is_none() && saved.wait_boot.is_none());
}

#[test]
fn correct_fifth_code_is_accepted_but_the_attempt_remains_counted() {
    let engine = engine(state("123456"));
    for n in 0..4 {
        attempt(&engine, "000000", n as f64);
    }
    assert_eq!(attempt(&engine, "123456", 4.0), AttemptResult::Accepted);
    assert_eq!(stored(&engine).attempts, 5);
    assert_eq!(active_guesses(&stored(&engine), at(4.0), &mono(4.0)), 5);
    assert!(stored(&engine).until_ms.is_none());
}

#[test]
fn no_saved_count_means_no_comparison_and_no_acceptance() {
    let engine = engine(state("123456"));
    engine.with_store(|s| s.fail_saves = true).unwrap();
    let checks = AtomicUsize::new(0);
    assert_eq!(
        engine.attempt("123456", T0, &mono(0.0), |_| {
            checks.fetch_add(1, Ordering::Relaxed);
            true
        }),
        AttemptResult::Wrong { remaining: 4 }
    );
    assert_eq!(checks.load(Ordering::Relaxed), 1);
    assert_eq!(stored(&engine).attempts, 0);
}

#[test]
fn missing_verifier_cannot_accept_and_changed_trust_is_checked_after_counting() {
    let mut no_verifier = state("123456");
    no_verifier.verifier = None;
    let engine = engine(no_verifier);
    assert_eq!(
        attempt(&engine, "123456", 0.0),
        AttemptResult::Wrong { remaining: 4 }
    );
    let engine = NativeExitEngine::new(Store {
        state: Some(state("123456")),
        ..Store::default()
    });
    let checks = AtomicUsize::new(0);
    assert_eq!(
        engine.attempt("123456", T0, &mono(0.0), |_| checks
            .fetch_add(1, Ordering::Relaxed)
            == 0),
        AttemptResult::Wrong { remaining: 4 }
    );
    assert_eq!(stored(&engine).attempts, 1);
}

#[test]
fn lock_deletion_id_or_verifier_change_during_comparison_is_stale() {
    for mutation in 0..3 {
        let engine = engine(state("123456"));
        let checks = AtomicUsize::new(0);
        let result = engine.attempt("123456", T0, &mono(0.0), |_| {
            if checks.fetch_add(1, Ordering::Relaxed) == 1 {
                engine
                    .with_store(|store| match mutation {
                        0 => store.state = None,
                        1 => store.state.as_mut().unwrap().lock_id = "AAAAAAAA".to_owned(),
                        _ => store.state.as_mut().unwrap().verifier = state("654321").verifier,
                    })
                    .unwrap();
            }
            true
        });
        assert_eq!(result, AttemptResult::Stale);
    }
}

#[test]
fn final_reset_write_failure_keeps_counted_evidence_but_does_not_reject_correct_code() {
    let engine = engine(state("123456"));
    let checks = AtomicUsize::new(0);
    assert_eq!(
        engine.attempt("123456", T0, &mono(0.0), |_| {
            if checks.fetch_add(1, Ordering::Relaxed) == 1 {
                engine.with_store(|s| s.fail_saves = true).unwrap();
            }
            true
        }),
        AttemptResult::Accepted
    );
    assert_eq!(stored(&engine).attempts, 1);
    assert_eq!(stored(&engine).wrong, 1);
}

#[test]
fn same_boot_monotonic_clock_defeats_wall_clock_fast_forward() {
    let mut waiting = state("123456");
    waiting.until_ms = Some(at(300.0));
    waiting.last_attempt_ms = Some(T0);
    waiting.wait_boot = Some("boot-1".to_owned());
    waiting.wait_mono = Some(300.0);
    let engine = engine(waiting);
    assert_eq!(
        engine.attempt("123456", at(7200.0), &mono(10.0), |_| true),
        AttemptResult::Wait {
            until_ms: at(7490.0)
        }
    );
    assert_eq!(stored(&engine).attempts, 0);
}

#[test]
fn wall_clock_rollback_extends_cooldown_and_reanchors_last_attempt_once() {
    let mut waiting = state("123456");
    waiting.until_ms = Some(at(300.0));
    waiting.last_attempt_ms = Some(T0);
    waiting.wait_boot = Some("boot-1".to_owned());
    waiting.wait_mono = Some(300.0);
    let engine = engine(waiting);
    assert_eq!(
        engine.attempt("123456", at(-100.0), &mono(10.0), |_| true),
        AttemptResult::Wait {
            until_ms: at(400.0)
        }
    );
    assert_eq!(stored(&engine).last_attempt_ms, Some(at(-100.0)));
    assert_eq!(
        engine.attempt("123456", at(-100.0), &mono(10.0), |_| true),
        AttemptResult::Wait {
            until_ms: at(400.0)
        }
    );
}

#[test]
fn changed_boot_restarts_a_full_wait_and_persists_its_new_monotonic_anchor() {
    let mut waiting = state("123456");
    waiting.until_ms = Some(at(300.0));
    waiting.wait_boot = Some("boot-1".to_owned());
    waiting.wait_mono = Some(300.0);
    let engine = engine(waiting);
    let boot = Monotonic {
        boot: "boot-2".to_owned(),
        seconds: 10.0,
    };
    assert_eq!(
        engine.attempt("123456", at(1000.0), &boot, |_| true),
        AttemptResult::Wait {
            until_ms: at(1300.0)
        }
    );
    let saved = stored(&engine);
    assert_eq!(saved.wait_boot.as_deref(), Some("boot-2"));
    assert_eq!(saved.wait_mono, Some(310.0));
}

#[test]
fn rolling_hour_caps_fifteen_across_ids_and_ages_out_only_on_both_clocks() {
    let mut full = state("123456");
    full.guess_log = ledger(0..15);
    full.attempts = 40;
    let engine = engine(full.clone());
    assert_eq!(
        attempt(&engine, "123456", 100.0),
        AttemptResult::Wait {
            until_ms: at(3600.0)
        }
    );
    assert_eq!(stored(&engine).attempts, 40);
    assert_eq!(
        engine.attempt("123456", at(7200.0), &mono(100.0), |_| true),
        AttemptResult::Wait {
            until_ms: at(10700.0)
        }
    );
    assert_eq!(
        engine.attempt("123456", at(3601.0), &mono(100.0), |_| true),
        AttemptResult::Wait {
            until_ms: at(7101.0)
        }
    );
    assert_eq!(attempt(&engine, "123456", 3601.0), AttemptResult::Accepted);
    assert_eq!(stored(&engine).attempts, 41);
    let engine = NativeExitEngine::new(Store {
        state: Some(full),
        ..Store::default()
    });
    assert_eq!(
        attempt(&engine, "000000", 3600.5),
        AttemptResult::Wrong { remaining: 4 }
    );
    assert_eq!(
        parse_guess_log(stored(&engine).guess_log.as_deref()).len(),
        15
    );
    assert_eq!(
        active_guesses(&stored(&engine), at(3600.5), &mono(3600.5)),
        15
    );
}

#[test]
fn total_attempt_count_alone_does_not_impose_a_lifetime_lockout() {
    let mut high = state("123456");
    high.attempts = 40;
    assert_eq!(
        attempt(&engine(high), "123456", 0.0),
        AttemptResult::Accepted
    );
}

#[test]
fn reboot_and_unknown_boot_use_wall_time_for_guess_expiry_as_source_documents() {
    let mut full = state("123456");
    full.guess_log = ledger(0..15);
    let engine = engine(full);
    let boot = Monotonic {
        boot: "boot-2".to_owned(),
        seconds: 5.0,
    };
    assert_eq!(
        engine.attempt("000000", at(7200.0), &boot, |_| true),
        AttemptResult::Wrong { remaining: 4 }
    );
    assert_eq!(active_guesses(&stored(&engine), at(7200.0), &boot), 1);
    for boot_id in ["", "boot-1"] {
        let mut state = state("123456");
        state.guess_log = Some(format!("{}|{boot_id}|50000", T0 / 1000));
        let boot = Monotonic {
            boot: boot_id.to_owned(),
            seconds: 10.0,
        };
        assert_eq!(active_guesses(&state, at(3601.0), &boot), 0);
        assert_eq!(active_guesses(&state, at(100.0), &boot), 1);
    }
}

#[test]
fn ledger_parsing_sanitization_union_and_newest_fifteen_are_bounded() {
    assert!(parse_guess_log(Some(&"x".repeat(4097))).is_empty());
    let raw = "bad;1|boot|NaN;2|boot|inf;-1|boot|1;100000000000|boot|1;3|boot|2.5;4|boot|-2";
    let parsed = parse_guess_log(Some(raw));
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].mono_seconds, 2.5);
    let cleaned = add_guess(
        None,
        T0,
        &Monotonic {
            boot: "a|b;c".to_owned(),
            seconds: 1.25,
        },
    )
    .unwrap();
    assert_eq!(cleaned, "1800000000|a_b_c|1.25");
    let mut left = state("123456");
    let mut right = left.clone();
    left.guess_log = ledger(0..15);
    right.guess_log = ledger(10..25);
    left.retry_not_before_ms = Some(at(50.0));
    right.retry_not_before_ms = Some(at(90.0));
    let merged = merged(&left, &right);
    let times: Vec<_> = parse_guess_log(merged.guess_log.as_deref())
        .iter()
        .map(|g| g.wall_seconds - T0 / 1000)
        .collect();
    assert_eq!(times, (10..25).collect::<Vec<_>>());
    assert_eq!(merged.retry_not_before_ms, Some(at(90.0)));
}

#[test]
fn secondary_copy_never_carries_verifier_or_boot_authority() {
    let mut primary = state("123456");
    primary.verifier_signature = Some("signature".to_owned());
    primary.verifier_created = T0 / 1000;
    primary.boot = Some("boot-1".to_owned());
    primary.device = Some("device".to_owned());
    let secondary = primary.without_verifier();
    assert!(
        secondary.verifier.is_none()
            && secondary.verifier_signature.is_none()
            && secondary.boot.is_none()
    );
    assert_eq!(secondary.verifier_created, 0);
    assert_eq!(secondary.device, primary.device);
    let result = reconcile(Some(&primary), None, T0, &mono(0.0)).unwrap();
    assert_eq!(result.state, Some(primary));
    assert_eq!(result.repair_secondary, Some(secondary));
    assert!(result.repair_primary.is_none());
}

#[test]
fn missing_primary_penalty_is_applied_once_without_resetting_guess_history() {
    let mut secondary = state("123456").without_verifier();
    secondary.guess_log = ledger(0..5);
    secondary.attempts = 5;
    let result = reconcile(None, Some(&secondary), at(5.0), &mono(5.0)).unwrap();
    let penalised = result.state.unwrap();
    assert!(penalised.secret_lost && penalised.verifier.is_none());
    assert_eq!(penalised.until_ms, Some(at(305.0)));
    assert_eq!(penalised.attempts, 10);
    assert_eq!(active_guesses(&penalised, at(5.0), &mono(5.0)), 5);
    let again = reconcile(None, Some(&penalised), at(100.0), &mono(100.0)).unwrap();
    assert_eq!(again.state, Some(penalised));
    assert!(again.repair_primary.is_none() && again.repair_secondary.is_none());
}

#[test]
fn restoring_same_lock_primary_cannot_undo_recorded_secret_loss() {
    let mut original = state("123456");
    original.boot = Some("boot-1".to_owned());
    original.verifier_signature = Some("signed-verifier".to_owned());
    original.verifier_created = T0 / 1000;
    original.generation = 2;
    let lost = penalised(&original.without_verifier(), T0, &mono(0.0));
    let result = reconcile(Some(&original), Some(&lost), T0, &mono(0.0)).unwrap();
    let recovered = result.state.unwrap();
    assert!(recovered.secret_lost);
    assert!(recovered.verifier.is_none());
    assert!(recovered.verifier_signature.is_none());
    assert_eq!(recovered.verifier_created, 0);
    assert!(recovered.boot.is_none());
    assert_eq!(recovered.attempts, MAX_WRONG);
    assert_eq!(result.repair_primary, Some(recovered.clone()));
    assert_eq!(
        attempt(&engine(recovered), "123456", 301.0),
        AttemptResult::Wrong { remaining: 4 }
    );
    original.lock_id = "AAAAAAAA".to_owned();
    original.generation = 3;
    let fresh = reconcile(Some(&original), Some(&lost), T0, &mono(0.0))
        .unwrap()
        .state
        .unwrap();
    assert!(!fresh.secret_lost);
    assert_eq!(fresh.verifier, original.verifier);
    assert_eq!(fresh.boot, original.boot);
    assert_eq!(fresh.attempts, MAX_WRONG);
}

#[test]
fn merges_counter_maxima_and_keeps_primary_identity_boot_and_verifier() {
    let mut primary = state("123456");
    primary.boot = Some("real-boot".to_owned());
    primary.wrong = 1;
    primary.attempts = 2;
    primary.last_context = Some("signed-primary".to_owned());
    let mut secondary = primary.without_verifier();
    secondary.wrong = 4;
    secondary.attempts = 9;
    secondary.generation = 3;
    secondary.unclean = true;
    secondary.until_ms = Some(at(500.0));
    secondary.wait_boot = Some("cooldown-boot".to_owned());
    secondary.wait_mono = Some(600.0);
    secondary.last_attempt_ms = Some(at(200.0));
    secondary.vpn_used = 20.0;
    secondary.boot = Some("forged-old-boot".to_owned());
    secondary.last_context = Some("other-context".to_owned());
    let merged = merged(&primary, &secondary);
    assert_eq!(merged.wrong, 4);
    assert_eq!(merged.attempts, 9);
    assert_eq!(merged.generation, 3);
    assert!(merged.unclean);
    assert_eq!(merged.until_ms, secondary.until_ms);
    assert_eq!(merged.wait_mono, secondary.wait_mono);
    assert_eq!(merged.last_attempt_ms, secondary.last_attempt_ms);
    assert_eq!(merged.vpn_used, 20.0);
    assert_eq!(merged.boot, primary.boot);
    assert_eq!(merged.verifier, primary.verifier);
    assert_eq!(merged.last_context, primary.last_context);
}

#[test]
fn stale_or_unproven_different_primary_is_penalised_but_interrupted_new_registration_survives() {
    let mut secondary = state("123456").without_verifier();
    secondary.generation = 2;
    secondary.attempts = 3;
    secondary.guess_log = ledger(0..3);
    for (generation, verifier) in [(1, true), (2, true), (3, false)] {
        let mut primary = state("123456");
        primary.lock_id = "AAAAAAAA".to_owned();
        primary.generation = generation;
        if !verifier {
            primary.verifier = None;
        }
        let result = reconcile(Some(&primary), Some(&secondary), T0, &mono(0.0))
            .unwrap()
            .state
            .unwrap();
        assert_eq!(result.lock_id, secondary.lock_id);
        assert!(result.secret_lost && result.verifier.is_none());
    }
    let mut primary = state("123456");
    primary.lock_id = "AAAAAAAA".to_owned();
    primary.generation = 3;
    let result = reconcile(Some(&primary), Some(&secondary), T0, &mono(0.0)).unwrap();
    let restored = result.state.unwrap();
    assert_eq!(restored.lock_id, primary.lock_id);
    assert_eq!(restored.verifier, primary.verifier);
    assert!(!restored.secret_lost);
    assert_eq!(restored.attempts, 3);
    assert_eq!(active_guesses(&restored, T0, &mono(0.0)), 3);
    let repair = result.repair_secondary.unwrap();
    assert_eq!(repair.lock_id, primary.lock_id);
    assert_eq!(repair.generation, 3);
    assert!(repair.verifier.is_none());
}

#[test]
fn relaunch_uses_protected_boot_identity_and_watchdog_cannot_be_bypassed_by_deleted_state() {
    let mut state = state("123456");
    state.boot = Some("boot-1".to_owned());
    assert!(matches!(
        relaunch(Some(&state), false, T0, Some("boot-1"), |_| true).unwrap(),
        Relaunch::Relock {
            verifier_trusted: true,
            ..
        }
    ));
    assert!(matches!(
        relaunch(Some(&state), false, T0, Some("boot-2"), |_| true).unwrap(),
        Relaunch::Rebooted(_)
    ));
    assert!(matches!(
        relaunch(Some(&state), true, T0, Some("boot-2"), |_| false).unwrap(),
        Relaunch::Relock {
            verifier_trusted: false,
            ..
        }
    ));
    assert!(matches!(
        relaunch(
            Some(&state.without_verifier()),
            false,
            T0,
            Some("boot-2"),
            |_| false
        )
        .unwrap(),
        Relaunch::Relock {
            verifier_trusted: false,
            ..
        }
    ));
    assert_eq!(
        relaunch(None, false, T0, Some("boot-2"), |_| true).unwrap(),
        Relaunch::Normal
    );
    let Relaunch::Relock {
        state,
        verifier_trusted,
    } = relaunch(None, true, T0, Some("boot-2"), |_| true).unwrap()
    else {
        panic!("must relock");
    };
    assert!(state.unclean && state.verifier.is_none() && !verifier_trusted);
    assert_eq!(state.boot.as_deref(), Some("boot-2"));
}

#[test]
fn nonfinite_clock_or_stored_wait_cannot_bypass_the_wait() {
    let engine = engine(state("123456"));
    assert_eq!(
        engine.attempt(
            "123456",
            T0,
            &Monotonic {
                boot: "boot-1".to_owned(),
                seconds: f64::NAN
            },
            |_| true
        ),
        AttemptResult::StoreUnavailable
    );
    engine
        .with_store(|s| s.state.as_mut().unwrap().wait_mono = Some(f64::INFINITY))
        .unwrap();
    assert_eq!(
        attempt(&engine, "123456", 0.0),
        AttemptResult::StoreUnavailable
    );
    assert_eq!(stored(&engine).attempts, 0);
}

#[test]
fn same_code_cannot_release_changed_generation_signature_device_or_binding() {
    for mutation in 0..6 {
        let engine = engine(state("123456"));
        let checks = AtomicUsize::new(0);
        let result = engine.attempt("123456", T0, &mono(0.0), |_| {
            if checks.fetch_add(1, Ordering::Relaxed) == 1 {
                engine
                    .with_store(|store| {
                        let state = store.state.as_mut().unwrap();
                        match mutation {
                            0 => state.generation += 1,
                            1 => state.verifier_signature = Some("changed".to_owned()),
                            2 => state.device = Some("other-device".to_owned()),
                            3 => state.contest = Some("other-exam".to_owned()),
                            4 => state.verifier_created += 1,
                            _ => {
                                state.binding = Some(Binding {
                                    session: "other-session".to_owned(),
                                    device: "device".to_owned(),
                                    user: "user".to_owned(),
                                    contest: "exam".to_owned(),
                                })
                            }
                        }
                    })
                    .unwrap();
            }
            true
        });
        assert_eq!(result, AttemptResult::Stale);
    }
}

#[test]
fn latest_signed_context_is_reauthenticated_before_acceptance() {
    let engine = engine(state("123456"));
    let checks = AtomicUsize::new(0);
    let result = engine.attempt("123456", T0, &mono(0.0), |state| {
        if checks.fetch_add(1, Ordering::Relaxed) == 1 {
            engine
                .with_store(|store| {
                    store.state.as_mut().unwrap().last_context =
                        Some("untrusted-context".to_owned())
                })
                .unwrap();
        }
        state.last_context.as_deref() != Some("untrusted-context")
    });
    assert_eq!(result, AttemptResult::Stale);
    assert_eq!(stored(&engine).attempts, 1);
}

#[test]
fn identical_clock_snapshots_never_grant_an_uncounted_guess() {
    let engine = engine(state("123456"));
    assert_eq!(attempt(&engine, "123456", 0.0), AttemptResult::Accepted);
    let checks = AtomicUsize::new(0);
    for _ in 0..20 {
        assert_eq!(
            engine.attempt("123456", T0, &mono(0.0), |_| {
                checks.fetch_add(1, Ordering::Relaxed);
                true
            }),
            AttemptResult::ClockNotAdvanced
        );
    }
    assert_eq!(checks.load(Ordering::Relaxed), 20);
    assert_eq!(stored(&engine).attempts, 1);
    assert_eq!(active_guesses(&stored(&engine), T0, &mono(0.0)), 1);
    assert_eq!(attempt(&engine, "123456", 0.001), AttemptResult::Accepted);
    assert_eq!(stored(&engine).attempts, 2);
    let merged = merged(&stored(&engine), &stored(&engine).without_verifier());
    assert_eq!(active_guesses(&merged, at(0.001), &mono(0.001)), 2);
    assert!(add_guess(merged.guess_log.as_deref(), at(0.001), &mono(0.001)).is_err());
}

#[test]
fn concurrent_identical_snapshots_are_serialized_and_only_one_is_counted() {
    let engine = std::sync::Arc::new(engine(state("123456")));
    let threads: Vec<_> = (0..10)
        .map(|_| {
            let engine = engine.clone();
            std::thread::spawn(move || attempt(&engine, "000000", 0.0))
        })
        .collect();
    let results: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    assert_eq!(
        results
            .iter()
            .filter(|&&r| r == AttemptResult::Wrong { remaining: 4 })
            .count(),
        1
    );
    assert_eq!(
        results
            .iter()
            .filter(|&&r| r == AttemptResult::ClockNotAdvanced)
            .count(),
        9
    );
    assert_eq!(stored(&engine).attempts, 1);
}

#[test]
fn impossible_clock_magnitudes_and_oversized_boot_identifiers_are_refused() {
    let engine = engine(state("123456"));
    for clock in [
        Monotonic {
            boot: "boot-1".to_owned(),
            seconds: f64::MAX,
        },
        Monotonic {
            boot: "x".repeat(129),
            seconds: 0.0,
        },
        Monotonic {
            boot: "boot\n1".to_owned(),
            seconds: 0.0,
        },
    ] {
        assert_eq!(
            engine.attempt("123456", T0, &clock, |_| true),
            AttemptResult::StoreUnavailable
        );
    }
    assert_eq!(stored(&engine).attempts, 0);
}
