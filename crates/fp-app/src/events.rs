//! Routing of every shell input to the flow that owns it. A view's kind decides who owns its events and
//! its synchronous questions; the flows never look at views of another kind.

use crate::api::*;
use crate::app::App;

impl App {
    /// One event from the shell. Output is collected with [`App::take_output`].
    pub fn handle(&mut self, event: Event) {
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
            Event::NativeGuardEvent { .. } => return,
            event => event,
        };
        self.startup_observe(&event);
        match &event {
            Event::Tick => {
                self.run_due_timers();
                self.tick_flows();
            }
            Event::ViewReady { view } => {
                self.view_ready(*view);
                self.route_view_event(*view, &event);
            }
            Event::SiteDataCleared { view, .. }
            | Event::ViewCloseRequested { view }
            | Event::ViewFailed { view, .. }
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
                // Global events go to every flow; each ignores what it does not own.
                self.server_event(&event);
                self.oj_event(&event);
                self.site_event(&event);
                self.canvas_event(&event);
                self.generic_event(&event);
                self.boxv_event(&event);
                self.homework_event(&event);
                self.connect_event(&event);
            }
        }
    }

    fn tick_flows(&mut self) {
        self.server_tick();
        self.oj_tick();
        self.site_tick();
        self.canvas_tick();
        self.generic_tick();
        self.boxv_tick();
        self.homework_tick();
        self.connect_tick();
    }

    fn route_view_event(&mut self, view: ViewId, event: &Event) {
        let Some(kind) = self.views.get(&view).map(|info| info.kind) else {
            return;
        };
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
