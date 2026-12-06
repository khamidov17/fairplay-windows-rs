//! `HelperHost`: the trusted helper (the watchdog), launched only from the pinned file next to the app.
//!
//! A release build pins the helper's SHA-256 from the embedded configuration; a development build has no
//! pin, so it pins the hash of the development helper it finds next to the executable (a developer's own
//! build), and still verifies the file stays what it was while it runs.

use crate::config::AppConfig;
use crate::ports::{HelperError, HelperHost, ReleaseAuthority};
use fp_update::paths::WATCHDOG_EXE;
use fp_windows::helper_launch::{HelperPin, VerifiedHelper, WatchdogChild};
use fp_windows::runtime::{ApplicationLease, LeaseIdentity};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::Mutex;

const DEVELOPMENT_HELPER: &str = "fairplay-watchdog-development.exe";

pub struct WinHelper {
    pin: Option<[u8; 32]>,
    development: bool,
    lease: LeaseIdentity,
    child: Mutex<Option<WatchdogChild>>,
}

impl WinHelper {
    pub fn new(config: &AppConfig, lease: &'static ApplicationLease) -> Self {
        Self {
            pin: config.native_trust().map(|trust| *trust.watchdog_sha256),
            development: config.is_dev(),
            lease: lease.identity(),
            child: Mutex::new(None),
        }
    }

    fn path(&self) -> Result<PathBuf, HelperError> {
        let exe = std::env::current_exe().map_err(|_| HelperError::NotReady)?;
        let dir = exe.parent().ok_or(HelperError::NotReady)?;
        Ok(dir.join(if self.development {
            DEVELOPMENT_HELPER
        } else {
            WATCHDOG_EXE
        }))
    }

    fn pin_for(&self, path: &std::path::Path) -> Result<HelperPin, HelperError> {
        if let Some(pin) = self.pin {
            return Ok(HelperPin::sha256(pin));
        }
        if !self.development {
            // A release build always carries the pin; without it nothing is launched.
            return Err(HelperError::NotReady);
        }
        let bytes = std::fs::read(path).map_err(|_| HelperError::NotReady)?;
        Ok(HelperPin::sha256(Sha256::digest(bytes).into()))
    }

    fn guard(&self) -> std::sync::MutexGuard<'_, Option<WatchdogChild>> {
        self.child.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl HelperHost for WinHelper {
    fn start(&self, lock_generation: u64) -> Result<(), HelperError> {
        let mut child = self.guard();
        if let Some(running) = child.as_ref()
            && running.is_running().unwrap_or(false)
        {
            return if running.readiness().owner.generation == lock_generation {
                Ok(())
            } else {
                Err(HelperError::NotReady)
            };
        }
        *child = None;
        let path = self.path()?;
        let helper =
            VerifiedHelper::open(&path, self.pin_for(&path)?).map_err(|_| HelperError::NotReady)?;
        // `launch` returns only after the helper reported ready and bound to this process.
        let launched = helper
            .launch_with_identity(&self.lease, lock_generation)
            .map_err(|_| HelperError::NotReady)?;
        *child = Some(launched);
        Ok(())
    }

    fn is_running(&self) -> bool {
        self.guard()
            .as_ref()
            .is_some_and(|child| child.is_running().unwrap_or(false))
    }

    fn arm_restart(&self, mode: fp_core::watchdog::RestartMode) -> Result<(), HelperError> {
        self.guard()
            .as_ref()
            .ok_or(HelperError::NotReady)?
            .arm_restart(mode)
            .map_err(|_| HelperError::NotReady)
    }

    fn disarm_restart(&self) -> Result<(), HelperError> {
        match self.guard().as_ref() {
            Some(child) => child.disarm_restart().map_err(|_| HelperError::Release),
            None => Ok(()),
        }
    }

    fn release(&self, _authority: &ReleaseAuthority) -> Result<(), HelperError> {
        match self.guard().take() {
            Some(child) => child.release().map_err(|_| HelperError::Release),
            None => Ok(()),
        }
    }
}
