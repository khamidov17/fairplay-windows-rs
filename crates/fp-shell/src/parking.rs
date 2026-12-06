use std::time::Duration;

pub const KEEP_PARKED: Duration = Duration::from_secs(15 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Generation(u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Active,
    Parking {
        since: Duration,
        navigation: Option<u64>,
    },
    Parked {
        since: Duration,
    },
    Discard,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resume {
    Reuse(Generation),
    Discard,
}

pub struct BrowserParking {
    generation: Generation,
    state: State,
}

impl Default for BrowserParking {
    fn default() -> Self {
        Self {
            generation: Generation(1),
            state: State::Active,
        }
    }
}

impl BrowserParking {
    pub fn page_generation(&self) -> Option<Generation> {
        (self.state == State::Active).then_some(self.generation)
    }

    pub fn accepts_page_event(&self, generation: Generation) -> bool {
        self.page_generation() == Some(generation)
    }

    pub fn begin_park(&mut self, now: Duration) -> Option<Generation> {
        if self.state != State::Active {
            return None;
        }
        let Some(generation) = self.generation.0.checked_add(1) else {
            self.state = State::Discard;
            return None;
        };
        self.generation = Generation(generation);
        self.state = State::Parking {
            since: now,
            navigation: None,
        };
        Some(self.generation)
    }

    pub fn admit_blank(
        &mut self,
        generation: Generation,
        uri: &str,
        navigation: u64,
        redirected: bool,
    ) -> bool {
        if generation != self.generation || uri != "about:blank" || redirected {
            return false;
        }
        if let State::Parking {
            navigation: pending,
            ..
        } = &mut self.state
            && pending.is_none()
        {
            *pending = Some(navigation);
            return true;
        }
        false
    }

    pub fn complete_blank(
        &mut self,
        generation: Generation,
        navigation: u64,
        success: bool,
    ) -> bool {
        if generation != self.generation {
            return false;
        }
        let State::Parking {
            since,
            navigation: Some(expected),
        } = self.state
        else {
            return false;
        };
        if navigation != expected {
            return false;
        }
        self.state = if success {
            State::Parked { since }
        } else {
            State::Discard
        };
        success
    }

    pub fn resume(&mut self, now: Duration) -> Resume {
        if let State::Parked { since } = self.state
            && now.checked_sub(since).is_some_and(|age| age < KEEP_PARKED)
            && let Some(generation) = self.generation.0.checked_add(1)
        {
            self.generation = Generation(generation);
            self.state = State::Active;
            return Resume::Reuse(self.generation);
        }
        self.state = State::Discard;
        Resume::Discard
    }

    pub fn invalidate(&mut self) {
        self.state = State::Discard;
    }
}

#[cfg(windows)]
pub mod native {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2, ICoreWebView2_8, ICoreWebView2Controller,
    };
    use windows::core::{Interface, Result, w};

    pub fn park(controller: &ICoreWebView2Controller, webview: &ICoreWebView2) -> Result<()> {
        unsafe {
            webview.Stop()?;
            webview.cast::<ICoreWebView2_8>()?.SetIsMuted(true)?;
            controller.SetIsVisible(false)?;
            webview.Navigate(w!("about:blank"))
        }
    }

    pub fn resume(controller: &ICoreWebView2Controller, webview: &ICoreWebView2) -> Result<()> {
        unsafe {
            webview.cast::<ICoreWebView2_8>()?.SetIsMuted(false)?;
            controller.SetIsVisible(true)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parked(now: Duration) -> BrowserParking {
        let mut state = BrowserParking::default();
        let generation = state.begin_park(now).unwrap();
        assert!(state.admit_blank(generation, "about:blank", 42, false));
        assert!(state.complete_blank(generation, 42, true));
        state
    }

    #[test]
    fn home_immediately_invalidates_old_page_callbacks_and_binds_blank_completion() {
        let mut state = BrowserParking::default();
        let page = state.page_generation().unwrap();
        assert!(state.accepts_page_event(page));
        let parking = state.begin_park(Duration::from_secs(20)).unwrap();
        assert!(!state.accepts_page_event(page));
        assert!(!state.admit_blank(page, "about:blank", 1, false));
        assert!(!state.admit_blank(parking, "https://exam.example/", 2, false));
        assert!(!state.admit_blank(parking, "about:blank#fragment", 3, false));
        assert!(!state.admit_blank(parking, "about:blank", 4, true));
        assert!(state.admit_blank(parking, "about:blank", 5, false));
        assert!(!state.admit_blank(parking, "about:blank", 6, false));
        assert!(!state.complete_blank(parking, 4, true));
        assert!(state.complete_blank(parking, 5, true));
        assert!(!state.accepts_page_event(page));
        let Resume::Reuse(new_page) = state.resume(Duration::from_secs(21)) else {
            panic!("fresh parked view was not reused")
        };
        assert_ne!(new_page, page);
        assert!(state.accepts_page_event(new_page));
        assert!(!state.accepts_page_event(page));
        assert!(!state.complete_blank(parking, 5, true));
    }

    #[test]
    fn fifteen_minutes_is_exact_and_clock_reversal_discards() {
        let start = Duration::from_secs(50);
        assert!(matches!(
            parked(start).resume(start + KEEP_PARKED - Duration::from_nanos(1)),
            Resume::Reuse(_)
        ));
        assert_eq!(parked(start).resume(start + KEEP_PARKED), Resume::Discard);
        assert_eq!(
            parked(start).resume(start - Duration::from_nanos(1)),
            Resume::Discard
        );
    }

    #[test]
    fn failed_pending_and_wiped_views_cannot_be_reused() {
        let mut pending = BrowserParking::default();
        let generation = pending.begin_park(Duration::ZERO).unwrap();
        assert_eq!(pending.resume(Duration::from_secs(1)), Resume::Discard);
        assert!(!pending.admit_blank(generation, "about:blank", 1, false));
        let mut failed = BrowserParking::default();
        let generation = failed.begin_park(Duration::ZERO).unwrap();
        assert!(failed.admit_blank(generation, "about:blank", 1, false));
        assert!(!failed.complete_blank(generation, 1, false));
        assert_eq!(failed.resume(Duration::from_secs(1)), Resume::Discard);
        let mut wiped = parked(Duration::ZERO);
        wiped.invalidate();
        assert_eq!(wiped.resume(Duration::from_secs(1)), Resume::Discard);
    }
}
