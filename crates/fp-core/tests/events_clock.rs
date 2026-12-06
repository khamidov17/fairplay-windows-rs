use fp_core::{clock::ServerClock, events::*};
use std::time::{Duration, Instant, SystemTime};

#[test]
fn events_never_move_to_a_later_exam() {
    assert_eq!(route(Some("A"), 1, Some("B"), 2), Route::Server);
    assert_eq!(route(Some("A"), 1, None, 2), Route::Server);
    assert_eq!(route(Some("A"), 1, Some("A"), 2), Route::Page);
    assert_eq!(route(None, 1, Some("B"), 2), Route::Drop);
    assert_eq!(route(None, 1, Some("A"), 1), Route::Page);
    assert_eq!(route(Some(""), 1, Some("A"), 1), Route::Page);
    assert!(keep(Some("A"), false));
    assert!(keep(None, true));
    assert!(!keep(None, false));
    assert!(!keep(Some(""), false));
    assert!(page_forwards_without_asking("/student/EXTERNAL/a"));
    assert!(page_forwards_without_asking("/student/external-done/a"));
    assert!(!page_forwards_without_asking("/student/external/"));
    assert!(!page_forwards_without_asking("/student/exam/a"));
}

#[test]
fn canceled_or_superseded_navigation_restores_only_the_surviving_document() {
    let mut page = PageReadiness::default();
    page.set_ready(true);
    page.navigation_starting(1);
    page.navigation_starting(2);
    page.navigation_completed(1);
    assert!(!page.ready());
    page.navigation_completed(2);
    assert!(page.ready());
    page.navigation_starting(3);
    page.content_loading();
    page.navigation_completed(3);
    assert!(!page.ready());
    page.set_ready(true);
    page.navigation_starting(4);
    page.navigation_starting(4);
    page.navigation_completed(4);
    assert!(page.ready());
}

#[test]
fn server_clock_ignores_wall_clock_changes_and_reports_untrusted_fallback() {
    let mut clock = ServerClock::default();
    let server = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    let local = server + Duration::from_secs(86_400);
    let tick = Instant::now();
    assert_eq!(clock.estimate(local, tick).unwrap().now, local);
    assert!(!clock.estimate(local, tick).unwrap().from_server);
    clock.observe(server, local, tick);
    assert!(clock.clock_wrong());
    assert_eq!(clock.skew_millis(), Some(-86_400_000));
    let estimate = clock
        .estimate(
            local - Duration::from_secs(32_400),
            tick + Duration::from_secs(30),
        )
        .unwrap();
    assert!(estimate.from_server);
    assert_eq!(estimate.now, server + Duration::from_secs(30));
    assert!(
        clock
            .estimate(local, tick - Duration::from_secs(1))
            .is_none()
    );
    clock.observe(server, server + Duration::from_secs(120), tick);
    assert!(!clock.clock_wrong());
}

#[test]
fn delayed_response_delivery_cannot_replace_a_newer_clock_observation() {
    let tick = std::time::Instant::now();
    let server = std::time::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    let mut clock = ServerClock::default();
    clock.observe(
        server + Duration::from_secs(10),
        server + Duration::from_secs(10),
        tick + Duration::from_secs(10),
    );
    clock.observe(server - Duration::from_secs(300), server, tick);
    let estimate = clock
        .estimate(server, tick + Duration::from_secs(20))
        .unwrap();
    assert_eq!(estimate.now, server + Duration::from_secs(20));
    assert_eq!(clock.skew_millis(), Some(0));
    assert!(!clock.clock_wrong());
}
