//! Clipboard wipe (C# `ClipboardGuard`): clears the clipboard at lock and, while locked, only
//! when it actually changed (polled by sequence number), like the Mac pasteboard guard. When the
//! exam allows in-app copy/paste the clipboard is left alone.

use crate::events::{self, EventSink};
use crate::ports::{ClipboardHost, Clock};
use fp_core::clipboard::{self, ClipboardError, ClipboardWiper, PollResult};
use std::sync::Arc;

/// A failed-wipe event is rate-limited to once per this interval.
pub const FAIL_REPORT_INTERVAL_MS: u64 = clipboard::FAILURE_REPORT_MS;

/// The lock's clipboard guard: `fp_core::clipboard::ClipboardGuard` (sequence polling, atomic
/// wipe, rate-limited failure report) driven over the host's clipboard.
pub struct ClipboardGuard {
    host: Arc<dyn ClipboardHost>,
    clock: Arc<dyn Clock>,
    event: EventSink,
    core: clipboard::ClipboardGuard,
}

struct HostWiper<'a>(&'a dyn ClipboardHost);

impl ClipboardWiper for HostWiper<'_> {
    fn current_sequence(&mut self) -> Result<u32, ClipboardError> {
        self.0.sequence()
    }
    fn wipe_and_sequence(&mut self) -> Result<u32, ClipboardError> {
        self.0.clear_and_sequence()
    }
}

impl ClipboardGuard {
    pub fn new(host: Arc<dyn ClipboardHost>, clock: Arc<dyn Clock>, event: EventSink) -> Self {
        Self {
            host,
            clock,
            event,
            core: clipboard::ClipboardGuard::default(),
        }
    }

    /// Unconditional wipe (at lock: clears anything pre-loaded before the exam).
    pub fn clear_now(&mut self) {
        let result = self
            .core
            .clear_now(&mut HostWiper(self.host.as_ref()), self.clock.now_ms());
        self.report(result);
    }

    /// Poll: wipe only when the clipboard changed since the last check. With `allow_copy_paste`
    /// we never wipe: the change is accepted so in-app copy/paste works.
    pub fn clear_if_changed(&mut self, allow_copy_paste: bool) {
        let result = self.core.poll(
            &mut HostWiper(self.host.as_ref()),
            allow_copy_paste,
            self.clock.now_ms(),
        );
        self.report(result);
    }

    fn report(&self, result: PollResult) {
        // A failed wipe is NOT recorded as handled (the next poll retries the same change) and
        // is made server-visible, rate-limited by the core guard.
        if result == (PollResult::Failed { report: true }) {
            (self.event)(
                events::CLIPBOARD_WIPE_FAILED,
                "clipboard wipe failed (clipboard held by another window)",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{Events, FakeClipboard, FakeClock};
    use std::sync::atomic::Ordering;

    fn rig() -> (
        Arc<FakeClipboard>,
        Arc<FakeClock>,
        Arc<Events>,
        ClipboardGuard,
    ) {
        let host = Arc::new(FakeClipboard::new());
        let clock = Arc::new(FakeClock::default());
        let events = Arc::new(Events::default());
        let guard = ClipboardGuard::new(host.clone(), clock.clone(), events.sink());
        (host, clock, events, guard)
    }

    #[test]
    fn wipes_at_lock_then_only_on_change() {
        let (host, _, _, mut guard) = rig();
        guard.clear_now();
        assert_eq!(host.empties.load(Ordering::SeqCst), 1);
        guard.clear_if_changed(false);
        guard.clear_if_changed(false);
        assert_eq!(
            host.empties.load(Ordering::SeqCst),
            1,
            "nothing changed: no wipe"
        );
        host.seq.fetch_add(1, Ordering::SeqCst); // the student copied something
        guard.clear_if_changed(false);
        assert_eq!(host.empties.load(Ordering::SeqCst), 2);
        guard.clear_if_changed(false);
        assert_eq!(host.empties.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn allow_copy_paste_never_wipes() {
        let (host, _, _, mut guard) = rig();
        guard.clear_now();
        host.seq.fetch_add(1, Ordering::SeqCst);
        guard.clear_if_changed(true);
        host.seq.fetch_add(1, Ordering::SeqCst);
        guard.clear_if_changed(true);
        assert_eq!(host.empties.load(Ordering::SeqCst), 1);
        // and the accepted change is not wiped later either once copy/paste is off again
        guard.clear_if_changed(false);
        assert_eq!(host.empties.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_failed_wipe_is_retried_and_reported_rate_limited() {
        let (host, clock, events, mut guard) = rig();
        guard.clear_now();
        *host.empty_ok.lock().unwrap() = false;
        host.seq.fetch_add(1, Ordering::SeqCst);
        guard.clear_if_changed(false);
        guard.clear_if_changed(false);
        assert_eq!(
            host.empties.load(Ordering::SeqCst),
            3,
            "retried on every poll"
        );
        assert_eq!(
            events.of(events::CLIPBOARD_WIPE_FAILED).len(),
            1,
            "rate-limited"
        );
        clock.advance(FAIL_REPORT_INTERVAL_MS);
        guard.clear_if_changed(false);
        assert_eq!(events.of(events::CLIPBOARD_WIPE_FAILED).len(), 2);
        // once the wipe works the change is accepted
        *host.empty_ok.lock().unwrap() = true;
        guard.clear_if_changed(false);
        let before = host.empties.load(Ordering::SeqCst);
        guard.clear_if_changed(false);
        assert_eq!(host.empties.load(Ordering::SeqCst), before);
    }

    #[test]
    fn unprimed_guard_wipes_on_first_poll() {
        let (host, _, _, mut guard) = rig();
        guard.clear_if_changed(false);
        assert_eq!(host.empties.load(Ordering::SeqCst), 1);
    }
}
