#[cfg(any(windows, test))]
mod lifecycle;

#[cfg(any(windows, test))]
mod navigation;

#[cfg(windows)]
mod host;

#[cfg(windows)]
mod profile;

#[cfg(windows)]
fn main() {
    std::process::exit(host::run());
}

#[cfg(not(windows))]
fn main() {
    eprintln!("FairPlay's development shell requires Windows and Microsoft Edge WebView2.");
    std::process::exit(2);
}
