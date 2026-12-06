use crate::ports::{MouseFactory, MousePort};
use fp_windows::mouse::MouseHook as NativeMouseHook;
use std::sync::atomic::{AtomicBool, Ordering};

static ACTIVE: AtomicBool = AtomicBool::new(false);

pub struct MouseHook {
    hook: Option<NativeMouseHook>,
}

impl MouseHook {
    pub fn start() -> Option<Self> {
        if ACTIVE.swap(true, Ordering::AcqRel) {
            return None;
        }
        let hook = match NativeMouseHook::start() {
            Ok(hook) => hook,
            Err(_) => {
                ACTIVE.store(false, Ordering::Release);
                return None;
            }
        };
        let mut mouse = Self { hook: Some(hook) };
        if mouse.hook.as_ref()?.set_locked(true).is_err() {
            mouse.stop_confirmed();
            return None;
        }
        Some(mouse)
    }

    pub fn is_healthy(&self) -> bool {
        self.hook
            .as_ref()
            .is_some_and(NativeMouseHook::is_installed)
    }

    pub fn synthetic_mouse_count(&self) -> u64 {
        self.hook.as_ref().map_or(0, |hook| hook.counts().synthetic)
    }

    pub fn blocked_button_count(&self) -> u64 {
        self.hook
            .as_ref()
            .map_or(0, |hook| hook.counts().blocked_down)
    }

    pub fn stop(&mut self) {
        self.stop_confirmed();
    }
}

impl Drop for MouseHook {
    fn drop(&mut self) {
        self.stop_confirmed();
    }
}

impl MousePort for MouseHook {
    fn synthetic_count(&self) -> u64 {
        self.synthetic_mouse_count()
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
        ACTIVE.store(false, Ordering::Release);
        true
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct WindowsMouseFactory;

impl MouseFactory for WindowsMouseFactory {
    fn start(&self) -> Option<Box<dyn MousePort>> {
        MouseHook::start().map(|hook| Box::new(hook) as Box<dyn MousePort>)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_starts_and_stops_cleanly_and_is_exclusive() {
        let Some(mut hook) = MouseHook::start() else {
            return;
        };
        assert!(hook.is_healthy());
        assert!(MouseHook::start().is_none());
        assert!(hook.stop_confirmed());
        assert!(!hook.is_healthy());
        assert!(!ACTIVE.load(Ordering::Acquire));
        assert!(hook.stop_confirmed());
        drop(MouseHook::start());
        assert!(!ACTIVE.load(Ordering::Acquire));
    }
}
