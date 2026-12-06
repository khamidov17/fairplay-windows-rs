#![forbid(unsafe_code)]
//! The runtime brain of the FairPlay Windows app. See `docs/team-app.md`.

pub mod api;
pub mod app;
pub mod config;
pub mod ports;

mod boxv;
mod canvas;
mod connect_flow;
mod events;
mod generic;
mod homework;
pub mod lockctl;
mod oj;
mod server;
mod site;
mod startup;

#[cfg(test)]
mod testkit;
#[cfg(test)]
mod tests;
