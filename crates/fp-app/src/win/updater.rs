use crate::config::{APP_VERSION, AppConfig};
use crate::ports::{UpdateCheck, UpdateHost};
use fp_core::update::UpdateContext;
use fp_update::apply::{ExamActivity, MarkerActivity};
use fp_update::check::{CheckEnv, CheckResult};
use fp_update::development_feed::{CHECK_TIMEOUT, CheckDeadline, DevelopmentFeed};
use fp_update::download::{ByteSource, Options, Sleeper};
use fp_update::paths::Layout;
use fp_update::win::development_source::DevelopmentSource;
use fp_update::win::process::WinLauncher;
use fp_update::win::public_source::{PublicSource, Sources};
use fp_update::win::secure_dir::ProtectedDirs;
use fp_update::win::transport::{PinnedApi, PinnedSource};
use fp_windows::lock_marker::OperationGuard;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub struct WinUpdater {
    config: Arc<AppConfig>,
    layout: Layout,
    operation: Mutex<()>,
    development_feed: Option<DevelopmentFeed>,
}

impl WinUpdater {
    pub fn detect(config: &Arc<AppConfig>) -> Option<Self> {
        let layout = fp_update::win::layout().ok()?;
        let current = std::env::current_exe().ok()?.canonicalize().ok()?;
        let installed = layout.main_exe().canonicalize().ok()?;
        if current != installed {
            return None;
        }
        let _ = fp_update::win::refresh_committed_registration(&layout);
        Some(Self {
            config: config.clone(),
            layout,
            operation: Mutex::new(()),
            development_feed: DevelopmentFeed::from_lookup(
                cfg!(feature = "development") && config.is_dev(),
                || std::env::var("FAIRPLAY_UPDATE_URL").ok(),
            )
            .ok()?,
        })
    }

    fn check_with_timeout(
        &self,
        context: UpdateContext,
        keep_going: &(dyn Fn() -> bool + Sync),
        timeout: Duration,
    ) -> Result<UpdateCheck, String> {
        let deadline = CheckDeadline::new(Instant::now(), timeout);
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
        let api_cancel = api.cancel_handle();
        let public = PublicSource::new();
        let public_stop = public.stop_handle();
        let stop = files.stop_handle();
        let development = match &self.development_feed {
            Some(feed) => {
                Some(DevelopmentSource::new(feed.clone()).ok_or("development source unavailable")?)
            }
            None => None,
        };
        let development_stops = development
            .as_ref()
            .map(DevelopmentSource::stop_handles)
            .unwrap_or_default();
        let source: &dyn ByteSource = development
            .as_ref()
            .map_or(&files as &dyn ByteSource, |source| source);
        let (done, finished) = mpsc::channel();
        let keep = || {
            deadline.permits(Instant::now())
                && keep_going()
                && activity.context().may_install().is_ok()
        };
        std::thread::scope(|scope| {
            let done = done;
            let keep = &keep;
            scope.spawn(move || {
                while let Err(mpsc::RecvTimeoutError::Timeout) =
                    finished.recv_timeout(Duration::from_millis(100))
                {
                    if !keep() {
                        api_cancel.cancel();
                        stop.stop();
                        public_stop.stop();
                        for stop in &development_stops {
                            stop.stop();
                        }
                        break;
                    }
                }
            });
            let result = (|| {
                let env = CheckEnv {
                    layout: &self.layout,
                    server: self.config.server_url(),
                    current: APP_VERSION,
                    context: activity.context(),
                    api: &api,
                    files: source,
                    sleeper: &CancelSleep(keep),
                    keep_going: keep,
                };
                let result = if let Some(feed) = &self.development_feed {
                    feed.check(&env)
                } else if self.config.is_dev() {
                    fp_update::check::check_for_update(&env)
                } else {
                    fp_update::public_release::check_with_public(&env, &public)
                }
                .map_err(|error| error.to_string())?;
                if !keep() {
                    return Err("update check cancelled or timed out".into());
                }
                let found = match result {
                    CheckResult::Update(found) => found,
                    CheckResult::Manual { decision: fp_update::decision::Decision::ManualInstall {version,setup_url:Some(url),setup_sha256,..},..} => {
                        return Ok(UpdateCheck::Manual {version:version.unwrap_or_else(||"a newer version".into()),url:url.to_string(),sha256:setup_sha256});
                    }
                    CheckResult::Manual {..} => return Err("A newer FairPlay version is available, but the server did not provide an installer link. Ask your school for the current installer.".into()),
                    CheckResult::UpToDate { .. } => return Ok(UpdateCheck::NoUpdate("up to date".into())),
                    CheckResult::FeedBehind { .. } => return Ok(UpdateCheck::NoUpdate("feed has nothing newer".into())),
                    CheckResult::Rejected { .. } => return Ok(UpdateCheck::NoUpdate("version was rejected earlier".into())),
                    CheckResult::Refused(_) => return Ok(UpdateCheck::NoUpdate("refused (locked or not installed)".into())),
                    CheckResult::NoAnswer { .. } => return Ok(UpdateCheck::NoUpdate(format!("no answer from the update server: {}", api.last_error().unwrap_or_else(|| "unexpected reply".into())))),
                };
                if !keep() {
                    return Err("update cancelled".into());
                }
                Ok(UpdateCheck::Available(found))
            })();
            let _ = done.send(());
            result
        })
    }

    fn activity(&self, context: UpdateContext) -> Activity<'_> {
        Activity {
            layout: &self.layout,
            context,
        }
    }
}

struct CancelSleep<'a>(&'a dyn Fn() -> bool);
impl Sleeper for CancelSleep<'_> {
    fn sleep(&self, duration: Duration) {
        let until = Instant::now() + duration;
        while (self.0)() {
            let Some(left) = until.checked_duration_since(Instant::now()) else {
                break;
            };
            std::thread::sleep(left.min(Duration::from_millis(50)));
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
    fn refresh_registration(&self) -> Result<(), String> {
        fp_update::win::refresh_committed_registration(&self.layout)
            .map_err(|error| error.to_string())
    }

    fn layout(&self) -> Layout {
        self.layout.clone()
    }

    fn check(
        &self,
        context: UpdateContext,
        keep_going: &(dyn Fn() -> bool + Sync),
    ) -> Result<UpdateCheck, String> {
        self.check_with_timeout(context, keep_going, CHECK_TIMEOUT)
    }

    fn stage(
        &self,
        found: &fp_update::check::Found,
        context: UpdateContext,
        keep_going: &(dyn Fn() -> bool + Sync),
        progress: &(dyn Fn(u64, u64) + Sync),
    ) -> Result<String, String> {
        let _operation = self.operation.try_lock().map_err(|_| "updater is busy")?;
        let activity = self.activity(context);
        let keep = || keep_going() && activity.context().may_install().is_ok();
        if !keep() {
            return Err("update cancelled".into());
        }
        let files = match self.config.as_ref() {
            AppConfig::Release(config) => PinnedSource::from_release(config),
            AppConfig::Development(config) => {
                PinnedSource::from_development(config).ok_or("development update source refused")?
            }
        };
        let public = PublicSource::new();
        let public_stop = public.stop_handle();
        let stop = files.stop_handle();
        let sources = Sources {
            pinned: &files,
            public: &public,
        };
        let development = match &self.development_feed {
            Some(feed) => {
                Some(DevelopmentSource::new(feed.clone()).ok_or("development source unavailable")?)
            }
            None => None,
        };
        let development_stops = development
            .as_ref()
            .map(DevelopmentSource::stop_handles)
            .unwrap_or_default();
        let source: &dyn ByteSource = development
            .as_ref()
            .map_or(&sources as &dyn ByteSource, |source| source);
        let (done, finished) = mpsc::channel();
        std::thread::scope(|scope| {
            let keep = &keep;
            scope.spawn(move || {
                while let Err(mpsc::RecvTimeoutError::Timeout) =
                    finished.recv_timeout(Duration::from_millis(100))
                {
                    if !keep() {
                        stop.stop();
                        public_stop.stop();
                        for stop in &development_stops {
                            stop.stop();
                        }
                        break;
                    }
                }
            });
            let result = (|| {
                let staged = fp_update::stage::download_and_stage(
                    &self.layout,
                    found,
                    APP_VERSION,
                    source,
                    &ProtectedDirs,
                    &mut Options {
                        sleeper: &CancelSleep(keep),
                        keep_going: keep,
                        progress: &mut |received, total| progress(received, total),
                    },
                )
                .map_err(|error| error.to_string())?;
                if !keep() {
                    return Err("update cancelled".into());
                }
                Ok(staged.version)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    #[test]
    fn aggregate_metadata_timeout_cancels_a_pending_api_response() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let server = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(3);
            let mut stream = loop {
                if let Ok((stream, _)) = listener.accept() {
                    break stream;
                }
                assert!(
                    Instant::now() < deadline,
                    "metadata request never connected"
                );
                std::thread::sleep(Duration::from_millis(5));
            };
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut request = Vec::new();
            let mut byte = [0u8; 1];
            while !request.ends_with(b"\r\n\r\n") {
                if stream.read(&mut byte).unwrap_or(0) == 0 {
                    break;
                }
                request.push(byte[0]);
            }
            let _ = stream.read(&mut byte);
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 26\r\n\r\n{\"latest_version\":\"9.0.0\"}",
            );
            request
        });
        let config = fp_core::config::DevelopmentConfig::from_environment(|name| {
            (name == "FAIRPLAY_SERVER").then(|| format!("http://127.0.0.1:{port}"))
        })
        .unwrap();
        let root = std::env::temp_dir().join(format!(
            "fp-update-budget-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let updater = WinUpdater {
            config: Arc::new(AppConfig::Development(config)),
            layout: Layout::new(fp_update::paths::KnownFolders {
                local_app_data: root.join("local"),
                start_menu_programs: root.join("menu"),
                desktop: root.join("desktop"),
            }),
            operation: Mutex::new(()),
            development_feed: None,
        };
        let started = Instant::now();
        assert!(
            updater
                .check_with_timeout(
                    UpdateContext {
                        installed: true,
                        ..Default::default()
                    },
                    &|| true,
                    Duration::from_millis(150)
                )
                .is_err()
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(!server.join().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(root);
    }
}
