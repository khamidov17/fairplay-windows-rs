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
use crate::ports::{Ports, UpdateCheck};
use fp_core::config::ConfigError;
use fp_core::update::{APPLY_ON_HOST_EXIT_CODE, UpdateContext};
use fp_update::apply::{StartupAction, confirm_healthy, first_start_failures, startup_check};
use fp_update::decision::{first_check_delay, recheck_delay};
use rand_core::{OsRng, RngCore};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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

#[derive(Clone, Copy)]
enum UpdateRequest {
    Page(ViewId),
    Native,
}

struct UpdateDownload {
    request: UpdateRequest,
    dialog: DialogId,
    received: Arc<AtomicU64>,
    total: u64,
    shown: u64,
    stop: Arc<AtomicBool>,
}

pub(crate) struct StartupState {
    first_start: Option<String>,
    first_start_ok: bool,
    first_view_ready: Option<Duration>,
    view_failed: bool,
    confirmed: bool,
    recovery_complete: bool,
    pending_rollback: bool,
    pending_recovery: bool,
    pending_setup: bool,
    setup_notice_shown: bool,
    start_page_ready: bool,
    staged: Option<String>,
    candidate: Option<fp_update::check::Found>,
    download: Option<UpdateDownload>,
    checking: bool,
    install_request: Option<UpdateRequest>,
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
            recovery_complete: false,
            pending_rollback: false,
            pending_recovery: false,
            pending_setup: false,
            setup_notice_shown: false,
            start_page_ready: false,
            staged: None,
            candidate: None,
            download: None,
            checking: false,
            install_request: None,
            asked: false,
            stop: Arc::new(AtomicBool::new(false)),
        }
    }
}

fn unit_random() -> f64 {
    (OsRng.next_u64() >> 11) as f64 / (1u64 << 53) as f64
}

impl App {
    pub(crate) fn startup_cancel_work(&mut self) {
        self.startup.stop.store(true, Ordering::Release);
        if let Some(download) = &self.startup.download {
            download.stop.store(true, Ordering::Release);
        }
    }

    /// Run the startup sequence (once). Output is collected with `take_output`.
    pub fn start(&mut self) {
        if self.started || self.terminal() {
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
                StartupAction::RollbackNow => {
                    self.startup.pending_rollback = true;
                }
                StartupAction::RecoveryRequired => {
                    self.startup.pending_recovery = true;
                }
                StartupAction::SetupRecoveryRequired => {
                    self.startup.pending_setup = true;
                }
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
        if self.startup.recovery_complete {
            return;
        }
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
        if !report.clean {
            self.notice(
                "FairPlay is still restoring this PC's settings. Please wait before starting another exam.",
                true,
            );
            self.after(UPDATER_BUSY_RETRY, |app| app.startup_continue());
            return;
        }
        self.startup.recovery_complete = true;
        let resumed = self.oj_resume_saved_lock();
        self.server_resume_marker();
        self.connect_replay_pending();
        self.generic_recover();
        self.site_recover();
        if self.startup_update_pending() {
            self.startup_update_when_safe();
        } else {
            if !resumed {
                self.site_show_start(None);
            }
            self.schedule_update_check(true);
        }
    }

    pub(crate) fn startup_start_page_shown(&mut self) {
        if self.startup.start_page_ready
            && self.startup.recovery_complete
            && !self.startup_update_pending()
            && self.startup.first_view_ready.is_none()
        {
            self.startup.first_view_ready = Some(self.now());
        }
    }

    fn startup_update_pending(&self) -> bool {
        self.startup.pending_rollback || self.startup.pending_recovery || self.startup.pending_setup
    }

    fn startup_update_when_safe(&mut self) {
        if !self.startup_update_pending() || !self.startup.recovery_complete {
            return;
        }
        let native = self
            .p
            .stores
            .native_lock()
            .ok()
            .and_then(|mut store| store.load().ok());
        if native.as_ref().is_some_and(Option::is_some) && !self.oj_active() && !self.lock_held() {
            self.oj_resume_saved_lock();
            self.server_resume_marker();
        }
        if self.update_context().may_install().is_err()
            || self.p.lock.status().restore_pending
            || self.srv.marker_recovery_pending
            || !matches!(native, Some(None))
        {
            self.after(UPDATER_BUSY_RETRY, |app| app.startup_update_when_safe());
            return;
        }
        if self.startup.pending_setup {
            if !self.startup.setup_notice_shown {
                self.startup.setup_notice_shown = true;
                self.ask(
                    crate::app::notice_dialog(
                        "Finish repairing FairPlay",
                        "A previous installation or removal was interrupted. Close FairPlay and run the FairPlay installer again from your teacher's link before starting another exam.",
                    ),
                    |app, _| app.quit(0),
                );
            }
            return;
        }
        let Some(update) = self.p.update.clone() else {
            return;
        };
        let recovery = self.startup.pending_recovery;
        let result = if recovery {
            update.begin_recovery()
        } else {
            update.begin_rollback()
        };
        match result {
            Ok(()) => {
                self.log(
                    "update",
                    if recovery {
                        "recovering the interrupted update"
                    } else {
                        "the new version did not confirm itself: rolling back"
                    },
                );
                self.quit(0);
            }
            Err(error) => {
                self.log(
                    "update",
                    format!("startup update recovery could not start: {error}"),
                );
                self.notice("FairPlay could not restore the previous version yet. Please wait while it retries.", true);
                self.after(UPDATER_BUSY_RETRY, |app| app.startup_update_when_safe());
            }
        }
    }

    /// Fed every event first (health of the first screen, stop of a download when an exam starts).
    pub(crate) fn startup_observe(&mut self, event: &Event) {
        match event {
            Event::StartPageReady => {
                self.startup.start_page_ready = true;
                if self.startup.recovery_complete
                    && self.startup.first_view_ready.is_none()
                    && !self.oj_active()
                {
                    self.startup.first_view_ready = Some(self.now());
                }
            }
            Event::NavigationCompleted {
                view,
                ok: true,
                url,
                ..
            } if self.startup.first_view_ready.is_none()
                && self.startup.recovery_complete
                && url::Url::parse(url)
                    .is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
                && self.views.get(view).is_some_and(|info| info.ready) =>
            {
                self.startup.first_view_ready = Some(self.now());
            }
            Event::ViewFailed { .. } | Event::ProcessFailed { .. } => {
                self.startup.view_failed = true;
            }
            Event::NavigationCompleted { ok: false, .. } => self.startup.view_failed = true,
            Event::Tick => {
                self.update_download_tick();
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
        if self.startup_update_pending()
            || self.startup.confirmed
            || !self.startup.recovery_complete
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
                if let Err(error) = update.refresh_registration() {
                    self.log(
                        "update",
                        format!("version registration will retry at startup: {error}"),
                    );
                }
                self.log("update", format!("{version} confirmed healthy"));
                self.schedule_update_check(true);
            }
            Err(error) => self.log("update", format!("could not confirm {version}: {error}")),
        }
    }

    pub(crate) fn update_exam_allowed(&mut self) -> bool {
        if self.srv.marker_recovery_pending {
            self.notice("FairPlay is saving the recovery report from the previous exam. Please wait before starting another exam.", true);
            return false;
        }
        if self.startup_update_pending() {
            self.notice(
                "FairPlay must finish recovering its update before another exam can start.",
                true,
            );
            return false;
        }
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
                || self.first_start_pending()
                || self.srv.marker_recovery_pending
                || self.oj_active()
                || self.connect_busy()
                || self.external_active(),
            exam_bound: self.srv.session.exam_bound(),
            device_preview: self.p.lock.is_previewing(),
        }
    }

    fn first_start_pending(&self) -> bool {
        self.startup.first_start.is_some() && !self.startup.confirmed
    }

    fn schedule_update_check(&mut self, first: bool) {
        if self.p.update.is_none() || self.first_start_pending() {
            let reason = if self.p.update.is_none() {
                "this copy has no updater (not the installed layout)"
            } else {
                "the first start of a new version is not confirmed yet"
            };
            self.log("update", format!("update check not scheduled: {reason}"));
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
        self.log(
            "update",
            format!(
                "update check scheduled in {} s ({})",
                delay.as_secs(),
                if first { "first" } else { "regular" }
            ),
        );
        self.after(delay, |app| app.update_check());
    }

    /// The background check. Nothing is asked or downloaded while a lock, an exam or a device preview runs.
    pub(crate) fn update_check(&mut self) {
        if self.startup_update_pending() || self.first_start_pending() {
            self.log(
                "update",
                "update check skipped: an update recovery or first start is pending",
            );
            return;
        }
        let Some(update) = self.p.update.clone() else {
            self.log("update", "update check skipped: no updater");
            return;
        };
        let context = self.update_context();
        if !context.may_check() || self.startup.checking || self.startup.download.is_some() {
            self.log(
                "update",
                format!(
                    "update check postponed: {context:?} checking={} downloading={}",
                    self.startup.checking,
                    self.startup.download.is_some()
                ),
            );
            self.schedule_update_check(false);
            return;
        }
        if let Some(version) = self.startup.staged.clone() {
            self.offer_update(version);
            return;
        }
        self.log("update", "update check started");
        self.startup.checking = true;
        let stop = Arc::new(AtomicBool::new(false));
        self.startup.stop = stop.clone();
        self.spawn(
            move || update.check(context, &|| !stop.load(Ordering::Acquire)),
            |app, result| {
                app.startup.checking = false;
                let request = app.startup.install_request.take();
                let install_requested =
                    request.is_some_and(|request| app.update_request_current(request));
                if install_requested && app.update_context().may_install().is_err() {
                    app.update_page_failed("locked");
                    app.schedule_update_check(false);
                    return;
                }
                match result {
                    Ok(UpdateCheck::Available(found)) => {
                        let version = found.version.clone();
                        app.log("update", format!("{version} is available"));
                        app.startup.candidate = Some(found);
                        app.srv.session.set_update_version(Some(version.clone()));
                        app.server_send(app.srv.session.state_message());
                        if install_requested {
                            app.startup.install_request = request;
                            app.update_install_now();
                        } else {
                            app.offer_update(version);
                        }
                    }
                    Ok(UpdateCheck::NoUpdate(why)) => {
                        app.log("update", format!("check finished: no update ({why})"));
                        app.startup.candidate = None;
                        app.srv.session.set_update_version(None);
                        app.server_send(app.srv.session.state_message());
                        if install_requested {
                            app.update_page_failed("no_update");
                        }
                        app.schedule_update_check(false);
                    }
                    Ok(UpdateCheck::Manual {
                        version,
                        url,
                        sha256,
                    }) => {
                        app.log(
                            "update",
                            format!("check finished: manual install of {version}"),
                        );
                        if install_requested {
                            app.update_page_failed("no_update");
                        }
                        app.offer_manual_update(version, url, sha256);
                    }
                    Err(error) => {
                        app.log("update", format!("check failed: {error}"));
                        if install_requested {
                            app.update_page_failed("no_update");
                        }
                        app.schedule_update_check(false);
                    }
                }
            },
        );
    }

    fn update_request_current(&self, request: UpdateRequest) -> bool {
        match request {
            UpdateRequest::Native => true,
            UpdateRequest::Page(view) => {
                self.srv.view == Some(view)
                    && self.views.get(&view).is_some_and(|info| {
                        info.kind == ViewKind::ServerPage
                            && url::Url::parse(&info.source)
                                .is_ok_and(|url| crate::server::is_server(&self.cfg, &url))
                    })
            }
        }
    }

    fn update_download_tick(&mut self) {
        let blocked = self.update_context().may_install().is_err()
            || self
                .startup
                .download
                .as_ref()
                .is_some_and(|download| !self.update_request_current(download.request));
        let mut close = None;
        let mut progress = None;
        if let Some(download) = self.startup.download.as_mut() {
            if blocked {
                download.stop.store(true, Ordering::Release);
                close = Some(download.dialog);
            } else {
                let received = download
                    .received
                    .load(Ordering::Acquire)
                    .min(download.total);
                if received != download.shown {
                    download.shown = received;
                    progress = Some((download.dialog, received, download.total));
                }
            }
        }
        if let Some(dialog) = close {
            self.dismiss(dialog);
        }
        if let Some((id, downloaded, total)) = progress {
            self.emit(UiCommand::UpdateDownloadProgress {
                id,
                downloaded,
                total,
            });
        }
    }

    fn update_download(&mut self, found: fp_update::check::Found, request: UpdateRequest) {
        if self.terminal() || self.startup.download.is_some() {
            return;
        }
        let context = self.update_context();
        if context.may_install().is_err() {
            self.update_page_failed("locked");
            return;
        }
        let Some(update) = self.p.update.clone() else {
            self.update_page_failed("not_installed");
            return;
        };
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = stop.clone();
        let received = Arc::new(AtomicU64::new(0));
        let progress = received.clone();
        let mut dialog = crate::app::notice_dialog(
            "Updating FairPlay",
            &format!("Downloading FairPlay {}…", found.version),
        );
        dialog.kind = DialogKind::UpdateDownload;
        dialog.buttons = vec![button("cancel", "Cancel")];
        dialog.default_button = Some("cancel".into());
        let id = self.ask(dialog, move |app, _| {
            cancel.store(true, Ordering::Release);
            app.log("update", "update download cancelled");
        });
        self.startup.download = Some(UpdateDownload {
            request,
            dialog: id,
            received,
            total: found.size,
            shown: u64::MAX,
            stop: stop.clone(),
        });
        self.update_download_tick();
        self.spawn(
            move || update.stage(&found, context, &|| !stop.load(Ordering::Acquire), &|received, _| { progress.store(received, Ordering::Release); }),
            |app, result| {
                let Some(download) = app.startup.download.take() else { return; };
                let cancelled = download.stop.load(Ordering::Acquire);
                app.dismiss(download.dialog);
                if !app.update_request_current(download.request) {
                    app.schedule_update_check(false);
                    return;
                }
                if app.update_context().may_install().is_err() {
                    app.update_page_failed("locked");
                    app.schedule_update_check(false);
                    return;
                }
                if cancelled {
                    app.update_page_failed("failed");
                    app.schedule_update_check(false);
                    return;
                }
                match result {
                    Ok(version) => {
                        app.startup.staged = Some(version);
                        app.startup.install_request = Some(download.request);
                        app.update_install_now();
                    }
                    Err(error) => {
                        app.log("update", format!("download failed: {error}"));
                        app.update_page_failed("failed");
                        app.notice("The update could not be downloaded. Check the connection and try again.", true);
                        app.schedule_update_check(false);
                    }
                }
            },
        );
    }

    fn update_page_failed(&mut self, reason: &str) {
        self.server_send(serde_json::json!({"type":"updateFailed","reason":reason}));
    }

    pub(crate) fn update_install_from_page(&mut self) {
        if self.terminal() {
            return;
        }
        if self.update_context().may_install().is_err() || self.startup_update_pending() {
            self.update_page_failed("locked");
            return;
        }
        if self.p.update.is_none() {
            self.update_page_failed("not_installed");
            return;
        }
        self.server_send(serde_json::json!({"type":"updateProgress","stage":"downloading"}));
        if self.startup.download.is_some() {
            return;
        }
        self.startup.install_request = self.srv.view.map(UpdateRequest::Page);
        if self.startup.checking {
            return;
        }
        if self.startup.staged.is_some() || self.startup.candidate.is_some() {
            self.update_install_now();
            return;
        }
        self.update_check();
    }

    fn offer_manual_update(&mut self, version: String, url: String, sha256: Option<String>) {
        if self.startup.asked || self.update_context().may_install().is_err() {
            return;
        }
        let Some(url) = fp_core::update::resolve_url(&url, self.cfg.server_url(), false) else {
            self.log("update", "manual installer URL refused");
            self.schedule_update_check(false);
            return;
        };
        if !fp_core::update::is_newer(&version, APP_VERSION)
            || sha256
                .as_ref()
                .is_some_and(|hash| fp_core::update::normalize_sha256(hash).is_none())
        {
            self.schedule_update_check(false);
            return;
        }
        let mut body = format!(
            "FairPlay {version} is available as an installer. Open the school's download link, then close FairPlay and run the downloaded installer."
        );
        if let Some(hash) = sha256 {
            body.push_str(&format!("\n\nPublished installer SHA-256: {hash}"));
        }
        let mut spec = crate::app::notice_dialog("Installer update available", &body);
        spec.buttons = vec![
            button("later", "Later"),
            button("download", "Open download"),
        ];
        spec.default_button = Some("later".into());
        self.startup.asked = true;
        self.ask(spec, move |app, result| {
            app.startup.asked = false;
            if result.button.as_deref() == Some("download")
                && app.update_context().may_install().is_ok()
            {
                app.emit(UiCommand::OpenSystemUrl {
                    url: url.to_string(),
                });
            }
            app.schedule_update_check(false);
        });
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
            "Update available",
            &format!("FairPlay {version} is available. Download and restart to install it?"),
        );
        spec.kind = DialogKind::Question;
        spec.buttons = vec![
            button("later", "Later"),
            button("now", "Download and restart"),
        ];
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
        if self.startup_update_pending() || self.first_start_pending() {
            return;
        }
        let Some(update) = self.p.update.clone() else {
            return;
        };
        if self.startup.download.is_some() {
            return;
        }
        if self.startup.checking {
            if self.startup.install_request.is_none() {
                self.startup.install_request = Some(UpdateRequest::Native);
            }
            return;
        }
        let Some(version) = self.startup.staged.clone() else {
            if let Some(found) = self.startup.candidate.clone() {
                let request = self
                    .startup
                    .install_request
                    .take()
                    .unwrap_or(UpdateRequest::Native);
                self.update_download(found, request);
            } else {
                if self.startup.install_request.is_none() {
                    self.startup.install_request = Some(UpdateRequest::Native);
                }
                self.update_check();
            }
            return;
        };
        let request = self
            .startup
            .install_request
            .take()
            .unwrap_or(UpdateRequest::Native);
        if !self.update_request_current(request) {
            return;
        }
        let context = self.update_context();
        if context.may_install().is_err() {
            self.update_page_failed("locked");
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
                self.srv.session.set_update_version(None);
                self.update_page_failed("failed");
                self.notice(
                    "The update could not be installed. FairPlay keeps working as it is.",
                    true,
                );
                self.schedule_update_check(false);
            }
        }
    }
}
