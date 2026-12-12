//! Native execution of the connect-profile sequence (owner decision 2026-12-07, portable rule in
//! `fp_session::connect_profile`): one named normal WebView2 profile `fpconnect` for the site
//! browser, the exam view and its tabs; personal data cleared before the first page of a run and
//! when the last view closes; the HTTP disk cache kept; the lock never clears it.
//!
//! Child of the popup test module so it shares its `NATIVE_BROWSER` lock, pump and fixtures.

use super::*;
use std::path::Path;

/// One request the local test server saw.
#[derive(Clone, Debug)]
struct Hit {
    path: String,
    cookie: String,
}

thread_local! {
    /// The requests the current test's server has seen, for the failure detail of a page that never loaded.
    static CURRENT_HITS: RefCell<Option<Arc<Mutex<Vec<Hit>>>>> = const { RefCell::new(None) };
}

struct TestSite {
    origin: String,
    hits: Arc<Mutex<Vec<Hit>>>,
    _server: ServerFixture,
}

impl TestSite {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let hits = Arc::new(Mutex::new(Vec::new()));
        let log = hits.clone();
        CURRENT_HITS.with(|current| *current.borrow_mut() = Some(hits.clone()));
        let server = std::thread::spawn(move || {
            while !stopped.load(Ordering::Acquire) {
                if let Ok((stream, _)) = listener.accept() {
                    let log = log.clone();
                    std::thread::spawn(move || serve(stream, &log));
                } else {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        });
        Self {
            origin,
            hits,
            _server: ServerFixture {
                stop,
                server: Some(server),
            },
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.origin)
    }

    fn hits(&self) -> Vec<Hit> {
        self.hits.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn count(&self, path: &str) -> usize {
        self.hits().iter().filter(|hit| hit.path == path).count()
    }

    /// The Cookie header of the most recent request for `path` (None when never requested).
    fn last_cookie(&self, path: &str) -> Option<String> {
        self.hits()
            .iter()
            .rev()
            .find(|hit| hit.path == path)
            .map(|hit| hit.cookie.clone())
    }
}

fn serve(mut stream: std::net::TcpStream, log: &Mutex<Vec<Hit>>) {
    stream.set_nonblocking(false).unwrap();
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1500)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(1500)));
    let mut buffer = [0; 8192];
    let Ok(read) = stream.read(&mut buffer) else {
        return;
    };
    let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
    let Some(path) = request
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .map(str::to_owned)
    else {
        return; // a speculative connection that sent nothing
    };
    let cookie = request
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("cookie")
                .then(|| value.trim().to_owned())
        })
        .unwrap_or_default();
    log.lock().unwrap_or_else(|e| e.into_inner()).push(Hit {
        path: path.clone(),
        cookie,
    });
    let (status, headers, kind, body) = match path.as_str() {
        "/static.js" => (
            "200 OK",
            "Cache-Control: public, max-age=3600\r\n",
            "application/javascript",
            "window.__static='loaded';".to_owned(),
        ),
        "/favicon.ico" => ("404 Not Found", "", "text/plain", String::new()),
        other => (
            "200 OK",
            if other == "/signin" {
                "Set-Cookie: sid=abc123; Path=/; Max-Age=3600; HttpOnly\r\n"
            } else {
                ""
            },
            "text/html",
            format!(
                "<!doctype html><title>Popup fixture</title><p>{other}</p><script src=\"/static.js\"></script>"
            ),
        ),
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

/// False (the test returns) on a machine without WebView2, unless CI requires it.
fn webview_available() -> bool {
    let mut version = windows::core::PWSTR::null();
    let available =
        unsafe { GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version) };
    let _version = CoTaskMemPWSTR::from(version);
    if available.is_err() && std::env::var_os("FAIRPLAY_REQUIRE_WEBVIEW2").is_none() {
        return false;
    }
    available.unwrap();
    true
}

/// One run of the app over a persistent user-data folder: the same folder is reused by later
/// launches, as on a student's machine between two exams.
struct Launch {
    shell: Rc<Shell>,
    fixture: Fixture,
}

impl Launch {
    fn start(user_data: &Path) -> Self {
        let shell = Shell::create(
            Box::new(crate::brain::StandaloneBrain::new(
                MemoryTopSitesStore::default(),
                Box::new(|| 0),
            )),
            RunMode::Normal,
            Arc::new(Mutex::new(VecDeque::new())),
            false,
        )
        .unwrap();
        let mut profile = Profile::persistent_at(user_data.to_owned()).unwrap();
        profile.browser_requested();
        let fixture = Fixture {
            shell: shell.clone(),
            profile: Some(profile),
        };
        shell
            .start_engine(fixture.profile.as_ref().unwrap())
            .unwrap();
        complete_fixture_startup(&shell);
        Self { shell, fixture }
    }

    /// The app exits: views close without the asynchronous clear (as at process exit or a crash).
    fn exit(mut self) {
        let shell = self.shell.clone();
        let prior = shell.result();
        shell.close_everything();
        assert!(shell.stopping.get());
        pump_until("connect profile launch shutdown", || {
            shell.lifecycle_settled()
        });
        assert_eq!(shell.result(), prior);
        assert!(shell.cleanup_fallback_profile(true));
        self.fixture.profile.take().unwrap().cleanup(true).unwrap();
        drop(self);
        assert!(!unsafe { IsWindow(Some(shell.hwnd)).as_bool() });
    }

    /// Opens the site browser on `url` and waits for its page.
    fn site(&self, url: &str) -> Rc<Pane> {
        self.shell.open_site(url);
        self.wait_site_page(url)
    }

    fn wait_site_page(&self, url: &str) -> Rc<Pane> {
        let shell = self.shell.clone();
        let want = url.to_owned();
        pump_until_with_detail(
            "connect profile site browser page",
            || {
                shell
                    .site_view()
                    .and_then(|view| view.main_pane())
                    .is_some_and(|pane| source(&pane) == want)
            },
            || format!("url={url} {}", site_fixture_state(&shell)),
        );
        self.shell.site_view().unwrap().main_pane().unwrap()
    }

    /// Opens an exam view (connect profile, as the lock does) on `url` and waits for its page.
    fn exam(&self, id: u32, origin: &str, url: &str) -> Rc<Pane> {
        let policy_origin = origin.to_owned();
        let next = Rc::new(Cell::new(900));
        let rules = Rules::new(move |_, _| {
            Box::new(Policy {
                origin: policy_origin.clone(),
                next: next.clone(),
            })
        });
        self.shell.open_view(ViewSpec {
            id,
            kind: ViewKind::ConnectExam,
            title: "Connect profile exam".into(),
            first_url: Some(url.to_owned()),
            site_name: String::new(),
            rules,
            profile: ProfileKind::Connect,
        });
        let shell = self.shell.clone();
        let want = url.to_owned();
        pump_until_with_detail(
            "connect profile exam page",
            || {
                shell
                    .view_by_brain(id)
                    .and_then(|view| view.main_pane())
                    .is_some_and(|pane| source(&pane) == want)
            },
            || format!("url={url} {}", browser_fixture_state(&shell, id)),
        );
        self.shell.view_by_brain(id).unwrap().main_pane().unwrap()
    }
}

/// What the site browser looks like when its page never loads: the view, pane, raw address and title, the browser
/// lifecycle with its event timing, the runtime's processes and every request the test server saw.
fn site_fixture_state(shell: &Rc<Shell>) -> String {
    let view = shell.site_view();
    let pane = view.as_ref().and_then(|view| view.main_pane());
    let identity = pane
        .as_ref()
        .and_then(|pane| pane.core())
        .map(|core| unsafe {
            let mut url = windows::core::PWSTR::null();
            let source = core.Source(&mut url).map(|()| take_pwstr(url));
            let mut title = windows::core::PWSTR::null();
            let title = core.DocumentTitle(&mut title).map(|()| take_pwstr(title));
            (source, title)
        });
    let environment = shell.env.borrow().clone();
    let hits = CURRENT_HITS.with(|current| {
        current.borrow().as_ref().map(|hits| {
            hits.lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .map(|hit| hit.path.clone())
                .collect::<Vec<_>>()
        })
    });
    format!(
        "{} site_view={} site_pane={} site_state={:?} site_identity={identity:?} lifecycle={:?} {} server_hits={hits:?}",
        browser_fixture_state(shell, 0),
        view.is_some(),
        pane.is_some(),
        pane.as_ref().map(|pane| pane.diagnostic_state()),
        shell.lifecycle.borrow(),
        crate::lifecycle::process_snapshot(environment.as_ref()),
    )
}

/// The page's script has run (the page is committed before its parser-blocking script executes).
fn static_loaded(pane: &Rc<Pane>) -> bool {
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        if evaluate(pane, "window.__static") == "loaded" {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        pump_until("script retry delay", {
            let start = Instant::now();
            move || start.elapsed() >= Duration::from_millis(100)
        });
    }
}

/// The pane uses the named, normal (not InPrivate) profile `fpconnect`.
fn assert_connect_profile(pane: &Rc<Pane>) {
    let mut name = windows::core::PWSTR::null();
    unsafe { pane.profile().ProfileName(&mut name).unwrap() };
    assert_eq!(take_pwstr(name), fp_session::connect_profile::PROFILE_NAME);
    let mut private = windows::core::BOOL::default();
    unsafe { pane.profile().IsInPrivateModeEnabled(&mut private).unwrap() };
    assert!(!private.as_bool(), "the connect profile is InPrivate");
}

/// (1) Cookies and localStorage that an earlier run left in the profile are gone before the
/// first page of the next run, and the profile really is the named one on disk. A control launch
/// that skips the clear proves the data would otherwise have survived the restart.
#[test]
fn connect_profile_clears_stale_data_before_the_first_page() {
    if !webview_available() {
        return;
    }
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
    }
    let _apartment = ApartmentFixture::enter();
    let site = TestSite::start();
    let mut root = Profile::new().unwrap();
    root.browser_requested();
    let user_data = root.path().join("webview");

    // Run 0 signs in and leaves personal data behind, then the app exits without the clear.
    let run = Launch::start(&user_data);
    let pane = run.site(&site.url("/signin"));
    assert_eq!(site.last_cookie("/signin").as_deref(), Some(""));
    assert_eq!(
        evaluate(
            &pane,
            "document.cookie='stale=1; Max-Age=3600; Path=/'; localStorage.setItem('stale','1'); true"
        ),
        true
    );
    assert_connect_profile(&pane);
    drop(pane);
    run.exit();

    // Control: another view already uses the profile, so nothing is cleared; the stale data from
    // the previous run is still there. (This is what the clear-before-first-page has to remove.)
    let run = Launch::start(&user_data);
    let _other_user = run.shell.connect_users.borrow_mut().acquire();
    let pane = run.site(&site.url("/control"));
    let carried = site.last_cookie("/control").unwrap();
    assert!(
        carried.contains("stale=1") && carried.contains("sid=abc123"),
        "control launch did not see the previous run's cookies: {carried:?}"
    );
    assert_eq!(evaluate(&pane, "localStorage.getItem('stale')"), "1");
    drop(pane);
    run.exit();

    // The real next run: the first page is requested without any of it.
    let run = Launch::start(&user_data);
    let pane = run.site(&site.url("/page"));
    assert_eq!(
        site.last_cookie("/page").as_deref(),
        Some(""),
        "the first page of the run carried stale cookies"
    );
    assert_eq!(evaluate(&pane, "document.cookie"), "");
    assert_eq!(
        evaluate(&pane, "localStorage.getItem('stale')"),
        serde_json::Value::Null
    );
    drop(pane);
    run.exit();
    root.cleanup(true).unwrap();
}

/// (2) The cookie the site browser received is sent by the exam view (the sign-in carries into
/// the lock), (3, same run) a cacheable file the site browser loaded is not fetched again by the
/// exam view, and the exam view closing with the site browser alive clears nothing. (4) Closing
/// the last view clears cookies and storage, and the cache stays.
#[test]
fn connect_profile_carries_sign_in_into_the_exam_and_last_close_clears_but_keeps_cache() {
    if !webview_available() {
        return;
    }
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
    }
    let _apartment = ApartmentFixture::enter();
    let site = TestSite::start();
    let mut root = Profile::new().unwrap();
    root.browser_requested();
    let run = Launch::start(&root.path().join("webview"));

    // Sign in in the site browser; load the cacheable file once.
    let browser = run.site(&site.url("/signin"));
    assert!(static_loaded(&browser));
    assert_eq!(site.count("/static.js"), 1);
    assert_eq!(
        evaluate(
            &browser,
            "document.cookie='plain=1; Max-Age=3600; Path=/'; localStorage.setItem('k','v'); true"
        ),
        true
    );

    // The exam view of the same profile: the (HttpOnly) sign-in cookie is sent by the network
    // stack, the script comes from the cache, the storage is shared.
    let exam_pane = run.exam(7, &site.origin, &site.url("/exam"));
    assert_connect_profile(&browser);
    assert_connect_profile(&exam_pane);
    let sent = site.last_cookie("/exam").unwrap();
    assert!(
        sent.contains("sid=abc123") && sent.contains("plain=1"),
        "the exam view did not send the site browser's cookies: {sent:?}"
    );
    assert!(static_loaded(&exam_pane));
    assert_eq!(
        site.count("/static.js"),
        1,
        "the exam view fetched the cacheable file again instead of using the cache"
    );
    assert_eq!(evaluate(&exam_pane, "localStorage.getItem('k')"), "v");

    // Closing the exam view (the lock asks for a wipe) clears nothing while the browser lives.
    let exam = run.shell.view_by_brain(7).unwrap();
    run.shell.remove_view(&exam, true);
    drop(exam_pane);
    drop(exam);
    browser.navigate(&site.url("/after-exam")).unwrap();
    let after_exam = site.url("/after-exam");
    pump_until("site browser page after the exam closed", || {
        source(&browser) == after_exam
    });
    let kept = site.last_cookie("/after-exam").unwrap();
    assert!(
        kept.contains("sid=abc123") && kept.contains("plain=1"),
        "closing the exam view cleared the profile: {kept:?}"
    );
    assert_eq!(evaluate(&browser, "localStorage.getItem('k')"), "v");

    // The last view closes: the personal data goes.
    drop(browser);
    let last = run.shell.site_view().unwrap();
    run.shell.remove_view(&last, false);
    drop(last);
    assert!(run.shell.site_view().is_none());
    pump_until("connect profile last-close clear", || {
        run.shell.pending_connect_clears.borrow().is_empty()
    });

    // Look at the stored state without a clear-before-first-page in between: pretend another
    // view of the profile exists so the next view joins as a sharer.
    let _witness = run.shell.connect_users.borrow_mut().acquire();
    let browser = run.site(&site.url("/inspect"));
    assert_eq!(
        site.last_cookie("/inspect").as_deref(),
        Some(""),
        "the last close left cookies behind"
    );
    assert_eq!(evaluate(&browser, "document.cookie"), "");
    assert_eq!(
        evaluate(&browser, "localStorage.getItem('k')"),
        serde_json::Value::Null
    );
    // The cache stayed: the file is still not fetched again.
    assert!(static_loaded(&browser));
    assert_eq!(
        site.count("/static.js"),
        1,
        "the last-close clear removed the HTTP cache"
    );
    drop(browser);
    run.exit();
    root.cleanup(true).unwrap();
}

/// (3) A cacheable static file loaded in one run is served from the disk cache after the browser
/// restarts (and after the clear-before-first-page of the new run): the server sees it once.
#[test]
fn connect_profile_disk_cache_survives_browser_restart() {
    if !webview_available() {
        return;
    }
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
    }
    let _apartment = ApartmentFixture::enter();
    let site = TestSite::start();
    let mut root = Profile::new().unwrap();
    root.browser_requested();
    let user_data = root.path().join("webview");

    let run = Launch::start(&user_data);
    let pane = run.site(&site.url("/page"));
    assert!(static_loaded(&pane));
    assert_eq!(site.count("/static.js"), 1);
    drop(pane);
    run.exit();

    for launch in 1..=2 {
        let run = Launch::start(&user_data);
        let pane = run.site(&site.url(&format!("/page{launch}")));
        assert!(static_loaded(&pane));
        assert_eq!(
            site.count("/static.js"),
            1,
            "launch {launch}: the static file was fetched again after the browser restarted"
        );
        drop(pane);
        run.exit();
    }
    root.cleanup(true).unwrap();
}

/// The app closes while the last-close personal data clear is still running (a student closing FairPlay at
/// the end of the hand-in cover): the clear is not cut off by closing its panes. Measured on GitHub
/// windows-latest, the cut-off clear left the browser finishing it during its shutdown, which made the private
/// profile wipe that follows take 14 to 19 s (once it never answered within its budget), so the app stayed up
/// on the exam desktop long after the window was gone. The shutdown waits for the clear's own answer (bounded by
/// its deadline), and the data is really gone afterwards.
#[test]
fn closing_the_app_during_the_last_close_clear_lets_the_clear_finish() {
    if !webview_available() {
        return;
    }
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
    }
    let _apartment = ApartmentFixture::enter();
    let site = TestSite::start();
    let mut root = Profile::new().unwrap();
    root.browser_requested();
    let user_data = root.path().join("webview");

    let run = Launch::start(&user_data);
    let browser = run.site(&site.url("/signin"));
    assert_eq!(
        evaluate(
            &browser,
            "document.cookie='plain=1; Max-Age=3600; Path=/'; localStorage.setItem('k','v'); true"
        ),
        true
    );
    drop(browser);
    let last = run.shell.site_view().unwrap();
    run.shell.remove_view(&last, false);
    drop(last);
    assert_eq!(run.shell.pending_connect_clears.borrow().len(), 1);

    // The close arrives before the clear answered (nothing was pumped in between): the window close is
    // processed with the clear still running.
    let shell = run.shell.clone();
    shell.finish(0);
    let hwnd = shell.hwnd;
    pump_until("the app starts closing", || {
        shell.pending_connect_clears.borrow().is_empty()
            || !unsafe { IsWindow(Some(hwnd)).as_bool() }
    });
    assert!(
        unsafe { IsWindow(Some(hwnd)).as_bool() },
        "the window was destroyed under the running personal data clear"
    );
    assert!(shell.pending_connect_clears.borrow().is_empty());
    pump_until("the window goes after the clear", || !unsafe {
        IsWindow(Some(hwnd)).as_bool()
    });
    run.exit();

    // Look at the stored state without a clear-before-first-page in between.
    let run = Launch::start(&user_data);
    let _witness = run.shell.connect_users.borrow_mut().acquire();
    let browser = run.site(&site.url("/inspect"));
    assert_eq!(
        site.last_cookie("/inspect").as_deref(),
        Some(""),
        "the clear that was running at close left cookies behind"
    );
    assert_eq!(
        evaluate(&browser, "localStorage.getItem('k')"),
        serde_json::Value::Null
    );
    drop(browser);
    run.exit();
    root.cleanup(true).unwrap();
}
