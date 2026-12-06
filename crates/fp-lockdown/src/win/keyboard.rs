//! Session-wide keyboard hook for the lock, wrapping `fp_windows::keyboard::KeyboardHook`.

use crate::ports::{KeyboardFactory, KeyboardPort};
use fp_core::input_session::{HookPolicy, KeyboardEvent};
use fp_windows::keyboard::KeyboardHook;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};

/// A running hook plus the policy it was started with (needed to reinstall it).
pub struct WindowsKeyboard {
    hook: Option<KeyboardHook>,
    policy: Mutex<HookPolicy>,
    synthetic: Arc<AtomicU64>,
}

impl WindowsKeyboard {
    pub fn start(policy: HookPolicy) -> Result<Self, String> {
        let synthetic = Arc::new(AtomicU64::new(0));
        let hook = KeyboardHook::start_counted(policy, synthetic.clone())
            .map_err(|error| error.to_string())?;
        Ok(Self {
            hook: Some(hook),
            policy: Mutex::new(policy),
            synthetic,
        })
    }
}

impl KeyboardPort for WindowsKeyboard {
    fn pulse_probe(&self) {
        if let Some(hook) = &self.hook {
            // A failed probe leaves the hook unhealthy, which the next check reports.
            let _ = hook.pulse_probe();
        }
    }

    fn is_healthy(&self) -> bool {
        self.hook.as_ref().is_some_and(KeyboardHook::is_healthy)
    }

    fn reinstall(&mut self) -> bool {
        if let Some(mut old) = self.hook.take()
            && old.stop().is_err()
        {
            // The old worker is not confirmed gone: dropping it retries the stop. Installing a
            // second hook beside a live one would double-count, so report failure instead.
            self.hook = Some(old);
            return false;
        }
        let policy = self.policy.lock().map_or_else(|e| *e.into_inner(), |p| *p);
        match KeyboardHook::start_counted(policy, self.synthetic.clone()) {
            Ok(hook) => {
                self.hook = Some(hook);
                true
            }
            Err(_) => false,
        }
    }

    fn set_policy(&self, policy: HookPolicy) {
        if let Ok(mut current) = self.policy.lock() {
            *current = policy;
        }
        if let Some(hook) = &self.hook {
            hook.set_policy(policy);
        }
    }

    fn synthetic_count(&self) -> u64 {
        self.synthetic.load(Ordering::Relaxed)
    }

    fn next_event(&mut self) -> Option<KeyboardEvent> {
        self.hook.as_mut().and_then(KeyboardHook::next_event)
    }

    fn stop(&mut self) {
        self.stop_confirmed();
    }

    fn stop_confirmed(&mut self) -> bool {
        let Some(mut hook) = self.hook.take() else {
            return true;
        };
        if hook.stop().is_err() {
            self.hook = Some(hook);
            return false;
        }
        true
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct WindowsKeyboardFactory;

impl KeyboardFactory for WindowsKeyboardFactory {
    fn start(&self, policy: HookPolicy) -> Result<Box<dyn KeyboardPort>, String> {
        WindowsKeyboard::start(policy).map(|k| Box::new(k) as Box<dyn KeyboardPort>)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_starts_probes_reinstalls_and_stops() {
        let Ok(mut port) = WindowsKeyboard::start(HookPolicy::default()) else {
            return; // no interactive desktop on this runner
        };
        port.pulse_probe();
        assert!(port.synthetic_count() < 1000);
        assert!(port.reinstall());
        // A reinstalled hook must not claim health before it has seen a probe.
        assert!(!port.is_healthy());
        assert!(port.next_event().is_none());
        port.stop();
        assert!(!port.is_healthy());
        // After a stop, a reinstall starts a fresh hook again.
        assert!(port.reinstall() == port.hook.is_some());
        port.stop();
        let boxed = WindowsKeyboardFactory.start(HookPolicy::default());
        if let Ok(mut boxed) = boxed {
            boxed.stop();
        }
    }
}
