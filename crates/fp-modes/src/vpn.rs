//! Campus VPN clients FairPlay may open over the lock when the exam site cannot be reached (port of
//! `VpnPolicy.cs`: `VpnPolicy`, `VpnWindowBudget`, `LoadRetryPolicy`, `NetworkEdge`).
//!
//! Only the two Cisco GUI programs, by exact path and Cisco's code-signing identity. Helpers, the downloader
//! and the uninstaller have file dialogs and never qualify. Times are seconds on one consistent scale
//! (unix seconds, or a monotonic clock), only differences count.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VpnClient {
    pub name: &'static str,
    pub path: String,
}

/// The subject (simple name) of the Authenticode certificate Cisco signs its Windows clients with.
pub const REQUIRED_SIGNER: &str = "Cisco Systems, Inc.";
pub const FRONT_GRACE_SECONDS: f64 = 300.0;
pub const TOTAL_CAP_SECONDS: f64 = 900.0;

pub fn clients(program_files_x86: &str) -> [VpnClient; 2] {
    let root = program_files_x86.trim_end_matches(['\\', '/']);
    [
        VpnClient {
            name: "Cisco Secure Client",
            path: format!("{root}\\Cisco\\Cisco Secure Client\\UI\\csc_ui.exe"),
        },
        VpnClient {
            name: "Cisco AnyConnect",
            path: format!("{root}\\Cisco\\Cisco AnyConnect Secure Mobility Client\\vpnui.exe"),
        },
    ]
}

fn normalize(path: &str) -> String {
    path.trim().replace('/', "\\")
}

fn path_equals(a: &str, b: &str) -> bool {
    let na = normalize(a);
    !na.contains("\\..\\")
        && !na.ends_with("\\..")
        && na.to_lowercase() == normalize(b).to_lowercase()
}

/// The signer decision: a valid Authenticode chain and exactly Cisco's subject.
pub fn signer_accepted(signature_valid: bool, signer_simple_name: Option<&str>) -> bool {
    signature_valid && signer_simple_name == Some(REQUIRED_SIGNER)
}

/// Only the two GUI programs, at their exact path, signed by Cisco, may sit in front of the lock.
pub fn may_hold_front(
    image_path: Option<&str>,
    program_files_x86: &str,
    signed_by_cisco: &dyn Fn() -> bool,
) -> bool {
    match image_path {
        Some(p) if !p.is_empty() => {
            clients(program_files_x86)
                .iter()
                .any(|c| path_equals(p, &c.path))
                && signed_by_cisco()
        }
        _ => false,
    }
}

pub fn installed(
    program_files_x86: &str,
    exists: &dyn Fn(&str) -> bool,
    trusted: &dyn Fn(&str) -> bool,
) -> Option<VpnClient> {
    clients(program_files_x86)
        .into_iter()
        .find(|c| exists(&c.path) && trusted(&c.path))
}

/// Names of Cisco programs that must never be allowed in front, whatever started them.
pub fn is_cisco_image_name(exe_name: &str) -> bool {
    let file = exe_name.rsplit(['\\', '/']).next().unwrap_or("");
    let stem = match file.rfind('.') {
        Some(dot) => &file[..dot],
        None => file,
    };
    let n = stem.to_lowercase();
    matches!(
        n.as_str(),
        "csc_ui"
            | "vpnui"
            | "vpndownloader"
            | "vpnagent"
            | "acuninstallhost"
            | "uninstall"
            | "dart"
            | "acwebhelper"
            | "acsocktun"
            | "aciseagent"
    ) || n.starts_with("cisco")
        || n.starts_with("anyconnect")
        || n.starts_with("csc_")
}

/// Time the VPN client may spend in front during one lock. Never renewed while a window is open, and the total
/// cannot be raised by pressing the button again.
#[derive(Debug, Clone, Default)]
pub struct VpnWindowBudget {
    used: f64,
    open_until: Option<f64>,
    opened_at: Option<f64>,
}

impl VpnWindowBudget {
    pub fn new(used: f64) -> Self {
        let used = if used.is_nan() { 0.0 } else { used };
        Self {
            used: used.clamp(0.0, TOTAL_CAP_SECONDS),
            open_until: None,
            opened_at: None,
        }
    }

    pub fn used(&self) -> f64 {
        self.used
    }

    pub fn open_until(&self) -> Option<f64> {
        self.open_until
    }

    /// Used time plus what the open window may still use; this is what survives a relaunch.
    pub fn committed(&self) -> f64 {
        match (self.opened_at, self.open_until) {
            (Some(s), Some(u)) => self.used + (u - s).max(0.0),
            _ => self.used,
        }
    }

    pub fn request(&mut self, now: f64) -> Option<f64> {
        self.request_with(now, FRONT_GRACE_SECONDS, TOTAL_CAP_SECONDS)
    }

    pub fn request_with(&mut self, now: f64, grace: f64, cap: f64) -> Option<f64> {
        if self.open_until.is_some_and(|u| u <= now) {
            self.close(now);
        }
        if self.open_until.is_some() {
            return None;
        }
        let allowed = grace.min(cap - self.used);
        if allowed <= 0.0 {
            return None;
        }
        self.opened_at = Some(now);
        self.open_until = Some(now + allowed);
        self.open_until
    }

    pub fn is_open(&mut self, now: f64) -> bool {
        if self.open_until.is_some_and(|u| u <= now) {
            self.close(now);
        }
        self.open_until.is_some()
    }

    pub fn close(&mut self, now: f64) {
        let (Some(start), Some(until)) = (self.opened_at, self.open_until) else {
            return;
        };
        self.used += (now.min(until) - start).max(0.0);
        self.opened_at = None;
        self.open_until = None;
    }

    pub fn can_open(&self, now: f64) -> bool {
        self.can_open_with(now, TOTAL_CAP_SECONDS)
    }

    pub fn can_open_with(&self, now: f64, cap: f64) -> bool {
        if self.open_until.is_some_and(|u| u > now) {
            return false;
        }
        cap - self.used > 0.0
    }
}

/// Retry timing for a failed load of the exam site while the PC is locked: quick at first, never slower than 30 s.
#[derive(Debug, Clone, Default)]
pub struct LoadRetryPolicy {
    failures: u32,
    prompted: bool,
}

impl LoadRetryPolicy {
    pub const DELAYS: [f64; 5] = [2.0, 4.0, 8.0, 15.0, 30.0];
    /// Failures in a row after which the VPN prompt is offered once.
    pub const PROMPT_AFTER: u32 = 2;

    pub fn new() -> Self {
        Self::default()
    }

    pub fn failures(&self) -> u32 {
        self.failures
    }

    pub fn prompted(&self) -> bool {
        self.prompted
    }

    pub fn failed(&mut self) -> f64 {
        self.failures += 1;
        Self::DELAYS[(self.failures as usize).min(Self::DELAYS.len()) - 1]
    }

    pub fn succeeded(&mut self) {
        self.failures = 0;
    }

    /// The OJ host answered (any HTTP response) or a page loaded: the failure state is gone.
    pub fn clear(&mut self) {
        self.failures = 0;
    }

    /// True once per lock, when the site stays unreachable (genuine network failures only) and a VPN client is
    /// installed. Never when the VPN is already connected, and never when the OJ host answered recently (it is
    /// reachable, so the VPN is not the problem).
    pub fn should_prompt(
        &mut self,
        vpn_installed: bool,
        vpn_connected: bool,
        host_answered_recently: bool,
    ) -> bool {
        if !vpn_installed
            || vpn_connected
            || host_answered_recently
            || self.prompted
            || self.failures < Self::PROMPT_AFTER
        {
            return false;
        }
        self.prompted = true;
        true
    }
}

/// Turns the OS's connectivity notifications into "the network just came back" edges.
#[derive(Debug, Clone, Default)]
pub struct NetworkEdge {
    was: Option<bool>,
}

impl NetworkEdge {
    pub fn update(&mut self, available: bool) -> bool {
        let changed = self.was != Some(available);
        self.was = Some(available);
        available && changed
    }
}
