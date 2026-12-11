//! Routing of every shell input to the flow that owns it. A view's kind decides who owns its events and
//! its synchronous questions; the flows never look at views of another kind.

use crate::api::*;
use crate::app::App;

impl App {
    /// One event from the shell. Output is collected with [`App::take_output`].
    pub fn handle(&mut self, event: Event) {
        if self.terminal() {
            return;
        }
        if self.generic_aborting() {
            match &event {
                Event::Tick => {
                    self.run_due_timers();
                    self.server_net_tick();
                }
                Event::SiteDataCleared { .. } => self.generic_event(&event),
                Event::ViewReady { view }
                    if self
                        .generic
                        .exam
                        .as_ref()
                        .is_some_and(|exam| exam.view == *view) =>
                {
                    self.view_ready(*view);
                }
                _ => {}
            }
            return;
        }
        let event = match event {
            Event::NativeGuardEvent {
                generation,
                kind,
                detail,
            } if generation != 0
                && generation == self.lock_generation()
                && self.lock_owner().is_some() =>
            {
                Event::GuardEvent { kind, detail }
            }
            Event::NativeGuardEvent { .. }
            | Event::ProcessFailed {
                kind: ProcessFailure::Hung | ProcessFailure::GpuLost,
                ..
            } => return,
            event => event,
        };
        self.startup_observe(&event);
        self.cookie_event(&event);
        match &event {
            Event::Tick => {
                self.run_due_timers();
                if !self.terminal() {
                    self.tick_flows();
                }
            }
            Event::ViewReady { view } => {
                self.view_ready(*view);
                self.cookie_tick();
                self.route_view_event(*view, &event);
            }
            Event::ScriptResult { view, .. }
            | Event::SiteDataCleared { view, .. }
            | Event::ViewCloseRequested { view }
            | Event::ViewFailed { view, .. }
            | Event::NavigationFailure { view, .. }
            | Event::NavigationCompleted { view, .. }
            | Event::SourceChanged { view, .. }
            | Event::ContentLoading { view }
            | Event::TitleChanged { view, .. }
            | Event::PageMessage { view, .. }
            | Event::MainFrameResponse { view, .. }
            | Event::ProcessFailed { view, .. }
            | Event::DownloadFinished { view, .. } => {
                if let Event::SourceChanged { view, url } = &event
                    && let Some(info) = self.views.get_mut(view)
                {
                    info.source = url.clone();
                }
                self.route_view_event(*view, &event)
            }
            Event::DialogResult { id, result } => self.dialog_result(*id, result.clone()),
            _ => {
                for handle in [
                    Self::server_event,
                    Self::oj_event,
                    Self::site_event,
                    Self::canvas_event,
                    Self::generic_event,
                    Self::boxv_event,
                    Self::homework_event,
                    Self::connect_event,
                ] {
                    if self.terminal() {
                        break;
                    }
                    handle(self, &event);
                }
                self.idle_close(&event);
            }
        }
    }

    /// The window's close button (or Alt+F4) while nothing holds the student in: no lock, no exam, no start in
    /// progress and no preview. Every flow that owns a state answers `CloseRequested` itself; when none did, the
    /// app is idle and closing it must work (it did not: the window could never be closed).
    fn idle_close(&mut self, event: &Event) {
        if matches!(event, Event::CloseRequested)
            && !self.terminal()
            && !self.lock_held()
            && !self.connect_busy()
            && !self.external_active()
            && !self.oj_active()
            && !self.p.lock.is_previewing()
        {
            self.quit(0);
        }
    }

    fn tick_flows(&mut self) {
        for tick in [
            Self::battery_tick,
            Self::network_tick,
            Self::server_tick,
            Self::oj_tick,
            Self::site_tick,
            Self::canvas_tick,
            Self::generic_tick,
            Self::boxv_tick,
            Self::homework_tick,
            Self::connect_tick,
        ] {
            if self.terminal() {
                break;
            }
            tick(self);
        }
    }

    fn route_view_event(&mut self, view: ViewId, event: &Event) {
        let Some(kind) = self.views.get(&view).map(|info| info.kind) else {
            return;
        };
        self.battery_event(event);
        match kind {
            ViewKind::ServerPage => self.server_event(event),
            ViewKind::OjNative => self.oj_event(event),
            ViewKind::Site => self.site_event(event),
            ViewKind::ConnectExam => self.connect_event(event),
            ViewKind::Canvas => self.canvas_event(event),
            ViewKind::External => self.generic_event(event),
            ViewKind::Box => self.boxv_event(event),
            ViewKind::Homework => self.homework_event(event),
        }
    }

    /// A synchronous WebView2 question. Anything on a view the app does not know is refused.
    pub fn query(&mut self, view: ViewId, query: &Query) -> Answer {
        if self.terminal()
            || (self.generic_aborting()
                && self
                    .generic
                    .exam
                    .as_ref()
                    .is_none_or(|exam| exam.view != view))
        {
            return Answer::deny(query);
        }
        let Some(kind) = self.views.get(&view).map(|info| info.kind) else {
            return Answer::deny(query);
        };
        match kind {
            ViewKind::ServerPage => self.server_query(view, query),
            ViewKind::OjNative => self.oj_query(view, query),
            ViewKind::Site => self.site_query(view, query),
            ViewKind::ConnectExam => self.connect_query(view, query),
            ViewKind::Canvas => self.canvas_query(view, query),
            ViewKind::External => self.generic_query(view, query),
            ViewKind::Box => self.boxv_query(view, query),
            ViewKind::Homework => self.homework_query(view, query),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{Rig, SERVER, reply};
    use serde_json::json;

    #[test]
    fn closing_an_idle_app_quits() {
        let mut rig = Rig::new();
        rig.pump();
        rig.take();
        rig.send(Event::CloseRequested);
        assert!(rig.saw(|command| matches!(command, UiCommand::Quit { code: 0 })));
    }

    #[test]
    fn quit_is_terminal_for_page_events_jobs_timers_and_commands() {
        let mut rig = Rig::new();
        let view = rig.app.server_view();
        rig.pump();
        rig.send(Event::ViewReady { view });
        rig.app.after(std::time::Duration::ZERO, |app| app.quit(76));
        rig.app.after(std::time::Duration::ZERO, |app| {
            app.notice("timer after quit", true);
        });
        rig.app.spawn(
            || (),
            |app, ()| {
                app.notice("job after quit", true);
            },
        );
        let job = rig.app.take_jobs().pop().unwrap();
        rig.take();
        rig.send(Event::Tick);
        rig.app.job_done(job.run());
        rig.send(Event::PageMessage {
            view,
            source: format!("{SERVER}/student"),
            json: json!({"action":"lock", "attempt_id":"a", "session":"s", "token":"t"})
                .to_string(),
        });
        rig.send(Event::Toolbar(ToolbarAction::Address(
            "https://example.org/".into(),
        )));
        rig.app.emit(UiCommand::Quit { code: 0 });
        rig.pump();
        assert_eq!(rig.app.quit_code(), Some(76));
        let commands = rig.take();
        assert_eq!(commands.len(), 1, "{commands:?}");
        assert!(matches!(commands[0], UiCommand::Quit { code: 76 }));
        assert!(rig.app.take_jobs().is_empty());
        assert_eq!(rig.helper.0.lock().unwrap().started, 0);
    }

    #[test]
    fn delayed_native_guard_event_cannot_be_attributed_to_a_later_exam() {
        let mut rig = Rig::new();
        rig.net.when("/events", |_| reply(200, json!({})));
        let view = rig.app.server_view();
        rig.pump();
        rig.send(Event::ViewReady { view });
        rig.send(Event::SourceChanged {
            view,
            url: format!("{SERVER}/student"),
        });
        let page = |value: serde_json::Value| Event::PageMessage {
            view,
            source: format!("{SERVER}/student"),
            json: value.to_string(),
        };
        rig.send(page(json!({"action":"hello"})));
        rig.send(page(json!({"action":"lock", "attempt_id":"old-attempt", "session":"old-session", "token":"old-token"})));
        let old_generation = rig.app.lock_generation();
        rig.app.server_unlock_exam("test signed release", false);
        rig.pump();
        rig.send(page(json!({"action":"lock", "attempt_id":"new-attempt", "session":"new-session", "token":"new-token"})));
        let generation = rig.app.lock_generation();
        assert!(generation > old_generation);
        rig.send(page(json!({"action":"hello"})));
        rig.send(page(json!({"action":"flushEvents"})));
        rig.net.clear_log();
        rig.take();
        rig.send(Event::NativeGuardEvent {
            generation: old_generation,
            kind: "focus_lost".into(),
            detail: "old-lock-event".into(),
        });
        assert!(rig.net.seen_to("/events").is_empty());
        assert!(!rig.saw(|command| matches!(command, UiCommand::RunScript { script, .. } if script.contains("old-lock-event"))));
        rig.send(Event::NativeGuardEvent {
            generation,
            kind: "focus_lost".into(),
            detail: "new-lock-event".into(),
        });
        assert!(rig.saw(|command| matches!(command, UiCommand::RunScript { script, .. } if script.contains("new-lock-event"))), "{:?}", rig.take());
        assert!(!rig.saw(|command| matches!(command, UiCommand::RunScript { script, .. } if script.contains("old-lock-event"))));
    }
}
