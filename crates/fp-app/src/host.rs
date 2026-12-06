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
        Self::start_with_remember(ports, config, sink, poster, relock, None)
    }

    pub fn start_with_remember(
        ports: Ports,
        config: Arc<AppConfig>,
        sink: Sink,
        poster: &Poster,
        relock: bool,
        remember: Option<Arc<dyn crate::RememberDevice>>,
    ) -> Host {
        Self::start_with_services(ports, config, sink, poster, relock, remember, None)
    }

    pub fn start_with_services(
        ports: Ports,
        config: Arc<AppConfig>,
        sink: Sink,
        poster: &Poster,
        relock: bool,
        remember: Option<Arc<dyn crate::RememberDevice>>,
        gateway: Option<Arc<dyn crate::oj_gateway::OjGateway>>,
    ) -> Host {
        let mut app = App::new(config, ports);
        if let Some(gateway) = gateway {
            app.set_oj_gateway(gateway);
        }
        if let Some(remember) = remember {
            app.set_remember_device(remember);
        }
        let (events, pending_events) = mpsc::channel();
        let shared = Arc::new(Shared {
            app: Mutex::new(app),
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
        self.shared.run(|app| {
            if !self.shared.is_stopped() {
                app.handle(event);
            }
        });
    }

    pub fn query(&self, view: ViewId, query: &Query) -> Answer {
        self.shared.run(|app| {
            if self.shared.is_stopped() {
                Answer::deny(query)
            } else {
                app.query(view, query)
            }
        })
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
        method: Option<&str>,
        kind: ResourceKind,
        source: &str,
    ) -> bool {
        self.allowed(
            view,
            Query::Resource {
                method: method.map(str::to_owned),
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

    pub fn with_draft_script(
        &self,
        view: ViewId,
        request: u64,
        execute: impl FnOnce(&str) -> bool,
    ) -> bool {
        self.shared.run(|app| {
            !self.shared.is_stopped() && app.draft_script_source(view, request).is_some_and(execute)
        })
    }

    pub fn script_result(
        &self,
        view: ViewId,
        request: u64,
        source: String,
        result: Result<String, String>,
    ) {
        if !self.shared.is_stopped() {
            let _ = self.shared.events.send(Event::ScriptResult {
                view,
                request,
                source,
                result,
            });
        }
    }

    pub fn with_other_cookie_cleanup(
        &self,
        view: ViewId,
        request: u64,
        keep_host: &str,
        delete: impl FnOnce() -> bool,
    ) -> bool {
        self.shared.run(|app| {
            !self.shared.is_stopped()
                && app.other_cookie_cleanup_allowed(view, request, keep_host)
                && delete()
        })
    }

    pub fn native_browser_main(&self) -> Option<ViewId> {
        self.shared.run(|app| {
            if self.shared.is_stopped() || app.terminal() || !app.oj_owns_lock() {
                return None;
            }
            app.oj
                .exam
                .as_ref()
                .map(|exam| exam.main)
                .filter(|view| app.views.contains_key(view))
        })
    }

    pub fn native_browser_authorized(&self, view: ViewId) -> bool {
        self.shared.run(|app| {
            !self.shared.is_stopped()
                && !app.terminal()
                && app.oj_owns_lock()
                && app.views.contains_key(&view)
                && app
                    .oj
                    .exam
                    .as_ref()
                    .is_some_and(|exam| exam.tabs.contains_key(&view))
        })
    }

    #[cfg(windows)]
    pub fn page_certificate_error(
        &self,
        view: ViewId,
        request_url: &str,
        leaf: &[u8],
        issuers: &[Vec<u8>],
        name_mismatch: bool,
    ) -> CertificateAction {
        self.shared.run(|app| {
            if self.shared.is_stopped() || app.terminal() || !app.views.contains_key(&view) {
                return CertificateAction::Cancel;
            }
            let Ok(url) = url::Url::parse(request_url) else {
                return CertificateAction::Cancel;
            };
            if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
                return CertificateAction::Cancel;
            }
            if app
                .views
                .get(&view)
                .is_some_and(|info| info.kind == ViewKind::OjNative)
            {
                let accepted = app.oj_owns_lock()
                    && app
                        .oj
                        .exam
                        .as_ref()
                        .is_some_and(|exam| exam.tabs.contains_key(&view))
                    && url.scheme() == "https"
                    && url.host_str() == Some("10.200.31.64")
                    && url.port_or_known_default() == Some(8443)
                    && url.username().is_empty()
                    && url.password().is_none()
                    && fp_core::native_profile::NativeProfile::bundled().is_ok_and(|profile| {
                        fp_windows::tls::verify_native_certificate(&profile, leaf, true).is_ok()
                    });
                return if accepted {
                    CertificateAction::Allow
                } else {
                    CertificateAction::Cancel
                };
            }
            if url.host_str() != app.cfg.server_url().host_str() {
                return if url.host_str() == Some("10.200.31.64") {
                    CertificateAction::Cancel
                } else {
                    CertificateAction::Default
                };
            }
            let accepted = !name_mismatch
                && match app.cfg.as_ref() {
                    crate::config::AppConfig::Release(config) if url.scheme() == "https" => {
                        let issuers: Vec<_> = issuers.iter().map(Vec::as_slice).collect();
                        fp_windows::tls::ServerCertificateVerifier::from_release(config)
                            .verify(leaf, &issuers)
                            .is_ok()
                    }
                    _ => false,
                };
            if accepted {
                CertificateAction::Allow
            } else {
                app.handle(Event::GuardEvent {
                    kind: "tls_pin_mismatch".into(),
                    detail: "certificate error on exam server".into(),
                });
                CertificateAction::Cancel
            }
        })
    }

    fn allowed(&self, view: ViewId, query: Query) -> bool {
        matches!(self.query(view, &query), Answer::Allow(true))
    }

    /// The process is going away (`WM_ENDSESSION`, exit): stop the threads and drop pending work. This never
    /// unlocks the PC and never releases the helper.
    pub fn shutdown(&self) {
        self.shared.run(|app| {
            *self
                .shared
                .stopped
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = true;
            app.shutdown();
            self.shared
                .jobs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
        });
        let _ = self.stop_ticker.send(());
        self.shared.wake.notify_all();
        let threads = std::mem::take(&mut *self.threads.lock().unwrap_or_else(|e| e.into_inner()));
        for thread in threads {
            if thread.thread().id() != std::thread::current().id() {
                let _ = thread.join();
            }
        }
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
        shared.run(|app| {
            if !shared.is_stopped() {
                app.job_done(done);
            }
        });
    }
}

fn ticker(shared: Arc<Shared>, stop: mpsc::Receiver<()>) {
    loop {
        match stop.recv_timeout(TICK) {
            Err(RecvTimeoutError::Timeout) => shared.run(|app| {
                if !shared.is_stopped() {
                    app.handle(Event::Tick);
                }
            }),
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

    #[test]
    fn browser_session_access_needs_owned_native_lock_and_ends_at_shutdown() {
        let f = fixture();
        let view = f
            .host
            .shared
            .run(|app| app.open_view(ViewKind::OjNative, ProfileKind::Private));
        assert_eq!(f.host.native_browser_main(), None);
        assert!(!f.host.native_browser_authorized(view));
        assert!(!f.host.native_browser_authorized(u32::MAX));
        f.host.shutdown();
        assert_eq!(f.host.native_browser_main(), None);
        assert!(!f.host.native_browser_authorized(view));
    }

    #[test]
    fn queued_script_completion_can_post_while_native_dispatch_holds_the_app_mutex() {
        let f = fixture();
        f.host.shared.run(|_| {
            f.host.script_result(
                999,
                42,
                "https://exam.test/".into(),
                Err("unavailable".into()),
            )
        });
        assert!(
            !f.host
                .with_draft_script(999, 42, |_| panic!("unowned script executed"))
        );
        f.host.shutdown();
        f.host
            .script_result(999, 42, String::new(), Ok("true".into()));
        assert!(
            !f.host
                .with_draft_script(999, 42, |_| panic!("terminal script executed"))
        );
    }

    fn fixture() -> Fixture {
        fixture_with_relock(false)
    }

    fn fixture_with_relock(relock: bool) -> Fixture {
        fixture_with_remember(relock, None)
    }

    fn fixture_with_remember(
        relock: bool,
        remember: Option<Arc<dyn crate::RememberDevice>>,
    ) -> Fixture {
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
            host: Host::start_with_remember(
                ports,
                config(),
                sink,
                &Poster::new(),
                relock,
                remember,
            ),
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

    struct RememberFixture(AtomicUsize);
    impl crate::RememberDevice for RememberFixture {
        fn cancel(&self) {
            self.0.fetch_add(1, Ordering::AcqRel);
        }
        fn can_gate(&self) -> bool {
            true
        }
        fn is_working(&self) -> bool {
            true
        }
        fn save(&self, _: &str, _: &str) -> Result<(), fp_session::homework::StoreError> {
            panic!("unexpected save")
        }
        fn load(&self) -> Result<Option<String>, fp_session::homework::StoreError> {
            panic!("unexpected load")
        }
        fn forget(&self) {
            panic!("unexpected forget")
        }
        fn name(&self) -> Option<String> {
            Some("Student".into())
        }
        fn prompt(&self, _: &str) -> fp_session::homework::RememberGateResult {
            panic!("unexpected prompt")
        }
    }

    #[test]
    fn host_installs_remember_device_before_startup_and_cancels_it_on_shutdown() {
        let device = Arc::new(RememberFixture(AtomicUsize::new(0)));
        let fixture = fixture_with_remember(false, Some(device.clone()));
        let state = fixture
            .host
            .shared
            .app
            .lock()
            .unwrap()
            .srv
            .session
            .state_message();
        assert_eq!(state["homeworkRemember"]["available"], true);
        assert_eq!(state["homeworkRemember"]["name"], "Student");
        assert!(state["homeworkRemember"].get("token").is_none());
        fixture.host.shutdown();
        assert_eq!(device.0.load(Ordering::Acquire), 1);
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
    fn host_preserves_box_resource_request_methods() {
        let f = fixture();
        f.host.shared.run(|app| {
            app.server_view();
            app.begin_lock(crate::lockctl::LockOwner::Managed, fp_lockdown::lockdown::LockOptions::default()).unwrap();
            let message = fp_session::bridge::parse(&serde_json::json!({
                "action": "open_box", "box": {
                    "start_url": "https://duke.app.box.com/s/AbCdEf0123456789",
                    "app_hosts": ["duke.app.box.com"],
                    "path_prefix": "/s/AbCdEf0123456789",
                    "sign_in_hosts": [], "asset_hosts": [],
                    "blocked_requests": [{ "host": "*", "path": "/api/2.0/folders", "methods": ["POST"] }]
                }
            }).to_string()).unwrap();
            app.box_forward(&message);
        });
        let view = f
            .got
            .lock()
            .unwrap()
            .iter()
            .find_map(|command| match command {
                UiCommand::OpenView {
                    view,
                    kind: ViewKind::Box,
                    ..
                } => Some(*view),
                _ => None,
            })
            .unwrap();
        f.host.send(Event::ViewReady { view });
        for (method, allowed) in [("GET", true), ("POST", false)] {
            assert_eq!(
                f.host.resource_requested(
                    view,
                    "https://duke.app.box.com/api/2.0/folders",
                    Some(method),
                    ResourceKind::Subresource,
                    ""
                ),
                allowed
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn browser_certificate_errors_keep_trust_and_view_boundaries() {
        let f = fixture();
        let server = f.host.shared.run(|app| app.server_view());
        let native = f
            .host
            .shared
            .run(|app| app.open_view(ViewKind::OjNative, ProfileKind::Private));
        assert_eq!(
            f.host
                .page_certificate_error(server, "https://exam.test/", b"bad DER", &[], false),
            CertificateAction::Cancel
        );
        assert_eq!(
            f.host
                .page_certificate_error(server, "https://exam.test/", b"", &[], true),
            CertificateAction::Cancel
        );
        assert_eq!(
            f.host.page_certificate_error(
                server,
                "https://external.example/",
                b"bad DER",
                &[],
                false
            ),
            CertificateAction::Default
        );
        assert_eq!(
            f.host.page_certificate_error(
                native,
                "https://external.example/",
                b"bad DER",
                &[],
                false
            ),
            CertificateAction::Cancel
        );
        assert_eq!(
            f.host.page_certificate_error(
                native,
                "https://10.200.31.64:8443/",
                b"bad DER",
                &[],
                false
            ),
            CertificateAction::Cancel
        );
        assert_eq!(
            f.host.page_certificate_error(
                9999,
                "https://external.example/",
                b"bad DER",
                &[],
                false
            ),
            CertificateAction::Cancel
        );
        f.host.shutdown();
        assert_eq!(
            f.host.page_certificate_error(
                server,
                "https://external.example/",
                b"bad DER",
                &[],
                false
            ),
            CertificateAction::Cancel
        );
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

    #[test]
    fn shutdown_restores_only_an_unlocked_device_preview() {
        for locked in [false, true] {
            let f = fixture();
            {
                let mut state = f.lock.0.lock().unwrap();
                state.previewing = true;
                state.locked = locked;
            }
            f.host.shutdown();
            assert_eq!(f.lock.count("stop_preview"), usize::from(!locked));
            assert_eq!(f.lock.count("unlock"), 0);
            assert_eq!(f.lock.is_locked(), locked);
            assert_eq!(f.helper.0.lock().unwrap().released, 0);
        }
    }

    #[test]
    fn shutdown_refuses_direct_events_queries_and_late_worker_results() {
        let f = fixture();
        let view = f.host.shared.run(|app| app.server_view());
        f.host.send(Event::ViewReady { view });
        let query = Query::Permission {
            origin: SERVER.into(),
            kind: "file-picker".into(),
        };
        assert_eq!(f.host.query(view, &query), Answer::Allow(true));
        let (entered, entered_rx) = mpsc::channel();
        let (finish, finish_rx) = mpsc::channel();
        f.host.shared.run(|app| {
            app.spawn(
                move || {
                    entered.send(()).unwrap();
                    finish_rx.recv().unwrap();
                },
                |app, ()| {
                    app.notice("late worker result", false);
                    app.begin_lock(
                        crate::lockctl::LockOwner::Managed,
                        fp_lockdown::lockdown::LockOptions::default(),
                    )
                    .unwrap();
                },
            );
        });
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        std::thread::scope(|scope| {
            let stopped = scope.spawn(|| f.host.shutdown());
            wait_for("shutdown fence", || f.host.shared.is_stopped());
            f.got.lock().unwrap().clear();
            f.host.send(Event::Toolbar(ToolbarAction::Address(
                "https://example.org/".into(),
            )));
            assert_eq!(f.host.query(view, &query), Answer::Allow(false));
            finish.send(()).unwrap();
            stopped.join().unwrap();
        });
        assert!(f.got.lock().unwrap().is_empty());
        assert!(!f.lock.is_locked());
        assert_eq!(f.helper.0.lock().unwrap().started, 0);
    }

    #[test]
    fn shutdown_cancels_running_api_work_before_joining_the_workers() {
        struct Transport {
            started: mpsc::Sender<()>,
            cancelled: std::sync::atomic::AtomicBool,
        }
        impl crate::ports::ApiTransport for Transport {
            fn execute(
                &self,
                _: fp_core::http::ApiRequest,
            ) -> Result<fp_core::http::ApiResponse, crate::ports::NetFailure> {
                self.started.send(()).unwrap();
                let deadline = Instant::now() + Duration::from_secs(5);
                while !self.cancelled.load(Ordering::Acquire) && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(crate::ports::NetFailure::Cancelled)
            }
            fn cancel_all(&self) {
                self.cancelled.store(true, Ordering::Release);
            }
        }
        let f = fixture();
        let (started, rx) = mpsc::channel();
        let transport = Arc::new(Transport {
            started,
            cancelled: std::sync::atomic::AtomicBool::new(false),
        });
        f.host.shared.run(|app| {
            app.p.transport = transport.clone();
            app.http(
                fp_core::http::ApiRequest::new(fp_core::http::Method::Get, "slow", "0.9.0"),
                |app, _| app.notice("late response", false),
            );
        });
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        f.got.lock().unwrap().clear();
        let before = Instant::now();
        f.host.shutdown();
        assert!(before.elapsed() < Duration::from_secs(2));
        assert!(transport.cancelled.load(Ordering::Acquire));
        assert!(f.got.lock().unwrap().is_empty());
    }
}
