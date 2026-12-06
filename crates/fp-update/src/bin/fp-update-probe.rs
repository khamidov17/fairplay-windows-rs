//! Test-only stand-in for `FairPlay.Shell.exe`, used by `packaging/test-update-path.ps1` on a Windows runner.
//!
//! It wires the updater exactly the way the shell must (helper and Velopack hooks first, `startup_check`, the
//! first-start health check, `confirm_healthy`, check -> stage -> `begin_apply`) and records what happened in
//! `%LocalAppData%\FairPlay\probe.log`. It reads `probe.json` next to the exe: `{"version":"X.Y.Z","behavior":"ok"}`
//! where behavior `fail-first-start` exits without confirming health (a bad release). It is never shipped.
#![cfg_attr(not(windows), allow(dead_code))]

#[cfg(not(windows))]
fn main() {
    eprintln!("fp-update-probe runs on Windows only");
    std::process::exit(1);
}

#[cfg(windows)]
fn main() {
    std::process::exit(probe::run());
}

#[cfg(windows)]
mod probe {
    use fp_core::config::DevelopmentConfig;
    use fp_core::update::UpdateContext;
    use fp_update::apply::{
        self, ExamActivity, MarkerActivity, StartupAction, begin_apply, begin_rollback,
        confirm_healthy, startup_check,
    };
    use fp_update::check::{CheckEnv, CheckResult, check_for_update};
    use fp_update::download::{Options, ThreadSleeper};
    use fp_update::paths::Layout;
    use fp_update::stage::download_and_stage;
    use fp_update::win::process::WinLauncher;
    use fp_update::win::secure_dir::ProtectedDirs;
    use fp_update::win::transport::{PinnedApi, PinnedSource};
    use fp_update::win::{layout, run_helper_if_requested, run_velopack_hook_if_requested};
    use std::io::Write;
    use std::time::Duration;

    struct Probe {
        version: String,
        behavior: String,
    }

    fn read_probe() -> Probe {
        let dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(std::path::Path::to_path_buf))
            .unwrap_or_default();
        let text = std::fs::read_to_string(dir.join("probe.json")).unwrap_or_default();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        let field = |k: &str, d: &str| json.get(k).and_then(|v| v.as_str()).unwrap_or(d).to_owned();
        Probe {
            version: field("version", "0.0.1"),
            behavior: field("behavior", "ok"),
        }
    }

    fn log(layout: &Layout, line: &str) {
        let dir = layout.data_dir();
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("probe.log"))
        {
            let _ = writeln!(f, "pid={} {line}", std::process::id());
        }
    }

    struct Activity(MarkerActivity);
    impl ExamActivity for Activity {
        fn context(&self) -> UpdateContext {
            self.0.context()
        }
    }

    pub fn run() -> i32 {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if let Some(code) = run_helper_if_requested(&args) {
            return code;
        }
        if let Some(code) = run_velopack_hook_if_requested(&args) {
            return code;
        }
        let Ok(layout) = layout() else { return 2 };
        let probe = read_probe();
        log(
            &layout,
            &format!("start version={} args={args:?}", probe.version),
        );
        let mut tries = 0;
        loop {
            match startup_check(&layout, &probe.version, apply::current_unix()) {
                StartupAction::Proceed => break,
                StartupAction::SetupRecoveryRequired => {
                    log(&layout, "setup interrupted; rerun installer to repair");
                    return 5;
                }
                StartupAction::UpdaterBusy => {
                    tries += 1;
                    if tries > 60 {
                        log(&layout, "updater busy for too long");
                        return 4;
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
                StartupAction::RecoveryRequired => {
                    return if fp_update::apply::begin_recovery(
                        &layout,
                        &WinLauncher,
                        std::process::id(),
                    )
                    .is_ok()
                    {
                        0
                    } else {
                        1
                    };
                }
                StartupAction::RollbackNow => {
                    log(&layout, "rollback now");
                    let _ = begin_rollback(&layout, &WinLauncher, std::process::id());
                    return 0;
                }
                StartupAction::ProceedFirstStart { version, attempt } => {
                    log(
                        &layout,
                        &format!("first start of {version}, attempt {attempt}"),
                    );
                    if probe.behavior == "fail-first-start" {
                        log(&layout, "simulated failure before health confirmation");
                        return 3;
                    }
                    let failures = apply::first_start_failures(&layout, true);
                    if !failures.is_empty() {
                        log(&layout, &format!("health failures {failures:?}"));
                        return 3;
                    }
                    match confirm_healthy(&layout, &version, apply::current_unix()) {
                        Ok(()) => log(&layout, "health confirmed"),
                        Err(e) => {
                            log(&layout, &format!("confirm failed: {e:?}"));
                            return 3;
                        }
                    }
                    break;
                }
            }
        }
        if args.iter().any(|a| a == "--update-once") {
            return update_once(&layout, &probe);
        }
        if args.iter().any(|a| a == "--stay") {
            std::thread::sleep(Duration::from_secs(20));
        }
        log(
            &layout,
            &format!("running version={} (idle exit)", probe.version),
        );
        0
    }

    fn update_once(layout: &Layout, probe: &Probe) -> i32 {
        let Ok(config) = DevelopmentConfig::from_environment(|k| std::env::var(k).ok()) else {
            log(layout, "bad FAIRPLAY_SERVER");
            return 5;
        };
        let (Some(api), Some(source)) = (
            PinnedApi::from_development(&config, &probe.version),
            PinnedSource::from_development(&config),
        ) else {
            log(layout, "server is not a loopback http address");
            return 5;
        };
        let activity = Activity(MarkerActivity {
            data_dir: layout.data_dir(),
        });
        let server = config.server().url().clone();
        let keep = || true;
        let env = CheckEnv {
            layout,
            server: &server,
            current: &probe.version,
            context: activity.context(),
            api: &api,
            files: &source,
            sleeper: &ThreadSleeper,
            keep_going: &keep,
        };
        let found = match check_for_update(&env) {
            Ok(CheckResult::Update(found)) => found,
            Ok(other) => {
                log(layout, &format!("no update: {other:?}"));
                return 10;
            }
            Err(e) => {
                log(layout, &format!("check failed: {e:?}"));
                return 11;
            }
        };
        log(
            layout,
            &format!(
                "found {} size={} sha256={}",
                found.version, found.size, found.sha256
            ),
        );
        let mut progress = |_done: u64, _total: u64| {};
        let mut options = Options {
            sleeper: &ThreadSleeper,
            keep_going: &keep,
            progress: &mut progress,
        };
        let staged = match download_and_stage(
            layout,
            &found,
            &probe.version,
            &source,
            &ProtectedDirs,
            &mut options,
        ) {
            Ok(s) => s,
            Err(e) => {
                log(layout, &format!("stage failed: {e:?}"));
                return 12;
            }
        };
        log(layout, &format!("staged {}", staged.version));
        if let Err(e) = begin_apply(
            layout,
            &staged.version,
            &probe.version,
            &activity,
            &WinLauncher,
            std::process::id(),
            apply::current_unix(),
        ) {
            log(layout, &format!("apply refused: {e:?}"));
            return 13;
        }
        log(layout, "helper started, exiting for the swap");
        0
    }
}
