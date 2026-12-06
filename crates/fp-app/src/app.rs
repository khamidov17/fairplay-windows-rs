//! `App`: the sans-IO core. Every input (an [`Event`], a synchronous policy question, a finished job, a
//! timer) mutates the state and appends [`UiCommand`]s and background [`Job`]s. Nothing here blocks: the
//! `Host` (or a test rig) runs the jobs and feeds their results back with [`App::job_done`].

use crate::api::*;
use crate::config::AppConfig;
use crate::ports::{NetFailure, Ports};
use fp_core::http::{ApiRequest, ApiResponse};
use std::any::Any;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

type Then = Box<dyn FnOnce(&mut App, Box<dyn Any + Send>) + Send>;
type DialogThen = Box<dyn FnOnce(&mut App, DialogResult) + Send>;
type TimerFn = Box<dyn FnOnce(&mut App) + Send>;

/// A piece of blocking work for a worker thread. Run it with [`Job::run`] and give the result to
/// [`App::job_done`].
pub struct Job {
    id: u64,
    work: Box<dyn FnOnce() -> Box<dyn Any + Send> + Send>,
}

pub struct JobDone {
    id: u64,
    result: Box<dyn Any + Send>,
}

impl Job {
    pub fn run(self) -> JobDone {
        JobDone {
            id: self.id,
            result: (self.work)(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TimerId(u64);

struct Timer {
    id: u64,
    due: Duration,
    run: TimerFn,
}

/// What the app knows about a view it asked the shell to create.
#[derive(Clone, Debug)]
pub(crate) struct ViewInfo {
    pub kind: ViewKind,
    pub ready: bool,
    /// The last `Source` the shell reported.
    pub source: String,
    /// Navigations asked before `ViewReady`.
    pub queued: Vec<UiCommand>,
}

pub struct App {
    pub(crate) cookies: crate::site_cookies::CookieState,
    pub(crate) battery: crate::battery::BatteryState,
    pub(crate) drafts: crate::drafts::DraftState,
    pub(crate) cfg: Arc<AppConfig>,
    pub(crate) p: Ports,
    out: Vec<UiCommand>,
    jobs: Vec<Job>,
    pending: HashMap<u64, Then>,
    next_job: u64,
    dialogs: HashMap<DialogId, DialogThen>,
    next_dialog: DialogId,
    timers: Vec<Timer>,
    next_timer: u64,
    pub(crate) views: HashMap<ViewId, ViewInfo>,
    next_view: ViewId,
    pub(crate) started: bool,
    pub(crate) quitting: Option<i32>,
    stopped: bool,
    pub(crate) network: crate::network::NetworkState,
    pub(crate) lockctl: crate::lockctl::LockCtl,
    pub(crate) srv: crate::server::ServerState,
    pub(crate) oj: crate::oj::OjState,
    pub(crate) site: crate::site::SiteState,
    pub(crate) canvas: crate::canvas::CanvasState,
    pub(crate) generic: crate::generic::GenericState,
    pub(crate) boxv: crate::boxv::BoxState,
    pub(crate) homework: crate::homework::HomeworkState,
    pub(crate) connect: crate::connect_flow::ConnectState,
    pub(crate) startup: crate::startup::StartupState,
}

impl App {
    pub fn new(cfg: Arc<AppConfig>, ports: Ports) -> Self {
        Self {
            cookies: crate::site_cookies::CookieState::new(&ports),
            srv: crate::server::ServerState::new(&cfg, &ports),
            oj: crate::oj::OjState::new(&cfg, &ports),
            site: crate::site::SiteState::new(&cfg, &ports),
            canvas: crate::canvas::CanvasState::new(&cfg, &ports),
            generic: crate::generic::GenericState::new(&cfg, &ports),
            boxv: crate::boxv::BoxState::new(&cfg, &ports),
            homework: crate::homework::HomeworkState::new(&cfg, &ports),
            connect: crate::connect_flow::ConnectState::new(&cfg, &ports),
            startup: crate::startup::StartupState::new(&cfg, &ports),
            cfg,
            p: ports,
            out: Vec::new(),
            jobs: Vec::new(),
            pending: HashMap::new(),
            next_job: 1,
            dialogs: HashMap::new(),
            next_dialog: 1,
            timers: Vec::new(),
            next_timer: 1,
            views: HashMap::new(),
            next_view: 1,
            started: false,
            quitting: None,
            stopped: false,
            network: crate::network::NetworkState::default(),
            drafts: Default::default(),
            battery: Default::default(),
            lockctl: Default::default(),
        }
    }

    // ---- what the driver reads ----

    /// The commands collected so far, in order.
    pub fn take_output(&mut self) -> Output {
        Output {
            commands: std::mem::take(&mut self.out),
        }
    }

    /// The background jobs collected so far.
    pub fn take_jobs(&mut self) -> Vec<Job> {
        std::mem::take(&mut self.jobs)
    }

    /// The exit code once the app asked to quit.
    pub fn quit_code(&self) -> Option<i32> {
        self.quitting
    }

    pub(crate) fn terminal(&self) -> bool {
        self.stopped || self.quitting.is_some()
    }

    // ---- machinery the flows use ----

    pub(crate) fn now(&self) -> Duration {
        self.p.clock.mono()
    }

    pub(crate) fn emit(&mut self, command: UiCommand) {
        if self.terminal() {
            return;
        }
        if let UiCommand::Quit { code } = command {
            self.quitting = Some(code);
            self.shutdown_work();
        }
        self.out.push(command);
    }

    pub(crate) fn log(&mut self, channel: &str, text: impl Into<String>) {
        self.emit(UiCommand::Log {
            channel: channel.to_owned(),
            text: if channel == "input" {
                "input metadata event (text omitted)".into()
            } else {
                fp_core::diagnostics::redact(&text.into())
            },
        });
    }

    pub(crate) fn notice(&mut self, text: impl Into<String>, error: bool) {
        self.emit(UiCommand::Notice {
            text: text.into(),
            error,
        });
    }

    /// Run `work` on a worker thread; `then` runs back in the app with its result.
    pub(crate) fn spawn<R: Send + 'static>(
        &mut self,
        work: impl FnOnce() -> R + Send + 'static,
        then: impl FnOnce(&mut App, R) + Send + 'static,
    ) {
        if self.terminal() {
            return;
        }
        let id = self.next_job;
        self.next_job += 1;
        self.jobs.push(Job {
            id,
            work: Box::new(move || Box::new(work())),
        });
        self.pending.insert(
            id,
            Box::new(move |app, result| match result.downcast::<R>() {
                Ok(result) => then(app, *result),
                Err(_) => app.log("app", "a job returned an unexpected result"),
            }),
        );
    }

    /// One API call. The server `Date` is fed to the clock before `then` runs.
    pub(crate) fn http(
        &mut self,
        request: ApiRequest,
        then: impl FnOnce(&mut App, Result<ApiResponse, NetFailure>) + Send + 'static,
    ) {
        let transport = self.p.transport.clone();
        self.spawn(
            move || transport.execute(request),
            move |app, result| {
                if let Ok(response) = &result
                    && let Some(date) = response.date
                {
                    app.p.clock.observe_server(
                        date,
                        response.received_local_time,
                        response.received_tick,
                    );
                }
                then(app, result)
            },
        );
    }

    /// A finished job. Unknown ids (a job of an earlier run) are ignored.
    pub fn job_done(&mut self, done: JobDone) {
        if self.terminal() {
            return;
        }
        if let Some(then) = self.pending.remove(&done.id) {
            then(self, done.result);
        }
    }

    pub(crate) fn after(
        &mut self,
        delay: Duration,
        run: impl FnOnce(&mut App) + Send + 'static,
    ) -> TimerId {
        if self.terminal() {
            return TimerId(0);
        }
        let id = self.next_timer;
        self.next_timer += 1;
        self.timers.push(Timer {
            id,
            due: self.now() + delay,
            run: Box::new(run),
        });
        TimerId(id)
    }

    pub(crate) fn cancel(&mut self, id: TimerId) {
        self.timers.retain(|timer| timer.id != id.0);
    }

    pub(crate) fn run_due_timers(&mut self) {
        let now = self.now();
        while let Some(index) = self
            .timers
            .iter()
            .enumerate()
            .filter(|(_, timer)| timer.due <= now)
            .min_by_key(|(_, timer)| (timer.due, timer.id))
            .map(|(index, _)| index)
        {
            let timer = self.timers.remove(index);
            (timer.run)(self);
        }
    }

    pub(crate) fn ask(
        &mut self,
        spec: DialogSpec,
        then: impl FnOnce(&mut App, DialogResult) + Send + 'static,
    ) -> DialogId {
        let id = self.next_dialog;
        self.next_dialog += 1;
        self.dialogs.insert(id, Box::new(then));
        self.emit(UiCommand::ShowDialog { id, spec });
        id
    }

    pub(crate) fn ask_menu(
        &mut self,
        title: String,
        items: Vec<DialogButton>,
        then: impl FnOnce(&mut App, DialogResult) + Send + 'static,
    ) -> DialogId {
        let id = self.next_dialog;
        self.next_dialog += 1;
        self.dialogs.insert(id, Box::new(then));
        self.emit(UiCommand::ShowMenu { id, title, items });
        id
    }

    pub(crate) fn dismiss(&mut self, id: DialogId) {
        if self.dialogs.remove(&id).is_some() {
            self.emit(UiCommand::CloseDialog { id });
        }
    }

    pub(crate) fn dialog_open(&self, id: DialogId) -> bool {
        self.dialogs.contains_key(&id)
    }

    pub(crate) fn open_view(&mut self, kind: ViewKind, profile: ProfileKind) -> ViewId {
        let view = self.next_view;
        self.next_view += 1;
        self.views.insert(
            view,
            ViewInfo {
                kind,
                ready: false,
                source: String::new(),
                queued: Vec::new(),
            },
        );
        self.emit(UiCommand::OpenView {
            view,
            kind,
            profile,
        });
        view
    }

    /// A command for a view: sent now when the view is ready, otherwise after `ViewReady`.
    pub(crate) fn view_command(&mut self, view: ViewId, command: UiCommand) {
        match self.views.get_mut(&view) {
            Some(info) if !info.ready => info.queued.push(command),
            Some(_) => self.emit(command),
            None => {}
        }
    }

    pub(crate) fn close_view(&mut self, view: ViewId, wipe: bool) {
        if self.views.remove(&view).is_some() {
            self.emit(UiCommand::CloseView { view, wipe });
        }
    }

    pub(crate) fn view_ready(&mut self, view: ViewId) {
        let queued = match self.views.get_mut(&view) {
            Some(info) => {
                info.ready = true;
                std::mem::take(&mut info.queued)
            }
            None => return,
        };
        for command in queued {
            self.emit(command);
        }
    }

    pub(crate) fn dialog_result(&mut self, id: DialogId, result: DialogResult) {
        if let Some(then) = self.dialogs.remove(&id) {
            then(self, result);
        }
    }

    pub(crate) fn shutdown_work(&mut self) {
        self.stopped = true;
        self.startup_cancel_work();
        self.homework_cancel_work();
        self.p.transport.cancel_all();
        self.p.system.cancel_diagnostics();
        self.p.lock.vpn_end();
        if let Some(gateway) = &self.oj.gateway {
            gateway.cancel();
        }
        if !self.p.lock.is_locked() && self.p.lock.is_previewing() {
            self.p.lock.stop_preview();
        }
        self.timers.clear();
        self.pending.clear();
        self.jobs.clear();
        self.dialogs.clear();
    }

    pub(crate) fn quit(&mut self, code: i32) {
        self.emit(UiCommand::Quit { code });
    }
}

pub(crate) fn button(id: &str, label: &str) -> DialogButton {
    DialogButton {
        id: id.into(),
        label: label.into(),
        enabled: true,
    }
}

pub(crate) fn notice_dialog(title: &str, body: &str) -> DialogSpec {
    DialogSpec {
        kind: DialogKind::Notice,
        title: title.into(),
        body: body.into(),
        buttons: vec![button("ok", "OK")],
        default_button: Some("ok".into()),
        input: None,
        checks: Vec::new(),
        countdown_seconds: None,
    }
}
