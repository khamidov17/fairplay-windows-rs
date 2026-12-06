//! The Windows adapters behind `ports.rs`: everything the app needs from the PC, built over `fp-windows`,
//! `fp-lockdown` and `fp-update`. `platform` assembles them into [`Ports`]; the shell calls it once, on the
//! UI thread, before `Host::start_with`.
//!
//! Unsafe code lives only in `sys.rs`.

mod clock;
mod glue;
mod helper;
mod identity;
mod lock;
mod oj_gateway;
mod readiness;
mod remember;
mod state;
mod sys;
mod system;
mod transport;
mod updater;
mod vpn;

pub use clock::WinClock;
pub use glue::{WinProbe, WinProcessHost, WinProcessRules};
pub use helper::WinHelper;
pub use identity::WinIdentity;
pub use lock::WinLock;
pub use oj_gateway::{NativeBrowserSession, NativeSession, WinOjGateway};
pub use readiness::WinReadinessCheck;
pub use remember::WinRememberDevice;
pub use state::{WinStateStore, WinStores};
pub use system::WinSystem;
pub use transport::WinTransport;
pub use updater::WinUpdater;

use crate::config::AppConfig;
use crate::host::Poster;
use crate::ports::Ports;
use fp_lockdown::ports::LockSurface;
use fp_windows::runtime::ApplicationLease;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

/// Why the platform could not be assembled. The shell shows one message for all of them.
#[derive(Debug)]
pub enum PlatformError {
    /// The data folder could not be created or owned (another FairPlay is running as this user).
    DataFolder(io::Error),
    Identity(String),
    Transport(String),
    Lock(String),
}

impl std::fmt::Display for PlatformError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DataFolder(error) => {
                write!(f, "the FairPlay data folder is unavailable: {error}")
            }
            Self::Identity(text) => write!(f, "the device identity is unavailable: {text}"),
            Self::Transport(text) => write!(f, "the network layer could not start: {text}"),
            Self::Lock(text) => write!(f, "the lock could not be prepared: {text}"),
        }
    }
}

impl std::error::Error for PlatformError {}

/// Build every real port.
///
/// * `surface`: the shell's exam window (the lock drives it);
/// * `poster`: the sender the lock's callbacks use (guard events, emergency exit, reload); bind it with
///   `Host::start_with` right after;
/// * the application lease (one per process, for its whole life) is acquired here and leaked on purpose.
///
/// An installed copy (`fp_update::win::layout()` works and the app lives in the install folder) also gets the
/// updater; a portable copy does not.
pub fn platform(
    config: &Arc<AppConfig>,
    surface: Arc<dyn LockSurface>,
    poster: Poster,
) -> Result<Ports, PlatformError> {
    let data_dir = data_dir().map_err(PlatformError::DataFolder)?;
    std::fs::create_dir_all(&data_dir).map_err(PlatformError::DataFolder)?;
    let lease: &'static ApplicationLease = Box::leak(Box::new(
        ApplicationLease::acquire(&data_dir).map_err(PlatformError::DataFolder)?,
    ));
    let clock = Arc::new(WinClock::new());
    let transport =
        Arc::new(WinTransport::new(config).map_err(|e| PlatformError::Transport(e.to_string()))?);
    let identity = Arc::new(WinIdentity::open(lease).map_err(PlatformError::Identity)?);
    let state = Arc::new(WinStateStore::new(lease.directory().to_path_buf()));
    let stores = Arc::new(WinStores::for_build(
        lease.directory().to_path_buf(),
        config.is_dev(),
    ));
    let system = Arc::new(WinSystem::new());
    let lock = Arc::new(WinLock::new(config, surface, poster, lease).map_err(PlatformError::Lock)?);
    let helper = Arc::new(WinHelper::new(config, lease));
    let update =
        WinUpdater::detect(config).map(|u| Arc::new(u) as Arc<dyn crate::ports::UpdateHost>);
    Ok(Ports {
        transport,
        clock,
        lock,
        helper,
        identity,
        state,
        system,
        stores,
        update,
    })
}

/// `%LOCALAPPDATA%\FairPlay`: where the journals, markers and protected files live.
pub fn data_dir() -> io::Result<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "LOCALAPPDATA is not set"))?;
    Ok(base.join(fp_update::paths::DATA_FOLDER))
}

mod restore_only;
pub use restore_only::run as restore_only;
