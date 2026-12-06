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
/// A state file is never larger than this (markers, the leave marker, the top-sites list).
const MAX_STATE_BYTES: u64 = 1024 * 1024;

pub struct WinStateStore {
    dir: PathBuf,
}

impl WinStateStore {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn file(&self, name: &str) -> io::Result<PathBuf> {
        let plain = !name.is_empty()
            && name.len() <= 128
            && name != "."
            && name != ".."
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
        if plain {
            Ok(self.dir.join(name))
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a state file name is plain letters, digits, dot, dash and underscore",
            ))
        }
    }
}

impl StateStore for WinStateStore {
    fn read(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        let path = self.file(name)?;
        match std::fs::metadata(&path) {
            Ok(meta) if meta.len() > MAX_STATE_BYTES => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "state file too large",
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        }
        match std::fs::read(&path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn write(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        use std::io::Write;
        let path = self.file(name)?;
        if bytes.len() as u64 > MAX_STATE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "state file too large",
            ));
        }
        std::fs::create_dir_all(&self.dir)?;
        let temp = self.dir.join(format!("{name}.{}.tmp", std::process::id()));
        let written = (|| {
            let mut file = std::fs::File::create(&temp)?;
            file.write_all(bytes)?;
            file.sync_all()
        })();
        if let Err(error) = written {
            let _ = std::fs::remove_file(&temp);
            return Err(error);
        }
        std::fs::rename(&temp, &path).inspect_err(|_| {
            let _ = std::fs::remove_file(&temp);
        })
    }

    fn remove(&self, name: &str) -> io::Result<()> {
        match std::fs::remove_file(self.file(name)?) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

pub struct WinStores {
    dir: PathBuf,
}

impl WinStores {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }
}

fn other<E: std::fmt::Debug>(error: E) -> io::Error {
    io::Error::other(format!("{error:?}"))
}

impl Stores for WinStores {
    fn pending_leaves(&self) -> Result<Box<dyn PendingLeaveStore + Send>, io::Error> {
        Ok(Box::new(
            WindowsPendingLeaveStore::open(self.dir.join(PENDING_FILE)).map_err(other)?,
        ))
    }

    fn outbox(&self) -> Result<Box<dyn outbox::Store + Send>, io::Error> {
        Ok(Box::new(
            WindowsOutboxStore::open(self.dir.join(OUTBOX_FILE)).map_err(other)?,
        ))
    }

    fn clear_native_lock(&self) -> Result<(), io::Error> {
        let mut store =
            WindowsNativeLockStore::open(self.dir.join(NATIVE_LOCK_FILE), NATIVE_LOCK_SUBKEY)
                .map_err(other)?;
        let monotonic = native_guess_clock().ok_or_else(|| other(StoreError))?;
        store
            .transaction(now_ms(), monotonic)
            .map_err(other)?
            .clear()
            .map_err(other)
    }

    fn native_lock(&self) -> Result<Box<dyn NativeLockStore + Send>, io::Error> {
        Ok(Box::new(NativeStore(
            WindowsNativeLockStore::open(self.dir.join(NATIVE_LOCK_FILE), NATIVE_LOCK_SUBKEY)
                .map_err(other)?,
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
