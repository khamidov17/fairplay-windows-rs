//! `Clock` over the Windows interrupt-time counter (counts sleep, never goes back) and the server's `Date`.

use crate::ports::Clock;
use fp_core::clock::ServerClock;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub struct WinClock {
    /// The largest interrupt time returned so far, in microseconds: the reading never decreases.
    last: AtomicU64,
    server: Mutex<ServerClock>,
}

impl WinClock {
    pub fn new() -> Self {
        Self {
            last: AtomicU64::new(0),
            server: Mutex::new(ServerClock::default()),
        }
    }

    fn server(&self) -> std::sync::MutexGuard<'_, ServerClock> {
        self.server.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Default for WinClock {
    fn default() -> Self {
        Self::new()
    }
}

fn unix_ms(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => after.as_millis().min(i64::MAX as u128) as i64,
        Err(before) => -(before.duration().as_millis().min(i64::MAX as u128) as i64),
    }
}

impl Clock for WinClock {
    fn mono(&self) -> Duration {
        let now =
            u64::try_from(fp_windows::runtime::interrupt_time().as_micros()).unwrap_or(u64::MAX);
        let previous = self.last.fetch_max(now, Ordering::AcqRel);
        Duration::from_micros(now.max(previous))
    }

    fn wall_ms(&self) -> i64 {
        unix_ms(SystemTime::now())
    }

    fn server_ms(&self) -> i64 {
        let local = SystemTime::now();
        match self.server().estimate(local, Instant::now()) {
            Some(estimate) => unix_ms(estimate.now),
            None => unix_ms(local),
        }
    }

    fn observe_server(&self, date: SystemTime, local: SystemTime, tick: Instant) {
        self.server().observe(date, local, tick);
    }

    fn skew_seconds(&self) -> Option<i64> {
        let server = self.server();
        if server.clock_wrong() {
            server.skew_millis().map(|ms| (ms / 1000) as i64)
        } else {
            None
        }
    }
}
