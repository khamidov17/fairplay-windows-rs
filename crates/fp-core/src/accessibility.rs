use serde::{Deserialize, Serialize};

pub const HOTKEY_ACTIVE: u32 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid,
    Conflict,
    Unavailable,
    NotDurable,
    Effect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feature {
    Sticky,
    Filter,
    Toggle,
}

impl Feature {
    pub const ALL: [Self; 3] = [Self::Sticky, Self::Filter, Self::Toggle];
    fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pid: u32,
    creation_filetime: u64,
    generation: u64,
}

impl Binding {
    pub fn new(pid: u32, creation_filetime: u64, generation: u64) -> Result<Self, Error> {
        let binding = Self {
            pid,
            creation_filetime,
            generation,
        };
        binding.validate()?;
        Ok(binding)
    }
    fn validate(self) -> Result<(), Error> {
        if self.pid == 0 || self.creation_filetime == 0 || self.generation == 0 {
            Err(Error::Invalid)
        } else {
            Ok(())
        }
    }
    pub fn pid(self) -> u32 {
        self.pid
    }
    pub fn creation_filetime(self) -> u64 {
        self.creation_filetime
    }
    pub fn generation(self) -> u64 {
        self.generation
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    version: u8,
    binding: Binding,
    original: [bool; 3],
    pending: [bool; 3],
}

impl Snapshot {
    pub fn binding(&self) -> Binding {
        self.binding
    }
    pub fn pending(&self) -> [bool; 3] {
        self.pending
    }
    pub fn encode(record: Option<&Self>) -> Result<Vec<u8>, Error> {
        if let Some(record) = record {
            record.validate()?;
        }
        serde_json::to_vec(&record).map_err(|_| Error::Invalid)
    }
    pub fn decode(bytes: &[u8]) -> Result<Option<Self>, Error> {
        if bytes.len() > 4096 {
            return Err(Error::Invalid);
        }
        let record: Option<Self> = serde_json::from_slice(bytes).map_err(|_| Error::Invalid)?;
        if let Some(record) = &record {
            record.validate()?;
        }
        Ok(record)
    }
    fn validate(&self) -> Result<(), Error> {
        if self.version != 1 {
            return Err(Error::Invalid);
        }
        self.binding.validate()
    }
}

pub trait Store {
    fn load(&mut self) -> Result<Option<Snapshot>, Error>;
    fn compare_and_store(
        &mut self,
        expected: Option<&Snapshot>,
        replacement: Option<&Snapshot>,
    ) -> Result<(), Error>;
}

pub trait Hotkeys {
    fn read(&mut self, feature: Feature) -> Result<bool, Error>;
    fn set(&mut self, feature: Feature, active: bool) -> Result<(), Error>;
}

fn save(
    store: &mut impl Store,
    expected: Option<&Snapshot>,
    next: Option<&Snapshot>,
) -> Result<(), Error> {
    store.compare_and_store(expected, next)?;
    if store.load()?.as_ref() != next {
        return Err(Error::NotDurable);
    }
    Ok(())
}

pub fn disable(
    store: &mut impl Store,
    hotkeys: &mut impl Hotkeys,
    binding: Binding,
) -> Result<(), Error> {
    binding.validate()?;
    let prior = store.load()?;
    let mut next = if let Some(prior) = &prior {
        if prior.binding != binding {
            return Err(Error::Conflict);
        }
        prior.clone()
    } else {
        let mut original = [false; 3];
        for feature in Feature::ALL {
            original[feature.index()] = hotkeys.read(feature)?;
        }
        Snapshot {
            version: 1,
            binding,
            original,
            pending: [true; 3],
        }
    };
    next.pending = [true; 3];
    save(store, prior.as_ref(), Some(&next))?;
    let mut failed = false;
    for feature in Feature::ALL {
        if hotkeys.set(feature, false).is_err() || hotkeys.read(feature) != Ok(false) {
            failed = true;
        }
    }
    if failed { Err(Error::Effect) } else { Ok(()) }
}

pub fn restore(
    store: &mut impl Store,
    hotkeys: &mut impl Hotkeys,
    binding: Binding,
) -> Result<(), Error> {
    binding.validate()?;
    let Some(mut record) = store.load()? else {
        return Ok(());
    };
    if record.binding != binding {
        return Err(Error::Conflict);
    }
    let mut failed = false;
    for feature in Feature::ALL {
        let index = feature.index();
        if !record.pending[index] {
            continue;
        }
        let original = record.original[index];
        if hotkeys.set(feature, original).is_err() || hotkeys.read(feature) != Ok(original) {
            failed = true;
            continue;
        }
        let mut next = record.clone();
        next.pending[index] = false;
        save(store, Some(&record), Some(&next))?;
        record = next;
    }
    if failed {
        return Err(Error::Effect);
    }
    save(store, Some(&record), None)
}

pub fn merge_hotkey(flags: u32, active: bool) -> u32 {
    (flags & !HOTKEY_ACTIVE) | if active { HOTKEY_ACTIVE } else { 0 }
}

/// Reads the journal the C# app wrote (`accessibility-keys.json`, `{"Sticky":n,"Filter":n,"Toggle":n}`
/// with the raw `dwFlags`) as the original hotkey state of `[Sticky, Filter, Toggle]`. Anything
/// that is not exactly that shape is `None`.
pub fn legacy_hotkeys(bytes: &[u8]) -> Option<[bool; 3]> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Saved {
        sticky: u32,
        filter: u32,
        toggle: u32,
    }
    if bytes.len() > 4096 {
        return None;
    }
    let saved: Saved = serde_json::from_slice(bytes).ok()?;
    Some([saved.sticky, saved.filter, saved.toggle].map(|flags| flags & HOTKEY_ACTIVE != 0))
}
