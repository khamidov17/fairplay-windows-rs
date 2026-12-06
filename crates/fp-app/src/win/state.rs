//! `StateStore` (small named files in the data folder, written write-then-rename) and `Stores` (the three
//! protected compare-and-store files).

use crate::ports::{StateStore, Stores};
use fp_core::connect::session::PendingLeaveStore;
use fp_core::native_lock::{NativeLockState, NativeLockStore, StoreError};
use fp_core::outbox;
use fp_windows::native_store::WindowsNativeLockStore;
use fp_windows::outbox_store::WindowsOutboxStore;
use fp_windows::pending_store::WindowsPendingLeaveStore;
use fp_windows::runtime::native_guess_clock;
use std::io;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

const NATIVE_LOCK_FILE: &str = "native-lock.dat";
const NATIVE_LOCK_SUBKEY: &str = "Software\\FairPlay\\NativeLock";
const PENDING_FILE: &str = "connect-pending-leave.dat";
const OUTBOX_FILE: &str = "event-outbox.dat";
pub struct WinStateStore {
    files: fp_windows::state_files::StateFiles,
}

impl WinStateStore {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            files: fp_windows::state_files::StateFiles::new(dir),
        }
    }
}

impl StateStore for WinStateStore {
    fn read(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        self.files.read(name)
    }

    fn write(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        self.files.write(name, bytes)
    }

    fn remove(&self, name: &str) -> io::Result<()> {
        self.files.remove(name)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.files.path(name).unwrap_or_default()
    }
}

pub struct WinStores {
    dir: PathBuf,
    development: bool,
}

impl WinStores {
    pub fn new(dir: PathBuf) -> Self {
        Self::for_build(dir, false)
    }

    pub fn for_build(dir: PathBuf, development: bool) -> Self {
        Self { dir, development }
    }

    fn native_location(&self) -> (PathBuf, &'static str) {
        if self.development {
            (
                self.dir.join("native-lock.dev.dat"),
                "Software\\FairPlay-Dev\\NativeLock",
            )
        } else {
            (self.dir.join(NATIVE_LOCK_FILE), NATIVE_LOCK_SUBKEY)
        }
    }
}

fn other<E: std::fmt::Debug>(error: E) -> io::Error {
    io::Error::other(format!("{error:?}"))
}

impl Stores for WinStores {
    fn drafts(&self) -> io::Result<Box<dyn fp_core::draft::Store>> {
        Ok(Box::new(fp_windows::draft_store::DraftStore::new(
            self.dir.clone(),
        )))
    }
    fn pending_leaves(&self) -> Result<Box<dyn PendingLeaveStore + Send>, io::Error> {
        let mut store =
            WindowsPendingLeaveStore::open(self.dir.join(PENDING_FILE)).map_err(other)?;
        store.migrate_legacy().map_err(other)?;
        Ok(Box::new(store))
    }

    fn outbox(&self) -> Result<Box<dyn outbox::Store + Send>, io::Error> {
        let mut store = WindowsOutboxStore::open(self.dir.join(OUTBOX_FILE)).map_err(other)?;
        store.migrate_legacy(now_ms()).map_err(other)?;
        Ok(Box::new(store))
    }

    fn clear_native_lock(&self) -> Result<(), io::Error> {
        let (path, subkey) = self.native_location();
        let mut store = WindowsNativeLockStore::open(path, subkey).map_err(other)?;
        let monotonic = native_guess_clock().ok_or_else(|| other(StoreError))?;
        store
            .transaction(now_ms(), monotonic)
            .map_err(other)?
            .clear()
            .map_err(other)
    }

    fn native_lock(&self) -> Result<Box<dyn NativeLockStore + Send>, io::Error> {
        let (path, subkey) = self.native_location();
        Ok(Box::new(NativeStore(
            WindowsNativeLockStore::open(path, subkey).map_err(other)?,
        )))
    }
}

/// The protected store works in transactions that need the wall clock and a boot-bound monotonic reading;
/// the engine's `NativeLockStore` does not, so each call opens one transaction.
struct NativeStore(WindowsNativeLockStore);

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

impl NativeLockStore for NativeStore {
    fn load(&mut self) -> Result<Option<NativeLockState>, StoreError> {
        // Without a monotonic reading the store cannot judge a saved wait: refuse, never guess.
        let monotonic = native_guess_clock().ok_or(StoreError)?;
        self.0.transaction(now_ms(), monotonic)?.load()
    }

    fn save(&mut self, state: NativeLockState) -> Result<(), StoreError> {
        let monotonic = native_guess_clock().ok_or(StoreError)?;
        self.0.transaction(now_ms(), monotonic)?.save(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn development_native_state_never_uses_the_release_file_or_registry_key() {
        let directory = PathBuf::from(r"C:\FairPlayState");
        let release = WinStores::new(directory.clone()).native_location();
        let development = WinStores::for_build(directory.clone(), true).native_location();
        assert_eq!(
            release,
            (
                directory.join("native-lock.dat"),
                r"Software\FairPlay\NativeLock"
            )
        );
        assert_eq!(
            development,
            (
                directory.join("native-lock.dev.dat"),
                r"Software\FairPlay-Dev\NativeLock"
            )
        );
        assert_ne!(release, development);
    }
}
