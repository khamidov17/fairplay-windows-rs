use fp_core::checks::*;

fn clean() -> CheckFacts<'static> {
    CheckFacts {
        vm: false,
        vm_detail: "",
        display_count: 1,
        mirrored: false,
        on_console: true,
        hook_healthy: true,
        input_ok: true,
        input_detail: "",
        blocked_processes: &[],
        pending_processes: &[],
        input_desktop_ours: true,
        separate_desktop: true,
        separate_desktop_required: false,
        elevated: false,
    }
}

#[test]
fn exact_signed_summary_matches_csharp_baseline() {
    let o = evaluate(&clean());
    assert_eq!(
        o.summary,
        "vm=0,disp=1,mir=0,console=1,tap=1,inp=1,proc=0,desk=1,sep=1,elev=0,blk=0"
    );
    assert!(o.problems.is_empty());
    assert!(o.reports.is_empty());
    assert_eq!(o.blocking_text(), None);
    assert!(!o.can_close());
}

#[test]
fn each_blocking_check_retains_its_server_key_and_event() {
    let mut facts = clean();
    facts.vm = true;
    facts.vm_detail = "vmware";
    facts.mirrored = true;
    facts.on_console = false;
    facts.hook_healthy = false;
    facts.input_desktop_ours = false;
    facts.separate_desktop = false;
    facts.separate_desktop_required = true;
    facts.elevated = true;
    let o = evaluate(&facts);
    assert_eq!(
        o.summary,
        "vm=1,disp=1,mir=1,console=0,tap=0,inp=1,proc=0,desk=0,sep=0,elev=1,blk=1"
    );
    assert_eq!(
        o.problems.keys().copied().collect::<Vec<_>>(),
        ["desk", "display", "remote", "sep", "tap", "vm"]
    );
    assert_eq!(
        o.reports.iter().map(|r| r.event_type).collect::<Vec<_>>(),
        [
            "vm_detected",
            "mirrored_display",
            "remote_session",
            "tap_lost",
            "win_foreign_desktop",
            "client_lock_fallback"
        ]
    );
    assert!(o.blocking_text().unwrap().ends_with(STUCK_HINT));
    assert_eq!(o.reports[0].detail, "vmware");
    assert_eq!(o.reports[1].detail, "displays=1");
    assert_eq!(
        o.reports.last().unwrap().detail,
        "weak_lock: exam is not on its own desktop (separate desktop required: yes)"
    );
    facts.mirrored = false;
    facts.display_count = 2;
    assert_eq!(evaluate(&facts).reports[1].event_type, "extra_display");
}

#[test]
fn ime_optional_desktop_and_elevation_are_report_only() {
    let mut facts = clean();
    facts.input_ok = false;
    facts.input_detail = "SogouPY";
    facts.separate_desktop = false;
    facts.elevated = true;
    let o = evaluate(&facts);
    assert!(o.problems.is_empty());
    assert_eq!(
        o.summary,
        "vm=0,disp=1,mir=0,console=1,tap=1,inp=0,proc=0,desk=1,sep=0,elev=1,blk=0"
    );
    assert_eq!(o.reports[0].key, "input:SogouPY");
    assert_eq!(o.reports[0].event_type, "input_source_blocked");
    assert!(o.reports[1].detail.ends_with("required: no)"));
}

#[test]
fn grace_pending_apps_count_without_flashing_blocking_ui() {
    let pending = vec!["Settings".into()];
    let blocked: Vec<_> = (0..8).map(|i| format!("App{i}")).collect();
    let mut f = clean();
    f.pending_processes = &pending;
    let o = evaluate(&f);
    assert!(o.summary.contains("proc=1,"));
    assert!(o.problems.is_empty());
    f.blocked_processes = &blocked;
    let o = evaluate(&f);
    assert!(o.summary.contains("proc=9,"));
    assert!(o.can_close());
    let text = o.blocking_text().unwrap();
    assert!(text.contains("App0, App1, App2, App3, App4, App5"));
    assert!(!text.contains("App6"));
    assert!(!past_overlay_grace(100, 2_099));
    assert!(past_overlay_grace(100, 2_100));
    assert!(!past_overlay_grace(100, 99));
    assert_eq!(grace_start(None, 20_000), 20_000);
    assert_eq!(grace_start(Some((100, 1_000)), 10_999), 100);
    assert_eq!(grace_start(Some((100, 1_000)), 11_000), 11_000);
    assert_eq!(grace_start(Some((100, 1_000)), 999), 999);
    assert_eq!(grace_start(Some((2_000, 1_000)), 1_500), 1_500);
}

#[test]
fn hidden_relock_overlay_is_blank_and_calm_text_removes_code_hint() {
    assert_eq!(BlockingLook::for_lock(false, Some(0)), BlockingLook::Alert);
    assert_eq!(
        BlockingLook::for_lock(true, Some(9_999)),
        BlockingLook::Hidden
    );
    assert_eq!(
        BlockingLook::for_lock(true, Some(10_000)),
        BlockingLook::Calm
    );
    assert_eq!(BlockingLook::for_lock(true, None), BlockingLook::Calm);
    let reason = format!("VM detected{STUCK_HINT}");
    assert_eq!(BlockingLook::Hidden.display_text(&reason), "");
    assert_eq!(BlockingLook::Alert.display_text(&reason), reason);
    assert_eq!(
        BlockingLook::Calm.display_text(&reason),
        format!("VM detected\n\n{RELEASE_MESSAGE}")
    );
}

#[test]
fn check_monitor_serializes_coalesces_and_rejects_prior_lock_results() {
    let mut monitor = CheckMonitor::default();
    assert_eq!(monitor.summary(), None);
    assert!(monitor.request(true).is_none());
    assert!(!monitor.start(0));
    assert!(monitor.start(1));
    assert_eq!(monitor.summary(), Some("pending=1,blk=1"));
    let first = monitor.request(false).unwrap();
    assert!(monitor.request(true).is_none());
    assert!(monitor.request(true).is_none());
    let next = monitor
        .complete(first, Some(evaluate(&clean())))
        .unwrap()
        .rerun
        .unwrap();
    assert_eq!(monitor.summary(), Some(evaluate(&clean()).summary.as_str()));
    assert!(monitor.complete(first, None).is_none());
    assert!(monitor.start(2));
    let new = monitor.request(false).unwrap();
    assert!(monitor.complete(next, Some(evaluate(&clean()))).is_none());
    assert_eq!(monitor.summary(), Some("pending=1,blk=1"));
    assert!(monitor.complete(new, Some(evaluate(&clean()))).is_some());
    monitor.stop();
    assert_eq!(monitor.summary(), None);
    assert!(!monitor.start(2));
    assert!(monitor.complete(new, Some(evaluate(&clean()))).is_none());
}

#[test]
fn check_failures_clear_stale_all_clear_and_reports_reset_per_lock() {
    let mut monitor = CheckMonitor::default();
    let mut facts = clean();
    facts.vm = true;
    facts.vm_detail = "vmware";
    assert!(monitor.start(100));
    for expected in [1, 0] {
        let t = monitor.request(false).unwrap();
        assert_eq!(
            monitor
                .complete(t, Some(evaluate(&facts)))
                .unwrap()
                .reports
                .len(),
            expected
        );
    }
    let t = monitor.request(false).unwrap();
    monitor.complete(t, Some(evaluate(&clean()))).unwrap();
    assert!(monitor.summary().unwrap().ends_with("blk=0"));
    let t = monitor.request(false).unwrap();
    monitor.complete(t, None).unwrap();
    assert_eq!(monitor.summary(), Some(PENDING_SUMMARY));
    assert!(monitor.outcome().is_none());
    assert!(monitor.start(101));
    let t = monitor.request(false).unwrap();
    assert_eq!(
        monitor
            .complete(t, Some(evaluate(&facts)))
            .unwrap()
            .reports
            .len(),
        1
    );
}

#[test]
fn guest_markers_preserve_host_and_nic_exceptions() {
    for value in [
        "VMware",
        "VirtualBox",
        "VBOX",
        "QEMU",
        "KVM",
        "Parallels",
        "Xen",
        "innotek",
        "bochs",
        "Hyper-V",
        "MSVM",
        "Virtual Machine",
        "Red Hat Virtio",
        "Google Compute Engine",
        "Amazon EC2",
    ] {
        assert!(vm_vendor(&[value.into()]).is_some(), "{value}");
    }
    assert!(
        vm_vendor(&[
            "Dell Inc.".into(),
            "Windows Virtualization Based Security enabled".into()
        ])
        .is_none()
    );
    for id in ["80EE", "15ad", "1AB8", "1AF4", "1B36", "5853"] {
        assert!(vm_pci(&format!("VEN_{id}&DEV_0001")).is_some());
    }
    assert!(vm_pci("VEN_8086&DEV_0001").is_none());
    for prefix in [
        [0x08, 0, 0x27],
        [0x52, 0x54, 0],
        [0, 0x1c, 0x42],
        [0, 0xc, 0x29],
        [0, 5, 0x69],
    ] {
        assert!(vm_mac(true, false, "Ethernet", &prefix).is_some());
        assert!(vm_mac(false, false, "Ethernet", &prefix).is_none());
        assert!(vm_mac(true, true, "Ethernet", &prefix).is_none());
        assert!(vm_mac(true, false, "VMware VMnet8", &prefix).is_none());
        assert!(vm_mac(true, false, "VirtualBox Host-Only Ethernet", &prefix).is_none());
    }
    assert!(vm_mac(true, false, "Ethernet", &[0x08, 0]).is_none());
    assert!(vm_mac(true, false, "vEthernet", &[0, 0x15, 0x5d]).is_none());
}

#[test]
fn display_clone_detection_includes_adapter_identity() {
    assert!(!mirrored_sources(&[]));
    assert!(!mirrored_sources(&[(1, 0, 1)]));
    assert!(mirrored_sources(&[(1, 0, 1), (1, 0, 1)]));
    assert!(!mirrored_sources(&[(1, 0, 1), (2, 0, 1)]));
    assert!(!mirrored_sources(&[(1, 0, 1), (1, 1, 1)]));
    assert!(!mirrored_sources(&[(1, 0, 1), (1, 0, 2)]));
}
