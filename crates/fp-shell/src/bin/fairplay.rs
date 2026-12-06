#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() {
    std::process::exit(fp_shell::prod::run());
}

#[cfg(not(windows))]
fn main() {
    eprintln!("FairPlay requires Windows and Microsoft Edge WebView2.");
    std::process::exit(2);
}
