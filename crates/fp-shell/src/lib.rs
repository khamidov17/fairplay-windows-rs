pub mod application;
pub mod brain;
pub mod browser_events;
pub mod dialog;
pub mod link_pipe;
pub mod loading;
pub mod pages;
pub mod parking;
pub mod policy;
pub mod preview;
pub mod ui;

pub mod lifecycle;
#[cfg(windows)]
pub mod native_dialog;

pub mod navigation;

#[cfg(windows)]
pub mod profile;

#[cfg(windows)]
mod dialogs;
#[cfg(windows)]
mod gui;
#[cfg(windows)]
mod pane;
#[cfg(windows)]
mod pipe;
#[cfg(windows)]
pub mod prod;
#[cfg(windows)]
mod shell;

#[cfg(windows)]
mod app_dialog;
#[cfg(windows)]
mod surface;

#[cfg(windows)]
mod browser_windows;

#[cfg(windows)]
mod download_file;

#[cfg(windows)]
mod popup;

#[cfg(windows)]
mod desktop;

#[cfg(windows)]
mod private_profiles;
