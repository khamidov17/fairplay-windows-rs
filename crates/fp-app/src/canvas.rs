//! Flow module `canvas`: filled in by its owner. Fails closed until then.

use crate::api::*;
use crate::app::App;
use crate::config::AppConfig;
use crate::ports::Ports;

/// The state of this flow, owned by `App`.
pub(crate) struct CanvasState {}

impl CanvasState {
    pub(crate) fn new(_cfg: &AppConfig, _ports: &Ports) -> Self {
        Self {}
    }
}

impl App {
    pub(crate) fn canvas_event(&mut self, _event: &Event) {}

    pub(crate) fn canvas_tick(&mut self) {}

    pub(crate) fn canvas_query(&mut self, _view: ViewId, query: &Query) -> Answer {
        Answer::deny(query)
    }
}
