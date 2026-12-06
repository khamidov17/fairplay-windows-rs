//! Flow module `boxv`: filled in by its owner. Fails closed until then.

use crate::api::*;
use crate::app::App;
use crate::config::AppConfig;
use crate::ports::Ports;

/// The state of this flow, owned by `App`.
pub(crate) struct BoxState {}

impl BoxState {
    pub(crate) fn new(_cfg: &AppConfig, _ports: &Ports) -> Self {
        Self {}
    }
}

impl App {
    pub(crate) fn boxv_event(&mut self, _event: &Event) {}

    pub(crate) fn boxv_tick(&mut self) {}

    pub(crate) fn boxv_query(&mut self, _view: ViewId, query: &Query) -> Answer {
        Answer::deny(query)
    }
}

impl App {
    /// `Command::Forward` of `open_box` / `close_box`.
    pub(crate) fn box_forward(&mut self, _message: &fp_session::bridge::InMessage) {}

    /// `Command::CloseBox`.
    pub(crate) fn box_close(&mut self) {}
}
