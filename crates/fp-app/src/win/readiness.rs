use super::{WinClock, WinProcessHost, WinProcessRules, WinSystem, WinTransport};
use crate::config::{APP_VERSION, AppConfig};
use crate::device_check::{Observation, append_server_items, local_items, report_text};
use crate::ports::{ApiTransport, Clock, SystemHost};
use fp_core::http::{ApiRequest, Method};
use fp_lockdown::ports::{ProcessHost, ProcessRules};
use fp_lockdown::process_guard::{Entry, PreflightApps, preflight_apps};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub struct WinReadinessCheck {
    config: Arc<AppConfig>,
    system: WinSystem,
    transport: WinTransport,
    stopped: AtomicBool,
    screen_probe: fn(&dyn SystemHost) -> Option<(bool, String)>,
}

impl WinReadinessCheck {
    pub fn new(config: Arc<AppConfig>) -> Result<Self, String> {
        Self::with_screen_probe(config, |system| system.exam_screen_test())
    }

    pub fn with_screen_probe(
        config: Arc<AppConfig>,
        screen_probe: fn(&dyn SystemHost) -> Option<(bool, String)>,
    ) -> Result<Self, String> {
        let transport = WinTransport::new(&config).map_err(|error| error.to_string())?;
        Ok(Self {
            config,
            system: WinSystem::new(),
            transport,
            stopped: AtomicBool::new(false),
            screen_probe,
        })
    }

    pub fn cancel(&self) {
        self.stopped.store(true, Ordering::Release);
        self.system.cancel_diagnostics();
        self.transport.cancel_all();
    }

    pub fn run(&self) -> Option<String> {
        if self.stopped.load(Ordering::Acquire) {
            return None;
        }
        let development = self.config.is_dev();
        let separate = fp_lockdown::exam_desktop::separate_desktop_enabled(
            development,
            if development {
                std::env::var("FAIRPLAY_SEPARATE_DESKTOP").ok()
            } else {
                None
            }
            .as_deref(),
        );
        let screen = if separate {
            (self.screen_probe)(&self.system)
        } else {
            None
        };
        if self.stopped.load(Ordering::Acquire) {
            return None;
        }
        let facts = self.system.diagnostics();
        if self.stopped.load(Ordering::Acquire) {
            return None;
        }
        let apps = blocked_apps(&WinProcessHost, &WinProcessRules);
        if self.stopped.load(Ordering::Acquire) {
            return None;
        }
        let mut items = local_items(Observation {
            facts,
            displays: self.system.displays(),
            apps,
            webview: self.system.webview2_present(),
            battery: self.system.battery_percent(),
            screen,
            separate,
            development,
        });
        let response =
            self.transport
                .execute(ApiRequest::new(Method::Get, "api/health", APP_VERSION));
        if self.stopped.load(Ordering::Acquire) {
            return None;
        }
        let clock = WinClock::new();
        if let Ok(response) = &response
            && let Some(date) = response.date
        {
            clock.observe_server(date, response.received_local_time, response.received_tick);
        }
        let host = self
            .config
            .server_url()
            .host_str()
            .unwrap_or_default()
            .to_owned();
        append_server_items(&mut items, &response, clock.skew_seconds(), &host);
        Some(report_text(&items, &host))
    }
}

fn blocked_apps(processes: &dyn ProcessHost, rules: &dyn ProcessRules) -> PreflightApps {
    let session = processes.my_session();
    let listed = processes.processes();
    let trust = fp_lockdown::ports::trust_of_processes(&listed, processes.my_pid());
    let entries: Vec<_> = listed
        .into_iter()
        .filter(|process| process.pid != processes.my_pid() && !process.name.is_empty())
        .map(|process| Entry {
            pid: process.pid,
            start_ticks: process.start_ticks,
            action: rules.decide(
                &process.name,
                process.original_name.as_deref(),
                false,
                &[],
                &[],
                fp_core::process_trust::Identity {
                    trust: trust.get(&process.pid).copied().unwrap_or_default(),
                    newcomer: false,
                },
            ),
            friendly: rules.friendly_name(
                &process.name,
                process.description.as_deref(),
                process.product.as_deref(),
            ),
            name: process.name,
            own_session: process.session_id == session,
        })
        .collect();
    preflight_apps(&entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn precancelled_standalone_check_never_launches_a_probe_or_request() {
        let check = WinReadinessCheck::new(crate::testkit::config()).unwrap();
        check.cancel();
        assert!(check.run().is_none());
    }
}
