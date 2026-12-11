use crate::input::{self, AccessibilityTool, Modifiers, Reload, SwallowedKeys, key};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HookPolicy {
    pub allow_copy_paste: bool,
    pub native_lock: bool,
    pub reload_allowed: bool,
    /// The exam lock is on: keystrokes that were injected by another program (`SendInput`, remote
    /// control, macros) are dropped by the Windows hook. Off for the device-test preview.
    pub locked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyTransition {
    Down,
    Up,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeySample {
    pub virtual_key: u32,
    pub transition: KeyTransition,
    pub modifiers: Modifiers,
    pub alt_gr: bool,
    pub tick_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyboardEvent {
    EmergencyExit,
    InputLanguage {
        forward: bool,
    },
    Accessibility(AccessibilityTool),
    Reload(Reload),
    Blocked {
        virtual_key: u8,
        modifiers: Modifiers,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeyDecision {
    pub swallow: bool,
    pub event: Option<KeyboardEvent>,
}

#[derive(Default)]
pub struct InputSession {
    swallowed: SwallowedKeys,
    win_seen: [Option<u64>; 2],
    last_reload: Option<u64>,
}

impl InputSession {
    pub fn process(&mut self, sample: KeySample, policy: HookPolicy) -> KeyDecision {
        let Ok(vk) = u8::try_from(sample.virtual_key) else {
            return KeyDecision::default();
        };
        let now = sample.tick_ms;
        for seen in &mut self.win_seen {
            if seen.is_some_and(|tick| now < tick || now - tick >= 1000) {
                *seen = None;
            }
        }
        if matches!(vk, key::LWIN | key::RWIN) {
            let side = usize::from(vk == key::RWIN);
            self.win_seen[side] = match sample.transition {
                KeyTransition::Down => Some(now),
                KeyTransition::Up => None,
            };
        }
        if sample.transition == KeyTransition::Up {
            return KeyDecision {
                swallow: self.swallowed.release(vk) || matches!(vk, key::LWIN | key::RWIN),
                event: None,
            };
        }
        if self.swallowed.is_held_repeat(vk, now) {
            return KeyDecision {
                swallow: true,
                event: None,
            };
        }
        let mut modifiers = sample.modifiers.for_alt_gr(vk, sample.alt_gr);
        modifiers.win |= self.win_seen.iter().any(Option::is_some);
        let emergency = !sample.alt_gr && input::emergency_exit(vk, modifiers);
        let language = if emergency {
            0
        } else {
            input::input_language_step(vk, modifiers)
        };
        let (swallow, event) = if emergency {
            (true, Some(KeyboardEvent::EmergencyExit))
        } else if language != 0 {
            (
                true,
                Some(KeyboardEvent::InputLanguage {
                    forward: language > 0,
                }),
            )
        } else if input::accessibility_shortcut(vk, modifiers) {
            (
                true,
                input::accessibility_tool(vk, modifiers).map(KeyboardEvent::Accessibility),
            )
        } else if input::should_swallow(
            vk,
            modifiers,
            policy.allow_copy_paste,
            policy.native_lock,
            policy.reload_allowed,
        ) {
            (
                true,
                Some(KeyboardEvent::Blocked {
                    virtual_key: vk,
                    modifiers,
                }),
            )
        } else {
            let reload = input::reload_shortcut(vk, modifiers);
            let event = if policy.native_lock
                && policy.reload_allowed
                && reload.is_some()
                && self
                    .last_reload
                    .is_none_or(|last| now >= last && now - last > 400)
            {
                self.last_reload = Some(now);
                reload.map(KeyboardEvent::Reload)
            } else {
                None
            };
            (false, event)
        };
        if swallow {
            self.swallowed.swallow(vk, now);
        }
        KeyDecision { swallow, event }
    }
}
