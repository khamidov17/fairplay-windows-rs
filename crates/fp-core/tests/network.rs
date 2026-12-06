use fp_core::network::{
    Adapter, MAX_ADAPTER_NAME_BYTES, MAX_ADAPTERS, NavigationPhase, NetworkChangeAction,
    NetworkChangeDebounce, NetworkSnapshot, ServerReach,
};
use std::time::{Duration, Instant};

fn adapter(name: &str, up: bool, addresses: &[&str]) -> Adapter {
    Adapter {
        name: name.into(),
        up,
        addresses: addresses.iter().map(|address| (*address).into()).collect(),
    }
}

fn snapshot(name: &str) -> NetworkSnapshot {
    NetworkSnapshot::from_adapters(&[adapter(name, true, &["10.0.0.2"])]).unwrap()
}

#[test]
fn snapshot_ignores_order_down_and_addressless_adapters_but_detects_vpn_changes() {
    let original = NetworkSnapshot::from_adapters(&[
        adapter("Wi-Fi", true, &["10.0.0.2", "fe80::1"]),
        adapter("Cisco AnyConnect", true, &["10.200.1.5"]),
        adapter("Ethernet", false, &["169.254.1.1"]),
        adapter("Empty", true, &[]),
    ])
    .unwrap();
    let reordered = NetworkSnapshot::from_adapters(&[
        adapter("Cisco AnyConnect", true, &["10.200.1.5"]),
        adapter("Wi-Fi", true, &["fe80::1", "10.0.0.2"]),
    ])
    .unwrap();
    assert_eq!(original, reordered);
    assert_ne!(original, snapshot("Wi-Fi"));
    assert_ne!(snapshot("Wi-Fi"), snapshot("wi-fi"));
}

#[test]
fn snapshots_do_not_alias_delimiter_bearing_adapter_names_or_addresses() {
    let one = NetworkSnapshot::from_adapters(&[adapter("a=x;b", true, &["y"])]).unwrap();
    let two =
        NetworkSnapshot::from_adapters(&[adapter("a", true, &["x"]), adapter("b", true, &["y"])])
            .unwrap();
    assert_ne!(one, two);
    let one = NetworkSnapshot::from_adapters(&[adapter("a", true, &["x,y"])]).unwrap();
    let two = NetworkSnapshot::from_adapters(&[adapter("a", true, &["x", "y"])]).unwrap();
    assert_ne!(one, two);
}

#[test]
fn oversized_adapter_input_is_refused_without_replacing_the_callers_snapshot() {
    let mut adapters = vec![adapter("a", false, &[])];
    adapters[0].name = "x".repeat(MAX_ADAPTER_NAME_BYTES + 1);
    assert!(NetworkSnapshot::from_adapters(&adapters).is_err());
    let adapters = vec![adapter("a", true, &["10.0.0.2"]); MAX_ADAPTERS + 1];
    assert!(NetworkSnapshot::from_adapters(&adapters).is_err());
    let mut adapters = vec![adapter("a", true, &["10.0.0.2"])];
    adapters[0].addresses = vec!["x".into(); 65];
    assert!(NetworkSnapshot::from_adapters(&adapters).is_err());
    adapters[0].addresses = vec!["x".repeat(129)];
    assert!(NetworkSnapshot::from_adapters(&adapters).is_err());
}

#[test]
fn burst_debounce_matches_baseline_and_fires_once_after_two_quiet_seconds() {
    let at = Instant::now();
    let tick = |ms| at + Duration::from_millis(ms);
    let mut state = NetworkChangeDebounce::default();
    state.note(snapshot("wifi"), tick(0));
    assert!(!state.poll(tick(100_000)));
    state.note(snapshot("wifi"), tick(5_000));
    assert!(!state.poll(tick(100_000)));
    state.note(snapshot("wifi;vpn"), tick(10_000));
    state.note(snapshot("wifi;vpn;dns"), tick(10_500));
    state.note(snapshot("wifi;vpn"), tick(11_000));
    assert!(!state.poll(tick(11_500)));
    assert!(!state.poll(tick(12_900)));
    assert!(state.poll(tick(13_100)));
    assert!(!state.poll(tick(14_000)));
    assert!(!state.poll(tick(100_000)));
    state.note(snapshot("wifi;vpn"), tick(20_000));
    assert!(!state.poll(tick(30_000)));
    state.note(snapshot("wifi"), tick(40_000));
    assert!(!state.poll(tick(41_000)));
    assert!(state.poll(tick(42_500)));
    assert!(!state.poll(tick(50_000)));
    state.note(snapshot("wifi;vpn"), tick(60_000));
    state.note(snapshot("wifi"), tick(61_000));
    assert!(!state.poll(tick(70_000)));
}

#[test]
fn repeated_pending_state_does_not_extend_debounce_and_stale_reports_cannot_revert_it() {
    let at = Instant::now();
    let mut state = NetworkChangeDebounce::default();
    state.note(snapshot("wifi"), at);
    state.note(snapshot("vpn"), at + Duration::from_secs(1));
    state.note(snapshot("vpn"), at + Duration::from_secs(2));
    state.note(snapshot("wifi"), at + Duration::from_millis(1500));
    assert!(!state.poll(at));
    assert!(state.poll(at + Duration::from_secs(3)));
    assert!(!state.poll(at + Duration::from_secs(4)));
}

#[test]
fn settled_network_change_preserves_ready_page_and_only_restarts_failed_or_loading_page() {
    assert_eq!(
        NetworkChangeAction::decide(NavigationPhase::Failed),
        NetworkChangeAction::RetryNow
    );
    assert_eq!(
        NetworkChangeAction::decide(NavigationPhase::Loading),
        NetworkChangeAction::Reload
    );
    assert_eq!(
        NetworkChangeAction::decide(NavigationPhase::Ready),
        NetworkChangeAction::None
    );
    assert_eq!(
        NetworkChangeAction::decide(NavigationPhase::Unavailable),
        NetworkChangeAction::None
    );
}

#[test]
fn reachability_has_thirty_second_boundary_no_wall_clock_and_ignores_stale_delivery() {
    let at = Instant::now();
    let mut reach = ServerReach::default();
    assert!(!reach.recently(at));
    reach.note(at + Duration::from_secs(10));
    reach.note(at);
    assert!(!reach.recently(at + Duration::from_secs(9)));
    assert!(reach.recently(at + Duration::from_secs(39)));
    assert!(reach.recently(at + Duration::from_secs(40)));
    assert!(!reach.recently(at + Duration::from_millis(40_001)));
    reach.reset();
    assert!(!reach.recently(at + Duration::from_secs(40)));
}
