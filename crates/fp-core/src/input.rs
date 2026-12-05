pub mod key {
    pub const TAB: u8 = 0x09;
    pub const RETURN: u8 = 0x0d;
    pub const ESCAPE: u8 = 0x1b;
    pub const SPACE: u8 = 0x20;
    pub const SNAPSHOT: u8 = 0x2c;
    pub const INSERT: u8 = 0x2d;
    pub const DELETE: u8 = 0x2e;
    pub const LWIN: u8 = 0x5b;
    pub const RWIN: u8 = 0x5c;
    pub const APPS: u8 = 0x5d;
    pub const ADD: u8 = 0x6b;
    pub const SUBTRACT: u8 = 0x6d;
    pub const F1: u8 = 0x70;
    pub const F5: u8 = 0x74;
    pub const F24: u8 = 0x87;
    pub const OEM_PLUS: u8 = 0xbb;
    pub const OEM_MINUS: u8 = 0xbd;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
}

impl Modifiers {
    pub fn for_alt_gr(mut self, virtual_key: u8, alt_gr: bool) -> Self {
        if alt_gr
            && !matches!(
                virtual_key,
                key::TAB | key::ESCAPE | key::SPACE | key::F1..=key::F24
            )
        {
            self.ctrl = false;
            self.alt = false;
        }
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessibilityTool {
    Narrator,
    OnScreenKeyboard,
    Magnifier,
}

impl AccessibilityTool {
    pub fn executable_name(self) -> &'static str {
        match self {
            Self::Narrator => "Narrator",
            Self::OnScreenKeyboard => "osk",
            Self::Magnifier => "Magnify",
        }
    }
}

pub fn emergency_exit(virtual_key: u8, mods: Modifiers) -> bool {
    virtual_key == b'E' && mods.ctrl && mods.alt
}

pub fn accessibility_shortcut(virtual_key: u8, mods: Modifiers) -> bool {
    mods.win
        && ((matches!(virtual_key, key::RETURN | b'O') && mods.ctrl)
            || matches!(
                virtual_key,
                key::OEM_PLUS | key::OEM_MINUS | key::ADD | key::SUBTRACT
            ))
}

pub fn accessibility_tool(virtual_key: u8, mods: Modifiers) -> Option<AccessibilityTool> {
    if !accessibility_shortcut(virtual_key, mods) {
        return None;
    }
    match virtual_key {
        key::RETURN => Some(AccessibilityTool::Narrator),
        b'O' => Some(AccessibilityTool::OnScreenKeyboard),
        key::OEM_PLUS | key::ADD => Some(AccessibilityTool::Magnifier),
        _ => None,
    }
}

pub fn input_language_step(virtual_key: u8, mods: Modifiers) -> i8 {
    if virtual_key != key::SPACE || !mods.win || mods.ctrl || mods.alt {
        0
    } else if mods.shift {
        -1
    } else {
        1
    }
}

pub fn next_layout_index(count: i32, current: i32, forward: bool) -> Option<usize> {
    if count < 2 {
        None
    } else if current < 0 || current >= count {
        Some(0)
    } else {
        let next = if forward {
            (i64::from(current) + 1) % i64::from(count)
        } else {
            (i64::from(current) - 1 + i64::from(count)) % i64::from(count)
        };
        Some(next as usize)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reload {
    Soft,
    Hard,
}

pub fn reload_shortcut(virtual_key: u8, mods: Modifiers) -> Option<Reload> {
    if mods.alt || mods.win {
        return None;
    }
    match virtual_key {
        key::F5 if !mods.shift => Some(if mods.ctrl {
            Reload::Hard
        } else {
            Reload::Soft
        }),
        b'R' if mods.ctrl => Some(if mods.shift {
            Reload::Hard
        } else {
            Reload::Soft
        }),
        _ => None,
    }
}

pub fn should_swallow(
    virtual_key: u8,
    mods: Modifiers,
    allow_copy_paste: bool,
    native_lock: bool,
    reload_allowed: bool,
) -> bool {
    if native_lock && matches!(virtual_key, b'R' | key::F5) {
        if reload_shortcut(virtual_key, mods).is_some() {
            return !reload_allowed;
        }
        if mods.ctrl || mods.alt || mods.win || (virtual_key == key::F5 && mods.shift) {
            return true;
        }
    }
    if accessibility_shortcut(virtual_key, mods) {
        return false;
    }
    if matches!(
        virtual_key,
        key::LWIN | key::RWIN | key::APPS | key::SNAPSHOT
    ) || mods.win
    {
        return true;
    }
    if mods.alt
        && matches!(
            virtual_key,
            key::TAB | key::ESCAPE | key::SPACE | key::F1..=key::F24
        )
    {
        return true;
    }
    if mods.ctrl && virtual_key == key::ESCAPE {
        return true;
    }
    !allow_copy_paste
        && !mods.alt
        && ((mods.ctrl && matches!(virtual_key, b'C' | b'V' | b'X' | key::INSERT))
            || (mods.shift && matches!(virtual_key, key::INSERT | key::DELETE)))
}

#[derive(Debug, Clone)]
pub struct SwallowedKeys {
    down: [Option<u64>; 256],
}

impl Default for SwallowedKeys {
    fn default() -> Self {
        Self { down: [None; 256] }
    }
}

impl SwallowedKeys {
    pub const STALE_MS: u64 = 1500;

    pub fn is_held_repeat(&mut self, virtual_key: u8, now_ms: u64) -> bool {
        match &mut self.down[usize::from(virtual_key)] {
            Some(seen) if now_ms.saturating_sub(*seen) < Self::STALE_MS => {
                *seen = now_ms;
                true
            }
            Some(_) => {
                self.down[usize::from(virtual_key)] = None;
                false
            }
            None => false,
        }
    }

    pub fn swallow(&mut self, virtual_key: u8, now_ms: u64) -> bool {
        match self.down[usize::from(virtual_key)].replace(now_ms) {
            Some(seen) => now_ms.saturating_sub(seen) >= Self::STALE_MS,
            None => true,
        }
    }

    pub fn release(&mut self, virtual_key: u8) -> bool {
        self.down[usize::from(virtual_key)].take().is_some()
    }

    pub fn clear(&mut self) {
        self.down.fill(None);
    }
}
