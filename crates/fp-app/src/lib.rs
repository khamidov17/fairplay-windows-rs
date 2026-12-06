#![cfg_attr(not(windows), forbid(unsafe_code))]
// On Windows the only unsafe code is `win/sys.rs` (process close/terminate, registry reads); everything else denies it.
#![cfg_attr(windows, deny(unsafe_code))]
//! The runtime brain of the FairPlay Windows app. See `docs/team-app.md`.

pub mod api;
pub mod app;
pub mod config;
pub mod host;
pub mod oj_gateway;
pub mod ports;
pub mod startup;
#[cfg(windows)]
pub mod win;

mod battery;
mod boxv;
mod canvas;
mod connect_flow;
mod device_check;
mod events;
mod generic;
mod generic_marker;
mod generic_net;
mod homework;
pub mod lockctl;
mod oj;
mod oj_hold;
mod oj_leave;
mod oj_poll;
mod oj_setup;
mod oj_tabs;
mod server;
mod server_exit;
mod server_lock;
mod server_net;
mod site;
mod vpn;

pub use homework::RememberDevice;

#[cfg(feature = "headless-e2e")]
pub mod e2e_driver;
#[cfg(any(test, feature = "headless-e2e"))]
#[cfg_attr(feature = "headless-e2e", allow(dead_code))]
mod testkit;
#[cfg(test)]
mod tests;

mod network;

mod drafts;

mod site_cookies;
