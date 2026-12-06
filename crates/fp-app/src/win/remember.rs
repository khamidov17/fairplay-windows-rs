use crate::RememberDevice;
use fp_session::homework::{RememberGateResult, StoreError};
use fp_windows::remember_store::RememberStore;
use fp_windows::user_consent::{self, ConsentResult};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const FRESH: Duration = Duration::from_secs(60);

trait Gate: Send + Sync {
    fn available(&self, stopped: &AtomicBool) -> bool;
    fn verify(&self, owner: isize, reason: &str, stopped: &AtomicBool) -> ConsentResult;
}

struct NativeGate;
impl Gate for NativeGate {
    fn available(&self, stopped: &AtomicBool) -> bool {
        user_consent::available(stopped)
    }
    fn verify(&self, owner: isize, reason: &str, stopped: &AtomicBool) -> ConsentResult {
        user_consent::verify(owner, reason, stopped)
    }
}

struct State {
    stopped: AtomicBool,
    available: AtomicBool,
    refreshing: AtomicBool,
    prompting: AtomicBool,
    checked: Mutex<Option<Instant>>,
    gate: Arc<dyn Gate>,
    changed: Arc<dyn Fn() + Send + Sync>,
}

pub struct WinRememberDevice {
    owner: isize,
    store: RememberStore,
    state: Arc<State>,
}

impl WinRememberDevice {
    pub fn new(directory: PathBuf, owner: isize, changed: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self::with_gate(directory, owner, changed, Arc::new(NativeGate))
    }

    fn with_gate(
        directory: PathBuf,
        owner: isize,
        changed: Arc<dyn Fn() + Send + Sync>,
        gate: Arc<dyn Gate>,
    ) -> Self {
        Self {
            owner,
            store: RememberStore::new(directory),
            state: Arc::new(State {
                stopped: AtomicBool::new(false),
                available: AtomicBool::new(false),
                refreshing: AtomicBool::new(false),
                prompting: AtomicBool::new(false),
                checked: Mutex::new(None),
                gate,
                changed,
            }),
        }
    }
}

struct Prompt<'a>(&'a AtomicBool);
impl Drop for Prompt<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl RememberDevice for WinRememberDevice {
    fn cancel(&self) {
        self.state.stopped.store(true, Ordering::Release);
        self.state.available.store(false, Ordering::Release);
    }

    fn can_gate(&self) -> bool {
        let state = &self.state;
        if state.stopped.load(Ordering::Acquire) || self.owner == 0 {
            return false;
        }
        let stale = state
            .checked
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_none_or(|checked| checked.elapsed() > FRESH);
        if stale
            && state
                .refreshing
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            let state = state.clone();
            let worker = std::thread::Builder::new()
                .name("fairplay-hello-availability".into())
                .spawn(move || {
                    let available = state.gate.available(&state.stopped);
                    *state
                        .checked
                        .lock()
                        .unwrap_or_else(|error| error.into_inner()) = Some(Instant::now());
                    let old = state.available.swap(available, Ordering::AcqRel);
                    state.refreshing.store(false, Ordering::Release);
                    if old != available && !state.stopped.load(Ordering::Acquire) {
                        (state.changed)();
                    }
                });
            if worker.is_err() {
                self.state.refreshing.store(false, Ordering::Release);
            }
        }
        state.available.load(Ordering::Acquire) && !state.stopped.load(Ordering::Acquire)
    }

    fn is_working(&self) -> bool {
        !self.state.stopped.load(Ordering::Acquire) && self.store.is_working()
    }
    fn save(&self, token: &str, name: &str) -> Result<(), StoreError> {
        if self.state.stopped.load(Ordering::Acquire) {
            return Err(StoreError);
        }
        self.store.save(token, name).map_err(|_| StoreError)
    }
    fn load(&self) -> Result<Option<String>, StoreError> {
        if self.state.stopped.load(Ordering::Acquire) {
            return Err(StoreError);
        }
        self.store
            .load()
            .map(|value| value.map(|token| token.to_string()))
            .map_err(|_| StoreError)
    }
    fn forget(&self) {
        let _ = self.store.forget();
    }
    fn name(&self) -> Option<String> {
        self.store.name()
    }

    fn prompt(&self, reason: &str) -> RememberGateResult {
        if self.state.stopped.load(Ordering::Acquire)
            || self
                .state
                .prompting
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            return RememberGateResult::Failed;
        }
        let _prompt = Prompt(&self.state.prompting);
        let result = self
            .state
            .gate
            .verify(self.owner, reason, &self.state.stopped);
        if self.state.stopped.load(Ordering::Acquire) {
            return RememberGateResult::Failed;
        }
        match result {
            ConsentResult::Verified => RememberGateResult::Passed,
            ConsentResult::Cancelled => RememberGateResult::Cancelled,
            ConsentResult::Failed => RememberGateResult::Failed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct FakeGate {
        checks: AtomicUsize,
        prompts: AtomicUsize,
        hold: AtomicBool,
    }
    impl Gate for FakeGate {
        fn available(&self, stopped: &AtomicBool) -> bool {
            self.checks.fetch_add(1, Ordering::AcqRel);
            !stopped.load(Ordering::Acquire)
        }
        fn verify(&self, _: isize, _: &str, stopped: &AtomicBool) -> ConsentResult {
            self.prompts.fetch_add(1, Ordering::AcqRel);
            while self.hold.load(Ordering::Acquire) && !stopped.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(5));
            }
            ConsentResult::Verified
        }
    }

    #[test]
    fn availability_is_nonblocking_cached_single_refresh_and_shutdown_cancelled() {
        let gate = Arc::new(FakeGate {
            checks: AtomicUsize::new(0),
            prompts: AtomicUsize::new(0),
            hold: AtomicBool::new(false),
        });
        let changed = Arc::new(AtomicUsize::new(0));
        let seen = changed.clone();
        let device = WinRememberDevice::with_gate(
            PathBuf::new(),
            42,
            Arc::new(move || {
                seen.fetch_add(1, Ordering::AcqRel);
            }),
            gate.clone(),
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        while !device.can_gate() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(device.can_gate());
        for _ in 0..100 {
            assert!(device.can_gate());
        }
        assert_eq!(gate.checks.load(Ordering::Acquire), 1);
        while changed.load(Ordering::Acquire) == 0 && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert_eq!(changed.load(Ordering::Acquire), 1);
        *device.state.checked.lock().unwrap() = Some(Instant::now() - Duration::from_secs(61));
        device.can_gate();
        while gate.checks.load(Ordering::Acquire) < 2 && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert_eq!(gate.checks.load(Ordering::Acquire), 2);
        device.cancel();
        assert!(!device.can_gate());
        assert_eq!(device.prompt("sign in"), RememberGateResult::Failed);
    }

    #[test]
    fn one_prompt_at_a_time_and_cancellation_never_passes() {
        let gate = Arc::new(FakeGate {
            checks: AtomicUsize::new(0),
            prompts: AtomicUsize::new(0),
            hold: AtomicBool::new(true),
        });
        let device = Arc::new(WinRememberDevice::with_gate(
            PathBuf::new(),
            42,
            Arc::new(|| {}),
            gate.clone(),
        ));
        let worker_device = device.clone();
        let worker = std::thread::spawn(move || worker_device.prompt("Sign in"));
        let deadline = Instant::now() + Duration::from_secs(2);
        while gate.prompts.load(Ordering::Acquire) == 0 && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert_eq!(gate.prompts.load(Ordering::Acquire), 1);
        assert_eq!(device.prompt("second"), RememberGateResult::Failed);
        device.cancel();
        assert_eq!(worker.join().unwrap(), RememberGateResult::Failed);
        assert_eq!(gate.prompts.load(Ordering::Acquire), 1);
    }
}
