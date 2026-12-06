use crate::api::{Event, ToolbarButton, UiCommand, ViewId};
use crate::app::{App, button, notice_dialog};
use crate::ports::BoxedNative;
use fp_core::native_lock::NativeLockStore;
use fp_core::vpn::{LoadRetry, WindowBudget};
use fp_lockdown::lockdown::LockOptions;
use std::time::Duration;

pub(crate) struct VpnState {
    budget: WindowBudget,
    pub(crate) active: bool,
    pub(crate) client: Option<String>,
    connected: bool,
    checking: bool,
    window: u64,
    retry: LoadRetry,
    pub(crate) failed: bool,
    loading: bool,
    navigation: Option<u64>,
    retry_epoch: u64,
    failure: Option<(u64, bool, bool)>,
    tls: bool,
    answered: Option<Duration>,
}

impl VpnState {
    pub(crate) fn new(used: f64) -> Self {
        Self {
            budget: WindowBudget::new((used.max(0.0) * 1000.0).ceil() as u64),
            active: false,
            client: None,
            connected: false,
            checking: false,
            window: 0,
            retry: LoadRetry::default(),
            failed: false,
            loading: true,
            navigation: None,
            retry_epoch: 0,
            failure: None,
            tls: false,
            answered: None,
        }
    }

    pub(crate) fn buttons(&self) -> Vec<ToolbarButton> {
        let mut buttons = Vec::new();
        if self.active {
            buttons.push(ToolbarButton {
                id: "vpn_return".into(),
                label: "Return to exam".into(),
                enabled: true,
            });
        } else if self.failed {
            buttons.push(ToolbarButton {
                id: "retry".into(),
                label: "Retry now".into(),
                enabled: true,
            });
            if self.client.is_some() && !self.connected && !self.tls {
                buttons.push(ToolbarButton {
                    id: "vpn".into(),
                    label: "Open VPN".into(),
                    enabled: true,
                });
            }
        }
        buttons
    }
}

impl App {
    pub(crate) fn oj_vpn_init(&mut self) {
        self.p.lock.vpn_end();
        self.p.lock.set_reload_allowed(
            true,
            LockOptions {
                native_lock: true,
                ..Default::default()
            },
        );
    }

    fn oj_vpn_bound(&self, lock: &str) -> bool {
        self.oj_owns_lock()
            && self
                .oj
                .exam
                .as_ref()
                .is_some_and(|exam| exam.lock_id == lock && !exam.releasing)
    }

    pub(crate) fn oj_vpn_open(&mut self) {
        if !self.oj_owns_lock() {
            return;
        }
        let now = self.now().as_millis() as u64;
        let Some(exam) = self.oj.exam.as_mut().filter(|exam| !exam.releasing) else {
            return;
        };
        if exam.vpn.active {
            return;
        }
        let Some(until) = exam.vpn.budget.request(now) else {
            self.notice(
                "The VPN time allowance for this exam has been used. Your PC stays locked.",
                true,
            );
            return;
        };
        let committed = exam.vpn.budget.committed_ms();
        let lock = exam.lock_id.clone();
        if !self.oj_vpn_save(committed) {
            if let Some(exam) = self.oj.exam.as_mut() {
                exam.vpn.budget = WindowBudget::new(committed);
            }
            self.notice(
                "The VPN allowance could not be saved. Your PC stays locked.",
                true,
            );
            return;
        }
        let generation = self.lock_generation();
        let Some(exam) = self.oj.exam.as_mut() else {
            return;
        };
        exam.vpn.window = exam.vpn.window.saturating_add(1);
        let window = exam.vpn.window;
        exam.vpn.active = true;
        if !self
            .p
            .lock
            .vpn_begin(generation, window, Duration::from_millis(until - now))
        {
            self.oj_vpn_end(false);
            self.notice("The VPN window could not open. Your PC stays locked.", true);
            return;
        }
        self.p.lock.set_reload_allowed(
            false,
            LockOptions {
                native_lock: true,
                ..Default::default()
            },
        );
        self.oj_toolbar();
        let host = self.p.lock.clone();
        let callback_lock = lock.clone();
        self.spawn(
            move || host.vpn_launch(generation, window),
            move |app, result| {
                if !app.oj_vpn_bound(&callback_lock)
                    || !app
                        .oj
                        .exam
                        .as_ref()
                        .is_some_and(|exam| exam.vpn.active && exam.vpn.window == window)
                {
                    return;
                }
                match result {
                    Ok(name) => app.log("vpn", format!("verified VPN window opened for {name}")),
                    Err(reason) => {
                        app.oj_vpn_end(false);
                        app.notice(reason, true);
                    }
                }
            },
        );
        self.after(Duration::from_millis(until - now), move |app| {
            if app.oj_vpn_bound(&lock)
                && app
                    .oj
                    .exam
                    .as_ref()
                    .is_some_and(|exam| exam.vpn.window == window)
            {
                app.oj_vpn_end(true);
            }
        });
    }

    fn oj_vpn_save(&mut self, used_ms: u64) -> bool {
        let Some(lock) = self.oj.exam.as_ref().map(|exam| exam.lock_id.clone()) else {
            return false;
        };
        let Ok(store) = self.p.stores.native_lock() else {
            return false;
        };
        let mut store = BoxedNative(store);
        let Ok(Some(mut saved)) = store.load() else {
            return false;
        };
        if saved.lock_id != lock {
            return false;
        }
        saved.vpn_used = used_ms as f64 / 1000.0;
        if store.save(saved.clone()).is_err() {
            return false;
        }
        matches!(store.load(), Ok(Some(readback)) if readback.lock_id == lock && readback.vpn_used == saved.vpn_used)
    }

    pub(crate) fn oj_vpn_end(&mut self, reload: bool) {
        self.p.lock.vpn_end();
        let now = self.now().as_millis() as u64;
        let Some(exam) = self.oj.exam.as_mut() else {
            return;
        };
        if !exam.vpn.active {
            return;
        }
        exam.vpn.active = false;
        let committed = exam.vpn.budget.committed_ms();
        exam.vpn.budget.close(now);
        let used = exam.vpn.budget.used_ms();
        if !self.oj_vpn_save(used)
            && let Some(exam) = self.oj.exam.as_mut()
        {
            exam.vpn.budget = WindowBudget::new(committed);
        }
        self.p.lock.set_reload_allowed(
            true,
            LockOptions {
                native_lock: true,
                ..Default::default()
            },
        );
        self.log("vpn", "VPN foreground window closed");
        self.oj_toolbar();
        if reload {
            self.oj_retry_page();
        }
    }

    pub(crate) fn oj_retry_page(&mut self) {
        if !self.oj_owns_lock() {
            return;
        }
        let Some(exam) = self
            .oj
            .exam
            .as_mut()
            .filter(|exam| !exam.vpn.active && !exam.releasing && !exam.session.on_hold())
        else {
            return;
        };
        exam.vpn.retry_epoch = exam.vpn.retry_epoch.wrapping_add(1);
        let main = exam.main;
        self.view_command(main, UiCommand::Reload { view: main });
    }

    pub(crate) fn oj_vpn_event(&mut self, event: &Event) {
        match event {
            Event::NavigationFailure {
                view,
                nav_id,
                connection,
                cancelled,
                tls,
                ..
            } => {
                if let Some(exam) = self.oj.exam.as_mut().filter(|exam| {
                    exam.main == *view
                        && exam.vpn.navigation.is_none_or(|current| current == *nav_id)
                }) {
                    exam.vpn.failure =
                        Some((*nav_id, !*cancelled && *connection, !*cancelled && *tls));
                }
            }
            Event::NavigationCompleted {
                view,
                nav_id,
                ok,
                http_status,
                ..
            } => {
                self.oj_vpn_navigation(*view, *nav_id, *ok, *http_status);
            }
            Event::NetworkChanged { .. }
                if self
                    .oj
                    .exam
                    .as_ref()
                    .is_some_and(|exam| exam.vpn.failed || exam.vpn.loading) =>
            {
                self.oj_retry_page();
            }
            _ => {}
        }
    }

    pub(crate) fn oj_vpn_answered(&mut self) {
        let now = self.now();
        if let Some(exam) = self.oj.exam.as_mut() {
            exam.vpn.answered = Some(now);
        }
    }

    pub(crate) fn oj_vpn_navigation_started(&mut self, view: ViewId, nav_id: u64) {
        if let Some(exam) = self.oj.exam.as_mut().filter(|exam| exam.main == view) {
            exam.vpn.loading = true;
            exam.vpn.navigation = Some(nav_id);
            exam.vpn.failure = None;
        }
    }

    fn oj_vpn_navigation(&mut self, view: ViewId, nav_id: u64, ok: bool, status: Option<u16>) {
        if !self.oj_owns_lock() {
            return;
        }
        let now = self.now();
        let Some(exam) = self.oj.exam.as_mut().filter(|exam| {
            exam.main == view
                && !exam.releasing
                && !exam.session.on_hold()
                && exam.vpn.navigation.is_none_or(|current| current == nav_id)
        }) else {
            return;
        };
        exam.vpn.loading = false;
        let (_, connection, tls) = exam
            .vpn
            .failure
            .take()
            .filter(|(current, _, _)| *current == nav_id)
            .unwrap_or((nav_id, false, false));
        if ok || status.is_some_and(|status| status > 0) {
            let failed = exam.vpn.failed;
            exam.vpn.failed = false;
            exam.vpn.tls = false;
            exam.vpn.retry.clear();
            exam.vpn.retry_epoch = exam.vpn.retry_epoch.wrapping_add(1);
            exam.vpn.answered = Some(now);
            self.oj_vpn_end(false);
            if failed {
                self.oj_status(String::new(), false);
            }
            return;
        }
        if !connection && !tls {
            return;
        }
        exam.vpn.failed = true;
        exam.vpn.tls = tls;
        let delay = exam.vpn.retry.failed();
        exam.vpn.retry_epoch = exam.vpn.retry_epoch.wrapping_add(1);
        let epoch = exam.vpn.retry_epoch;
        let lock = exam.lock_id.clone();
        self.oj_status(
            if tls {
                "The exam server's TLS identity was refused. Your PC stays locked."
            } else {
                "DKU OJ could not be reached. FairPlay will retry. Your PC stays locked."
            }
            .into(),
            true,
        );
        self.after(
            Duration::from_secs(if tls { 30 } else { delay }),
            move |app| {
                if app.oj_vpn_bound(&lock)
                    && app
                        .oj
                        .exam
                        .as_ref()
                        .is_some_and(|exam| exam.vpn.failed && exam.vpn.retry_epoch == epoch)
                {
                    app.oj_retry_page();
                }
            },
        );
        if !tls {
            self.oj_vpn_discover();
        }
    }

    fn oj_vpn_discover(&mut self) {
        let Some(exam) = self.oj.exam.as_mut() else {
            return;
        };
        if exam.vpn.checking {
            return;
        }
        exam.vpn.checking = true;
        let lock = exam.lock_id.clone();
        let host = self.p.lock.clone();
        self.spawn(move || (host.vpn_installed(), host.vpn_connected()), move |app, (client, connected)| {
            if !app.oj_vpn_bound(&lock) { return; }
            let now = app.now();
            let Some(exam) = app.oj.exam.as_mut() else { return; };
            exam.vpn.checking = false;
            exam.vpn.client = client.clone();
            exam.vpn.connected = connected;
            let recent = exam.vpn.answered.is_some_and(|answered| now.saturating_sub(answered) < Duration::from_secs(90));
            let prompt = exam.vpn.failed && !exam.vpn.tls && exam.vpn.retry.should_prompt(client.is_some(), connected, recent);
            app.oj_toolbar();
            if prompt && let Some(client) = client {
                let mut spec = notice_dialog("DKU OJ cannot be reached", &format!("If you are off campus, connect to the university VPN with {client}, then return. FairPlay keeps this PC locked. Open {client}?"));
                spec.buttons = vec![button("open", "Open VPN"), button("cancel", "Not now")];
                app.ask(spec, move |app, answer| {
                    if answer.button.as_deref() == Some("open") && app.oj_vpn_bound(&lock) { app.oj_vpn_open(); }
                });
            }
        });
    }
}
