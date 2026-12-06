use fp_core::foreground::*;

#[test]
fn own_exam_modal_and_verified_vpn_foreground_are_never_fought() {
    let mut policy = ForegroundPolicy::default();
    for observation in [
        Observation::ExamWindow,
        Observation::OwnProcess,
        Observation::TrustedVpn,
    ] {
        assert_eq!(policy.observe(observation, 1), Decision::LeaveAlone);
    }
    assert_eq!(
        policy.observe(Observation::NoWindow, 2),
        Decision::Reclaim { report_pid: None }
    );
    assert_eq!(
        policy.observe(Observation::OtherProcess(0), 3),
        Decision::Reclaim { report_pid: None }
    );
}

#[test]
fn reports_first_and_changed_pid_immediately_but_same_pid_only_after_five_seconds() {
    let mut policy = ForegroundPolicy::default();
    assert_eq!(
        policy.observe(Observation::OtherProcess(1), 100),
        Decision::Reclaim {
            report_pid: Some(1)
        }
    );
    for now in [101, 5_100, 0] {
        assert_eq!(
            policy.observe(Observation::OtherProcess(1), now),
            Decision::Reclaim { report_pid: None }
        );
    }
    assert_eq!(
        policy.observe(Observation::OtherProcess(1), 5_101),
        Decision::Reclaim {
            report_pid: Some(1)
        }
    );
    assert_eq!(
        policy.observe(Observation::OtherProcess(2), 5_102),
        Decision::Reclaim {
            report_pid: Some(2)
        }
    );
    assert_eq!(
        policy.observe(Observation::OtherProcess(1), 5_103),
        Decision::Reclaim {
            report_pid: Some(1)
        }
    );
    assert_eq!(POLL_INTERVAL_MS, 300);
    assert_eq!(OTHER_FOREGROUND_EVENT, "other_app_foreground");
}

#[test]
fn trusted_and_own_interludes_do_not_reset_foreign_pid_report_throttle() {
    let mut policy = ForegroundPolicy::default();
    policy.observe(Observation::OtherProcess(50), 100);
    policy.observe(Observation::OwnProcess, 200);
    policy.observe(Observation::TrustedVpn, 201);
    assert_eq!(
        policy.observe(Observation::OtherProcess(50), 202),
        Decision::Reclaim { report_pid: None }
    );
}

#[test]
fn reclaim_failure_requires_the_same_nonzero_foreign_window_still_in_front() {
    assert!(reclaim_failed(1, 1, false));
    assert!(!reclaim_failed(1, 2, false));
    assert!(!reclaim_failed(0, 0, false));
    assert!(!reclaim_failed(1, 1, true));
}
