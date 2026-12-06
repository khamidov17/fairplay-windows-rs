fn main() -> std::process::ExitCode {
    match fp_app::e2e_driver::run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(_) => {
            eprintln!("headless application driver failed");
            std::process::ExitCode::FAILURE
        }
    }
}
