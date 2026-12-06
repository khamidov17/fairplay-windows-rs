use serde::{Deserialize, Serialize};

pub const MAX_JOURNAL_BYTES: usize = 65_536;
pub const MAX_VALUE_BYTES: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    DisableTaskManager,
    DisableLockWorkstation,
    DisableChangePassword,
    DisableWindowsKeys,
    DisableLogoff,
    DisableShutdown,
    DisableAppCapture,
    DisableGameDvr,
    DisableClipboardHistory,
    DisableCloudClipboard,
    DisableToasts,
    DisableThreeFingerSlide,
    DisableFourFingerSlide,
    DisableThreeFingerTap,
    DisableFourFingerTap,
}

impl Policy {
    pub const ALL: [Self; 15] = [
        Self::DisableTaskManager,
        Self::DisableLockWorkstation,
        Self::DisableChangePassword,
        Self::DisableWindowsKeys,
        Self::DisableLogoff,
        Self::DisableShutdown,
        Self::DisableAppCapture,
        Self::DisableGameDvr,
        Self::DisableClipboardHistory,
        Self::DisableCloudClipboard,
        Self::DisableToasts,
        Self::DisableThreeFingerSlide,
        Self::DisableFourFingerSlide,
        Self::DisableThreeFingerTap,
        Self::DisableFourFingerTap,
    ];

    pub fn location(self) -> (&'static str, &'static str) {
        let system = "Software\\Microsoft\\Windows\\CurrentVersion\\Policies\\System";
        let explorer = "Software\\Microsoft\\Windows\\CurrentVersion\\Policies\\Explorer";
        let touchpad = "Software\\Microsoft\\Windows\\CurrentVersion\\PrecisionTouchPad";
        match self {
            Self::DisableTaskManager => (system, "DisableTaskMgr"),
            Self::DisableLockWorkstation => (system, "DisableLockWorkstation"),
            Self::DisableChangePassword => (system, "DisableChangePassword"),
            Self::DisableWindowsKeys => (explorer, "NoWinKeys"),
            Self::DisableLogoff => (explorer, "NoLogoff"),
            Self::DisableShutdown => (explorer, "NoClose"),
            Self::DisableAppCapture => (
                "Software\\Microsoft\\Windows\\CurrentVersion\\GameDVR",
                "AppCaptureEnabled",
            ),
            Self::DisableGameDvr => ("System\\GameConfigStore", "GameDVR_Enabled"),
            Self::DisableClipboardHistory => {
                ("Software\\Microsoft\\Clipboard", "EnableClipboardHistory")
            }
            Self::DisableCloudClipboard => (
                "Software\\Microsoft\\Clipboard",
                "CloudClipboardAutomaticUpload",
            ),
            Self::DisableToasts => (
                "Software\\Microsoft\\Windows\\CurrentVersion\\PushNotifications",
                "ToastEnabled",
            ),
            Self::DisableThreeFingerSlide => (touchpad, "ThreeFingerSlideEnabled"),
            Self::DisableFourFingerSlide => (touchpad, "FourFingerSlideEnabled"),
            Self::DisableThreeFingerTap => (touchpad, "ThreeFingerTapEnabled"),
            Self::DisableFourFingerTap => (touchpad, "FourFingerTapEnabled"),
        }
    }

    pub fn applied_value(self) -> RegistryValue {
        let value = match self {
            Self::DisableTaskManager
            | Self::DisableLockWorkstation
            | Self::DisableChangePassword
            | Self::DisableWindowsKeys
            | Self::DisableLogoff
            | Self::DisableShutdown => 1u32,
            _ => 0u32,
        };
        RegistryValue {
            kind: 4,
            bytes: value.to_le_bytes().to_vec(),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryValue {
    kind: u32,
    bytes: Vec<u8>,
}

impl RegistryValue {
    pub fn new(kind: u32, bytes: Vec<u8>) -> Result<Self, RecoveryError> {
        let value = Self { kind, bytes };
        value.validate()?;
        Ok(value)
    }

    fn validate(&self) -> Result<(), RecoveryError> {
        if self.kind > 11 || self.bytes.len() > MAX_VALUE_BYTES {
            return Err(RecoveryError::InvalidJournal);
        }
        Ok(())
    }

    pub fn kind(&self) -> u32 {
        self.kind
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

impl std::fmt::Debug for RegistryValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegistryValue")
            .field("kind", &self.kind)
            .field("bytes", &self.bytes.len())
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Owner {
    pub pid: u32,
    pub creation_filetime: u64,
    pub generation: u64,
}

impl Owner {
    fn validate(self) -> Result<(), RecoveryError> {
        if self.pid == 0 || self.creation_filetime == 0 || self.generation == 0 {
            return Err(RecoveryError::InvalidJournal);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    policy: Policy,
    prior: Option<RegistryValue>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Journal {
    version: u32,
    owner: Owner,
    entries: Vec<Entry>,
}

impl Journal {
    fn validate(&self) -> Result<(), RecoveryError> {
        self.owner.validate()?;
        if self.version != 1 || self.entries.len() > Policy::ALL.len() {
            return Err(RecoveryError::InvalidJournal);
        }
        for (index, entry) in self.entries.iter().enumerate() {
            if self.entries[..index]
                .iter()
                .any(|prior| prior.policy == entry.policy)
            {
                return Err(RecoveryError::InvalidJournal);
            }
            if let Some(value) = &entry.prior {
                value.validate()?;
            }
        }
        Ok(())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, RecoveryError> {
        if bytes.len() > MAX_JOURNAL_BYTES {
            return Err(RecoveryError::InvalidJournal);
        }
        let journal: Self =
            serde_json::from_slice(bytes).map_err(|_| RecoveryError::InvalidJournal)?;
        journal.validate()?;
        Ok(journal)
    }

    pub fn encode(&self) -> Result<Vec<u8>, RecoveryError> {
        self.validate()?;
        let bytes = serde_json::to_vec(self).map_err(|_| RecoveryError::InvalidJournal)?;
        if bytes.len() > MAX_JOURNAL_BYTES {
            return Err(RecoveryError::InvalidJournal);
        }
        Ok(bytes)
    }

    pub fn owner(&self) -> Owner {
        self.owner
    }
    pub fn pending_count(&self) -> usize {
        self.entries.len()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnerState {
    CurrentProcess,
    Dead,
    OtherLiveProcess,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryError {
    InvalidJournal,
    Unavailable,
    NotDurable,
    PendingRecovery,
    OwnerMismatch,
    StaleGeneration,
    OwnerNotAuthorized,
}

pub trait RecoveryBackend {
    fn load(&mut self) -> Result<Option<Journal>, RecoveryError>;
    fn save(&mut self, journal: &Journal) -> Result<(), RecoveryError>;
    fn owner_state(&mut self, owner: Owner) -> OwnerState;
    fn read_value(&mut self, policy: Policy) -> Result<Option<RegistryValue>, RecoveryError>;
    fn write_value(
        &mut self,
        policy: Policy,
        value: Option<&RegistryValue>,
    ) -> Result<(), RecoveryError>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ApplyReport {
    pub applied: usize,
    pub failed: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RestoreReport {
    pub restored: usize,
    pub remaining: usize,
}

fn persist<B: RecoveryBackend>(backend: &mut B, journal: &Journal) -> Result<(), RecoveryError> {
    journal.encode()?;
    backend.save(journal)?;
    if backend.load()?.as_ref() != Some(journal) {
        return Err(RecoveryError::NotDurable);
    }
    Ok(())
}

fn authorize<B: RecoveryBackend>(
    backend: &mut B,
    owner: Owner,
    applying: bool,
) -> Result<(), RecoveryError> {
    match backend.owner_state(owner) {
        OwnerState::CurrentProcess => Ok(()),
        OwnerState::Dead if !applying => Ok(()),
        _ => Err(RecoveryError::OwnerNotAuthorized),
    }
}

pub fn apply<B: RecoveryBackend>(
    backend: &mut B,
    owner: Owner,
    policies: &[Policy],
) -> Result<ApplyReport, RecoveryError> {
    owner.validate()?;
    if policies.is_empty()
        || policies.len() > Policy::ALL.len()
        || policies
            .iter()
            .enumerate()
            .any(|(i, p)| policies[..i].contains(p))
    {
        return Err(RecoveryError::InvalidJournal);
    }
    if let Some(journal) = backend.load()? {
        journal.validate()?;
        if journal.pending_count() != 0 {
            return Err(RecoveryError::PendingRecovery);
        }
        if journal.owner.pid == owner.pid
            && journal.owner.creation_filetime == owner.creation_filetime
            && owner.generation <= journal.owner.generation
        {
            return Err(RecoveryError::StaleGeneration);
        }
    }
    authorize(backend, owner, true)?;
    let mut journal = Journal {
        version: 1,
        owner,
        entries: Vec::with_capacity(policies.len()),
    };
    for &policy in policies {
        journal.entries.push(Entry {
            policy,
            prior: backend.read_value(policy)?,
        });
    }
    persist(backend, &journal)?;
    let mut report = ApplyReport {
        applied: 0,
        failed: 0,
    };
    for &policy in policies {
        authorize(backend, owner, true)?;
        let value = policy.applied_value();
        if backend.write_value(policy, Some(&value)).is_ok()
            && backend.read_value(policy).ok().as_ref() == Some(&Some(value))
        {
            report.applied += 1;
        } else {
            report.failed += 1;
        }
    }
    Ok(report)
}

pub fn restore<B: RecoveryBackend>(
    backend: &mut B,
    expected: Owner,
) -> Result<RestoreReport, RecoveryError> {
    expected.validate()?;
    let Some(mut journal) = backend.load()? else {
        return Ok(RestoreReport {
            restored: 0,
            remaining: 0,
        });
    };
    journal.validate()?;
    if journal.owner != expected {
        return Err(RecoveryError::OwnerMismatch);
    }
    authorize(backend, expected, false)?;
    let mut report = RestoreReport {
        restored: 0,
        remaining: 0,
    };
    let mut failed = Vec::new();
    for entry in &journal.entries {
        authorize(backend, expected, false)?;
        if backend
            .write_value(entry.policy, entry.prior.as_ref())
            .is_ok()
            && backend.read_value(entry.policy).ok().as_ref() == Some(&entry.prior)
        {
            report.restored += 1;
        } else {
            failed.push(entry.clone());
        }
    }
    report.remaining = failed.len();
    journal.entries = failed;
    persist(backend, &journal)?;
    Ok(report)
}
