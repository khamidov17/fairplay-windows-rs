use crate::recovery::Owner;

pub const RELEASE_BYTE: u8 = 0x52;
pub const RESTART_BYTE: u8 = 0x45;
pub const NATIVE_RESTART_BYTE: u8 = 0x4e;
pub const DISARM_RESTART_BYTE: u8 = 0x44;
pub const MANAGED_RESTART_BYTE: u8 = 0x4d;
pub const READY_BYTES: usize = 40;
const READY_MAGIC: &[u8; 8] = b"FPWD\x01\0\0\0";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestartMode {
    Site,
    Managed,
    Native,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParentState {
    Alive,
    Dead,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Watch,
    WatchWithoutChannel,
    Released,
    RestoreAndRequireRestart,
    RefuseUnknownParent,
}

#[derive(Default)]
pub struct NativeWatch {
    released: bool,
    channel_closed: bool,
    restart_armed: bool,
    native_restart: bool,
    managed_restart: bool,
}

impl NativeWatch {
    pub fn receive(&mut self, bytes: &[u8]) {
        if self.channel_closed {
            return;
        }
        for byte in bytes {
            if self.released {
                break;
            }
            match *byte {
                NATIVE_RESTART_BYTE => {
                    self.native_restart = true;
                    self.restart_armed = true;
                }
                RESTART_BYTE => self.restart_armed = true,
                MANAGED_RESTART_BYTE => {
                    self.managed_restart = true;
                    self.restart_armed = true;
                }
                DISARM_RESTART_BYTE => {
                    self.native_restart = false;
                    self.managed_restart = false;
                    self.restart_armed = false;
                }
                RELEASE_BYTE => self.released = true,
                _ => {}
            }
        }
    }

    pub fn restart_armed(&self) -> bool {
        self.restart_armed && !self.released
    }

    pub fn native_restart(&self) -> bool {
        self.native_restart && self.restart_armed()
    }

    pub fn managed_restart(&self) -> bool {
        self.managed_restart && !self.native_restart && self.restart_armed()
    }

    pub fn restart_mode(&self) -> Option<RestartMode> {
        if self.native_restart() {
            Some(RestartMode::Native)
        } else if self.managed_restart() {
            Some(RestartMode::Managed)
        } else if self.restart_armed() {
            Some(RestartMode::Site)
        } else {
            None
        }
    }

    pub fn close_channel(&mut self) {
        self.channel_closed = true;
    }

    pub fn step(&self, parent: ParentState) -> Step {
        if self.released {
            return Step::Released;
        }
        match parent {
            ParentState::Dead => Step::RestoreAndRequireRestart,
            ParentState::Unknown => Step::RefuseUnknownParent,
            ParentState::Alive if self.channel_closed => Step::WatchWithoutChannel,
            ParentState::Alive => Step::Watch,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ready {
    pub owner: Owner,
    pub helper_pid: u32,
    pub helper_creation_filetime: u64,
}

impl Ready {
    pub fn encode(self) -> Option<[u8; READY_BYTES]> {
        if self.owner.pid == 0
            || self.owner.creation_filetime == 0
            || self.owner.generation == 0
            || self.helper_pid == 0
            || self.helper_creation_filetime == 0
            || self.helper_pid == self.owner.pid
        {
            return None;
        }
        let mut bytes = [0; READY_BYTES];
        bytes[..8].copy_from_slice(READY_MAGIC);
        bytes[8..12].copy_from_slice(&self.owner.pid.to_le_bytes());
        bytes[12..20].copy_from_slice(&self.owner.creation_filetime.to_le_bytes());
        bytes[20..28].copy_from_slice(&self.owner.generation.to_le_bytes());
        bytes[28..32].copy_from_slice(&self.helper_pid.to_le_bytes());
        bytes[32..40].copy_from_slice(&self.helper_creation_filetime.to_le_bytes());
        Some(bytes)
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != READY_BYTES || &bytes[..8] != READY_MAGIC {
            return None;
        }
        let ready = Self {
            owner: Owner {
                pid: u32::from_le_bytes(bytes[8..12].try_into().ok()?),
                creation_filetime: u64::from_le_bytes(bytes[12..20].try_into().ok()?),
                generation: u64::from_le_bytes(bytes[20..28].try_into().ok()?),
            },
            helper_pid: u32::from_le_bytes(bytes[28..32].try_into().ok()?),
            helper_creation_filetime: u64::from_le_bytes(bytes[32..40].try_into().ok()?),
        };
        ready.encode()?;
        Some(ready)
    }

    pub fn matches(self, owner: Owner, helper_pid: u32, helper_creation_filetime: u64) -> bool {
        self.owner == owner
            && self.helper_pid == helper_pid
            && self.helper_creation_filetime == helper_creation_filetime
            && self.encode().is_some()
    }
}
