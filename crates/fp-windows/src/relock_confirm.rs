//! "The relaunched app holds the lock" confirmation (2026-12-11, `docs/hardening-1211.md`).
//!
//! When the app dies during an exam the watchdog relaunches it to a locked screen first and releases
//! the physical lock only if it never gets this confirmation. The watchdog creates a named event, hands
//! its random name to the new app through the environment, and the app signals it once its own lock is
//! in force. Nothing else is trusted: the name is unguessable and only the relaunched app learns it.

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{
    CreateEventW, EVENT_MODIFY_STATE, OpenEventW, SetEvent, WaitForSingleObject,
};

/// The environment variable carrying the token to the relaunched app.
pub const ENV: &str = "FAIRPLAY_RELOCK_CONFIRM";
const TOKEN_HEX: usize = 32;

fn name(token: &str) -> Vec<u16> {
    format!("Local\\FairPlay.RelockConfirm.{token}")
        .encode_utf16()
        .chain(Some(0))
        .collect()
}

fn valid(token: &str) -> bool {
    token.len() == TOKEN_HEX && token.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// The watchdog's side: created before the relaunch, waited on afterwards.
pub struct Confirmation {
    event: OwnedHandle,
    token: String,
}

impl Confirmation {
    pub fn create() -> io::Result<Self> {
        use rand_core::{OsRng, RngCore};
        let mut bytes = [0u8; TOKEN_HEX / 2];
        OsRng.fill_bytes(&mut bytes);
        let token: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        let name = name(&token);
        let handle = unsafe { CreateEventW(std::ptr::null(), 1, 0, name.as_ptr()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            event: unsafe { OwnedHandle::from_raw_handle(handle) },
            token,
        })
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn is_confirmed(&self) -> bool {
        unsafe { WaitForSingleObject(self.event.as_raw_handle(), 0) == WAIT_OBJECT_0 }
    }

    /// Wait until confirmed, `alive` reports the relaunched app gone, or the time is up. A confirmation
    /// that arrived just before the app exited still counts (the event is checked first).
    pub fn wait(&self, limit: Duration, mut alive: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + limit;
        loop {
            let slice = deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(50));
            let result = unsafe {
                WaitForSingleObject(
                    self.event.as_raw_handle(),
                    u32::try_from(slice.as_millis()).unwrap_or(50),
                )
            };
            if result == WAIT_OBJECT_0 {
                return true;
            }
            if result != WAIT_TIMEOUT || Instant::now() >= deadline {
                return false;
            }
            if !alive() {
                return self.is_confirmed();
            }
        }
    }
}

/// The app's side: tell the watchdog that this process now holds the lock. Returns whether a
/// confirmation was requested and delivered. The variable is removed so no child inherits it.
pub fn signal_from_env() -> bool {
    let Some(token) = std::env::var_os(ENV).and_then(|value| value.into_string().ok()) else {
        return false;
    };
    if !valid(&token) {
        return false;
    }
    let name = name(&token);
    let handle = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr()) };
    if handle.is_null() {
        return false;
    }
    let owned = unsafe { OwnedHandle::from_raw_handle(handle) };
    let signaled = unsafe { SetEvent(owned.as_raw_handle()) } != 0;
    // SAFETY: single-threaded use is not guaranteed, but removing a variable nobody else reads is benign.
    unsafe { std::env::remove_var(ENV) };
    signaled
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_event_is_signaled_only_through_the_token_from_the_environment() {
        let confirmation = Confirmation::create().unwrap();
        assert!(valid(confirmation.token()));
        assert!(!confirmation.is_confirmed());
        assert!(!confirmation.wait(Duration::from_millis(120), || true));
        // not requested: nothing happens
        unsafe { std::env::remove_var(ENV) };
        assert!(!signal_from_env());
        // malformed token: refused
        unsafe { std::env::set_var(ENV, "not-a-token") };
        assert!(!signal_from_env());
        assert!(!confirmation.is_confirmed());
        // the right token confirms
        unsafe { std::env::set_var(ENV, confirmation.token()) };
        assert!(signal_from_env());
        assert!(confirmation.is_confirmed());
        assert!(confirmation.wait(Duration::from_secs(1), || false));
        // the variable is gone for children
        assert!(std::env::var_os(ENV).is_none());
    }

    #[test]
    fn an_app_that_died_without_confirming_ends_the_wait_early() {
        let confirmation = Confirmation::create().unwrap();
        let started = Instant::now();
        assert!(!confirmation.wait(Duration::from_secs(10), || false));
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
