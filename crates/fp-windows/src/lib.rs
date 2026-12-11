#![cfg(windows)]

pub mod accessibility;
pub mod clipboard;
pub mod cng;
pub mod device_identity;
pub mod diagnostic_log;
pub mod helper_launch;
pub mod keyboard;
pub mod lock_marker;
pub mod mouse;
pub mod native_identity;
pub mod native_store;
pub mod native_transport;
pub mod network;
pub mod outbox_store;
pub mod pending_store;
pub mod process_effects;
pub mod process_hardening;
pub mod process_observation;
pub mod process_trust;
pub mod proxy;
pub mod proxy_credentials;
pub mod recovery;
pub mod relock_confirm;
pub mod remember_store;
pub mod runtime;
pub mod screen;
pub mod state_files;
pub mod system_checks;
pub mod tls;
pub mod transport;
pub mod update_download;
pub mod user_consent;
pub mod vpn_trust;
pub mod watchdog;
pub mod watchdog_report;
pub mod window_protection;

mod protected_file;

pub mod session_account;

pub mod draft_store;

pub mod run_once;
