use fp_windows::process_observation::snapshot_processes;
use fp_windows::runtime::ProcessWatch;
use fp_windows::vpn_trust::CiscoVerifier;
use fp_windows::window_protection::TrustedVpnForeground;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone)]
struct Window {
    generation: u64,
    id: u64,
    until: Instant,
    cancelled: Arc<AtomicBool>,
    verified: Arc<Mutex<Vec<TrustedVpnForeground>>>,
}

impl Window {
    fn active(&self) -> bool {
        !self.cancelled.load(Ordering::Acquire) && Instant::now() < self.until
    }
}

#[derive(Default)]
pub(super) struct VpnHost {
    window: Mutex<Option<Window>>,
}

impl VpnHost {
    pub(super) fn installed(&self) -> Option<String> {
        CiscoVerifier::system()
            .ok()?
            .installed()
            .ok()?
            .map(|client| client.name().to_owned())
    }

    pub(super) fn begin(
        &self,
        generation: u64,
        id: u64,
        duration: Duration,
        front: &fp_lockdown::foreground::VpnFront,
    ) -> bool {
        if generation == 0
            || id == 0
            || duration.is_zero()
            || duration > Duration::from_millis(fp_core::vpn::FRONT_GRACE_MS)
        {
            return false;
        }
        let mut active = self
            .window
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if active.as_ref().is_some_and(Window::active) {
            return false;
        }
        if let Some(old) = active.take() {
            old.cancelled.store(true, Ordering::Release);
        }
        let window = Window {
            generation,
            id,
            until: Instant::now() + duration,
            cancelled: Arc::new(AtomicBool::new(false)),
            verified: Arc::new(Mutex::new(Vec::new())),
        };
        let guard = window.clone();
        front.set(Some(Arc::new(move |pid| {
            guard.active()
                && guard
                    .verified
                    .lock()
                    .is_ok_and(|verified| verified.iter().any(|identity| identity.holds(pid)))
        })));
        *active = Some(window);
        true
    }

    pub(super) fn launch(&self, generation: u64, id: u64) -> Result<String, String> {
        let mut verifier = CiscoVerifier::system()
            .map_err(|_| "The Cisco VPN installation could not be verified.")?;
        let client = verifier
            .installed()
            .map_err(|_| "The Cisco VPN signature could not be verified.")?
            .ok_or("Install Cisco Secure Client or Cisco AnyConnect first.")?;
        let window = {
            let active = self
                .window
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let window = active
                .as_ref()
                .filter(|window| {
                    window.generation == generation && window.id == id && window.active()
                })
                .ok_or("The VPN window is no longer available.")?;
            client
                .launch()
                .map_err(|_| "The verified Cisco VPN could not open.")?;
            window.clone()
        };
        let name = client.name().to_owned();
        let worker_window = window.clone();
        if std::thread::Builder::new()
            .name("FairPlay VPN identity".into())
            .spawn(move || {
                while worker_window.active() {
                    let verified = snapshot_processes()
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|row| {
                            matches!(
                                row.executable_name.to_ascii_lowercase().as_str(),
                                "csc_ui.exe" | "vpnui.exe"
                            )
                        })
                        .filter_map(|row| {
                            if !worker_window.active() {
                                return None;
                            }
                            let process = ProcessWatch::open(row.pid).ok()?;
                            TrustedVpnForeground::verify(process.identity(), &mut verifier).ok()
                        })
                        .collect();
                    if let Ok(mut identities) = worker_window.verified.lock() {
                        *identities = verified;
                    }
                    for _ in 0..10 {
                        if !worker_window.active() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
                if let Ok(mut identities) = worker_window.verified.lock() {
                    identities.clear();
                }
            })
            .is_err()
        {
            window.cancelled.store(true, Ordering::Release);
            return Err("The VPN identity check could not start.".into());
        }
        Ok(name)
    }

    pub(super) fn end(&self, front: &fp_lockdown::foreground::VpnFront) {
        if let Some(window) = self
            .window
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
        {
            window.cancelled.store(true, Ordering::Release);
        }
        front.set(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_identity_cache_never_grants_even_current_process_and_deadline_revokes() {
        let host = VpnHost::default();
        let front = fp_lockdown::foreground::VpnFront::new();
        assert!(!host.begin(0, 1, Duration::from_secs(1), &front));
        assert!(!host.begin(1, 1, Duration::from_secs(301), &front));
        assert!(host.begin(1, 1, Duration::from_millis(20), &front));
        assert!(!front.holds(std::process::id()));
        assert!(!host.begin(1, 2, Duration::from_secs(1), &front));
        std::thread::sleep(Duration::from_millis(30));
        assert!(!front.holds(std::process::id()));
        assert!(host.begin(1, 2, Duration::from_secs(1), &front));
        host.end(&front);
        assert!(!front.holds(std::process::id()));
        assert!(host.window.lock().unwrap().is_none());
    }
}
