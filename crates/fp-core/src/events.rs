#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Page,
    Server,
    Drop,
}

pub fn route(
    event_attempt: Option<&str>,
    event_lock_session: u64,
    current_attempt: Option<&str>,
    current_lock_session: u64,
) -> Route {
    match event_attempt.filter(|id| !id.is_empty()) {
        Some(id) if Some(id) == current_attempt => Route::Page,
        Some(_) => Route::Server,
        None if event_lock_session == current_lock_session => Route::Page,
        None => Route::Drop,
    }
}

pub fn keep(event_attempt: Option<&str>, locked_when_raised: bool) -> bool {
    event_attempt.is_some_and(|id| !id.is_empty()) || locked_when_raised
}

pub fn page_forwards_without_asking(path: &str) -> bool {
    let path = path.to_ascii_lowercase();
    ["/student/external/", "/student/external-done/"]
        .iter()
        .any(|prefix| path.starts_with(prefix) && path.len() > prefix.len())
}

#[derive(Debug, Clone, Default)]
pub struct PageReadiness {
    pending_navigation: Option<u64>,
    ready_before: bool,
    ready: bool,
}

impl PageReadiness {
    pub fn ready(&self) -> bool {
        self.ready
    }

    pub fn set_ready(&mut self, ready: bool) {
        self.ready = ready;
    }

    pub fn navigation_starting(&mut self, id: u64) {
        if self.pending_navigation.is_none() {
            self.ready_before = self.ready;
        }
        self.pending_navigation = Some(id);
        self.ready = false;
    }

    pub fn content_loading(&mut self) {
        self.pending_navigation = None;
        self.ready = false;
    }

    pub fn navigation_completed(&mut self, id: u64) {
        if self.pending_navigation == Some(id) {
            self.pending_navigation = None;
            self.ready = self.ready_before;
        }
    }
}
