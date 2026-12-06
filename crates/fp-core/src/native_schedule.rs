use std::time::{Duration, SystemTime};

pub const RENEW_INTERVAL: Duration = Duration::from_secs(20);
pub const HOLD_INTERVAL: Duration = Duration::from_secs(10);
pub const WATCH_INTERVAL: Duration = Duration::from_secs(5);
pub const RETRY_AFTER_CAP: Duration = Duration::from_secs(30);
pub const POLICY_WINDOW: Duration = Duration::from_secs(90);
pub const JITTER_FRACTION: f64 = 0.2;
pub const UNSUPPORTED_AFTER_404S: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidRandom,
    TimeOverflow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pace {
    Renew,
    Hold,
    Watch,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RetryAfter(f64);

impl RetryAfter {
    pub fn parse(header: &str) -> Option<Self> {
        if header.len() > 256 {
            return None;
        }
        let seconds: f64 = header.trim().parse().ok()?;
        (seconds.is_finite() && seconds >= 0.0).then_some(Self(seconds))
    }

    pub fn seconds(self) -> f64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    Success,
    Overloaded(Option<RetryAfter>),
    Other,
}

pub fn is_overloaded(status: Option<u16>, transport_failed: bool) -> bool {
    transport_failed || matches!(status, None | Some(429 | 500..=599))
}

pub fn policy_expiry(
    signed_expires: SystemTime,
    received_at: SystemTime,
) -> Result<SystemTime, Error> {
    let floor = received_at
        .checked_add(POLICY_WINDOW)
        .ok_or(Error::TimeOverflow)?;
    Ok(signed_expires.max(floor))
}

fn unit_random(random: f64) -> Result<f64, Error> {
    if !random.is_finite() {
        return Err(Error::InvalidRandom);
    }
    Ok(random.clamp(0.0, 1.0))
}

pub fn interval(pace: Pace, random: f64) -> Result<Duration, Error> {
    let random = unit_random(random)?;
    let base = match pace {
        Pace::Renew => RENEW_INTERVAL,
        Pace::Hold => HOLD_INTERVAL,
        Pace::Watch => WATCH_INTERVAL,
    };
    Ok(Duration::from_secs_f64(
        base.as_secs_f64() * (1.0 + JITTER_FRACTION * (2.0 * random - 1.0)),
    ))
}

fn step(failures: u64) -> f64 {
    match failures {
        0 | 1 => 2.0,
        2 => 4.0,
        3 => 8.0,
        4 => 16.0,
        _ => 30.0,
    }
}

#[derive(Debug, Default)]
pub struct RenewSchedule {
    failures: u64,
}

impl RenewSchedule {
    pub fn failures(&self) -> u64 {
        self.failures
    }

    pub fn next(&mut self, outcome: Outcome, pace: Pace, random: f64) -> Result<Duration, Error> {
        let random = unit_random(random)?;
        match outcome {
            Outcome::Success => {
                self.failures = 0;
                interval(pace, random)
            }
            Outcome::Overloaded(retry_after) => {
                self.failures = self.failures.saturating_add(1);
                let step = step(self.failures);
                let wait = step / 2.0 + random * step / 2.0;
                let wait = retry_after.map_or(wait, |retry| {
                    wait.max(retry.seconds().min(RETRY_AFTER_CAP.as_secs_f64()))
                });
                Ok(Duration::from_secs_f64(wait))
            }
            Outcome::Other => interval(pace, random),
        }
    }

    pub fn reset(&mut self) {
        self.failures = 0;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Renew,
    State,
}

#[derive(Debug)]
pub struct PollPlan {
    last_renew: Option<Duration>,
    renew_due: bool,
    state_unsupported: bool,
    consecutive_404s: u8,
}

impl Default for PollPlan {
    fn default() -> Self {
        Self {
            last_renew: None,
            renew_due: true,
            state_unsupported: false,
            consecutive_404s: 0,
        }
    }
}

impl PollPlan {
    pub fn next(&self, now: Duration) -> Kind {
        if self.state_unsupported
            || self.renew_due
            || self.last_renew.is_none_or(|last| {
                now.checked_sub(last)
                    .is_none_or(|elapsed| elapsed >= RENEW_INTERVAL)
            })
        {
            Kind::Renew
        } else {
            Kind::State
        }
    }

    pub fn renew_succeeded(&mut self, now: Duration) {
        self.last_renew = Some(now);
        self.renew_due = false;
    }

    pub fn renew_failed(&mut self) {
        self.renew_due = true;
    }

    pub fn schedule_outcome(kind: Kind, outcome: Outcome) -> Outcome {
        match (kind, outcome) {
            (Kind::State, Outcome::Success) => Outcome::Other,
            _ => outcome,
        }
    }

    pub fn state_failed(&mut self, status: Option<u16>) -> bool {
        match status {
            Some(405 | 501) => self.state_unsupported = true,
            Some(404) => {
                self.consecutive_404s = self.consecutive_404s.saturating_add(1);
                if self.consecutive_404s >= UNSUPPORTED_AFTER_404S {
                    self.state_unsupported = true;
                }
            }
            _ => self.consecutive_404s = 0,
        }
        self.state_unsupported
    }

    pub fn state_succeeded(&mut self) {
        self.consecutive_404s = 0;
    }

    pub fn state_unsupported(&self) -> bool {
        self.state_unsupported
    }

    pub fn bound_pace(&self) -> Pace {
        if self.state_unsupported {
            Pace::Renew
        } else {
            Pace::Watch
        }
    }

    /// The light state GET between renews is the session itself.
    pub fn state_path(session: &str) -> String {
        format!("session/{session}")
    }

    pub fn is_state_path(path: &str) -> bool {
        path.strip_prefix("session/")
            .is_some_and(|rest| !rest.contains('/'))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exhausted_counters_saturate_without_resetting_backoff_or_support_state() {
        let mut schedule = RenewSchedule { failures: u64::MAX };
        assert_eq!(
            schedule.next(Outcome::Overloaded(None), Pace::Watch, 1.0),
            Ok(RETRY_AFTER_CAP)
        );
        assert_eq!(schedule.failures(), u64::MAX);
        let mut plan = PollPlan {
            consecutive_404s: u8::MAX,
            ..PollPlan::default()
        };
        assert!(plan.state_failed(Some(404)));
        assert_eq!(plan.consecutive_404s, u8::MAX);
    }
}
