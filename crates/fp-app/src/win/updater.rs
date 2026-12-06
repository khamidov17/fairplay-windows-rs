use crate::config::{APP_VERSION, AppConfig};
use crate::ports::UpdateHost;
use fp_core::update::UpdateContext;
use fp_update::apply::{ExamActivity, MarkerActivity};
use fp_update::check::{CheckEnv, CheckResult};
use fp_update::download::{Options, ThreadSleeper};
use fp_update::paths::Layout;
use fp_update::win::process::WinLauncher;
use fp_update::win::secure_dir::ProtectedDirs;
use fp_update::win::transport::{PinnedApi, PinnedSource};
use fp_windows::lock_marker::OperationGuard;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub struct WinUpdater {
    config: Arc<AppConfig>,
    layout: Layout,
    operation: Mutex<()>,
}

impl WinUpdater {
    pub fn detect(config: &Arc<AppConfig>) -> Option<Self> {
        let layout = fp_update::win::layout().ok()?;
        let current = std::env::current_exe().ok()?.canonicalize().ok()?;
        let installed = layout.main_exe().canonicalize().ok()?;
        if current != installed {
            return None;
        }
        Some(Self {
            config: config.clone(),
            layout,
            operation: Mutex::new(()),
        })
    }

    fn activity(&self, context: UpdateContext) -> Activity<'_> {
        Activity {
            layout: &self.layout,
            context,
        }
    }
}

struct Activity<'a> {
    layout: &'a Layout,
    context: UpdateContext,
}

impl ExamActivity for Activity<'_> {
    fn context(&self) -> UpdateContext {
        let markers = MarkerActivity {
            data_dir: self.layout.data_dir(),
        }
        .context();
        UpdateContext {
            locked: self.context.locked || markers.locked,
            ..self.context
        }
    }
}

impl UpdateHost for WinUpdater {
    fn layout(&self) -> Layout {
        self.layout.clone()
    }

    fn check_and_stage(
        &self,
        context: UpdateContext,
        keep_going: &(dyn Fn() -> bool + Sync),
    ) -> Result<Option<String>, String> {
        let _operation = self.operation.try_lock().map_err(|_| "updater is busy")?;
        let activity = self.activity(context);
        activity
            .context()
            .may_install()
            .map_err(|_| "exam is active")?;
        if !keep_going() {
            return Err("update cancelled".into());
        }
        let (api, files) = match self.config.as_ref() {
            AppConfig::Release(config) => (
                PinnedApi::from_release(config, APP_VERSION),
                PinnedSource::from_release(config),
            ),
            AppConfig::Development(config) => (
                PinnedApi::from_development(config, APP_VERSION)
                    .ok_or("development update API refused")?,
                PinnedSource::from_development(config)
                    .ok_or("development update source refused")?,
            ),
        };
        let stop = files.stop_handle();
        let (done, finished) = mpsc::channel();
        let keep = || keep_going() && activity.context().may_install().is_ok();
        std::thread::scope(|scope| {
            let done = done;
            let keep = &keep;
            scope.spawn(move || {
                while let Err(mpsc::RecvTimeoutError::Timeout) =
                    finished.recv_timeout(Duration::from_millis(100))
                {
                    if !keep() {
                        stop.stop();
                        break;
                    }
                }
            });
            let result = (|| {
                let result = fp_update::check::check_for_update(&CheckEnv {
                    layout: &self.layout,
                    server: self.config.server_url(),
                    current: APP_VERSION,
                    context: activity.context(),
                    api: &api,
                    files: &files,
                    sleeper: &ThreadSleeper,
                    keep_going: keep,
                })
                .map_err(|error| error.to_string())?;
                let CheckResult::Update(found) = result else {
                    return Ok(None);
                };
                let staged = fp_update::stage::download_and_stage(
                    &self.layout,
                    &found,
                    APP_VERSION,
                    &files,
                    &ProtectedDirs,
                    &mut Options {
                        sleeper: &ThreadSleeper,
                        keep_going: keep,
                        progress: &mut |_, _| {},
                    },
                )
                .map_err(|error| error.to_string())?;
                if !keep() {
                    return Err("update cancelled".into());
                }
                Ok(Some(staged.version))
            })();
            let _ = done.send(());
            result
        })
    }

    fn begin_apply(&self, version: &str, context: UpdateContext) -> Result<(), String> {
        let _operation = self.operation.try_lock().map_err(|_| "updater is busy")?;
        let _gate = OperationGuard::acquire(&self.layout.data_dir())
            .map_err(|_| "an exam or another installer is active")?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "system time is unavailable")?
            .as_secs();
        fp_update::apply::begin_apply(
            &self.layout,
            version,
            APP_VERSION,
            &self.activity(context),
            &WinLauncher,
            std::process::id(),
            now,
        )
        .map_err(|error| error.to_string())
    }

    fn begin_recovery(&self) -> Result<(), String> {
        let _operation = self.operation.try_lock().map_err(|_| "updater is busy")?;
        let _gate = OperationGuard::acquire(&self.layout.data_dir())
            .map_err(|_| "an exam or another installer is active")?;
        fp_update::apply::begin_recovery(&self.layout, &WinLauncher, std::process::id())
            .map_err(|error| error.to_string())
    }

    fn begin_rollback(&self) -> Result<(), String> {
        let _operation = self.operation.try_lock().map_err(|_| "updater is busy")?;
        let _gate = OperationGuard::acquire(&self.layout.data_dir())
            .map_err(|_| "an exam or another installer is active")?;
        self.activity(UpdateContext {
            installed: true,
            ..Default::default()
        })
        .context()
        .may_install()
        .map_err(|_| "exam is active")?;
        fp_update::apply::begin_rollback(&self.layout, &WinLauncher, std::process::id())
            .map_err(|error| error.to_string())
    }
}
