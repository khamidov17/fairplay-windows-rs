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

mod boxv;
mod canvas;
mod connect_flow;
mod events;
mod generic;
mod generic_marker;
mod generic_net;
mod homework;
pub mod lockctl;
mod oj;
mod oj_leave;
mod oj_poll;
mod oj_setup;
mod server;
mod server_exit;
mod server_lock;
mod server_net;
mod site;

pub use homework::RememberDevice;

#[cfg(test)]
mod testkit;
#[cfg(test)]
mod tests;
