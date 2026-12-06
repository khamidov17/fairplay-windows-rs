#![cfg(windows)]

pub mod accessibility;
pub mod clipboard;
pub mod cng;
pub mod device_identity;
pub mod helper_launch;
pub mod keyboard;
pub mod mouse;
pub mod native_store;
pub mod network;
pub mod outbox_store;
pub mod pending_store;
pub mod process_effects;
pub mod process_observation;
pub mod proxy;
pub mod proxy_credentials;
pub mod recovery;
pub mod runtime;
pub mod screen;
pub mod system_checks;
pub mod tls;
pub mod transport;
pub mod update_download;
pub mod vpn_trust;
pub mod watchdog;
pub mod window_protection;

mod protected_file;
