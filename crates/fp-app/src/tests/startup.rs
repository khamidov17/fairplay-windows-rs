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
    downloads: Vec<String>,
    fail_check: bool,
    fail_download: bool,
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
    manual: Option<crate::ports::UpdateCheck>,
}

impl UpdateHost for FakeUpdate {
    fn refresh_registration(&self) -> Result<(), String> {
        Ok(())
    }

    fn layout(&self) -> Layout {
        self.layout.clone()
    }
    fn check(
        &self,
        context: UpdateContext,
        _: &(dyn Fn() -> bool + Sync),
    ) -> Result<crate::ports::UpdateCheck, String> {
        self.calls.lock().unwrap().staged.push(context);
        if self.calls.lock().unwrap().fail_check {
            return Err("metadata failed".into());
        }
        if let Some(manual) = self.manual.clone() {
            return Ok(manual);
        }
        Ok(self.available.clone().map_or(
            crate::ports::UpdateCheck::NoUpdate("up to date".into()),
            |version| {
                crate::ports::UpdateCheck::Available(fp_update::check::Found {
                    file_name: fp_core::update::full_package_name(&version),
                    package_url: url::Url::parse(&format!(
                        "https://exam.test/app/windows/FairPlay.Exam-{version}-full.nupkg"
                    ))
                    .unwrap(),
                    version,
                    size: 100,
                    sha256: "ab".repeat(32),
                    mandatory: false,
                    satisfies_minimum: true,
                })
            },
        ))
    }
    fn stage(
        &self,
        found: &fp_update::check::Found,
        context: UpdateContext,
        keep_going: &(dyn Fn() -> bool + Sync),
        progress: &(dyn Fn(u64, u64) + Sync),
    ) -> Result<String, String> {
        if !keep_going() || context.may_install().is_err() {
            return Err("cancelled".into());
        }
        self.calls
            .lock()
            .unwrap()
            .downloads
            .push(found.version.clone());
        if self.calls.lock().unwrap().fail_download {
            return Err("download failed".into());
        }
        progress(50, 100);
        progress(100, 100);
        Ok(found.version.clone())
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
        manual: None,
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
fn first_start_defers_all_update_work_until_health_confirmation() {
    let layout = temp_layout();
    let (mut rig, calls) = rig_with_update(&layout, Some("9.0.0"));
    write_journal(&layout, State::Swapped, 0, now_secs(&rig));
    std::fs::create_dir_all(layout.previous()).unwrap();
    std::fs::write(layout.previous().join("rollback-evidence"), b"previous").unwrap();
    rig.app.start();
    rig.pump();
    rig.app.update_check();
    rig.app.update_install_now();
    rig.app.update_install_from_page();
    rig.pump();
    rig.advance(Duration::from_secs(31), 1);
    assert!(calls.lock().unwrap().staged.is_empty());
    assert!(calls.lock().unwrap().downloads.is_empty());
    assert!(calls.lock().unwrap().applied.is_empty());
    assert_eq!(Journal::read(&layout).unwrap().state, State::Swapped);
    assert_eq!(
        std::fs::read(layout.previous().join("rollback-evidence")).unwrap(),
        b"previous"
    );
    rig.send(Event::StartPageReady);
    rig.advance(Duration::from_secs(1), 3);
    assert_eq!(Journal::read(&layout).unwrap().state, State::Confirmed);
    assert!(calls.lock().unwrap().staged.is_empty());
    rig.advance(Duration::from_secs(31), 1);
    assert_eq!(calls.lock().unwrap().staged.len(), 1);
    assert!(calls.lock().unwrap().downloads.is_empty());
    rig.answer("now");
    assert_eq!(calls.lock().unwrap().downloads, ["9.0.0"]);
    assert_eq!(calls.lock().unwrap().applied, ["9.0.0"]);
}

#[test]
fn failed_first_start_keeps_new_update_work_blocked() {
    let layout = temp_layout();
    let (mut rig, calls) = rig_with_update(&layout, Some("9.0.0"));
    write_journal(&layout, State::Swapped, 0, now_secs(&rig));
    rig.app.start();
    rig.pump();
    rig.send(Event::StartPageReady);
    rig.send(Event::ProcessFailed {
        view: 1,
        kind: ProcessFailure::Crashed,
    });
    rig.advance(Duration::from_secs(31), 1);
    rig.app.update_check();
    rig.app.update_install_now();
    rig.app.update_install_from_page();
    rig.pump();
    assert!(calls.lock().unwrap().staged.is_empty());
    assert!(calls.lock().unwrap().downloads.is_empty());
    assert!(calls.lock().unwrap().applied.is_empty());
    assert_eq!(Journal::read(&layout).unwrap().state, State::Swapped);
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
    for state in [State::Staged, State::Swapping] {
        let layout = temp_layout();
        let (mut rig, calls) = rig_with_update(&layout, None);
        write_journal(&layout, state, 0, now_secs(&rig));
        rig.app.start();
        rig.pump();
        assert_eq!(rig.lock.count("recover_on_start"), 0);
        assert_eq!(calls.lock().unwrap().recoveries, 0);
        assert!(rig.saw(|c| matches!(c, UiCommand::Notice { .. })));
        assert!(!rig.saw(|c| matches!(c, UiCommand::ShowStart { .. } | UiCommand::Quit { .. })));
        write_journal(&layout, State::Confirmed, 0, now_secs(&rig));
        rig.advance(Duration::from_secs(6), 1);
        assert_eq!(rig.lock.count("recover_on_start"), 1);
    }
}

#[test]
fn a_staged_update_is_applied_after_the_student_agrees() {
    let layout = temp_layout();
    let (mut rig, calls) = rig_with_update(&layout, Some("0.9.1"));
    rig.app.start();
    rig.pump();
    rig.advance(Duration::from_secs(24 * 3600), 1);
    assert_eq!(calls.lock().unwrap().staged.len(), 1);
    assert!(calls.lock().unwrap().downloads.is_empty());
    rig.answer("now");
    assert_eq!(calls.lock().unwrap().downloads, ["0.9.1"]);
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
fn abandoned_staging_requires_recovery_and_retries_a_failed_helper() {
    let layout = temp_layout();
    let (mut rig, calls) = rig_with_update(&layout, Some("9.0.0"));
    write_journal(&layout, State::Staged, 0, 0);
    calls.lock().unwrap().refuse_recovery = true;
    rig.app.start();
    rig.pump();
    assert_eq!(rig.lock.count("recover_on_start"), 1);
    assert_eq!(calls.lock().unwrap().recoveries, 1);
    assert!(!rig.app.update_exam_allowed());
    rig.app.update_check();
    rig.app.update_install_now();
    rig.app.update_install_from_page();
    rig.pump();
    assert!(calls.lock().unwrap().staged.is_empty());
    assert!(calls.lock().unwrap().downloads.is_empty());
    assert!(calls.lock().unwrap().applied.is_empty());
    assert_eq!(Journal::read(&layout).unwrap().state, State::Staged);
    assert!(!rig.saw(|command| matches!(command, UiCommand::Quit { .. })));
    calls.lock().unwrap().refuse_recovery = false;
    rig.advance(Duration::from_secs(6), 1);
    assert_eq!(calls.lock().unwrap().recoveries, 2);
    assert_eq!(calls.lock().unwrap().rollbacks, 0);
    assert_eq!(rig.lock.count("recover_on_start"), 1);
    assert!(rig.saw(|command| matches!(command, UiCommand::Quit { code: 0 })));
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

#[test]
fn interrupted_setup_requires_installer_without_running_update_helpers() {
    let layout = temp_layout();
    std::fs::write(layout.root().join("setup-transaction.json"), b"corrupt").unwrap();
    let (mut rig, calls) = rig_with_update(&layout, Some("9.0.0"));
    rig.app.start();
    rig.pump();
    assert_eq!(rig.lock.count("recover_on_start"), 1);
    assert!(!rig.app.update_exam_allowed());
    assert!(
        rig.dialogs
            .iter()
            .any(|(_, spec)| spec.title == "Finish repairing FairPlay")
    );
    assert!(!rig.saw(|command| matches!(command, UiCommand::Quit { .. })));
    rig.answer("ok");
    assert!(rig.saw(|command| matches!(command, UiCommand::Quit { code: 0 })));
    let calls = calls.lock().unwrap();
    assert_eq!(calls.rollbacks, 0);
    assert_eq!(calls.recoveries, 0);
    assert!(calls.staged.is_empty());
    assert_eq!(
        std::fs::read(layout.root().join("setup-transaction.json")).unwrap(),
        b"corrupt"
    );
}

#[test]
fn interrupted_setup_resumes_saved_exam_before_requesting_installer_repair() {
    let layout = temp_layout();
    std::fs::write(layout.root().join("setup-transaction.json"), b"corrupt").unwrap();
    let (mut rig, calls) = rig_with_update(&layout, None);
    rig.stores.0.lock().unwrap().native =
        Some(fp_core::native_lock::NativeLockState::new("ABCD2345".into(), 1).unwrap());
    rig.net.set_offline(true);
    rig.app.start();
    rig.pump();
    assert_eq!(
        rig.app.lock_owner(),
        Some(crate::lockctl::LockOwner::Native)
    );
    assert!(
        !rig.dialogs
            .iter()
            .any(|(_, spec)| spec.title == "Finish repairing FairPlay")
    );
    assert!(!rig.app.update_exam_allowed());
    assert!(rig.app.oj_release("test signed native release"));
    rig.advance(Duration::from_secs(6), 1);
    assert!(
        rig.dialogs
            .iter()
            .any(|(_, spec)| spec.title == "Finish repairing FairPlay")
    );
    assert_eq!(calls.lock().unwrap().recoveries, 0);
    assert_eq!(calls.lock().unwrap().rollbacks, 0);
}

#[test]
fn bound_unlocked_attempt_blocks_update_check() {
    let layout = temp_layout();
    let (mut rig, calls) = rig_with_update(&layout, Some("0.9.1"));
    rig.app.start();
    rig.pump();
    rig.app
        .srv
        .session
        .binding
        .set_exam(Some("attempt-1"), Some("token"), Some("session-123"));
    assert!(rig.app.srv.session.exam_bound());
    rig.advance(Duration::from_secs(24 * 3600), 1);
    assert!(calls.lock().unwrap().staged.is_empty());
    assert!(rig.dialogs.is_empty());
}

#[test]
fn manual_update_offer_requires_trusted_url_and_rechecks_exam_state_before_opening() {
    for (url, lock_after, expected) in [
        ("https://exam.test/app/setup.exe", false, true),
        ("https://exam.test/app/setup.exe", true, false),
        ("https://foreign.test/setup.exe", false, false),
    ] {
        let layout = temp_layout();
        let (mut rig, calls) = rig_with_update(&layout, None);
        rig.app.p.update = Some(Arc::new(FakeUpdate {
            layout: layout.clone(),
            calls,
            available: None,
            manual: Some(crate::ports::UpdateCheck::Manual {
                version: "0.9.1".into(),
                url: url.into(),
                sha256: Some("a".repeat(64)),
            }),
        }));
        rig.app.start();
        rig.pump();
        rig.advance(Duration::from_secs(24 * 3600), 1);
        if url.contains("foreign") {
            assert!(rig.dialogs.is_empty());
            continue;
        }
        assert_eq!(
            rig.dialogs.front().unwrap().1.title,
            "Installer update available"
        );
        assert!(
            rig.dialogs
                .front()
                .unwrap()
                .1
                .body
                .contains("Published installer SHA-256")
        );
        if lock_after {
            rig.lock.0.lock().unwrap().locked = true;
        }
        rig.answer("download");
        assert_eq!(
            rig.saw(|c| matches!(c,UiCommand::OpenSystemUrl{url:opened} if opened==url)),
            expected
        );
        assert!(!rig.saw(|c| matches!(c, UiCommand::Quit { .. })));
    }
}

fn update_page(rig: &mut Rig) -> ViewId {
    let view = rig.app.server_view();
    rig.pump();
    rig.send(Event::ViewReady { view });
    rig.send(Event::SourceChanged {
        view,
        url: format!("{}/student", crate::testkit::SERVER),
    });
    rig.send(Event::PageMessage {
        view,
        source: format!("{}/student", crate::testkit::SERVER),
        json: r#"{"action":"hello"}"#.into(),
    });
    rig.take();
    view
}

fn request_update(rig: &mut Rig, view: ViewId) {
    rig.app.handle(Event::PageMessage {
        view,
        source: format!("{}/student", crate::testkit::SERVER),
        json: r#"{"action":"installUpdate"}"#.into(),
    });
}

fn update_message(rig: &Rig, kind: &str, value: &str) -> bool {
    rig.saw(|command| matches!(command, UiCommand::RunScript {script, ..} if script.contains(&format!("\"type\":\"{kind}\"")) && script.contains(value)))
}

#[test]
fn page_update_downloads_once_reports_progress_and_applies_after_fresh_check() {
    let layout = temp_layout();
    let (mut rig, calls) = rig_with_update(&layout, Some("9.0.0"));
    let view = update_page(&mut rig);
    request_update(&mut rig, view);
    request_update(&mut rig, view);
    rig.pump();
    assert_eq!(calls.lock().unwrap().staged.len(), 1);
    assert_eq!(calls.lock().unwrap().applied, ["9.0.0"]);
    assert!(update_message(&rig, "updateProgress", "downloading"));
    assert!(update_message(
        &rig,
        "state",
        "\"update\":{\"version\":\"9.0.0\"}"
    ));
    assert!(rig.saw(|command| matches!(command, UiCommand::Quit { code: 76 })));
}

#[test]
fn page_update_refusal_and_no_candidate_use_source_failure_contract() {
    let mut rig = Rig::new();
    let view = update_page(&mut rig);
    request_update(&mut rig, view);
    rig.pump();
    assert!(update_message(&rig, "updateFailed", "not_installed"));
    let layout = temp_layout();
    let (mut rig, calls) = rig_with_update(&layout, None);
    let view = update_page(&mut rig);
    rig.lock.0.lock().unwrap().locked = true;
    request_update(&mut rig, view);
    rig.pump();
    assert!(update_message(&rig, "updateFailed", "locked"));
    assert!(calls.lock().unwrap().staged.is_empty());
    rig.lock.0.lock().unwrap().locked = false;
    rig.take();
    request_update(&mut rig, view);
    rig.pump();
    assert!(update_message(&rig, "updateFailed", "no_update"));
    assert!(calls.lock().unwrap().applied.is_empty());
}

#[test]
fn page_update_rechecks_late_lock_and_rejects_foreign_page_requests() {
    let layout = temp_layout();
    let (mut rig, calls) = rig_with_update(&layout, Some("9.0.0"));
    let view = update_page(&mut rig);
    rig.send(Event::PageMessage {
        view,
        source: "https://foreign.test/".into(),
        json: r#"{"action":"installUpdate"}"#.into(),
    });
    assert!(calls.lock().unwrap().staged.is_empty());
    request_update(&mut rig, view);
    rig.lock.0.lock().unwrap().locked = true;
    rig.pump();
    assert!(update_message(&rig, "updateFailed", "locked"));
    assert!(calls.lock().unwrap().applied.is_empty());
    assert!(!rig.saw(|command| matches!(command, UiCommand::Quit { .. })));
}

#[test]
fn page_update_cannot_apply_after_requested_view_disappears_or_terminal_shutdown() {
    for shutdown in [false, true] {
        let layout = temp_layout();
        let (mut rig, calls) = rig_with_update(&layout, Some("9.0.0"));
        let view = update_page(&mut rig);
        request_update(&mut rig, view);
        if shutdown {
            rig.app.quit(0);
        } else {
            rig.app.server_go_home();
        }
        rig.pump();
        assert!(calls.lock().unwrap().applied.is_empty());
        assert!(!rig.saw(|command| matches!(command, UiCommand::Quit { code: 76 })));
    }
}

#[test]
fn update_download_has_owned_progress_and_cancellation_never_applies() {
    let layout = temp_layout();
    let (mut rig, calls) = rig_with_update(&layout, Some("9.0.0"));
    let view = update_page(&mut rig);
    request_update(&mut rig, view);
    let check = rig.app.take_jobs().pop().unwrap();
    rig.app.job_done(check.run());
    let stage = rig.app.take_jobs().pop().unwrap();
    rig.pump();
    assert!(calls.lock().unwrap().downloads.is_empty());
    assert!(rig.saw(|command| matches!(command, UiCommand::ShowDialog { spec, .. } if spec.kind == DialogKind::UpdateDownload && spec.buttons.iter().any(|button| button.id == "cancel"))));
    assert!(rig.saw(|command| matches!(
        command,
        UiCommand::UpdateDownloadProgress {
            downloaded: 0,
            total: 100,
            ..
        }
    )));
    rig.answer("cancel");
    rig.app.job_done(stage.run());
    rig.pump();
    assert!(calls.lock().unwrap().downloads.is_empty());
    assert!(calls.lock().unwrap().applied.is_empty());
    assert!(update_message(&rig, "updateFailed", "failed"));
    assert!(!rig.saw(|command| matches!(command, UiCommand::Quit { .. })));
}

#[test]
fn verified_download_reports_progress_then_rechecks_lock_before_applying() {
    let layout = temp_layout();
    let (mut rig, calls) = rig_with_update(&layout, Some("9.0.0"));
    let view = update_page(&mut rig);
    request_update(&mut rig, view);
    let check = rig.app.take_jobs().pop().unwrap();
    rig.app.job_done(check.run());
    let stage = rig.app.take_jobs().pop().unwrap();
    rig.pump();
    let completed = stage.run();
    rig.send(Event::Tick);
    assert!(rig.saw(|command| matches!(
        command,
        UiCommand::UpdateDownloadProgress {
            downloaded: 100,
            total: 100,
            ..
        }
    )));
    assert!(calls.lock().unwrap().applied.is_empty());
    rig.lock.0.lock().unwrap().locked = true;
    rig.send(Event::Tick);
    rig.app.job_done(completed);
    rig.pump();
    assert!(calls.lock().unwrap().applied.is_empty());
    assert!(update_message(&rig, "updateFailed", "locked"));
    assert!(rig.dialogs.is_empty());
}

#[test]
fn native_update_consent_joins_existing_metadata_check_before_downloading() {
    let layout = temp_layout();
    let (mut rig, calls) = rig_with_update(&layout, Some("9.0.0"));
    rig.app.update_check();
    rig.app.update_install_now();
    assert!(calls.lock().unwrap().downloads.is_empty());
    rig.pump();
    assert_eq!(calls.lock().unwrap().staged.len(), 1);
    assert_eq!(calls.lock().unwrap().downloads, ["9.0.0"]);
    assert_eq!(calls.lock().unwrap().applied, ["9.0.0"]);
}

#[test]
fn page_update_does_not_apply_when_page_disappears_after_metadata_check() {
    let layout = temp_layout();
    let (mut rig, calls) = rig_with_update(&layout, Some("9.0.0"));
    let view = update_page(&mut rig);
    request_update(&mut rig, view);
    let check = rig.app.take_jobs().pop().unwrap();
    rig.app.job_done(check.run());
    let stage = rig.app.take_jobs().pop().unwrap();
    rig.pump();
    let completed = stage.run();
    rig.app.server_go_home();
    rig.app.job_done(completed);
    rig.pump();
    assert!(calls.lock().unwrap().applied.is_empty());
    assert!(!rig.saw(|command| matches!(command, UiCommand::Quit { code: 76 })));
}

#[test]
fn page_update_distinguishes_failed_metadata_from_failed_download() {
    for download_failure in [false, true] {
        let layout = temp_layout();
        let (mut rig, calls) = rig_with_update(&layout, Some("9.0.0"));
        calls.lock().unwrap().fail_check = !download_failure;
        calls.lock().unwrap().fail_download = download_failure;
        let view = update_page(&mut rig);
        request_update(&mut rig, view);
        rig.pump();
        assert!(update_message(
            &rig,
            "updateFailed",
            if download_failure {
                "\"reason\":\"failed\""
            } else {
                "no_update"
            }
        ));
        assert!(calls.lock().unwrap().applied.is_empty());
    }
}
