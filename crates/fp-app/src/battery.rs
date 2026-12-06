use crate::api::{Event, UiCommand, ViewId, ViewKind};
use crate::app::App;
use std::time::Duration;

#[derive(Default)]
pub(crate) struct BatteryState {
    next: Duration,
}

impl App {
    pub(crate) fn battery_tick(&mut self) {
        if self.terminal() || !self.started || self.now() < self.battery.next {
            return;
        }
        self.battery.next = self.now() + Duration::from_secs(60);
        let views: Vec<_> = self
            .views
            .iter()
            .filter_map(|(id, info)| (info.kind == ViewKind::ServerPage).then_some(*id))
            .collect();
        for view in views {
            self.push_battery(view);
        }
    }

    pub(crate) fn battery_event(&mut self, event: &Event) {
        if let Event::NavigationCompleted { view, .. } = event {
            self.push_battery(*view);
        }
    }

    fn push_battery(&mut self, view: ViewId) {
        if self.terminal() {
            return;
        }
        let allowed = self.views.get(&view).is_some_and(|info| {
            info.kind == ViewKind::ServerPage
                && info.ready
                && url::Url::parse(&info.source)
                    .is_ok_and(|url| crate::server::is_server(&self.cfg, &url))
        });
        if !allowed {
            return;
        }
        let Some(script) = self
            .p
            .system
            .battery_reading()
            .and_then(fp_core::battery::Reading::script)
        else {
            return;
        };
        let origin = serde_json::to_string(&self.cfg.server_url().origin().ascii_serialization())
            .expect("origin JSON");
        self.emit(UiCommand::RunScript {
            view,
            script: format!("if(location.origin==={origin}){{{script}}}"),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::ProfileKind;
    use crate::testkit::{FakeSystem, Rig, SERVER};
    use std::sync::Arc;

    fn setup() -> (Rig, Arc<FakeSystem>, ViewId) {
        let mut rig = Rig::new();
        let system = Arc::new(FakeSystem::default());
        rig.app.p.system = system.clone();
        rig.app.start();
        rig.pump();
        let view = rig.app.open_view(ViewKind::ServerPage, ProfileKind::Shared);
        rig.app.views.get_mut(&view).unwrap().ready = true;
        rig.app.views.get_mut(&view).unwrap().source = SERVER.into();
        rig.take();
        (rig, system, view)
    }
    fn battery_commands(rig: &mut Rig) -> Vec<UiCommand> {
        rig.app.take_output().commands.into_iter().filter(|c| matches!(c,UiCommand::RunScript {script,..} if script.contains("fairplayBattery"))).collect()
    }
    #[test]
    fn completion_and_sixty_second_ticks_push_only_owned_main_page() {
        let (mut rig, system, view) = setup();
        *system.battery.lock().unwrap() = Some(fp_core::battery::Reading {
            percent: 45,
            charging: false,
        });
        rig.app.battery_event(&Event::NavigationCompleted {
            view,
            nav_id: 1,
            ok: true,
            url: SERVER.into(),
            http_status: Some(200),
        });
        let commands = battery_commands(&mut rig);
        assert_eq!(commands.len(), 1);
        assert!(
            matches!(&commands[0],UiCommand::RunScript {script,..} if script.contains("level:0.45,charging:false") && script.contains("location.origin==="))
        );
        rig.app.battery_tick();
        assert_eq!(battery_commands(&mut rig).len(), 1);
        rig.clock.advance(Duration::from_secs(59));
        rig.app.battery_tick();
        assert!(battery_commands(&mut rig).is_empty());
        rig.clock.advance(Duration::from_secs(1));
        rig.app.battery_tick();
        assert_eq!(battery_commands(&mut rig).len(), 1);
        rig.app.views.get_mut(&view).unwrap().source = "https://external.test/".into();
        rig.clock.advance(Duration::from_secs(60));
        rig.app.battery_tick();
        assert!(battery_commands(&mut rig).is_empty());
        rig.app.views.get_mut(&view).unwrap().source = SERVER.into();
        rig.app.views.get_mut(&view).unwrap().kind = ViewKind::OjNative;
        rig.clock.advance(Duration::from_secs(60));
        rig.app.battery_tick();
        assert!(battery_commands(&mut rig).is_empty());
    }
    #[test]
    fn unknown_unready_and_terminal_power_never_publish() {
        let (mut rig, system, view) = setup();
        *system.battery.lock().unwrap() = None;
        rig.app.push_battery(view);
        assert!(battery_commands(&mut rig).is_empty());
        *system.battery.lock().unwrap() = Some(fp_core::battery::Reading {
            percent: 100,
            charging: true,
        });
        rig.app.views.get_mut(&view).unwrap().ready = false;
        rig.app.push_battery(view);
        assert!(battery_commands(&mut rig).is_empty());
        rig.app.views.get_mut(&view).unwrap().ready = true;
        rig.app.shutdown();
        rig.app.push_battery(view);
        assert!(battery_commands(&mut rig).is_empty());
    }
}
