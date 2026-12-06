#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Middle,
    SideOne,
    SideTwo,
    OtherSide,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transition {
    Down,
    Up,
    DoubleClick,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    pub button: Option<Button>,
    pub transition: Transition,
    pub injected: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub synthetic: u64,
    pub blocked_down: u64,
}

#[derive(Debug, Default)]
pub struct MouseSession {
    swallowed: u8,
    counts: Counts,
}

impl MouseSession {
    pub fn counts(&self) -> Counts {
        self.counts
    }

    pub fn observe(&mut self, sample: Sample, locked: bool) -> bool {
        if sample.injected {
            self.counts.synthetic = self.counts.synthetic.saturating_add(1);
        }
        let Some(button) = sample.button else {
            return false;
        };
        let bit = match button {
            Button::Middle => 1,
            Button::SideOne => 2,
            Button::SideTwo => 4,
            Button::OtherSide => 8,
        };
        match sample.transition {
            Transition::Down if locked => {
                self.swallowed |= bit;
                self.counts.blocked_down = self.counts.blocked_down.saturating_add(1);
                true
            }
            Transition::Up => {
                let blocked = locked || self.swallowed & bit != 0;
                self.swallowed &= !bit;
                blocked
            }
            Transition::DoubleClick if locked => {
                self.swallowed |= bit;
                true
            }
            _ => false,
        }
    }
}
