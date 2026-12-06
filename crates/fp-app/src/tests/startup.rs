use crate::api::*;
use crate::config::{APP_VERSION, AppConfig};
use crate::ports::UpdateHost;
use crate::startup::EXIT_NOT_CONFIGURED;
use crate::testkit::Rig;
use fp_core::update::UpdateContext;
use fp_update::apply::{Journal, State};
use fp_update::paths::{KnownFolders, Layout};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn temp_layout() -> Layout {
    let base = std::env::temp_dir().join(format!(
        "fp-app-startup-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&base);
    let folders = KnownFolders {
        local_app_data: base.join("local"),
        start_menu_programs: base.join("menu"),
        desktop: base.join("desktop"),
    };
    let layout = Layout::new(folders);
    std::fs::create_dir_all(layout.current()).unwrap();
    std::fs::write(layout.main_exe(), b"x").unwrap();
    std::fs::write(layout.current().join(fp_update::paths::WATCHDOG_EXE), b"x").unwrap();
    layout
}

fn write_journal(layout: &Layout, state: State, starts: u32, updated: u64) {
    Journal {
        state,
        from: "0.8.9".into(),
        to: APP_VERSION.into(),
        starts,
        updated,
        reason: None,
    }
    .write(layout)
    .unwrap();
}

#[derive(Default)]
struct Calls {
    staged: Vec<UpdateContext>,
    applied: Vec<String>,
    rollbacks: usize,
    refuse_rollback: bool,
    recoveries: usize,
    refuse_recovery: bool,
}

struct FakeUpdate {
    layout: Layout,
    calls: Arc<Mutex<Calls>>,
    available: Option<String>,
}

impl UpdateHost for FakeUpdate {
    fn layout(&self) -> Layout {
        self.layout.clone()
    }
    fn check_and_stage(
        &self,
        context: UpdateContext,
        _: &(dyn Fn() -> bool + Sync),
    ) -> Result<Option<String>, String> {
        self.calls.lock().unwrap().staged.push(context);
        Ok(self.available.clone())
    }
    fn begin_apply(&self, version: &str, context: UpdateContext) -> Result<(), String> {
        context.may_install().map_err(|_| "locked".to_string())?;
        self.calls.lock().unwrap().applied.push(version.into());
        Ok(())
    }
    fn begin_recovery(&self) -> Result<(), String> {
        let mut calls = self.calls.lock().unwrap();
        calls.recoveries += 1;
        if calls.refuse_recovery {
            Err("helper unavailable".into())
        } else {
            Ok(())
        }
    }
    fn begin_rollback(&self) -> Result<(), String> {
        let mut calls = self.calls.lock().unwrap();
        calls.rollbacks += 1;
        if calls.refuse_rollback {
            Err("helper unavailable".into())
        } else {
            Ok(())
        }
    }
}

fn rig_with_update(layout: &Layout, available: Option<&str>) -> (Rig, Arc<Mutex<Calls>>) {
    let mut rig = Rig::new();
    let calls = Arc::new(Mutex::new(Calls::default()));
    rig.app.p.update = Some(Arc::new(FakeUpdate {
        layout: layout.clone(),
        calls: calls.clone(),
        available: available.map(Into::into),
    }));
    (rig, calls)
}

fn now_secs(rig: &Rig) -> u64 {
    use crate::ports::Clock;
    (rig.clock.wall_ms() / 1000) as u64
}

#[test]
fn recovery_runs_first_and_nothing_locks_at_start() {
    let mut rig = Rig::new();
    rig.app.start();
    rig.pump();
    let calls = rig.lock.calls();
    assert_eq!(calls.first().map(String::as_str), Some("recover_on_start"));
    assert!(!calls.iter().any(|c| c.starts_with("lock")));
    assert_eq!(rig.helper.0.lock().unwrap().started, 0);
}

#[test]
fn incomplete_recovery_blocks_entry_and_health_until_a_clean_retry() {
    let layout = temp_layout();
    let (mut rig, _) = rig_with_update(&layout, None);
    write_journal(&layout, State::Swapped, 0, now_secs(&rig));
    rig.lock.0.lock().unwrap().restore_pending = true;
    rig.app.start();
    rig.pump();
    rig.send(Event::StartPageReady);
    rig.advance(Duration::from_secs(6), 1);
    assert_eq!(rig.lock.count("recover_on_start"), 2);
    assert!(!rig.saw(|command| matches!(
        command,
        UiCommand::ShowStart { .. } | UiCommand::OpenView { .. }
    )));
    assert_eq!(Journal::read(&layout).unwrap().state, State::Swapped);
    rig.lock.0.lock().unwrap().restore_pending = false;
    rig.advance(Duration::from_secs(6), 1);
    assert!(rig.saw(|command| matches!(command, UiCommand::ShowStart { .. })));
    assert_eq!(Journal::read(&layout).unwrap().state, State::Swapped);
    rig.advance(Duration::from_secs(2), 1);
    assert_eq!(Journal::read(&layout).unwrap().state, State::Swapped);
    rig.advance(Duration::from_secs(2), 1);
    assert_eq!(Journal::read(&layout).unwrap().state, State::Confirmed);
}

#[test]
fn start_runs_once() {
    let mut rig = Rig::new();
    rig.app.start();
    rig.app.start();
    rig.pump();
    assert_eq!(rig.lock.count("recover_on_start"), 1);
}

#[test]
fn a_development_configuration_in_a_release_build_refuses_to_run() {
    let mut rig = Rig::new();
    rig.app.cfg = Arc::new(AppConfig::development(|_| None).unwrap());
    rig.app.start();
    rig.pump();
    assert_eq!(rig.lock.count("recover_on_start"), 0);
    rig.answer("ok");
    assert!(rig.saw(|c| matches!(c, UiCommand::Quit { code } if *code == EXIT_NOT_CONFIGURED)));
}

#[test]
fn a_failed_new_version_rolls_back_and_quits() {
    let layout = temp_layout();
    let (mut rig, calls) = rig_with_update(&layout, None);
    write_journal(&layout, State::Swapped, 2, now_secs(&rig));
    rig.app.start();
    rig.pump();
    assert_eq!(calls.lock().unwrap().rollbacks, 1);
    assert!(rig.saw(|c| matches!(c, UiCommand::Quit { code: 0 })));
    assert_eq!(rig.lock.count("recover_on_start"), 1);
}

#[test]
fn a_failed_rollback_never_enters_the_app_and_retries() {
    let layout = temp_layout();
    let (mut rig, calls) = rig_with_update(&layout, None);
    calls.lock().unwrap().refuse_rollback = true;
    write_journal(&layout, State::Swapped, 2, now_secs(&rig));
    rig.app.start();
    rig.pump();
    assert_eq!(calls.lock().unwrap().rollbacks, 1);
    assert_eq!(rig.lock.count("recover_on_start"), 1);
    assert!(!rig.saw(|c| matches!(c, UiCommand::OpenView { .. } | UiCommand::Quit { .. })));
    rig.advance(Duration::from_secs(6), 1);
    assert_eq!(calls.lock().unwrap().rollbacks, 2);
    assert_eq!(rig.lock.count("recover_on_start"), 1);
    calls.lock().unwrap().refuse_rollback = false;
    rig.advance(Duration::from_secs(6), 1);
    assert!(rig.saw(|c| matches!(c, UiCommand::Quit { code: 0 })));
    assert_eq!(rig.lock.count("recover_on_start"), 1);
}

#[test]
fn a_browser_crash_before_health_confirmation_preserves_rollback() {
    let layout = temp_layout();
    let (mut rig, _) = rig_with_update(&layout, None);
    write_journal(&layout, State::Swapped, 0, now_secs(&rig));
    rig.app.start();
    rig.pump();
    rig.send(Event::StartPageReady);
    rig.send(Event::ProcessFailed {
        view: 1,
        kind: ProcessFailure::Crashed,
    });
    rig.advance(Duration::from_secs(1), 10);
    assert_eq!(Journal::read(&layout).unwrap().state, State::Swapped);
    assert!(!layout.health_file().exists());
}

#[test]
fn the_first_start_confirms_after_the_first_screen_stays_up() {
    let layout = temp_layout();
    let (mut rig, _) = rig_with_update(&layout, None);
    write_journal(&layout, State::Swapped, 0, now_secs(&rig));
    rig.app.start();
    rig.pump();
    rig.send(Event::StartPageReady);
    rig.advance(Duration::from_secs(1), 2);
    assert_eq!(Journal::read(&layout).unwrap().state, State::Swapped);
    rig.advance(Duration::from_secs(1), 3);
    assert_eq!(Journal::read(&layout).unwrap().state, State::Confirmed);
}

#[test]
fn creating_a_controller_without_loading_a_screen_never_confirms_health() {
    let layout = temp_layout();
    let (mut rig, _) = rig_with_update(&layout, None);
    write_journal(&layout, State::Swapped, 0, now_secs(&rig));
    rig.app.start();
    rig.pump();
    rig.send(Event::ViewReady { view: 1 });
    rig.advance(Duration::from_secs(1), 10);
    assert_eq!(Journal::read(&layout).unwrap().state, State::Swapped);
    assert!(!layout.health_file().exists());
}

#[test]
fn a_failed_first_screen_is_never_confirmed() {
    let layout = temp_layout();
    let (mut rig, _) = rig_with_update(&layout, None);
    write_journal(&layout, State::Swapped, 0, now_secs(&rig));
    rig.app.start();
    rig.pump();
    rig.send(Event::ViewFailed {
        view: 1,
        reason: "no webview".into(),
    });
    rig.send(Event::StartPageReady);
    rig.advance(Duration::from_secs(1), 10);
    assert_eq!(Journal::read(&layout).unwrap().state, State::Swapped);
}

#[test]
fn a_working_updater_delays_the_start_until_it_is_done() {
    let layout = temp_layout();
    let (mut rig, _) = rig_with_update(&layout, None);
    write_journal(&layout, State::Swapping, 0, now_secs(&rig));
    rig.app.start();
    rig.pump();
    assert_eq!(rig.lock.count("recover_on_start"), 0);
    assert!(rig.saw(|c| matches!(c, UiCommand::Notice { .. })));
    write_journal(&layout, State::Confirmed, 0, now_secs(&rig));
    rig.advance(Duration::from_secs(6), 1);
    assert_eq!(rig.lock.count("recover_on_start"), 1);
}

#[test]
fn a_staged_update_is_applied_after_the_student_agrees() {
    let layout = temp_layout();
    let (mut rig, calls) = rig_with_update(&layout, Some("0.9.1"));
    rig.app.start();
    rig.pump();
    rig.advance(Duration::from_secs(24 * 3600), 1);
    assert_eq!(calls.lock().unwrap().staged.len(), 1);
    rig.answer("now");
    assert_eq!(calls.lock().unwrap().applied, vec!["0.9.1".to_string()]);
    assert!(rig.saw(|c| matches!(c, UiCommand::Quit { code: 76 })));
}

#[test]
fn nothing_is_checked_while_the_pc_is_locked() {
    let layout = temp_layout();
    let (mut rig, calls) = rig_with_update(&layout, Some("0.9.1"));
    rig.app.start();
    rig.pump();
    rig.lock.0.lock().unwrap().locked = true;
    rig.advance(Duration::from_secs(24 * 3600), 1);
    assert!(calls.lock().unwrap().staged.is_empty());
    assert!(rig.dialogs.is_empty());
    assert!(!rig.saw(|c| matches!(c, UiCommand::Quit { .. })));
}

#[test]
fn a_staged_update_is_not_applied_once_a_lock_started_meanwhile() {
    let layout = temp_layout();
    let (mut rig, calls) = rig_with_update(&layout, Some("0.9.1"));
    rig.app.start();
    rig.pump();
    rig.advance(Duration::from_secs(24 * 3600), 1);
    rig.lock.0.lock().unwrap().locked = true;
    rig.answer("now");
    assert!(calls.lock().unwrap().applied.is_empty());
    assert!(!rig.saw(|c| matches!(c, UiCommand::Quit { .. })));
}

#[test]
fn rollback_waits_for_physical_recovery_and_cleans_the_managed_crash_marker() {
    let layout = temp_layout();
    let (mut rig, calls) = rig_with_update(&layout, Some("9.0.0"));
    write_journal(&layout, State::Swapped, 2, now_secs(&rig));
    rig.state.0.lock().unwrap().insert(
        "locked.marker".into(),
        br#"{"AttemptId":"old","Token":"token","Session":"old-session"}"#.to_vec(),
    );
    rig.lock.0.lock().unwrap().restore_pending = true;
    rig.app.start();
    rig.pump();
    assert_eq!(calls.lock().unwrap().rollbacks, 0);
    assert!(rig.state.0.lock().unwrap().contains_key("locked.marker"));
    assert!(!rig.app.update_exam_allowed());
    rig.app.update_check();
    rig.app.update_install_now();
    rig.pump();
    assert!(calls.lock().unwrap().staged.is_empty());
    rig.lock.0.lock().unwrap().restore_pending = false;
    rig.advance(Duration::from_secs(6), 1);
    assert_eq!(calls.lock().unwrap().rollbacks, 1);
    assert!(!rig.state.0.lock().unwrap().contains_key("locked.marker"));
    assert_eq!(rig.lock.count("recover_on_start"), 2);
}

#[test]
fn pending_rollback_resumes_native_lock_and_waits_for_authorized_release() {
    let layout = temp_layout();
    let (mut rig, calls) = rig_with_update(&layout, Some("9.0.0"));
    let state = fp_core::native_lock::NativeLockState::new("ABCD2345".into(), 1).unwrap();
    rig.stores.0.lock().unwrap().native = Some(state);
    rig.net.set_offline(true);
    write_journal(&layout, State::Swapped, 2, now_secs(&rig));
    rig.app.start();
    rig.pump();
    assert_eq!(
        rig.app.lock_owner(),
        Some(crate::lockctl::LockOwner::Native)
    );
    assert_eq!(calls.lock().unwrap().rollbacks, 0);
    rig.send(Event::StartPageReady);
    rig.advance(Duration::from_secs(6), 2);
    assert_eq!(rig.lock.count("recover_on_start"), 1);
    assert_eq!(calls.lock().unwrap().rollbacks, 0);
    assert!(rig.stores.0.lock().unwrap().native.is_some());
    assert!(!rig.app.update_exam_allowed());
    assert!(!layout.health_file().exists());
    assert_eq!(Journal::read(&layout).unwrap().state, State::Swapped);
    assert!(rig.app.oj_release("test signed native release"));
    rig.advance(Duration::from_secs(6), 1);
    assert_eq!(calls.lock().unwrap().rollbacks, 1);
    assert_eq!(rig.lock.count("recover_on_start"), 1);
    assert!(rig.stores.0.lock().unwrap().native.is_none());
    assert!(rig.saw(|c| matches!(c, UiCommand::Quit { code: 0 })));
    assert!(calls.lock().unwrap().staged.is_empty());
}

#[test]
fn unreadable_native_state_blocks_rollback_and_is_resumed_when_storage_recovers() {
    let layout = temp_layout();
    let (mut rig, calls) = rig_with_update(&layout, None);
    {
        let mut store = rig.stores.0.lock().unwrap();
        store.native =
            Some(fp_core::native_lock::NativeLockState::new("ABCD2345".into(), 1).unwrap());
        store.fail_native_read = true;
    }
    rig.net.set_offline(true);
    write_journal(&layout, State::Swapped, 2, now_secs(&rig));
    rig.app.start();
    rig.pump();
    rig.advance(Duration::from_secs(6), 1);
    assert_eq!(calls.lock().unwrap().rollbacks, 0);
    assert_eq!(rig.app.lock_owner(), None);
    rig.stores.0.lock().unwrap().fail_native_read = false;
    rig.advance(Duration::from_secs(6), 1);
    assert_eq!(calls.lock().unwrap().rollbacks, 0);
    assert_eq!(
        rig.app.lock_owner(),
        Some(crate::lockctl::LockOwner::Native)
    );
    assert_eq!(rig.lock.count("recover_on_start"), 1);
}

#[test]
fn initial_blank_document_cannot_confirm_health_but_loaded_external_screen_can() {
    let layout = temp_layout();
    let (mut rig, _) = rig_with_update(&layout, None);
    write_journal(&layout, State::Swapped, 0, now_secs(&rig));
    rig.app.start();
    let view = rig.app.server_view();
    rig.pump();
    rig.send(Event::ViewReady { view });
    rig.send(Event::NavigationCompleted {
        view,
        nav_id: 1,
        ok: true,
        url: "about:blank".into(),
        http_status: None,
    });
    rig.advance(Duration::from_secs(4), 1);
    assert_eq!(Journal::read(&layout).unwrap().state, State::Swapped);
    rig.send(Event::NavigationCompleted {
        view,
        nav_id: 2,
        ok: true,
        url: format!("{}/student", crate::testkit::SERVER),
        http_status: Some(200),
    });
    rig.advance(Duration::from_secs(4), 1);
    assert_eq!(Journal::read(&layout).unwrap().state, State::Confirmed);
}

#[test]
fn interrupted_swap_recovers_exam_state_before_deferring_to_the_recovery_helper() {
    let layout = temp_layout();
    let (mut rig, calls) = rig_with_update(&layout, Some("9.0.0"));
    write_journal(&layout, State::Swapping, 0, 0);
    rig.stores.0.lock().unwrap().native =
        Some(fp_core::native_lock::NativeLockState::new("ABCD2345".into(), 1).unwrap());
    rig.net.set_offline(true);
    rig.app.start();
    rig.pump();
    assert_eq!(
        rig.app.lock_owner(),
        Some(crate::lockctl::LockOwner::Native)
    );
    assert_eq!(calls.lock().unwrap().recoveries, 0);
    rig.send(Event::StartPageReady);
    rig.app.update_check();
    assert!(!rig.app.update_exam_allowed());
    rig.advance(Duration::from_secs(6), 2);
    assert_eq!(rig.lock.count("recover_on_start"), 1);
    assert_eq!(calls.lock().unwrap().recoveries, 0);
    assert!(calls.lock().unwrap().staged.is_empty());
    assert!(!layout.health_file().exists());
    assert!(rig.app.oj_release("test signed native release"));
    rig.advance(Duration::from_secs(6), 1);
    assert_eq!(calls.lock().unwrap().recoveries, 1);
    assert_eq!(calls.lock().unwrap().rollbacks, 0);
    assert_eq!(Journal::read(&layout).unwrap().state, State::Swapping);
    assert!(rig.saw(|c| matches!(c, UiCommand::Quit { code: 0 })));
}

#[test]
fn failed_interrupted_update_helper_retries_without_recovering_active_state_again() {
    let layout = temp_layout();
    let (mut rig, calls) = rig_with_update(&layout, None);
    calls.lock().unwrap().refuse_recovery = true;
    write_journal(&layout, State::Swapping, 0, 0);
    rig.app.start();
    rig.pump();
    assert_eq!(calls.lock().unwrap().recoveries, 1);
    assert_eq!(rig.lock.count("recover_on_start"), 1);
    assert!(!rig.saw(|c| matches!(c, UiCommand::ShowStart { .. } | UiCommand::Quit { .. })));
    rig.advance(Duration::from_secs(6), 1);
    assert_eq!(calls.lock().unwrap().recoveries, 2);
    assert_eq!(rig.lock.count("recover_on_start"), 1);
    calls.lock().unwrap().refuse_recovery = false;
    rig.advance(Duration::from_secs(6), 1);
    assert!(rig.saw(|c| matches!(c, UiCommand::Quit { code: 0 })));
}

#[test]
fn returning_home_after_native_recovery_uses_the_existing_trusted_start_page_readiness() {
    let layout = temp_layout();
    let (mut rig, _) = rig_with_update(&layout, None);
    write_journal(&layout, State::Swapped, 0, now_secs(&rig));
    rig.stores.0.lock().unwrap().native =
        Some(fp_core::native_lock::NativeLockState::new("ABCD2345".into(), 1).unwrap());
    rig.net.set_offline(true);
    rig.app.start();
    rig.pump();
    rig.send(Event::StartPageReady);
    rig.advance(Duration::from_secs(4), 1);
    assert_eq!(Journal::read(&layout).unwrap().state, State::Swapped);
    assert!(rig.app.oj_release("test signed native release"));
    rig.advance(Duration::from_secs(2), 1);
    assert_eq!(Journal::read(&layout).unwrap().state, State::Swapped);
    rig.advance(Duration::from_secs(2), 1);
    assert_eq!(Journal::read(&layout).unwrap().state, State::Confirmed);
}
