use fp_windows::diagnostic_log::DiagnosticLog;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

static LOG: OnceLock<DiagnosticLog> = OnceLock::new();
pub struct Shutdown;
impl Drop for Shutdown {
    fn drop(&mut self) {
        write("app", "shutdown");
        flush();
    }
}

pub fn flush() {
    if let Some(log) = LOG.get() {
        log.flush(Duration::from_millis(750));
    }
}

pub fn start() -> Option<Shutdown> {
    let directory = fp_app::win::data_dir().ok()?.join("logs");
    start_in(directory)
}

pub fn start_screen_check() -> Option<Shutdown> {
    let directory = fp_app::win::data_dir()
        .ok()?
        .join("logs")
        .join("screen-check");
    start_in(directory)
}

fn start_in(directory: PathBuf) -> Option<Shutdown> {
    let log = DiagnosticLog::start(directory, cfg!(feature = "development")).ok()?;
    if LOG.set(log).is_ok() {
        fp_windows::diagnostic_log::set_sink(write);
        std::panic::set_hook(Box::new(|_| {
            write("error", "unhandled application panic");
            if let Some(log) = LOG.get() {
                log.flush(Duration::from_millis(750));
            }
        }));
        write(
            "app",
            &format!("startup version={}", fp_app::config::APP_VERSION),
        );
    }
    Some(Shutdown)
}

pub fn write(kind: &str, message: &str) {
    if let Some(log) = LOG.get() {
        log.write(kind, message);
        return;
    }
    if let Some(line) = fp_core::diagnostics::line(kind, message, cfg!(feature = "development"), 0)
    {
        eprint!("{}", line.text());
    }
}
