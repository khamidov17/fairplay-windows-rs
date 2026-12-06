//! Browsing and exam-mode policies of the FairPlay shell: what WebView2 may navigate to, load, download,
//! open in a new tab, and which dialogs are closed. Pure decision logic, no UI and no Win32.
//!
//! The shell calls [`ModePolicy`] on every navigation, frame navigation, resource request, new-window request,
//! download, dialog, tab switch and tab-list change; see `docs/claude-modes.md` for the call table. The other
//! modules are the C# `FairPlay.Core` policy classes one to one and stay public so tests and the shell can use
//! them directly.
//!
//! Already ported elsewhere and reused, not duplicated: the allowed-site grammar and frame rule
//! (`fp_core::connect::allowed`), the signed OJ context with its sites, resources and assets
//! (`fp_core::native_trust::Context`, the Rust form of `UniversityExamContext`), the lock-id parser
//! (`fp_core::crypto::native_exit`).

#![forbid(unsafe_code)]

pub mod box_policy;
pub mod box_sign_in;
pub mod clipboard;
pub mod connect_tabs;
pub mod deny_lists;
pub mod dialog;
pub mod download;
pub mod duke_netid;
pub mod file_access;
pub mod mode;
pub mod native_request;
pub mod navigation;
pub mod open_book;
pub mod site_deny;
pub use fp_core::site_rule;
pub mod university;
pub(crate) use fp_core::uri as util;
pub mod vpn;
pub mod webview;

pub use mode::{
    DialogAction, LockPhase, ModePolicy, NavigationVerdict, NewWindowVerdict, ResourceKind,
    TabContext, TabKind, TabState,
};
