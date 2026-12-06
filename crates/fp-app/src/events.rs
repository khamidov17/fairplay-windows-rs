//! Routing of every shell input to the flow that owns it. A view's kind decides who owns its events and
//! its synchronous questions; the flows never look at views of another kind.

use crate::api::*;
use crate::app::App;

impl App {
    /// One event from the shell. Output is collected with [`App::take_output`].
    pub fn handle(&mut self, event: Event) {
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
            Event::ViewFailed { view, .. }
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
