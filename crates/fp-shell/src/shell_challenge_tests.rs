//! Native acceptance of the unlocked browser's challenged-response gate (Decision 4): a challenged
//! main-frame document response never renders or runs, the previous live page stays, and everything
//! else (frames, subresources, ordinary pages, malformed headers) passes untouched.

use super::*;
use crate::pane::GateEvent;
use base64::Engine;
use std::sync::atomic::AtomicUsize;

/// Navigations to this test server by either of its two host names (two sites for the browser).
struct BothHosts {
    port: u16,
}

impl BothHosts {
    fn ours(&self, raw: &str) -> bool {
        Url::parse(raw).is_ok_and(|url| {
            url.scheme() == "http"
                && url.port() == Some(self.port)
                && matches!(url.host_str(), Some("127.0.0.1" | "localhost"))
        })
    }
}

impl crate::policy::PanePolicy for BothHosts {
    fn navigation(&mut self, nav: &crate::policy::NavInfo) -> NavVerdict {
        if self.ours(&nav.url) {
            NavVerdict::Allow
        } else {
            NavVerdict::cancel()
        }
    }
    fn frame_navigation(&mut self, nav: &crate::policy::NavInfo) -> bool {
        self.ours(&nav.url)
    }
    fn new_window(&mut self, _: &str, _: bool, _: Option<&str>) -> PopupVerdict {
        PopupVerdict::Refuse { notice: None }
    }
}

const NOT_A_CHALLENGE: &str = "not-a-challenge";

fn challenge(origin: &str) -> String {
    let payload =
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(format!("{{\"o\":\"{origin}\"}}"));
    format!("fpx1.{payload}.{}", "a".repeat(64))
}

struct Seen {
    /// Every request line the server answered, "METHOD /path".
    requests: Mutex<Vec<String>>,
    /// Requests the challenged body's script made (it must stay at zero).
    executed: AtomicUsize,
}

fn page(title: &str, body: &str) -> String {
    format!("<!doctype html><title>{title}</title>{body}")
}

struct Reply {
    status: &'static str,
    headers: Vec<(&'static str, String)>,
    body: String,
}

fn reply(status: &'static str, headers: Vec<(&'static str, String)>, body: &str) -> Reply {
    Reply {
        status,
        headers,
        body: body.to_owned(),
    }
}

fn answer(seen: &Seen, challenge: &str, request: &str) -> Reply {
    let mut words = request.split_whitespace();
    let method = words.next().unwrap_or("");
    let path = words.next().unwrap_or("");
    seen.requests
        .lock()
        .unwrap()
        .push(format!("{method} {path}"));
    let exam = || vec![("X-FairPlay-Exam", challenge.to_owned())];
    let script =
        "<script>localStorage.setItem('probeExecuted','yes');fetch('/body-executed')</script>";
    match path {
        "/body-executed" => {
            seen.executed.fetch_add(1, Ordering::AcqRel);
            reply("200 OK", Vec::new(), "ok")
        }
        "/challenge" | "/challenge-post" => {
            reply("200 OK", exam(), &page("Forbidden challenged body", script))
        }
        "/challenge-denied" => reply(
            "403 Forbidden",
            exam(),
            &page("Forbidden challenged body", script),
        ),
        "/redirect" => reply("302 Found", vec![("Location", "/challenge".into())], ""),
        "/redirect-ok" => reply("302 Found", vec![("Location", "/ordinary".into())], ""),
        "/with-frame" => reply(
            "200 OK",
            Vec::new(),
            &page(
                "Popup fixture",
                "<iframe id='child' src='/challenge-frame'></iframe>",
            ),
        ),
        "/challenge-frame" => reply(
            "200 OK",
            exam(),
            &page("Challenged frame body", "<p>frame</p>"),
        ),
        "/challenge-data" => reply("200 OK", exam(), "data"),
        "/malformed" => reply(
            "200 OK",
            vec![("X-FairPlay-Exam", NOT_A_CHALLENGE.into())],
            &page(
                "Popup fixture",
                "<input id='unsaved'><p>malformed header</p>",
            ),
        ),
        _ => reply(
            "200 OK",
            Vec::new(),
            &page("Popup fixture", "<input id='unsaved'><p>ordinary</p>"),
        ),
    }
}

fn serve(
    listener: TcpListener,
    stop: Arc<AtomicBool>,
    seen: Arc<Seen>,
    challenge: String,
) -> std::thread::JoinHandle<()> {
    listener.set_nonblocking(true).unwrap();
    std::thread::spawn(move || {
        while !stop.load(Ordering::Acquire) {
            let Ok((mut stream, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            };
            let seen = seen.clone();
            let challenge = challenge.clone();
            std::thread::spawn(move || {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_millis(1500)));
                let _ = stream.set_write_timeout(Some(Duration::from_millis(1500)));
                let mut buffer = [0; 8192];
                let count = stream.read(&mut buffer).unwrap_or(0);
                if count == 0 {
                    return;
                }
                let request = String::from_utf8_lossy(&buffer[..count]).into_owned();
                let reply = answer(&seen, &challenge, &request);
                let mut head = format!(
                    "HTTP/1.1 {}\r\nContent-Type: text/html\r\nCache-Control: no-store\r\n",
                    reply.status
                );
                for (name, value) in reply.headers {
                    head.push_str(&format!("{name}: {value}\r\n"));
                }
                let _ = write!(
                    stream,
                    "{head}Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                    reply.body.len(),
                    reply.body
                );
            });
        }
    })
}

fn settle(label: &str, millis: u64) {
    let until = Instant::now() + Duration::from_millis(millis);
    pump_until(label, || Instant::now() >= until);
}

fn count(pane: &Rc<Pane>, wanted: impl Fn(&GateEvent) -> bool) -> usize {
    pane.gate_log().iter().filter(|event| wanted(event)).count()
}

fn delivered(pane: &Rc<Pane>) -> Vec<String> {
    pane.gate_log()
        .into_iter()
        .filter_map(|event| match event {
            GateEvent::Delivered { url } => Some(url),
            _ => None,
        })
        .collect()
}

struct Page {
    pane: Rc<Pane>,
    origin: String,
    seen: Arc<Seen>,
}

impl Page {
    fn at(&self, path: &str) -> String {
        format!("{}{path}", self.origin)
    }

    fn load(&self, path: &str) {
        self.pane.navigate(&self.at(path)).unwrap();
        let wanted = self.at(path);
        pump_until(&format!("ordinary page {path}"), || {
            source(&self.pane) == wanted
        });
    }

    /// An ordinary page with a live marker and an unsaved answer: what a challenge must not disturb.
    fn mark(&self, path: &str) -> serde_json::Value {
        self.load(path);
        assert_eq!(
            evaluate(
                &self.pane,
                "window.probeIdentity={value:'live-page'}; document.getElementById('unsaved').value='unsubmitted answer'; localStorage.removeItem('probeExecuted'); true"
            ),
            true
        );
        self.state()
    }

    fn state(&self) -> serde_json::Value {
        evaluate(
            &self.pane,
            "[window.probeIdentity?.value, document.getElementById('unsaved')?.value, location.pathname, history.length, localStorage.getItem('probeExecuted'), document.title]",
        )
    }

    /// Runs `start`, waits for the gate to cancel and hand over one challenge, and checks the
    /// previous page is untouched and the challenged body never ran.
    fn challenged(&self, label: &str, expected_url: &str, start: impl FnOnce(&Page)) {
        let before = self.state();
        let handed = delivered(&self.pane).len();
        start(self);
        pump_until_with_detail(
            label,
            || delivered(&self.pane).len() > handed,
            || format!("log={:?}", self.pane.gate_log()),
        );
        settle("late challenged callbacks", 400);
        assert_eq!(
            delivered(&self.pane).len(),
            handed + 1,
            "{label}: exactly one challenge: {:?}",
            self.pane.gate_log()
        );
        assert_eq!(
            delivered(&self.pane).last().map(String::as_str),
            Some(expected_url),
            "{label}"
        );
        assert_eq!(self.state(), before, "{label}: the previous page stays");
        assert_eq!(
            self.seen.executed.load(Ordering::Acquire),
            0,
            "{label}: the challenged body ran"
        );
        assert_eq!(
            count(&self.pane, |event| matches!(event, GateEvent::Failed(_))),
            0,
            "{label}: {:?}",
            self.pane.gate_log()
        );
    }

    fn post(&self, path: &str) {
        assert_eq!(
            evaluate(
                &self.pane,
                &format!(
                    "const f=document.createElement('form'); f.method='post'; f.action='{path}'; f.innerHTML='<input name=a value=1>'; document.body.append(f); f.submit(); true"
                )
            ),
            true
        );
    }
}

#[test]
fn native_challenge_gate_cancels_challenged_pages_and_passes_everything_else() {
    let mut version = windows::core::PWSTR::null();
    let available =
        unsafe { GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version) };
    let _version = CoTaskMemPWSTR::from(version);
    if available.is_err() && std::env::var_os("FAIRPLAY_REQUIRE_WEBVIEW2").is_none() {
        return;
    }
    available.unwrap();
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
    let _apartment = ApartmentFixture::enter();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let stop = Arc::new(AtomicBool::new(false));
    let seen = Arc::new(Seen {
        requests: Mutex::new(Vec::new()),
        executed: AtomicUsize::new(0),
    });
    let server = serve(listener, stop.clone(), seen.clone(), challenge(&origin));
    let _server = ServerFixture {
        stop,
        server: Some(server),
    };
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
    let mut profile = Profile::new().unwrap();
    profile.browser_requested();
    let fixture = Fixture {
        shell: shell.clone(),
        profile: Some(profile),
    };
    shell
        .start_engine(fixture.profile.as_ref().unwrap())
        .unwrap();
    complete_fixture_startup(&shell);
    let port = Url::parse(&origin).unwrap().port().unwrap();
    let rules = Rules::new(move |_, _| Box::new(BothHosts { port }));
    shell.open_view(ViewSpec {
        id: 83,
        kind: ViewKind::Site,
        title: "Native challenge gate".into(),
        first_url: Some(format!("{origin}/initial")),
        site_name: String::new(),
        rules,
        profile: ProfileKind::Private,
    });
    pump_until("gate initial document", || {
        shell
            .view_by_brain(83)
            .and_then(|view| view.main_pane())
            .is_some_and(|pane| source(&pane) == format!("{origin}/initial"))
    });
    let pane = shell.view_by_brain(83).unwrap().main_pane().unwrap();
    let site = Page {
        pane: pane.clone(),
        origin: origin.clone(),
        seen: seen.clone(),
    };

    // Ordinary pages and ordinary redirects are untouched.
    site.load("/ordinary");
    pane.navigate(&site.at("/redirect-ok")).unwrap();
    pump_until("ordinary redirect target", || {
        source(&pane) == site.at("/ordinary")
    });
    site.load("/malformed");
    assert!(
        delivered(&pane).is_empty(),
        "a malformed header is not a challenge"
    );

    // Challenged GET.
    let marker = site.mark("/prior");
    assert_eq!(marker[2], "/prior");
    site.challenged("challenged GET", &site.at("/challenge"), |site| {
        site.pane.navigate(&site.at("/challenge")).unwrap()
    });
    // A refused status is judged like any final response.
    site.challenged("challenged 403", &site.at("/challenge-denied"), |site| {
        site.pane.navigate(&site.at("/challenge-denied")).unwrap()
    });
    // Challenged POST.
    site.challenged("challenged POST", &site.at("/challenge-post"), |site| {
        site.post("/challenge-post")
    });
    assert!(
        seen.requests
            .lock()
            .unwrap()
            .contains(&"POST /challenge-post".to_owned()),
        "the POST really reached the server"
    );
    // A redirect to a challenged page: the final response is the challenged one.
    site.challenged("redirect to challenge", &site.at("/challenge"), |site| {
        site.pane.navigate(&site.at("/redirect")).unwrap()
    });

    // A challenged frame and a challenged subresource are not page challenges.
    let cancelled = count(&pane, |event| matches!(event, GateEvent::Cancelled { .. }));
    site.load("/with-frame");
    pump_until_with_detail(
        "challenged frame renders",
        || {
            evaluate(
                &pane,
                "document.getElementById('child')?.contentDocument?.title === 'Challenged frame body'",
            ) == true
        },
        || format!("log={:?}", pane.gate_log()),
    );
    assert_eq!(
        evaluate(
            &pane,
            "window.dataDone=null; fetch('/challenge-data').then(r=>r.text()).then(t=>window.dataDone=t); true"
        ),
        true
    );
    pump_until("challenged subresource body delivered", || {
        evaluate(&pane, "window.dataDone") == "data"
    });
    settle("frame and fetch provenance", 300);
    assert_eq!(
        count(&pane, |event| matches!(event, GateEvent::Cancelled { .. })),
        cancelled,
        "a frame or a subresource never cancels the page: {:?}",
        pane.gate_log()
    );

    // Normal POST and normal pages still work after challenges, with nothing held back.
    site.mark("/ordinary");
    site.post("/post-ok");
    pump_until("ordinary POST result", || {
        source(&pane) == site.at("/post-ok")
    });
    assert_eq!(
        count(&pane, |event| matches!(event, GateEvent::Failed(_))),
        0
    );

    // Returning after the lock: the pane is parked while the exam is on, then shown again; the gate
    // still cancels the next challenge and still passes ordinary pages.
    site.mark("/prior");
    site.challenged(
        "challenge before the lock",
        &site.at("/challenge"),
        |site| site.pane.navigate(&site.at("/challenge")).unwrap(),
    );
    pane.park_resuming(true).unwrap();
    pump_until("parked blank", || {
        pane.core().is_some_and(|core| {
            let mut source = windows::core::PWSTR::null();
            unsafe { core.Source(&mut source).is_ok() && take_pwstr(source) == "about:blank" }
        })
    });
    settle("blank page finishes", 500);
    pane.unpark().unwrap();
    pump_until("the page from before the lock returns", || {
        source(&pane) == site.at("/prior")
    });
    assert_eq!(evaluate(&pane, "location.pathname"), "/prior");
    site.mark("/prior");
    site.challenged(
        "challenge after the unlock",
        &site.at("/challenge"),
        |site| site.pane.navigate(&site.at("/challenge")).unwrap(),
    );
    site.load("/ordinary");

    // A cross-site navigation (another host name, so another site and possibly another frame id):
    // the gate reads the frame tree again, so the challenge is still cancelled there and back.
    let other = Page {
        pane: pane.clone(),
        origin: origin.replace("127.0.0.1", "localhost"),
        seen: seen.clone(),
    };
    other.load("/ordinary");
    other.mark("/prior");
    other.challenged(
        "challenge after a cross-site navigation",
        &other.at("/challenge"),
        |page| page.pane.navigate(&page.at("/challenge")).unwrap(),
    );
    site.load("/ordinary");
    site.challenged(
        "challenge after returning cross-site",
        &site.at("/challenge"),
        |site| site.pane.navigate(&site.at("/challenge")).unwrap(),
    );
    site.load("/ordinary");

    // Fail closed: a gate that cannot settle a pause takes the pane down instead of showing it.
    pane.gate_failed("forced by the test");
    assert!(pane.core().is_none(), "a failed gate closes the pane");
    assert_eq!(
        count(&pane, |event| matches!(event, GateEvent::Failed(_))),
        1
    );
    assert_eq!(seen.executed.load(Ordering::Acquire), 0);
    // Leave no browser process behind for the next native test.
    shell.close_everything();
    pump_until_with_detail(
        "browser lifecycle settles",
        || shell.lifecycle_settled(),
        || browser_fixture_state(&shell, 83),
    );
    drop(fixture);
}
