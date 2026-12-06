use fp_core::vpn::*;

#[test]
fn only_exact_two_program_files_gui_paths_qualify() {
    let root = r"C:\Program Files (x86)";
    let paths = client_paths(root);
    assert_eq!(
        paths[0],
        r"C:\Program Files (x86)\Cisco\Cisco Secure Client\UI\csc_ui.exe"
    );
    assert_eq!(
        paths[1],
        r"C:\Program Files (x86)\Cisco\Cisco AnyConnect Secure Mobility Client\vpnui.exe"
    );
    for path in paths {
        assert!(approved_path(&path, root));
        assert!(approved_path(&path.to_uppercase().replace('\\', "/"), root));
    }
    for path in [
        r"C:\other\vpnui.exe",
        r"C:\Program Files (x86)\Cisco\Cisco Secure Client\UI\..\UI\csc_ui.exe",
        r"C:\Program Files (x86)\Cisco\Cisco Secure Client\UI\vpnagent.exe",
        r"C:\Program Files (x86)\Cisco\Cisco Secure Client\UI\csc_ui.exe:stream",
    ] {
        assert!(!approved_path(path, root));
    }
}
#[test]
fn signer_is_exact_ordinal_and_requires_valid_signature() {
    assert!(signer_accepted(true, Some(REQUIRED_SIGNER)));
    assert!(!signer_accepted(false, Some(REQUIRED_SIGNER)));
    for name in [
        None,
        Some("Cisco Systems, Inc"),
        Some("cisco systems, inc."),
        Some("Cisco Systems, Inc. "),
        Some("Microsoft Corporation"),
    ] {
        assert!(!signer_accepted(true, name));
    }
}
#[test]
fn cisco_helpers_are_identified_but_never_gui_approved() {
    for name in [
        "vpnui.exe",
        "VPnAgent.EXE",
        "csc_ui.exe",
        "ciscofoo.exe",
        "anyconnecthelper.exe",
        "csc_helper.exe",
        "dart.exe",
        "acwebhelper.exe",
        "acuninstallhost.exe",
        "acsocktun.exe",
        "aciseagent.exe",
        "uninstall.exe",
    ] {
        assert!(is_cisco_image_name(name));
    }
    assert!(!is_cisco_image_name("safe-vpnui.exe"));
    assert!(!is_cisco_image_name("exam.exe"));
}
#[test]
fn open_window_cannot_renew_and_relaunch_preserves_committed_cap() {
    let mut budget = WindowBudget::new(0);
    assert_eq!(budget.request(1000), Some(301000));
    assert_eq!(budget.request(2000), None);
    assert_eq!(budget.committed_ms(), FRONT_GRACE_MS);
    let mut relaunched = WindowBudget::new(budget.committed_ms());
    assert_eq!(relaunched.request(2000), Some(302000));
    assert_eq!(relaunched.committed_ms(), 2 * FRONT_GRACE_MS);
    budget.close(11000);
    assert_eq!(budget.used_ms(), 10000);
    assert_eq!(budget.committed_ms(), 10000);
    assert_eq!(budget.request(12000), Some(312000));
    assert!(budget.is_open(311999));
    assert!(!budget.is_open(312000));
}
#[test]
fn budget_clamps_persisted_values_and_refuses_clock_overflow() {
    assert_eq!(WindowBudget::new(u64::MAX).request(0), None);
    let mut budget = WindowBudget::new(TOTAL_CAP_MS - 10);
    assert_eq!(budget.request(100), Some(110));
    assert!(!budget.is_open(110));
    assert_eq!(budget.request(111), None);
    let mut budget = WindowBudget::default();
    assert_eq!(budget.request(u64::MAX), None);
    assert_eq!(budget.committed_ms(), 0);
}
#[test]
fn retry_and_prompt_match_genuine_network_failure_rules() {
    let mut retry = LoadRetry::default();
    assert!(!retry.should_prompt(true, false, false));
    assert_eq!(retry.failed(), 2);
    assert_eq!(retry.failed(), 4);
    assert!(!retry.should_prompt(false, false, false));
    assert!(!retry.should_prompt(true, true, false));
    assert!(!retry.should_prompt(true, false, true));
    assert!(retry.should_prompt(true, false, false));
    assert!(!retry.should_prompt(true, false, false));
    assert_eq!(retry.failed(), 8);
    assert_eq!(retry.failed(), 15);
    assert_eq!(retry.failed(), 30);
    assert_eq!(retry.failed(), 30);
    retry.clear();
    assert_eq!(retry.failed(), 2);
    assert!(!retry.should_prompt(true, false, false));
}
#[test]
fn connectivity_only_emits_available_edges() {
    let mut edge = NetworkEdge::default();
    assert!(edge.update(true));
    assert!(!edge.update(true));
    assert!(!edge.update(false));
    assert!(!edge.update(false));
    assert!(edge.update(true));
}
