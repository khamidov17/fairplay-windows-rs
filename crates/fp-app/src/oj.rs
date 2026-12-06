//! Flow module `oj`: filled in by its owner. Fails closed until then.

use crate::api::*;
use crate::app::App;
use crate::config::AppConfig;
use crate::ports::Ports;

/// The state of this flow, owned by `App`.
pub(crate) struct OjState {}

impl OjState {
    pub(crate) fn new(_cfg: &AppConfig, _ports: &Ports) -> Self {
        Self {}
    }
}

impl App {
    pub(crate) fn oj_event(&mut self, _event: &Event) {}

    pub(crate) fn oj_tick(&mut self) {}

    pub(crate) fn oj_query(&mut self, _view: ViewId, query: &Query) -> Answer {
        Answer::deny(query)
    }
}

impl App {
    /// "Continue to DKU OJ" on the start page: the whole native start (checks, question, lock, browser).
    pub(crate) fn oj_start(&mut self) {}

    /// Startup: a saved native lock exists: lock again before anything else is shown and reopen the OJ.
    /// True when a native lock was resumed.
    pub(crate) fn oj_resume_saved_lock(&mut self) -> bool {
        false
    }

    /// True while the native lock is in force or being set up.
    pub(crate) fn oj_active(&self) -> bool {
        false
    }
}
