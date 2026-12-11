#![forbid(unsafe_code)]

pub mod accessibility;
pub mod battery;
pub mod checks;
pub mod clipboard;
pub mod clock;
pub mod config;
pub mod connect;
pub mod crypto;
pub mod deadline;
pub mod device_identity;
pub mod events;
pub mod foreground;
pub mod http;
pub mod input;
pub mod input_session;
pub mod managed_session;
pub mod mouse;
pub mod native_lock;
pub mod native_lock_json;
pub mod native_profile;
pub mod native_schedule;
pub mod native_trust;
pub mod network;
pub mod outbox;
pub mod polite;
pub mod process_consent;
pub mod process_policy;
pub mod process_trust;
pub mod proxy;
pub mod proxy_auth;
pub mod recovery;
pub mod screen;
pub mod site_rule;
pub mod transport_policy;
pub mod update;
pub mod update_feed;
pub mod uri;
pub mod vpn;
pub mod watchdog;
pub mod watchdog_report;
pub mod wts_session;

pub mod remember_record;

pub mod app_assets;

pub mod diagnostics;

pub mod draft;

pub mod legacy_policy;
