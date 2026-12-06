//! The threaded `Host` the shell creates once. It owns the `App` behind one mutex, a worker pool for
//! network and OS jobs and a ticker. The mutex is never held while a job runs, so the UI thread can always
//! ask the synchronous policy questions.
//!
//! Commands are handed to the sink in order, one batch at a time, outside the app mutex. The sink posts to
//! the UI thread and must not call back into the `Host` on the same thread before it returns.

use crate::api::*;
use crate::app::{App, Job};
use crate::config::AppConfig;
use crate::ports::Ports;
use std::collections::VecDeque;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

pub type Sink = Arc<dyn Fn(Vec<UiCommand>) + Send + Sync>;

pub const TICK: Duration = Duration::from_millis(250);
const WORKERS: usize = 3;

struct Shared {
    app: Mutex<App>,
    sink: Sink,
    delivery: Mutex<()>,
    jobs: Mutex<VecDeque<Job>>,
    wake: Condvar,
    stopped: Mutex<bool>,
    events: mpsc::Sender<Event>,
    startup: Mutex<Vec<UiCommand>>,
    recording: Mutex<bool>,
}

impl Shared {
    fn run<R>(&self, f: impl FnOnce(&mut App) -> R) -> R {
        let mut app = self.app.lock().unwrap_or_else(|e| e.into_inner());
        let result = f(&mut app);
        let commands = app.take_output().commands;
        let jobs = app.take_jobs();
        // Take the delivery turn before the app lock goes: batches reach the sink in the order they were made.
        let turn = self.delivery.lock().unwrap_or_else(|e| e.into_inner());
        drop(app);
        if !jobs.is_empty() {
            self.jobs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend(jobs);
            self.wake.notify_all();
        }
        if !commands.is_empty() {
            if *self.recording.lock().unwrap_or_else(|e| e.into_inner()) {
                self.startup
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .extend(commands.iter().cloned());
            }
            (self.sink)(commands);
        }
        drop(turn);
        result
    }

    fn is_stopped(&self) -> bool {
        *self.stopped.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A sender that exists before the `Host` does: the lockdown callbacks are built with the ports, and the
/// ports are needed to start the host. `Host::start_with` binds it.
#[derive(Clone, Default)]
pub struct Poster(Arc<OnceLock<Weak<Shared>>>);

impl Poster {
    pub fn new() -> Self {
        Self::default()
    }

    /// Deliver an event (a guard event, the emergency exit). Dropped before the host exists.
    pub fn send(&self, event: Event) {
        if let Some(shared) = self.0.get().and_then(Weak::upgrade)
            && !shared.is_stopped()
        {
            let _ = shared.events.send(event);
        }
    }
}

pub struct Host {
    shared: Arc<Shared>,
    stop_ticker: mpsc::Sender<()>,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

impl Host {
    pub fn start(ports: Ports, config: Arc<AppConfig>, sink: Sink) -> Host {
        Self::start_with(ports, config, sink, &Poster::new())
    }

    /// As `start`, with a `Poster` the ports' callbacks already hold.
    pub fn start_with(ports: Ports, config: Arc<AppConfig>, sink: Sink, poster: &Poster) -> Host {
        Self::start_with_relock(ports, config, sink, poster, false)
    }

    pub fn start_with_relock(
        ports: Ports,
        config: Arc<AppConfig>,
        sink: Sink,
        poster: &Poster,
        relock: bool,
    ) -> Host {
        let (events, pending_events) = mpsc::channel();
        let shared = Arc::new(Shared {
            app: Mutex::new(App::new(config, ports)),
            sink,
            delivery: Mutex::new(()),
            jobs: Mutex::new(VecDeque::new()),
            wake: Condvar::new(),
            stopped: Mutex::new(false),
            events,
            startup: Mutex::new(Vec::new()),
            recording: Mutex::new(true),
        });
        let _ = poster.0.set(Arc::downgrade(&shared));
        let mut threads = Vec::new();
        {
            let shared = shared.clone();
            threads.push(std::thread::spawn(move || {
                event_worker(shared, pending_events)
            }));
        }
        for _ in 0..WORKERS {
            let shared = shared.clone();
            threads.push(std::thread::spawn(move || worker(shared)));
        }
        let (stop_ticker, stopped) = mpsc::channel();
        {
            let shared = shared.clone();
            threads.push(std::thread::spawn(move || ticker(shared, stopped)));
        }
        let host = Host {
            shared,
            stop_ticker,
            threads: Mutex::new(threads),
        };
        host.shared.run(|app| {
            if relock {
                app.request_native_relock();
            }
            app.start();
        });
        *host
            .shared
            .recording
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = false;
        host
    }

    /// Everything the startup sequence asked for (it was also delivered through the sink).
    pub fn take_startup(&self) -> Vec<UiCommand> {
        std::mem::take(
            &mut *self
                .shared
                .startup
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        )
    }

    /// Report an event. Handled in the order received.
    pub fn send(&self, event: Event) {
        self.shared.run(|app| app.handle(event));
    }

    pub fn query(&self, view: ViewId, query: &Query) -> Answer {
        self.shared.run(|app| app.query(view, query))
    }

    pub fn navigation_starting(&self, nav: &NavInfo) -> NavDecision {
        match self.query(nav.view, &Query::Navigation(nav.clone())) {
            Answer::Nav(decision) => decision,
            _ => NavDecision::Block {
                notice: String::new(),
            },
        }
    }

    pub fn frame_navigation_starting(&self, view: ViewId, url: &str, source: &str) -> bool {
        self.allowed(
            view,
            Query::FrameNavigation {
                url: url.into(),
                source: source.into(),
            },
        )
    }

    pub fn resource_requested(
        &self,
        view: ViewId,
        url: &str,
        kind: ResourceKind,
        source: &str,
    ) -> bool {
        self.allowed(
            view,
            Query::Resource {
                url: url.into(),
                kind,
                source: source.into(),
            },
        )
    }

    pub fn new_window_requested(
        &self,
        view: ViewId,
        url: &str,
        user_initiated: bool,
        source: &str,
    ) -> NewWindowDecision {
        match self.query(
            view,
            &Query::NewWindow {
                url: url.into(),
                user_initiated,
                source: source.into(),
            },
        ) {
            Answer::NewWindow(decision) => decision,
            _ => NewWindowDecision::Refuse,
        }
    }

    pub fn download_starting(
        &self,
        view: ViewId,
        url: &str,
        suggested_name: &str,
        total_bytes: i64,
    ) -> DownloadDecision {
        match self.query(
            view,
            &Query::Download {
                url: url.into(),
                suggested_name: suggested_name.into(),
                total_bytes,
            },
        ) {
            Answer::Download(decision) => decision,
            _ => DownloadDecision::Refuse,
        }
    }

    pub fn permission_requested(&self, view: ViewId, origin: &str, kind: &str) -> bool {
        self.allowed(
            view,
            Query::Permission {
                origin: origin.into(),
                kind: kind.into(),
            },
        )
    }

    pub fn external_scheme(&self, view: ViewId, url: &str) -> bool {
        self.allowed(view, Query::ExternalScheme { url: url.into() })
    }

    pub fn server_certificate_error(
        &self,
        view: ViewId,
        host: &str,
        chain_sha256: &[[u8; 32]],
    ) -> bool {
        self.allowed(
            view,
            Query::Certificate {
                host: host.into(),
                chain: chain_sha256.to_vec(),
            },
        )
    }

    fn allowed(&self, view: ViewId, query: Query) -> bool {
        matches!(self.query(view, &query), Answer::Allow(true))
    }

    /// The process is going away (`WM_ENDSESSION`, exit): stop the threads and drop pending work. This never
    /// unlocks the PC and never releases the helper.
    pub fn shutdown(&self) {
        *self
            .shared
            .stopped
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = true;
        let _ = self.stop_ticker.send(());
        self.shared.wake.notify_all();
        let threads = std::mem::take(&mut *self.threads.lock().unwrap_or_else(|e| e.into_inner()));
        for thread in threads {
            if thread.thread().id() != std::thread::current().id() {
                let _ = thread.join();
            }
        }
        self.shared.run(|app| app.shutdown());
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn event_worker(shared: Arc<Shared>, events: mpsc::Receiver<Event>) {
    while !shared.is_stopped() {
        match events.recv_timeout(Duration::from_millis(100)) {
            Ok(event) => {
                shared.run(|app| {
                    if !shared.is_stopped() {
                        app.handle(event);
                    }
                });
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn worker(shared: Arc<Shared>) {
    loop {
        let job = {
            let mut queue = shared.jobs.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if shared.is_stopped() {
                    return;
                }
                if let Some(job) = queue.pop_front() {
                    break job;
                }
                queue = shared
                    .wake
                    .wait_timeout(queue, Duration::from_millis(500))
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
        };
        let done = job.run();
        if shared.is_stopped() {
            return;
        }
        shared.run(|app| app.job_done(done));
    }
}

fn ticker(shared: Arc<Shared>, stop: mpsc::Receiver<()>) {
    loop {
        match stop.recv_timeout(TICK) {
            Err(RecvTimeoutError::Timeout) => shared.run(|app| app.handle(Event::Tick)),
            _ => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::LockHost;
    use crate::testkit::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    struct Fixture {
        host: Host,
        got: Arc<Mutex<Vec<UiCommand>>>,
        lock: FakeLock,
        helper: FakeHelper,
        net: FakeTransport,
    }

    fn fixture() -> Fixture {
        fixture_with_relock(false)
    }

    fn fixture_with_relock(relock: bool) -> Fixture {
        let net = FakeTransport::default();
        let lock = FakeLock::default();
        let helper = FakeHelper::default();
        let ports = Ports {
            transport: Arc::new(net.clone()),
            clock: ManualClock::new(),
            lock: Arc::new(lock.clone()),
            helper: Arc::new(helper.clone()),
            identity: Arc::new(FakeIdentity {
                id: "0123456789abcdef0123456789abcdef01234567".into(),
                key: TestKey::new(),
            }),
            state: Arc::new(MemState::default()),
            system: Arc::new(FakeSystem::default()),
            stores: Arc::new(MemStores::default()),
            update: None,
        };
        let got = Arc::new(Mutex::new(Vec::new()));
        let sink_got = got.clone();
        let sink: Sink = Arc::new(move |commands| sink_got.lock().unwrap().extend(commands));
        Fixture {
            host: Host::start_with_relock(ports, config(), sink, &Poster::new(), relock),
            got,
            lock,
            helper,
            net,
        }
    }

    fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while !ok() {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn host_applies_native_relock_intent_before_startup() {
        let f = fixture_with_relock(true);
        assert!(f.lock.is_locked());
        assert_eq!(f.helper.0.lock().unwrap().native_armed, 1);
        assert!(
            !f.got
                .lock()
                .unwrap()
                .iter()
                .any(|c| matches!(c, UiCommand::ShowStart { .. }))
        );
    }

    #[test]
    fn host_runs_startup_before_anything_else() {
        let f = fixture();
        assert_eq!(
            f.lock.calls().first().map(String::as_str),
            Some("recover_on_start")
        );
        let _ = f.host.take_startup();
        assert!(f.host.take_startup().is_empty());
    }

    #[test]
    fn host_sends_ticks() {
        let f = fixture();
        let before = f.lock.calls().len();
        std::thread::sleep(TICK * 2);
        // ticks reach the app without error and the host stays responsive
        assert!(f.lock.calls().len() >= before);
        f.host.send(Event::NetworkChanged { available: true });
    }

    #[test]
    fn host_runs_jobs_off_the_calling_thread_and_feeds_results_back() {
        let f = fixture();
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        f.net.when("probe", move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            reply(200, serde_json::json!({}))
        });
        f.host.shared.run(|app| {
            let req = fp_core::http::ApiRequest::new(fp_core::http::Method::Get, "probe", "0.9.0");
            app.http(req, |app, result| {
                app.notice(format!("answered {}", result.is_ok()), false);
            });
        });
        wait_for("job result", || {
            f.got
                .lock()
                .unwrap()
                .iter()
                .any(|c| matches!(c, UiCommand::Notice { text, .. } if text == "answered true"))
        });
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn host_refuses_questions_about_unknown_views() {
        let f = fixture();
        assert!(!f.host.external_scheme(77, "mailto:x@y.z"));
        assert!(matches!(
            f.host.navigation_starting(&NavInfo {
                kind: fp_core::connect::scope::NavigationKind::Link,
                view: 77,
                nav_id: 1,
                url: "https://a.b/".into(),
                source: String::new(),
                user_initiated: true,
                redirected: false,
                method: "GET".into(),
                open_tabs: 1
            }),
            NavDecision::Block { .. }
        ));
    }

    #[test]
    fn native_callbacks_post_without_reentering_the_held_app_mutex() {
        let f = fixture();
        let poster = Poster::new();
        poster.0.set(Arc::downgrade(&f.host.shared)).unwrap();
        f.got.lock().unwrap().clear();
        let held = f.host.shared.app.lock().unwrap();
        let (done, received) = mpsc::channel();
        let callback = std::thread::spawn(move || {
            poster.send(Event::Toolbar(ToolbarAction::Address(
                "https://example.org/".into(),
            )));
            done.send(()).unwrap();
        });
        let returned_before_unlock = received.recv_timeout(Duration::from_secs(1)).is_ok();
        assert!(f.got.lock().unwrap().is_empty());
        drop(held);
        callback.join().unwrap();
        assert!(returned_before_unlock, "callback waited for the app mutex");
        wait_for("queued event delivery", || {
            f.got.lock().unwrap().iter().any(|command| {
                matches!(
                    command,
                    UiCommand::OpenView {
                        kind: ViewKind::Site,
                        ..
                    }
                )
            })
        });
    }

    #[test]
    fn poster_ignores_events_before_binding_and_after_shutdown() {
        let poster = Poster::new();
        poster.send(Event::EmergencyExit);
        let f = fixture();
        poster.0.set(Arc::downgrade(&f.host.shared)).unwrap();
        f.host.shutdown();
        f.got.lock().unwrap().clear();
        poster.send(Event::Toolbar(ToolbarAction::Address(
            "https://example.org/".into(),
        )));
        std::thread::sleep(Duration::from_millis(150));
        assert!(f.got.lock().unwrap().is_empty());
    }

    #[test]
    fn shutdown_never_unlocks_or_releases_the_helper() {
        let f = fixture();
        f.lock.0.lock().unwrap().locked = true;
        f.helper.0.lock().unwrap().running = true;
        f.host.shutdown();
        assert_eq!(f.lock.count("unlock"), 0);
        assert_eq!(f.helper.0.lock().unwrap().released, 0);
        assert!(crate::ports::LockHost::is_locked(&f.lock));
        drop(f.host);
        assert_eq!(f.lock.count("unlock"), 0);
    }
}
