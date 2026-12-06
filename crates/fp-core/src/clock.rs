use std::time::{Duration, Instant, SystemTime};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Estimate {
    pub now: SystemTime,
    pub from_server: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ServerClock {
    observation: Option<Observation>,
}

#[derive(Debug, Clone)]
struct Observation {
    server_time: SystemTime,
    tick: Instant,
    skew_millis: i128,
}

impl ServerClock {
    pub const MAX_SKEW: Duration = Duration::from_secs(120);

    pub fn observe(&mut self, server_time: SystemTime, local_time: SystemTime, tick: Instant) {
        if self
            .observation
            .as_ref()
            .is_some_and(|previous| tick < previous.tick)
        {
            return;
        }
        let skew_millis = match server_time.duration_since(local_time) {
            Ok(skew) => skew.as_millis() as i128,
            Err(skew) => -(skew.duration().as_millis() as i128),
        };
        self.observation = Some(Observation {
            server_time,
            tick,
            skew_millis,
        });
    }

    pub fn estimate(&self, local_time: SystemTime, tick: Instant) -> Option<Estimate> {
        match &self.observation {
            Some(observation) => Some(Estimate {
                now: observation
                    .server_time
                    .checked_add(tick.checked_duration_since(observation.tick)?)?,
                from_server: true,
            }),
            None => Some(Estimate {
                now: local_time,
                from_server: false,
            }),
        }
    }

    pub fn skew_millis(&self) -> Option<i128> {
        self.observation.as_ref().map(|o| o.skew_millis)
    }

    pub fn clock_wrong(&self) -> bool {
        self.skew_millis()
            .is_some_and(|skew| skew.unsigned_abs() > Self::MAX_SKEW.as_millis())
    }
}
