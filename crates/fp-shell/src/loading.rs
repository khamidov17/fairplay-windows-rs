use std::sync::Arc;
use std::time::Duration;

pub const START_FRACTION: f64 = 0.08;
pub const CONTENT_LOADING_FRACTION: f64 = 0.30;
pub const DOM_FRACTION: f64 = 0.70;
pub const ALMOST_FRACTION: f64 = 0.90;
pub const STEP_DURATION: Duration = Duration::from_millis(250);

#[derive(Debug, Clone)]
pub struct Completion {
    owner: Arc<()>,
    generation: u64,
}

#[derive(Debug, Default)]
pub struct LoadingBar {
    owner: Arc<()>,
    generation: u64,
    visible: bool,
    completing: bool,
    fraction: f64,
}

impl LoadingBar {
    fn next_generation(&mut self) {
        if let Some(next) = self.generation.checked_add(1) {
            self.generation = next;
        } else {
            self.owner = Arc::new(());
            self.generation = 0;
        }
    }

    pub fn start(&mut self) {
        self.next_generation();
        self.fraction = if !self.visible || self.completing {
            START_FRACTION
        } else {
            self.fraction.max(START_FRACTION)
        };
        self.visible = true;
        self.completing = false;
    }

    pub fn advance(&mut self, fraction: f64) -> bool {
        if !self.visible || self.completing || !fraction.is_finite() {
            return false;
        }
        let fraction = fraction.min(ALMOST_FRACTION);
        if fraction <= self.fraction {
            return false;
        }
        self.fraction = fraction;
        true
    }

    pub fn complete(&mut self) -> Option<Completion> {
        if !self.visible {
            return None;
        }
        self.completing = true;
        self.fraction = 1.0;
        Some(Completion {
            owner: self.owner.clone(),
            generation: self.generation,
        })
    }

    pub fn is_current_completion(&self, completion: &Completion) -> bool {
        self.visible
            && self.completing
            && self.generation == completion.generation
            && Arc::ptr_eq(&self.owner, &completion.owner)
    }

    pub fn hide(&mut self, completion: &Completion) -> bool {
        if !self.is_current_completion(completion) {
            return false;
        }
        self.visible = false;
        self.completing = false;
        self.fraction = 0.0;
        true
    }

    pub fn reset(&mut self) {
        self.next_generation();
        self.visible = false;
        self.completing = false;
        self.fraction = 0.0;
    }

    pub fn visible(&self) -> bool {
        self.visible
    }

    pub fn completing(&self) -> bool {
        self.completing
    }

    pub fn fraction(&self) -> f64 {
        self.fraction
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_steps_move_forward_and_wait_for_completion_then_fade() {
        let mut bar = LoadingBar::default();
        assert!(!bar.visible());
        assert!(bar.complete().is_none());
        assert!(!bar.advance(DOM_FRACTION));
        bar.start();
        assert!(bar.visible());
        assert_eq!(bar.fraction(), START_FRACTION);
        assert!(bar.advance(CONTENT_LOADING_FRACTION));
        assert!(bar.advance(DOM_FRACTION));
        assert!(!bar.advance(CONTENT_LOADING_FRACTION));
        assert_eq!(bar.fraction(), DOM_FRACTION);
        assert!(bar.advance(0.99));
        assert_eq!(bar.fraction(), ALMOST_FRACTION);
        let completion = bar.complete().unwrap();
        assert!(bar.visible() && bar.completing());
        assert_eq!(bar.fraction(), 1.0);
        assert!(!bar.advance(0.5));
        assert!(bar.is_current_completion(&completion));
        assert!(bar.hide(&completion));
        assert!(!bar.hide(&completion));
        assert!(!bar.visible() && !bar.completing());
        assert_eq!(bar.fraction(), 0.0);
    }

    #[test]
    fn older_completion_cannot_animate_or_hide_a_new_load() {
        let mut bar = LoadingBar::default();
        bar.start();
        let old = bar.complete().unwrap();
        bar.start();
        assert_eq!(bar.fraction(), START_FRACTION);
        assert!(!bar.is_current_completion(&old));
        assert!(!bar.hide(&old));
        assert!(bar.visible() && !bar.completing());
        let current = bar.complete().unwrap();
        assert!(!bar.hide(&old));
        assert!(bar.hide(&current));
    }

    #[test]
    fn redirect_preserves_progress_and_park_invalidates_pending_fade() {
        let mut bar = LoadingBar::default();
        bar.start();
        bar.advance(DOM_FRACTION);
        bar.start();
        assert_eq!(bar.fraction(), DOM_FRACTION);
        let completion = bar.complete().unwrap();
        bar.reset();
        assert!(!bar.hide(&completion));
        assert_eq!(bar.fraction(), 0.0);
        bar.start();
        assert!(!bar.hide(&completion));
    }

    #[test]
    fn invalid_steps_cannot_corrupt_progress() {
        let mut bar = LoadingBar::default();
        bar.start();
        for invalid in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
            assert!(!bar.advance(invalid));
            assert_eq!(bar.fraction(), START_FRACTION);
        }
        assert!(bar.advance(f64::MAX));
        assert_eq!(bar.fraction(), ALMOST_FRACTION);
    }

    #[test]
    fn completion_is_bound_to_its_bar_even_after_generation_rollover() {
        let mut first = LoadingBar::default();
        let mut second = LoadingBar::default();
        first.start();
        second.start();
        let first_done = first.complete().unwrap();
        let second_done = second.complete().unwrap();
        assert!(!second.hide(&first_done));
        assert!(second.is_current_completion(&second_done));
        first.generation = u64::MAX;
        first.start();
        first.start();
        let new_done = first.complete().unwrap();
        assert!(!first.hide(&first_done));
        assert!(first.hide(&new_done));
    }
}
