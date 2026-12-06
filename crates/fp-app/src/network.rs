use crate::api::Event;
use crate::app::App;
use fp_core::network::NetworkChangeDebounce;
use std::time::{Duration, Instant};

pub(crate) struct NetworkState {
    next: Duration,
    busy: bool,
    base: Instant,
    debounce: NetworkChangeDebounce,
}

impl Default for NetworkState {
    fn default() -> Self {
        Self {
            next: Duration::ZERO,
            busy: false,
            base: Instant::now(),
            debounce: NetworkChangeDebounce::default(),
        }
    }
}

impl App {
    pub(crate) fn network_tick(&mut self) {
        if self.terminal() || !self.started || self.network.busy || self.now() < self.network.next {
            return;
        }
        self.network.next = self.now() + Duration::from_secs(1);
        self.network.busy = true;
        let system = self.p.system.clone();
        self.spawn(
            move || system.network_snapshot(),
            |app, snapshot| {
                app.network.busy = false;
                let Ok(snapshot) = snapshot else {
                    return;
                };
                let Some(now) = app.network.base.checked_add(app.now()) else {
                    return;
                };
                let available = snapshot.available();
                app.network.debounce.note(snapshot, now);
                if app.network.debounce.poll(now) {
                    app.handle(Event::NetworkChanged { available });
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{FakeSystem, Rig};
    use fp_core::network::{Adapter, NetworkSnapshot};
    use std::sync::Arc;

    fn sample(rig: &mut Rig, system: &FakeSystem, addresses: &[&str], advance: u64) {
        *system.network.lock().unwrap() = Ok(NetworkSnapshot::from_adapters(&[Adapter {
            name: "network".into(),
            up: true,
            addresses: addresses.iter().map(|a| a.to_string()).collect(),
        }])
        .unwrap());
        rig.clock.advance(Duration::from_secs(advance));
        rig.app.network_tick();
        rig.pump();
    }

    #[test]
    fn stable_adapter_change_reaches_app_reconnect_handlers_without_spurious_startup_or_error_events()
     {
        let mut rig = Rig::new();
        let system = Arc::new(FakeSystem::default());
        rig.app.p.system = system.clone();
        rig.app.start();
        rig.pump();
        let future = Duration::from_secs(900);
        rig.app.srv.upload_next = future;
        sample(&mut rig, &system, &["127.0.0.1"], 1);
        assert_eq!(rig.app.srv.upload_next, future);
        sample(&mut rig, &system, &["10.1.1.2"], 1);
        assert_eq!(rig.app.srv.upload_next, future);
        *system.network.lock().unwrap() = Err("adapter unavailable".into());
        rig.clock.advance(Duration::from_secs(1));
        rig.app.network_tick();
        rig.pump();
        assert_eq!(rig.app.srv.upload_next, future);
        sample(&mut rig, &system, &["10.1.1.2"], 1);
        assert_eq!(rig.app.srv.upload_next, Duration::ZERO);
        rig.app.srv.upload_next = future;
        sample(&mut rig, &system, &["10.1.1.2"], 3);
        assert_eq!(rig.app.srv.upload_next, future);
        sample(&mut rig, &system, &["::1"], 1);
        sample(&mut rig, &system, &["::1"], 2);
        assert_eq!(rig.app.srv.upload_next, future);
    }

    #[test]
    fn only_one_probe_runs_and_terminal_shutdown_discards_its_result() {
        let mut rig = Rig::new();
        rig.app.start();
        rig.pump();
        rig.app.network_tick();
        rig.app.network_tick();
        let jobs = rig.app.take_jobs();
        assert_eq!(jobs.len(), 1);
        rig.app.shutdown();
        rig.take();
        rig.app.job_done(jobs.into_iter().next().unwrap().run());
        assert!(rig.app.take_output().commands.is_empty());
    }
}
