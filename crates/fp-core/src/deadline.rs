use crate::native_trust::{Context, ContextState, NativeSession};

pub const GRACE_MILLIS: i128 = 20 * 60 * 1000;
pub const HARD_BOUND_MILLIS: i128 = 2 * 60 * 60 * 1000;
pub const PROBE_INTERVAL_MILLIS: u64 = 60 * 1000;
pub const EXPIRES_WINDOW_SECONDS: i128 = 60;
pub const MAX_DEADLINE_AHEAD_SECONDS: i128 = 36_500 * 86_400;
pub const REASON: &str = "exam time is over";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Wait,
    Probe,
    Release,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    ForeignSession,
    ClockReversed,
}

#[derive(Debug)]
pub struct DeadlineFailsafe {
    owner: [u8; 16],
    processed_generation: u64,
    last_tick: Option<u64>,
    release_at: Option<i128>,
    deadline: i64,
    last_probe: Option<u64>,
    no_extension: bool,
}

impl DeadlineFailsafe {
    pub fn new(session: &NativeSession) -> Self {
        Self {
            owner: session.deadline_observation().0,
            processed_generation: 0,
            last_tick: None,
            release_at: None,
            deadline: 0,
            last_probe: None,
            no_extension: false,
        }
    }

    pub fn armed(&self) -> bool {
        self.release_at.is_some()
    }

    pub fn observe(&mut self, session: &NativeSession, tick_millis: u64) -> Result<(), Error> {
        let (owner, accepted) = session.deadline_observation();
        if owner != self.owner {
            return Err(Error::ForeignSession);
        }
        if self
            .last_tick
            .is_some_and(|previous| tick_millis < previous)
        {
            self.disarm();
            if let Some((generation, _)) = accepted {
                self.processed_generation = generation;
            }
            return Err(Error::ClockReversed);
        }
        self.last_tick = Some(tick_millis);
        if let Some((generation, context)) = accepted
            && generation > self.processed_generation
        {
            self.processed_generation = generation;
            self.accept(context, tick_millis);
        }
        Ok(())
    }

    pub fn remaining_millis(
        &mut self,
        session: &NativeSession,
        tick_millis: u64,
    ) -> Result<Option<i128>, Error> {
        self.observe(session, tick_millis)?;
        Ok(self.release_at.map(|at| at - i128::from(tick_millis)))
    }

    pub fn next(&mut self, session: &NativeSession, tick_millis: u64) -> Result<Step, Error> {
        self.observe(session, tick_millis)?;
        let Some(at) = self.release_at else {
            return Ok(Step::Wait);
        };
        let now = i128::from(tick_millis);
        if now < at {
            return Ok(Step::Wait);
        }
        if self.no_extension || now >= at + HARD_BOUND_MILLIS {
            return Ok(Step::Release);
        }
        if self
            .last_probe
            .is_none_or(|last| tick_millis - last >= PROBE_INTERVAL_MILLIS)
        {
            self.last_probe = Some(tick_millis);
            return Ok(Step::Probe);
        }
        Ok(Step::Wait)
    }

    pub fn reset(&mut self) {
        self.disarm();
    }

    fn disarm(&mut self) {
        self.release_at = None;
        self.deadline = 0;
        self.last_probe = None;
        self.no_extension = false;
    }

    fn accept(&mut self, context: &Context, tick_millis: u64) {
        if context.on_hold()
            || !matches!(
                context.state(),
                ContextState::Active | ContextState::Finishing
            )
        {
            self.disarm();
            return;
        }
        let Some(deadline) = context.deadline() else {
            if context.state() != ContextState::Finishing {
                self.disarm();
            }
            return;
        };
        if deadline <= 0
            || i128::from(deadline) > i128::from(context.expires()) + MAX_DEADLINE_AHEAD_SECONDS
        {
            self.disarm();
            return;
        }
        let now = i128::from(tick_millis);
        self.no_extension =
            self.release_at.is_some_and(|at| now >= at) && deadline <= self.deadline;
        let remaining =
            i128::from(deadline) - (i128::from(context.expires()) - EXPIRES_WINDOW_SECONDS);
        self.release_at = Some(now + remaining * 1000 + GRACE_MILLIS);
        self.deadline = deadline;
        self.last_probe = None;
    }
}
