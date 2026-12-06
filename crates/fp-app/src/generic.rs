//! Flow module `generic`: filled in by its owner. Fails closed until then.

use crate::api::*;
use crate::app::App;
use crate::config::AppConfig;
use crate::ports::Ports;

/// The state of this flow, owned by `App`.
pub(crate) struct GenericState {}

impl GenericState {
    pub(crate) fn new(_cfg: &AppConfig, _ports: &Ports) -> Self {
        Self {}
    }
}

impl App {
    pub(crate) fn generic_event(&mut self, _event: &Event) {}

    pub(crate) fn generic_tick(&mut self) {}

    pub(crate) fn generic_query(&mut self, _view: ViewId, query: &Query) -> Answer {
        Answer::deny(query)
    }
}

impl App {
    /// `Command::OpenExternal`: a generic website exam or a Canvas exam asked for by the exam page.
    pub(crate) fn open_external(&mut self, _message: fp_session::bridge::InMessage) {}

    /// Startup: a leave that was covering when the app died is finished now (never relocks).
    pub(crate) fn generic_recover(&mut self) {}

    /// True while a website exam (generic or Canvas) is on screen.
    pub(crate) fn external_active(&self) -> bool {
        false
    }
}
