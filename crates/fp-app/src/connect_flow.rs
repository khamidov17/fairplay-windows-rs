//! Connect v2 device exam. Filled in by its owner. Fails closed until then.

use crate::api::*;
use crate::app::App;
use crate::config::AppConfig;
use crate::ports::Ports;

/// The state of this flow, owned by `App`.
pub(crate) struct ConnectState {}

impl ConnectState {
    pub(crate) fn new(_cfg: &AppConfig, _ports: &Ports) -> Self {
        Self {}
    }
}

impl App {
    pub(crate) fn connect_event(&mut self, _event: &Event) {}

    pub(crate) fn connect_tick(&mut self) {}

    pub(crate) fn connect_query(&mut self, _view: ViewId, query: &Query) -> Answer {
        Answer::deny(query)
    }
}

impl App {
    /// Begin a Connect v2 exam for the challenge the site's first response carried.
    pub(crate) fn connect_begin(&mut self, _challenge: String, _page: url::Url) {}

    /// Startup and network change: deliver a leave left behind by an earlier run.
    pub(crate) fn connect_replay_pending(&mut self) {}

    /// True while an exam of this kind is being asked, created, locked or running.
    pub(crate) fn connect_busy(&self) -> bool {
        false
    }
}
