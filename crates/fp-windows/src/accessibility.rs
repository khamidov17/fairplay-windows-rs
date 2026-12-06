use crate::protected_file::{self, FileGate};
use crate::runtime::{ApplicationLease, LeaseIdentity, ProcessWatch};
use fp_core::accessibility::{self, Binding, Error, Feature, Hotkeys, Snapshot, Store};
use std::path::PathBuf;
use windows_sys::Win32::UI::WindowsAndMessaging::SystemParametersInfoW;

const ENTROPY: &[u8] = b"fairplay-accessibility-hotkeys|v1";

/// The C# app's journal file (`AccessibilityKeys`): plain JSON `{"Sticky":n,"Filter":n,"Toggle":n}`.
pub const LEGACY_JOURNAL: &str = "accessibility-keys.json";

/// The hotkey journal of one application directory. It owns no thread-bound state (every call
/// takes its own short-lived file gate), so it can be used from any thread.
pub struct WindowsAccessibility {
    path: PathBuf,
    gate: PathBuf,
    legacy: PathBuf,
    lease: LeaseIdentity,
}

impl WindowsAccessibility {
    pub fn open(folder: PathBuf, lease: &ApplicationLease) -> Result<Self, Error> {
        Self::open_with_identity(folder, lease.identity())
    }

    /// Like [`Self::open`] with the lease identity taken earlier (it may come from another thread).
    pub fn open_with_identity(folder: PathBuf, lease: LeaseIdentity) -> Result<Self, Error> {
        let folder = std::fs::canonicalize(folder).map_err(|_| Error::Unavailable)?;
        if folder != lease.directory() {
            return Err(Error::Conflict);
        }
        let path = folder.join("accessibility-state");
        let gate = protected_file::prepare(&path).map_err(|_| Error::Unavailable)?;
        Ok(Self {
            path,
            gate,
            legacy: folder.join(LEGACY_JOURNAL),
            lease,
        })
    }

    /// Put back the hotkeys of a journal that an EARLIER run of this application left. Holding
    /// the application lease proves that run is gone, so its binding is honoured as it is. Does
    /// nothing when there is no journal.
    pub fn recover_stale(&self) -> Result<(), Error> {
        self.recover_stale_with(&mut NativeHotkeys)
    }

    /// Restore a journal of the C# app (`accessibility-keys.json`), then delete it. Only the
    /// hotkey bit is put back, exactly as the C# `AccessibilityKeys.Restore` does.
    pub fn restore_legacy(&self) -> Result<bool, Error> {
        self.restore_legacy_with(&mut NativeHotkeys)
    }

    fn recover_stale_with(&self, backend: &mut impl Hotkeys) -> Result<(), Error> {
        let _gate = FileGate::acquire(&self.gate).map_err(|_| Error::Unavailable)?;
        let Some(record) = Journal(&self.path).load()? else {
            return Ok(());
        };
        accessibility::restore(&mut Journal(&self.path), backend, record.binding())
    }

    fn restore_legacy_with(&self, backend: &mut impl Hotkeys) -> Result<bool, Error> {
        let _gate = FileGate::acquire(&self.gate).map_err(|_| Error::Unavailable)?;
        let directory = self.legacy.parent().ok_or(Error::Unavailable)?;
        let files = crate::state_files::StateFiles::new(directory.to_path_buf());
        let _parents = files.directories().map_err(|_| Error::Unavailable)?;
        let Some((bytes, identity)) = files
            .read_identified(LEGACY_JOURNAL, 4096)
            .map_err(|_| Error::Unavailable)?
        else {
            return Ok(false);
        };
        let saved = accessibility::legacy_hotkeys(&bytes).ok_or(Error::Invalid)?;
        for feature in Feature::ALL {
            let original = saved[feature as usize];
            if backend.set(feature, original).is_err() || backend.read(feature) != Ok(original) {
                return Err(Error::Effect);
            }
        }
        files
            .remove_identified(LEGACY_JOURNAL, &identity, &bytes)
            .map_err(|_| Error::NotDurable)?;
        Ok(true)
    }

    pub fn disable(&self, generation: u64) -> Result<(), Error> {
        self.disable_with(generation, &mut NativeHotkeys)
    }

    pub fn restore(&self, generation: u64) -> Result<(), Error> {
        self.restore_with(generation, &mut NativeHotkeys)
    }

    pub fn recover(&self, dead_owner: &ProcessWatch, generation: u64) -> Result<(), Error> {
        self.recover_with(dead_owner, generation, &mut NativeHotkeys)
    }

    fn recover_with(
        &self,
        dead_owner: &ProcessWatch,
        generation: u64,
        backend: &mut impl Hotkeys,
    ) -> Result<(), Error> {
        if !dead_owner.has_exited().map_err(|_| Error::Unavailable)? {
            return Err(Error::Conflict);
        }
        let identity = dead_owner.identity();
        let binding = Binding::new(identity.pid(), identity.creation_filetime(), generation)?;
        let _gate = FileGate::acquire(&self.gate).map_err(|_| Error::Unavailable)?;
        accessibility::restore(&mut Journal(&self.path), backend, binding)
    }

    #[cfg(test)]
    pub(crate) fn disable_test(
        &self,
        generation: u64,
        backend: &mut impl Hotkeys,
    ) -> Result<(), Error> {
        self.disable_with(generation, backend)
    }

    #[cfg(test)]
    pub(crate) fn recover_test(
        &self,
        dead_owner: &ProcessWatch,
        generation: u64,
        backend: &mut impl Hotkeys,
    ) -> Result<(), Error> {
        self.recover_with(dead_owner, generation, backend)
    }

    pub fn pending(&self) -> Result<Option<Snapshot>, Error> {
        let _gate = FileGate::acquire(&self.gate).map_err(|_| Error::Unavailable)?;
        Journal(&self.path).load()
    }

    fn binding(&self, generation: u64) -> Result<Binding, Error> {
        let identity = self.lease.owner();
        Binding::new(identity.pid(), identity.creation_filetime(), generation)
    }

    fn disable_with(&self, generation: u64, backend: &mut impl Hotkeys) -> Result<(), Error> {
        let _gate = FileGate::acquire(&self.gate).map_err(|_| Error::Unavailable)?;
        accessibility::disable(&mut Journal(&self.path), backend, self.binding(generation)?)
    }

    fn restore_with(&self, generation: u64, backend: &mut impl Hotkeys) -> Result<(), Error> {
        let _gate = FileGate::acquire(&self.gate).map_err(|_| Error::Unavailable)?;
        accessibility::restore(&mut Journal(&self.path), backend, self.binding(generation)?)
    }
}

struct Journal<'a>(&'a std::path::Path);
impl Store for Journal<'_> {
    fn load(&mut self) -> Result<Option<Snapshot>, Error> {
        match protected_file::read(self.0, ENTROPY).map_err(|_| Error::Unavailable)? {
            Some(bytes) => Snapshot::decode(&bytes),
            None => Ok(None),
        }
    }
    fn compare_and_store(
        &mut self,
        expected: Option<&Snapshot>,
        next: Option<&Snapshot>,
    ) -> Result<(), Error> {
        if self.load()?.as_ref() != expected {
            return Err(Error::Conflict);
        }
        let bytes = Snapshot::encode(next)?;
        protected_file::write(self.0, ENTROPY, &bytes).map_err(|_| Error::NotDurable)?;
        if self.load()?.as_ref() != next {
            return Err(Error::NotDurable);
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
#[repr(C)]
struct Flags {
    size: u32,
    flags: u32,
}
#[derive(Clone, Copy)]
#[repr(C)]
struct Filter {
    size: u32,
    flags: u32,
    wait: u32,
    delay: u32,
    repeat: u32,
    bounce: u32,
}

struct NativeHotkeys;

fn flags(feature: Feature) -> Result<Flags, Error> {
    let mut value = Flags {
        size: std::mem::size_of::<Flags>() as u32,
        flags: 0,
    };
    let action = match feature {
        Feature::Sticky => 0x003a,
        Feature::Toggle => 0x0034,
        Feature::Filter => return Err(Error::Invalid),
    };
    if unsafe {
        SystemParametersInfoW(action, value.size, std::ptr::from_mut(&mut value).cast(), 0)
    } == 0
    {
        return Err(Error::Effect);
    }
    Ok(value)
}
fn filter() -> Result<Filter, Error> {
    let mut value = Filter {
        size: std::mem::size_of::<Filter>() as u32,
        flags: 0,
        wait: 0,
        delay: 0,
        repeat: 0,
        bounce: 0,
    };
    if unsafe {
        SystemParametersInfoW(0x0032, value.size, std::ptr::from_mut(&mut value).cast(), 0)
    } == 0
    {
        return Err(Error::Effect);
    }
    Ok(value)
}

impl Hotkeys for NativeHotkeys {
    fn read(&mut self, feature: Feature) -> Result<bool, Error> {
        let bits = if feature == Feature::Filter {
            filter()?.flags
        } else {
            flags(feature)?.flags
        };
        Ok(bits & accessibility::HOTKEY_ACTIVE != 0)
    }
    fn set(&mut self, feature: Feature, active: bool) -> Result<(), Error> {
        let result = if feature == Feature::Filter {
            let mut value = filter()?;
            value.flags = accessibility::merge_hotkey(value.flags, active);
            unsafe {
                SystemParametersInfoW(0x0033, value.size, std::ptr::from_mut(&mut value).cast(), 0)
            }
        } else {
            let mut value = flags(feature)?;
            value.flags = accessibility::merge_hotkey(value.flags, active);
            let action = if feature == Feature::Sticky {
                0x003b
            } else {
                0x0035
            };
            unsafe {
                SystemParametersInfoW(action, value.size, std::ptr::from_mut(&mut value).cast(), 0)
            }
        };
        if result == 0 {
            Err(Error::Effect)
        } else {
            Ok(())
        }
    }
}

pub fn current_hotkeys() -> Result<[bool; 3], Error> {
    let mut result = [false; 3];
    for (index, feature) in Feature::ALL.into_iter().enumerate() {
        result[index] = NativeHotkeys.read(feature)?;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand_core::{OsRng, RngCore};

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "fairplay-accessibility-{}-{}",
                std::process::id(),
                OsRng.next_u64()
            ));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    struct Fake {
        values: [bool; 3],
        fail: Option<Feature>,
        sets: usize,
    }
    impl Hotkeys for Fake {
        fn read(&mut self, feature: Feature) -> Result<bool, Error> {
            Ok(self.values[feature as usize])
        }
        fn set(&mut self, feature: Feature, active: bool) -> Result<(), Error> {
            self.sets += 1;
            if self.fail == Some(feature) {
                return Err(Error::Effect);
            }
            self.values[feature as usize] = active;
            Ok(())
        }
    }
    fn fake() -> Fake {
        Fake {
            values: [true, false, true],
            fail: None,
            sets: 0,
        }
    }

    #[test]
    fn protected_journal_relock_and_partial_restore_use_only_fake_effects() {
        let fixture = Fixture::new();
        let lease = ApplicationLease::acquire(&fixture.0).unwrap();
        let store = WindowsAccessibility::open(fixture.0.clone(), &lease).unwrap();
        let mut backend = fake();
        let unrelated = Fixture::new();
        assert!(matches!(
            WindowsAccessibility::open(unrelated.0.clone(), &lease),
            Err(Error::Conflict)
        ));
        store.disable_with(1, &mut backend).unwrap();
        let original = store.pending().unwrap().unwrap();
        assert_eq!(original.binding().pid(), lease.owner().pid());
        assert_eq!(original.pending(), [true; 3]);
        let cipher = std::fs::read(&store.path).unwrap();
        assert!(
            !cipher
                .windows(b"original".len())
                .any(|part| part == b"original")
        );
        store.disable_with(1, &mut backend).unwrap();
        assert_eq!(store.pending().unwrap(), Some(original));
        backend.fail = Some(Feature::Filter);
        assert_eq!(store.restore_with(1, &mut backend), Err(Error::Effect));
        assert_eq!(
            store.pending().unwrap().unwrap().pending(),
            [false, true, false]
        );
        backend.fail = None;
        let reopened = WindowsAccessibility::open(fixture.0.clone(), &lease).unwrap();
        reopened.restore_with(1, &mut backend).unwrap();
        assert_eq!(backend.values, [true, false, true]);
        assert!(reopened.pending().unwrap().is_none());
        assert!(store.path.exists());
    }

    #[test]
    fn busy_generation_corruption_and_live_owner_refuse_before_effects() {
        let fixture = Fixture::new();
        let lease = ApplicationLease::acquire(&fixture.0).unwrap();
        let store = WindowsAccessibility::open(fixture.0.clone(), &lease).unwrap();
        let mut backend = fake();
        let gate = FileGate::acquire(&store.gate).unwrap();
        assert_eq!(store.disable_with(1, &mut backend), Err(Error::Unavailable));
        assert_eq!(backend.sets, 0);
        drop(gate);
        store.disable_with(1, &mut backend).unwrap();
        let sets = backend.sets;
        assert_eq!(store.disable_with(2, &mut backend), Err(Error::Conflict));
        assert_eq!(store.restore_with(2, &mut backend), Err(Error::Conflict));
        assert_eq!(
            store.recover(&ProcessWatch::current().unwrap(), 1),
            Err(Error::Conflict)
        );
        assert_eq!(backend.sets, sets);
        std::fs::write(&store.path, b"corrupted-journal").unwrap();
        assert_eq!(store.restore_with(1, &mut backend), Err(Error::Unavailable));
        assert_eq!(store.disable_with(1, &mut backend), Err(Error::Unavailable));
        assert_eq!(backend.sets, sets);
        assert_eq!(std::fs::read(&store.path).unwrap(), b"corrupted-journal");
    }

    #[test]
    fn a_stale_journal_of_an_earlier_run_is_restored_with_its_own_binding() {
        let fixture = Fixture::new();
        let lease = ApplicationLease::acquire(&fixture.0).unwrap();
        let store = WindowsAccessibility::open(fixture.0.clone(), &lease).unwrap();
        let mut backend = fake();
        assert_eq!(store.recover_stale_with(&mut backend), Ok(()), "no journal");
        store.disable_with(7, &mut backend).unwrap();
        assert_eq!(backend.values, [false; 3]);
        // the next lock uses another generation: the strict path refuses, the stale one restores
        assert_eq!(store.restore_with(8, &mut backend), Err(Error::Conflict));
        store.recover_stale_with(&mut backend).unwrap();
        assert_eq!(backend.values, [true, false, true]);
        assert!(store.pending().unwrap().is_none());
    }

    #[test]
    fn a_csharp_journal_restores_only_the_hotkey_bits_and_is_deleted() {
        let fixture = Fixture::new();
        let lease = ApplicationLease::acquire(&fixture.0).unwrap();
        let store = WindowsAccessibility::open(fixture.0.clone(), &lease).unwrap();
        let mut backend = fake();
        assert_eq!(store.restore_legacy_with(&mut backend), Ok(false));
        std::fs::write(&store.legacy, br#"{"Sticky":5,"Filter":0,"Toggle":4}"#).unwrap();
        assert_eq!(store.restore_legacy_with(&mut backend), Ok(true));
        assert_eq!(backend.values, [true, false, true]);
        assert!(!store.legacy.exists());
        for bytes in [
            b"{ nope".as_slice(),
            b"null",
            b"{}",
            br#"{"Sticky":true,"Filter":0,"Toggle":0}"#,
        ] {
            std::fs::write(&store.legacy, bytes).unwrap();
            let sets = backend.sets;
            assert_eq!(store.restore_legacy_with(&mut backend), Err(Error::Invalid));
            assert_eq!(backend.sets, sets);
            assert_eq!(std::fs::read(&store.legacy).unwrap(), bytes);
        }
        // a refused setting keeps the file for the next try
        std::fs::write(&store.legacy, br#"{"Sticky":4,"Filter":4,"Toggle":4}"#).unwrap();
        backend.fail = Some(Feature::Toggle);
        assert_eq!(store.restore_legacy_with(&mut backend), Err(Error::Effect));
        assert!(store.legacy.exists());
    }

    #[test]
    fn legacy_journal_rejects_oversize_and_hardlinks_before_any_settings_change() {
        let fixture = Fixture::new();
        let lease = ApplicationLease::acquire(&fixture.0).unwrap();
        let store = WindowsAccessibility::open(fixture.0.clone(), &lease).unwrap();
        let mut backend = fake();
        std::fs::write(&store.legacy, vec![b' '; 4097]).unwrap();
        assert_eq!(
            store.restore_legacy_with(&mut backend),
            Err(Error::Unavailable)
        );
        assert_eq!(backend.sets, 0);
        assert_eq!(std::fs::metadata(&store.legacy).unwrap().len(), 4097);
        std::fs::write(&store.legacy, br#"{"Sticky":4,"Filter":4,"Toggle":4}"#).unwrap();
        let other = fixture.0.join("other-journal.json");
        std::fs::hard_link(&store.legacy, &other).unwrap();
        assert_eq!(
            store.restore_legacy_with(&mut backend),
            Err(Error::Unavailable)
        );
        assert_eq!(backend.sets, 0);
        assert!(store.legacy.exists() && other.exists());
    }

    #[test]
    fn real_spi_getters_and_abi_sizes_are_read_only() {
        assert_eq!(std::mem::size_of::<Flags>(), 8);
        assert_eq!(std::mem::size_of::<Filter>(), 24);
        current_hotkeys().unwrap();
        let before = filter().unwrap();
        let mut changed = before;
        changed.flags = accessibility::merge_hotkey(before.flags, false);
        assert_eq!(
            (changed.wait, changed.delay, changed.repeat, changed.bounce),
            (before.wait, before.delay, before.repeat, before.bounce)
        );
        assert_eq!(changed.flags & !4, before.flags & !4);
    }
}
