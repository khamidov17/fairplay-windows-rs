//! Updating and installing the FairPlay Windows app (Rust).
//!
//! Portable decision logic lives in the top-level modules and is tested on every platform; the Win32, registry and
//! COM calls sit behind traits and are implemented in [`win`] (Windows only).
//!
//! Public entry points for the shell:
//! * [`check::check_for_update`] asks the exam server (and the Velopack-format feed it names),
//! * [`stage::download_and_stage`] downloads, verifies and stages the package,
//! * [`apply::begin_apply`] hands over to the updater helper ([`helper::run`]) when no exam lock is active,
//! * [`apply::startup_check`] / [`apply::confirm_healthy`] implement the first-start health check and the rollback,
//! * [`hooks`] handles the `--veloapp-*` arguments of a C# (Velopack) install that migrates into this app.
#![deny(unsafe_code)]

pub mod apply;
pub mod cache;
pub mod check;
#[cfg(any(windows, test))]
mod child_wait;
#[cfg(any(windows, test))]
mod command_line;
pub mod decision;
pub mod development_feed;
pub mod download;
pub mod error;
pub mod extract;
pub mod feed;
pub mod fsutil;
pub mod helper;
pub mod hooks;
pub mod httphead;
pub mod install;
pub mod migration;
pub mod pack;
pub mod paths;
pub mod payload;
pub mod public_release;
pub mod registry_plan;
pub mod setup_args;
pub mod stage;
pub mod webview2;

#[cfg(windows)]
pub mod win;

pub(crate) mod testutil;

mod setup_transaction;
