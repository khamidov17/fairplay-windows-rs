//! Startup sequence. Filled in by its owner.

use crate::app::App;
use crate::config::AppConfig;
use crate::ports::Ports;

/// The state of this flow, owned by `App`.
pub(crate) struct StartupState {}

impl StartupState {
    pub(crate) fn new(_cfg: &AppConfig, _ports: &Ports) -> Self {
        Self {}
    }
}

impl App {
    /// Run the startup sequence (once). Output is collected with `take_output`.
    pub fn start(&mut self) {
        self.started = true;
    }
}
