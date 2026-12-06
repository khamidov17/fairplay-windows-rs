#[cfg(windows)]
use fp_shell::lifecycle;

#[cfg(any(windows, test))]
mod measurement;

#[cfg(any(windows, test))]
mod navigation;

#[cfg(windows)]
mod host;

#[cfg(windows)]
mod device_preview;

#[cfg(windows)]
use fp_shell::profile;

#[cfg(windows)]
fn main() {
    std::process::exit(host::run());
}

#[cfg(not(windows))]
fn main() {
    eprintln!("FairPlay's development shell requires Windows and Microsoft Edge WebView2.");
    std::process::exit(2);
}
