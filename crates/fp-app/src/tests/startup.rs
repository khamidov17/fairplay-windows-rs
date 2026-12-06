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
    fn begin_rollback(&self) -> Result<(), String> {
        self.calls.lock().unwrap().rollbacks += 1;
        Ok(())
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
    assert_eq!(rig.lock.count("recover_on_start"), 0);
}

#[test]
fn the_first_start_confirms_after_the_first_screen_stays_up() {
    let layout = temp_layout();
    let (mut rig, _) = rig_with_update(&layout, None);
    write_journal(&layout, State::Swapped, 0, now_secs(&rig));
    rig.app.start();
    rig.pump();
    rig.send(Event::ViewReady { view: 1 });
    rig.advance(Duration::from_secs(1), 2);
    assert_eq!(Journal::read(&layout).unwrap().state, State::Swapped);
    rig.advance(Duration::from_secs(1), 3);
    assert_eq!(Journal::read(&layout).unwrap().state, State::Confirmed);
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
    rig.send(Event::ViewReady { view: 2 });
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
