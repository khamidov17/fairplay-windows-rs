#[cfg(windows)]
mod host;

#[cfg(windows)]
fn main() {
    std::process::exit(host::run());
}

#[cfg(not(windows))]
fn main() {
    eprintln!("FairPlay's development shell requires Windows and Microsoft Edge WebView2.");
    std::process::exit(2);
}
