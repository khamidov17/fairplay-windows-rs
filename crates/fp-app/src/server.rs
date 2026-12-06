//! Flow module `server`: filled in by its owner. Fails closed until then.

use crate::api::*;
use crate::app::App;
use crate::config::AppConfig;
use crate::ports::Ports;

/// The state of this flow, owned by `App`.
pub(crate) struct ServerState {}

impl ServerState {
    pub(crate) fn new(_cfg: &AppConfig, _ports: &Ports) -> Self {
        Self {}
    }
}

impl App {
    pub(crate) fn server_event(&mut self, _event: &Event) {}

    pub(crate) fn server_tick(&mut self) {}

    pub(crate) fn server_query(&mut self, _view: ViewId, query: &Query) -> Answer {
        Answer::deny(query)
    }
}

impl App {
    /// Startup: a lock marker of the managed exam is on disk (the app died while locked): lock again.
    /// True when a lock was resumed.
    pub(crate) fn server_resume_marker(&mut self) -> bool {
        false
    }

    /// "Test my device" on the start page.
    pub(crate) fn server_device_test_from_start(&mut self) {}

    /// "Open my FairPlay exams" on the start page.
    pub(crate) fn server_open_my_exams(&mut self) {}
}
