use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows::Security::Credentials::UI::{
    UserConsentVerificationResult, UserConsentVerifier, UserConsentVerifierAvailability,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::WinRT::{
    IUserConsentVerifierInterop, RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize,
};
use windows::core::{HSTRING, RuntimeType};
use windows_future::{AsyncStatus, IAsyncOperation};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowThreadProcessId, IsWindow};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsentResult {
    Verified,
    Cancelled,
    Failed,
}

struct Apartment;
impl Apartment {
    fn new() -> windows::core::Result<Self> {
        unsafe {
            RoInitialize(RO_INIT_MULTITHREADED)?;
        }
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe {
            RoUninitialize();
        }
    }
}

fn wait<T: RuntimeType + 'static>(
    operation: &IAsyncOperation<T>,
    stopped: &AtomicBool,
    timeout: Option<Duration>,
) -> windows::core::Result<Option<T>> {
    let started = Instant::now();
    loop {
        if stopped.load(Ordering::Acquire)
            || timeout.is_some_and(|limit| started.elapsed() >= limit)
        {
            let _ = operation.Cancel();
            return Ok(None);
        }
        let status = match operation.Status() {
            Ok(status) => status,
            Err(error) => {
                let _ = operation.Cancel();
                return Err(error);
            }
        };
        match status {
            AsyncStatus::Completed => return operation.GetResults().map(Some),
            AsyncStatus::Started => std::thread::sleep(Duration::from_millis(50)),
            _ => return Ok(None),
        }
    }
}

pub fn available(stopped: &AtomicBool) -> bool {
    if stopped.load(Ordering::Acquire) {
        return false;
    }
    let Ok(_apartment) = Apartment::new() else {
        return false;
    };
    UserConsentVerifier::CheckAvailabilityAsync()
        .and_then(|operation| wait(&operation, stopped, Some(Duration::from_secs(10))))
        .ok()
        .flatten()
        == Some(UserConsentVerifierAvailability::Available)
}

fn result(value: UserConsentVerificationResult) -> ConsentResult {
    match value {
        UserConsentVerificationResult::Verified => ConsentResult::Verified,
        UserConsentVerificationResult::Canceled
        | UserConsentVerificationResult::RetriesExhausted
        | UserConsentVerificationResult::DeviceBusy => ConsentResult::Cancelled,
        _ => ConsentResult::Failed,
    }
}

pub fn verify(owner: isize, reason: &str, stopped: &AtomicBool) -> ConsentResult {
    if stopped.load(Ordering::Acquire) || owner == 0 || reason.is_empty() || reason.len() > 4096 {
        return ConsentResult::Failed;
    }
    let mut process = 0;
    let valid = unsafe {
        IsWindow(owner as _) != 0 && GetWindowThreadProcessId(owner as _, &mut process) != 0
    };
    if !valid || process != std::process::id() {
        return ConsentResult::Failed;
    }
    let Ok(_apartment) = Apartment::new() else {
        return ConsentResult::Failed;
    };
    let checked = (|| -> windows::core::Result<Option<UserConsentVerificationResult>> {
        let interop = windows::core::factory::<UserConsentVerifier, IUserConsentVerifierInterop>()?;
        let operation: IAsyncOperation<UserConsentVerificationResult> = unsafe {
            interop.RequestVerificationForWindowAsync(HWND(owner as _), &HSTRING::from(reason))?
        };
        wait(&operation, stopped, None)
    })();
    if stopped.load(Ordering::Acquire) {
        return ConsentResult::Failed;
    }
    checked
        .ok()
        .flatten()
        .map(result)
        .unwrap_or(ConsentResult::Failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_verified_releases_a_secret_and_invalid_windows_never_prompt() {
        for (value, expected) in [
            (
                UserConsentVerificationResult::Verified,
                ConsentResult::Verified,
            ),
            (
                UserConsentVerificationResult::Canceled,
                ConsentResult::Cancelled,
            ),
            (
                UserConsentVerificationResult::RetriesExhausted,
                ConsentResult::Cancelled,
            ),
            (
                UserConsentVerificationResult::DeviceBusy,
                ConsentResult::Cancelled,
            ),
            (
                UserConsentVerificationResult::DeviceNotPresent,
                ConsentResult::Failed,
            ),
            (
                UserConsentVerificationResult::NotConfiguredForUser,
                ConsentResult::Failed,
            ),
            (
                UserConsentVerificationResult::DisabledByPolicy,
                ConsentResult::Failed,
            ),
            (UserConsentVerificationResult(-1), ConsentResult::Failed),
        ] {
            assert_eq!(result(value), expected);
        }
        let stop = AtomicBool::new(false);
        assert_eq!(verify(0, "Sign in", &stop), ConsentResult::Failed);
        assert_eq!(verify(-1, "Sign in", &stop), ConsentResult::Failed);
        stop.store(true, Ordering::Release);
        assert!(!available(&stop));
        assert_eq!(verify(0, "Sign in", &stop), ConsentResult::Failed);
    }
}
