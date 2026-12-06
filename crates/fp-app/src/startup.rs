//! Startup sequence and the background updater.
//!
//! Order of `App::start`:
//! 1. a release build that is not a release configuration refuses to run;
//! 2. the device identity is checked (no hardware key raises `device_key_unavailable`);
//! 3. `fp_update::apply::startup_check`: busy updater waits, a failed new version rolls back, the first
//!    start of a new version is confirmed healthy after its first screen is up;
//! 4. `Lockdown::recover_on_start` BEFORE anything can lock;
//! 5. crash relock: a saved native lock, then a managed lock marker;
//! 6. pending offline-leave replay, generic leave recovery, kept site view sweep;
//! 7. the start page (unless a lock was resumed);
//! 8. the first background update check, spread over the room.
//!
//! The helper (watchdog) is started by the lock controller when a lock begins, never here.

use crate::api::*;
use crate::app::{App, button};
use crate::config::{APP_VERSION, AppConfig};
use crate::ports::Ports;
use fp_core::config::ConfigError;
use fp_core::update::{APPLY_ON_HOST_EXIT_CODE, UpdateContext};
use fp_update::apply::{StartupAction, confirm_healthy, first_start_failures, startup_check};
use fp_update::decision::{first_check_delay, recheck_delay};
use rand_core::{OsRng, RngCore};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// The process exit code of a build that must not run.
pub const EXIT_NOT_CONFIGURED: i32 = 78;
/// How long the first screen must stay up before the new version confirms itself healthy.
const HEALTHY_AFTER: Duration = Duration::from_secs(3);
const UPDATER_BUSY_RETRY: Duration = Duration::from_secs(5);

/// What the shell shows (in its own message box) when `AppConfig::load` failed: a release build without
/// valid embedded configuration never runs and never falls back to development defaults.
pub fn refusal_text(_error: &ConfigError) -> &'static str {
    "This copy of FairPlay is not set up correctly and cannot start. Install FairPlay again from your teacher's link."
}

pub(crate) struct StartupState {
    first_start: Option<String>,
    first_start_ok: bool,
    first_view_ready: Option<Duration>,
    view_failed: bool,
    confirmed: bool,
    staged: Option<String>,
    checking: bool,
    asked: bool,
    stop: Arc<AtomicBool>,
}

impl StartupState {
    pub(crate) fn new(_cfg: &AppConfig, _ports: &Ports) -> Self {
        Self {
            first_start: None,
            first_start_ok: true,
            first_view_ready: None,
            view_failed: false,
            confirmed: false,
            staged: None,
            checking: false,
            asked: false,
            stop: Arc::new(AtomicBool::new(false)),
        }
    }
}

fn unit_random() -> f64 {
    (OsRng.next_u64() >> 11) as f64 / (1u64 << 53) as f64
}

impl App {
    /// Run the startup sequence (once). Output is collected with `take_output`.
    pub fn start(&mut self) {
        if self.started {
            return;
        }
        self.started = true;
        if self.cfg.is_dev() && !cfg!(feature = "development") {
            self.log(
                "startup",
                "a development configuration in a release build: refused",
            );
            self.refuse_to_run();
            return;
        }
        let id = self.p.identity.device_id();
        self.log("startup", format!("device {}…", &id[..id.len().min(8)]));
        if self.p.identity.key().is_none() {
            self.handle(Event::GuardEvent {
                kind: "device_key_unavailable".into(),
                detail: "this PC has no hardware-bound device key".into(),
            });
        }
        self.startup_update_gate();
    }

    fn refuse_to_run(&mut self) {
        self.ask(
            crate::app::notice_dialog("FairPlay cannot start", refusal_text(&ConfigError::Missing)),
            |app, _| app.quit(EXIT_NOT_CONFIGURED),
        );
    }

    fn startup_update_gate(&mut self) {
        if let Some(update) = self.p.update.clone() {
            let layout = update.layout();
            let now = (self.p.clock.wall_ms() / 1000).max(0) as u64;
            match startup_check(&layout, APP_VERSION, now) {
                StartupAction::Proceed => {}
                StartupAction::ProceedFirstStart { version, attempt } => {
                    let failures = first_start_failures(&layout, self.p.system.webview2_present());
                    self.log(
                        "update",
                        format!(
                            "first start of {version} (attempt {attempt}), problems: {failures:?}"
                        ),
                    );
                    self.startup.first_start_ok = failures.is_empty();
                    self.startup.first_start = Some(version);
                }
                StartupAction::RollbackNow => match update.begin_rollback() {
                    Ok(()) => {
                        self.log(
                            "update",
                            "the new version did not confirm itself: rolling back",
                        );
                        self.quit(0);
                        return;
                    }
                    Err(error) => self.log("update", format!("rollback could not start: {error}")),
                },
                StartupAction::UpdaterBusy => {
                    self.notice("FairPlay is being updated. Please wait a moment.", false);
                    self.after(UPDATER_BUSY_RETRY, |app| app.startup_update_gate());
                    return;
                }
            }
        }
        self.startup_continue();
    }

    fn startup_continue(&mut self) {
        let report = self.p.lock.recover_on_start();
        if report.restored_something {
            self.handle(Event::GuardEvent {
                kind: fp_lockdown::events::POLICY_RESTORED.into(),
                detail: if report.clean {
                    "settings left by an earlier run were put back".into()
                } else {
                    "settings left by an earlier run were put back, some remain journaled".into()
                },
            });
        }
        let mut resumed = self.oj_resume_saved_lock();
        if !resumed {
            resumed = self.server_resume_marker();
        }
        self.connect_replay_pending();
        self.generic_recover();
        self.site_recover();
        if !resumed {
            self.site_show_start(None);
        }
        self.schedule_update_check(true);
    }

    /// Fed every event first (health of the first screen, stop of a download when an exam starts).
    pub(crate) fn startup_observe(&mut self, event: &Event) {
        match event {
            Event::ViewReady { .. } if self.startup.first_view_ready.is_none() => {
                self.startup.first_view_ready = Some(self.now());
            }
            Event::ViewFailed { .. } => self.startup.view_failed = true,
            Event::Tick => {
                self.confirm_first_start();
                if self.startup.checking && !self.update_context().may_check() {
                    self.startup.stop.store(true, Ordering::Release);
                }
            }
            _ => {}
        }
    }

    fn confirm_first_start(&mut self) {
        let (Some(version), Some(ready)) = (
            self.startup.first_start.clone(),
            self.startup.first_view_ready,
        ) else {
            return;
        };
        if self.startup.confirmed
            || !self.startup.first_start_ok
            || self.startup.view_failed
            || self.now().saturating_sub(ready) < HEALTHY_AFTER
        {
            return;
        }
        let Some(update) = self.p.update.clone() else {
            return;
        };
        let now = (self.p.clock.wall_ms() / 1000).max(0) as u64;
        match confirm_healthy(&update.layout(), &version, now) {
            Ok(()) => {
                self.startup.confirmed = true;
                self.log("update", format!("{version} confirmed healthy"));
            }
            Err(error) => self.log("update", format!("could not confirm {version}: {error}")),
        }
    }

    pub(crate) fn update_exam_allowed(&mut self) -> bool {
        let Some(update) = self.p.update.as_ref() else {
            return true;
        };
        let cached = fp_update::cache::read(&update.layout().update_cache(), self.cfg.server_url());
        if let fp_update::decision::ExamEntry::MustUpdate { minimum } =
            fp_update::decision::exam_entry(cached.answer.as_ref(), APP_VERSION)
        {
            let mut spec = crate::app::notice_dialog(
                "Update required",
                &format!("Install FairPlay {minimum} or later before starting this exam."),
            );
            spec.kind = DialogKind::UpdateRequired;
            spec.buttons = vec![
                button("later", "Later"),
                button("update", "Check for update"),
            ];
            spec.default_button = Some("update".into());
            self.ask(spec, |app, answer| {
                if answer.button.as_deref() == Some("update") {
                    app.update_install_now();
                }
            });
            return false;
        }
        true
    }

    fn update_context(&self) -> UpdateContext {
        UpdateContext {
            installed: true,
            locked: self.lock_held()
                || self.oj_active()
                || self.connect_busy()
                || self.external_active(),
            exam_bound: false,
            device_preview: self.p.lock.is_previewing(),
        }
    }

    fn schedule_update_check(&mut self, first: bool) {
        if self.p.update.is_none() {
            return;
        }
        let random = unit_random();
        let delay = if first {
            let below = self.p.update.as_ref().is_some_and(|update| {
                fp_update::cache::read(&update.layout().update_cache(), self.cfg.server_url())
                    .answer
                    .is_some_and(|answer| answer.below_minimum(APP_VERSION))
            });
            first_check_delay(below, random)
        } else {
            recheck_delay(random)
        };
        self.after(delay, |app| app.update_check());
    }

    /// The background check. Nothing is asked or downloaded while a lock, an exam or a device preview runs.
    pub(crate) fn update_check(&mut self) {
        let Some(update) = self.p.update.clone() else {
            return;
        };
        let context = self.update_context();
        if !context.may_check() || self.startup.checking {
            self.schedule_update_check(false);
            return;
        }
        if let Some(version) = self.startup.staged.clone() {
            self.offer_update(version);
            return;
        }
        self.startup.checking = true;
        let stop = Arc::new(AtomicBool::new(false));
        self.startup.stop = stop.clone();
        self.spawn(
            move || update.check_and_stage(context, &|| !stop.load(Ordering::Acquire)),
            |app, result| {
                app.startup.checking = false;
                match result {
                    Ok(Some(version)) => {
                        app.log("update", format!("{version} is staged"));
                        app.startup.staged = Some(version.clone());
                        app.offer_update(version);
                    }
                    Ok(None) => app.schedule_update_check(false),
                    Err(error) => {
                        app.log("update", format!("check failed: {error}"));
                        app.schedule_update_check(false);
                    }
                }
            },
        );
    }

    fn offer_update(&mut self, version: String) {
        if self.startup.asked {
            return;
        }
        if !self.update_context().may_install().is_ok() {
            self.schedule_update_check(false);
            return;
        }
        self.startup.asked = true;
        let mut spec = crate::app::notice_dialog(
            "Update ready",
            &format!("FairPlay {version} is ready. Restart now to install it?"),
        );
        spec.kind = DialogKind::Question;
        spec.buttons = vec![button("later", "Later"), button("now", "Restart now")];
        spec.default_button = Some("later".into());
        self.ask(spec, |app, result| {
            app.startup.asked = false;
            if result.button.as_deref() == Some("now") {
                app.update_install_now();
            } else {
                app.schedule_update_check(false);
            }
        });
    }

    /// Apply the staged build, or look for one first (the page's `install_update`). Refused while any lock,
    /// bound exam or device preview exists, and checked again right before the helper starts.
    pub(crate) fn update_install_now(&mut self) {
        let Some(update) = self.p.update.clone() else {
            return;
        };
        let Some(version) = self.startup.staged.clone() else {
            self.update_check();
            return;
        };
        let context = self.update_context();
        if context.may_install().is_err() {
            self.notice(
                "An update cannot be installed while an exam is running.",
                true,
            );
            return;
        }
        match update.begin_apply(&version, context) {
            Ok(()) => {
                self.log("update", format!("applying {version}"));
                self.quit(APPLY_ON_HOST_EXIT_CODE);
            }
            Err(error) => {
                self.log("update", format!("apply failed: {error}"));
                self.startup.staged = None;
                self.notice(
                    "The update could not be installed. FairPlay keeps working as it is.",
                    true,
                );
                self.schedule_update_check(false);
            }
        }
    }
}
