//! Campus VPN clients FairPlay may open over the lock when the exam site cannot be reached (port of
//! `VpnPolicy.cs`).
//!
//! Only the two Cisco GUI programs, by exact path and Cisco's code-signing identity. Helpers, the downloader
//! and the uninstaller have file dialogs and never qualify. The signer rule, the Cisco image names, the
//! window budget, the load retry ladder and the network edge are `fp_core::vpn` (re-exported here, in
//! milliseconds); this module only adds the client list and the front-window decision.

pub use fp_core::vpn::{
    FRONT_GRACE_MS, LoadRetry, NetworkEdge, REQUIRED_SIGNER, TOTAL_CAP_MS, WindowBudget,
    is_cisco_image_name, signer_accepted,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VpnClient {
    pub name: &'static str,
    pub path: String,
}

pub fn clients(program_files_x86: &str) -> [VpnClient; 2] {
    let [secure, anyconnect] = fp_core::vpn::client_paths(program_files_x86);
    [
        VpnClient {
            name: "Cisco Secure Client",
            path: secure,
        },
        VpnClient {
            name: "Cisco AnyConnect",
            path: anyconnect,
        },
    ]
}

/// Only the two GUI programs, at their exact path, signed by Cisco, may sit in front of the lock.
pub fn may_hold_front(
    image_path: Option<&str>,
    program_files_x86: &str,
    signed_by_cisco: &dyn Fn() -> bool,
) -> bool {
    match image_path {
        Some(p) if !p.is_empty() => {
            fp_core::vpn::approved_path(p, program_files_x86) && signed_by_cisco()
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
