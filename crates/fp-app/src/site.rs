//! Flow module `site`: filled in by its owner. Fails closed until then.

use crate::api::*;
use crate::app::App;
use crate::config::AppConfig;
use crate::ports::Ports;

/// The state of this flow, owned by `App`.
pub(crate) struct SiteState {}

impl SiteState {
    pub(crate) fn new(_cfg: &AppConfig, _ports: &Ports) -> Self {
        Self {}
    }
}

impl App {
    pub(crate) fn site_event(&mut self, _event: &Event) {}

    pub(crate) fn site_tick(&mut self) {}

    pub(crate) fn site_query(&mut self, _view: ViewId, query: &Query) -> Answer {
        Answer::deny(query)
    }
}

impl App {
    /// A parked unlocked browser never stays through a lock: wipe it (`Command::WipeSite`, exam start).
    pub(crate) fn site_wipe(&mut self) {}

    /// Startup: an exam page kept for 60 s when the app ended is swept; only its marker remains.
    pub(crate) fn site_recover(&mut self) {}

    /// Show the native start page (search bar, top sites, links), optionally with a notice.
    pub(crate) fn site_show_start(&mut self, _notice: Option<String>) {}

    /// A `fairplay://` link: open it in the site browser (never while locked or an exam is busy).
    pub(crate) fn open_fairplay_link(&mut self, _url: &str) {}
}
