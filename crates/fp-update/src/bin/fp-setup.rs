//! `FairPlay-Windows-Setup.exe` (with the payload appended by `fp-pack`) and, as `Uninstall.exe`, the stub alone.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(fp_update::win::setup::run(&args));
}

#[cfg(not(windows))]
fn main() {
    eprintln!("fp-setup installs the Windows app and runs on Windows only");
    std::process::exit(1);
}
