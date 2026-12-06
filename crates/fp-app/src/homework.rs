//! Flow module `homework`: filled in by its owner. Fails closed until then.

use crate::api::*;
use crate::app::App;
use crate::config::AppConfig;
use crate::ports::Ports;

/// The state of this flow, owned by `App`.
pub(crate) struct HomeworkState {}

impl HomeworkState {
    pub(crate) fn new(_cfg: &AppConfig, _ports: &Ports) -> Self {
        Self {}
    }
}

impl App {
    pub(crate) fn homework_event(&mut self, _event: &Event) {}

    pub(crate) fn homework_tick(&mut self) {}

    pub(crate) fn homework_query(&mut self, _view: ViewId, query: &Query) -> Answer {
        Answer::deny(query)
    }
}

impl App {
    /// `Command::Forward` of the homework login and remember actions.
    pub(crate) fn homework_forward(&mut self, _message: &fp_session::bridge::InMessage) {}

    /// `Command::AbortHomeworkLogin`.
    pub(crate) fn homework_abort(&mut self) {}
}
