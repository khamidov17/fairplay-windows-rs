use zeroize::Zeroizing;

pub const MAX_FORMATS: usize = 32;
pub const MAX_FORMAT_BYTES: usize = 1024 * 1024;
pub const MAX_SNAPSHOT_BYTES: usize = 4 * MAX_FORMAT_BYTES;
pub const FAILURE_REPORT_MS: u64 = 5_000;
pub const WIPE_FAILED_EVENT: &str = "win_clipboard_wipe_failed";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardError {
    Unavailable,
    Invalid,
    TooLarge,
}

pub struct ClipboardFormat {
    id: u32,
    bytes: Zeroizing<Vec<u8>>,
}

impl ClipboardFormat {
    pub fn new(id: u32, bytes: Vec<u8>) -> Result<Self, ClipboardError> {
        let bytes = Zeroizing::new(bytes);
        if id == 0 || bytes.is_empty() {
            return Err(ClipboardError::Invalid);
        }
        if bytes.len() > MAX_FORMAT_BYTES {
            return Err(ClipboardError::TooLarge);
        }
        Ok(Self { id, bytes })
    }

    pub fn id(&self) -> u32 {
        self.id
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

#[derive(Default)]
pub struct ClipboardSnapshot {
    formats: Vec<ClipboardFormat>,
    unsupported: Vec<u32>,
}

impl ClipboardSnapshot {
    pub fn new(
        formats: Vec<ClipboardFormat>,
        unsupported: Vec<u32>,
    ) -> Result<Self, ClipboardError> {
        if formats.len() > MAX_FORMATS
            || unsupported.len() > 128
            || formats
                .iter()
                .map(|format| format.bytes.len())
                .sum::<usize>()
                > MAX_SNAPSHOT_BYTES
        {
            return Err(ClipboardError::TooLarge);
        }
        for (index, format) in formats.iter().enumerate() {
            if formats[..index].iter().any(|other| other.id == format.id)
                || unsupported.contains(&format.id)
            {
                return Err(ClipboardError::Invalid);
            }
        }
        if unsupported
            .iter()
            .enumerate()
            .any(|(index, id)| *id == 0 || unsupported[..index].contains(id))
        {
            return Err(ClipboardError::Invalid);
        }
        Ok(Self {
            formats,
            unsupported,
        })
    }

    pub fn formats(&self) -> &[ClipboardFormat] {
        &self.formats
    }

    pub fn unsupported(&self) -> &[u32] {
        &self.unsupported
    }
}

pub trait ClipboardStore {
    fn read(&mut self) -> Result<ClipboardSnapshot, ClipboardError>;
    fn clear(&mut self) -> Result<(), ClipboardError>;
    fn write(&mut self, snapshot: &ClipboardSnapshot) -> Result<(), ClipboardError>;
    fn sequence(&mut self) -> Result<u32, ClipboardError>;
    fn clear_and_sequence(&mut self) -> Result<u32, ClipboardError>;
}

#[derive(Default)]
pub struct ClipboardKeeper {
    saved: Option<ClipboardSnapshot>,
    cleared: bool,
}

impl ClipboardKeeper {
    pub fn is_engaged(&self) -> bool {
        self.saved.is_some()
    }

    pub fn unsupported(&self) -> &[u32] {
        self.saved
            .as_ref()
            .map_or(&[], ClipboardSnapshot::unsupported)
    }

    pub fn engage(&mut self, store: &mut impl ClipboardStore) -> Result<(), ClipboardError> {
        if self.saved.is_none() {
            self.saved = Some(store.read()?);
            self.cleared = false;
        }
        if !self.cleared {
            store.clear()?;
            self.cleared = true;
        }
        Ok(())
    }

    pub fn release(&mut self, store: &mut impl ClipboardStore) -> Result<(), ClipboardError> {
        let Some(saved) = &self.saved else {
            return Ok(());
        };
        store.clear()?;
        if !saved.formats.is_empty() {
            store.write(saved)?;
        }
        self.discard();
        Ok(())
    }

    pub fn discard(&mut self) {
        self.saved = None;
        self.cleared = false;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PollResult {
    Unchanged,
    Allowed,
    Cleared,
    Failed { report: bool },
}

/// What the wipe guard needs from a clipboard: the change counter and an atomic wipe. Every
/// [`ClipboardStore`] is one; a guard thread that has no owner window can implement just this.
pub trait ClipboardWiper {
    fn current_sequence(&mut self) -> Result<u32, ClipboardError>;
    fn wipe_and_sequence(&mut self) -> Result<u32, ClipboardError>;
}

impl<T: ClipboardStore> ClipboardWiper for T {
    fn current_sequence(&mut self) -> Result<u32, ClipboardError> {
        self.sequence()
    }
    fn wipe_and_sequence(&mut self) -> Result<u32, ClipboardError> {
        self.clear_and_sequence()
    }
}

#[derive(Default)]
pub struct ClipboardGuard {
    sequence: Option<u32>,
    last_report_ms: Option<u64>,
}

impl ClipboardGuard {
    pub fn clear_now(&mut self, store: &mut impl ClipboardWiper, now_ms: u64) -> PollResult {
        if let Ok(sequence) = store.wipe_and_sequence() {
            self.sequence = Some(sequence);
            return PollResult::Cleared;
        }
        self.failed(now_ms)
    }

    pub fn poll(
        &mut self,
        store: &mut impl ClipboardWiper,
        allow_copy_paste: bool,
        now_ms: u64,
    ) -> PollResult {
        let Ok(sequence) = store.current_sequence() else {
            return self.failed(now_ms);
        };
        if self.sequence == Some(sequence) {
            return PollResult::Unchanged;
        }
        if allow_copy_paste {
            self.sequence = Some(sequence);
            return PollResult::Allowed;
        }
        self.clear_now(store, now_ms)
    }

    fn failed(&mut self, now_ms: u64) -> PollResult {
        self.sequence = None;
        let report = self.last_report_ms.is_none_or(|last| {
            now_ms
                .checked_sub(last)
                .is_some_and(|elapsed| elapsed >= FAILURE_REPORT_MS)
        });
        if report {
            self.last_report_ms = Some(now_ms);
        }
        PollResult::Failed { report }
    }
}

pub fn should_clear_between_tabs(from: i32, to: i32) -> bool {
    from == 0 && to > 0
}
