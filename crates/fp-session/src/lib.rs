#![forbid(unsafe_code)]
//! Exam-session logic for the FairPlay shell, as pure Rust with no UI and no Win32.
//! See `docs/claude-ui.md` for the map from the C# files and the `session::Session` API.

pub mod address;
pub mod battery;
pub mod blocking;
pub mod bridge;
pub mod canvas;
pub mod canvas_finish;
pub mod canvas_state;
pub mod challenge_gate;
pub mod connect_profile;
pub mod device_test;
pub mod exam_binding;
pub mod exit;
pub mod generic_flow;
pub mod homework;
pub mod leave;
pub mod load;
pub mod poll;
pub mod prelock;
pub mod release;
pub mod session;
pub mod site_browser;
pub use fp_core::site_rule;
pub mod top_sites;
pub mod web_search;
