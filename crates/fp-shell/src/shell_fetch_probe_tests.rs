use super::*;

#[derive(Debug)]
struct ResponseObservation {
    main_frame: bool,
    resource: String,
    challenged: bool,
    aborted: bool,
}

struct ResponseProbe {
    receiver: ICoreWebView2DevToolsProtocolEventReceiver,
    token: i64,
    observations: Rc<RefCell<Vec<ResponseObservation>>>,
    errors: Rc<RefCell<Vec<String>>>,
}

impl Drop for ResponseProbe {
    fn drop(&mut self) {
        unsafe {
            let _ = self
                .receiver
                .remove_DevToolsProtocolEventReceived(self.token);
        }
    }
}

fn protocol_call(
    webview: &ICoreWebView2,
    method: &str,
    params: serde_json::Value,
) -> serde_json::Value {
    let result = Rc::new(RefCell::new(None));
    let received = result.clone();
    unsafe {
        webview
            .CallDevToolsProtocolMethod(
                &HSTRING::from(method),
                &HSTRING::from(params.to_string()),
                &CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
                    move |status, body| {
                        *received.borrow_mut() = Some(status.map(|()| body));
                        Ok(())
                    },
                )),
            )
            .unwrap_or_else(|error| panic!("CDP probe {method} request failed: {error}"));
    }
    pump_until_with_detail(
        "CDP probe method completion",
        || result.borrow().is_some(),
        || format!("method={method}"),
    );
    let body = result
        .borrow_mut()
        .take()
        .unwrap()
        .unwrap_or_else(|error| panic!("CDP probe {method} completion failed: {error}"));
    serde_json::from_str(&body)
        .unwrap_or_else(|error| panic!("CDP probe {method} returned invalid JSON: {error}"))
}

impl ResponseProbe {
    fn install(webview: &ICoreWebView2, main_frame: String) -> Self {
        let receiver = unsafe {
            webview
                .GetDevToolsProtocolEventReceiver(w!("Fetch.requestPaused"))
                .unwrap()
        };
        let observations = Rc::new(RefCell::new(Vec::new()));
        let errors = Rc::new(RefCell::new(Vec::new()));
        let observed = observations.clone();
        let failed = errors.clone();
        let browser = webview.clone();
        let mut token = 0;
        unsafe {
            receiver
                .add_DevToolsProtocolEventReceived(
                    &DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
                        let event = (|| -> std::result::Result<serde_json::Value, String> {
                            let args = args.ok_or("missing Fetch event arguments")?;
                            let mut json = windows::core::PWSTR::null();
                            args.ParameterObjectAsJson(&mut json)
                                .map_err(|error| format!("Fetch event JSON getter: {error}"))?;
                            serde_json::from_str(&take_pwstr(json))
                                .map_err(|error| format!("Fetch event JSON parse: {error}"))
                        })();
                        let event = match event {
                            Ok(event) => event,
                            Err(error) => {
                                failed.borrow_mut().push(error);
                                return Ok(());
                            }
                        };
                        let Some(request) = event["requestId"].as_str() else {
                            failed
                                .borrow_mut()
                                .push("Fetch event lacks requestId".into());
                            return Ok(());
                        };
                        let Some(frame) = event["frameId"].as_str() else {
                            failed.borrow_mut().push("Fetch event lacks frameId".into());
                            return Ok(());
                        };
                        let Some(resource) = event["resourceType"].as_str() else {
                            failed
                                .borrow_mut()
                                .push("Fetch event lacks resourceType".into());
                            return Ok(());
                        };
                        if event["responseStatusCode"].as_u64().is_none() {
                            // A pause without response headers (network error or
                            // redirect bookkeeping) carries no provenance to judge;
                            // release it unchanged instead of leaving it stalled.
                            let result = browser.CallDevToolsProtocolMethod(
                                w!("Fetch.continueRequest"),
                                &HSTRING::from(
                                    serde_json::json!({"requestId": request}).to_string(),
                                ),
                                &CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
                                    |_, _| Ok(()),
                                )),
                            );
                            if let Err(error) = result {
                                failed
                                    .borrow_mut()
                                    .push(format!("Fetch.continueRequest request: {error}"));
                            }
                            return Ok(());
                        }
                        let challenged =
                            event["responseHeaders"].as_array().is_some_and(|headers| {
                                headers.iter().any(|header| {
                                    header["name"].as_str().is_some_and(|name| {
                                        name.eq_ignore_ascii_case("X-FairPlay-Exam")
                                    }) && header["value"].as_str() == Some("native-probe")
                                })
                            });
                        let main = frame == main_frame;
                        let aborted = challenged && main && resource == "Document";
                        let (method, params) = if aborted {
                            (
                                "Fetch.failRequest",
                                serde_json::json!({"requestId": request, "errorReason": "Aborted"}),
                            )
                        } else {
                            (
                                "Fetch.continueResponse",
                                serde_json::json!({"requestId": request}),
                            )
                        };
                        let observation = ResponseObservation {
                            main_frame: main,
                            resource: resource.to_owned(),
                            challenged,
                            aborted,
                        };
                        let observed = observed.clone();
                        let completed_errors = failed.clone();
                        let result = browser.CallDevToolsProtocolMethod(
                            &HSTRING::from(method),
                            &HSTRING::from(params.to_string()),
                            &CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
                                move |status, _| {
                                    match status {
                                        Ok(()) => observed.borrow_mut().push(observation),
                                        Err(error) => completed_errors
                                            .borrow_mut()
                                            .push(format!("{method} completion: {error}")),
                                    }
                                    Ok(())
                                },
                            )),
                        );
                        if let Err(error) = result {
                            failed
                                .borrow_mut()
                                .push(format!("{method} request: {error}"));
                        }
                        Ok(())
                    })),
                    &mut token,
                )
                .unwrap();
        }
        let probe = Self {
            receiver,
            token,
            observations,
            errors,
        };
        protocol_call(
            webview,
            "Fetch.enable",
            serde_json::json!({
                "patterns": [{"urlPattern": "*", "requestStage": "Response"}]
            }),
        );
        probe
    }

    fn wait_for(&self, label: &str, predicate: impl Fn(&[ResponseObservation]) -> bool) {
        pump_until_with_detail(
            label,
            || !self.errors.borrow().is_empty() || predicate(&self.observations.borrow()),
            || {
                format!(
                    "observations={:?} errors={:?}",
                    self.observations.borrow(),
                    self.errors.borrow()
                )
            },
        );
        assert!(
            self.errors.borrow().is_empty(),
            "CDP probe failures: {:?}",
            self.errors.borrow()
        );
    }
}

#[test]
fn native_fetch_response_probe_preserves_document_and_excludes_same_url_frames_and_fetches() {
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
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    let executed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let sentinel = executed.clone();
    // Every connection is served on its own thread. The browser opens speculative extra connections; a serial server
    // that waits out an idle one (its read timeout) delays or mis-serves the real requests behind it.
    let prior_requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let served: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let served_log = served.clone();
    let server = std::thread::spawn(move || {
        while !stopped.load(Ordering::Acquire) {
            if let Ok((mut stream, _)) = listener.accept() {
                let sentinel = sentinel.clone();
                let prior_requests = prior_requests.clone();
                let served = served.clone();
                std::thread::spawn(move || {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                    let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
                    let mut request = [0; 4096];
                    let count = stream.read(&mut request).unwrap_or(0);
                    let request = String::from_utf8_lossy(&request[..count]);
                    let path = request.split_whitespace().nth(1).unwrap_or("");
                    let challenge = if path == "/prior" {
                        prior_requests.fetch_add(1, Ordering::AcqRel) + 1 > 1
                    } else {
                        path == "/challenge"
                    };
                    served
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(format!("{path:?} read={count} challenged={challenge}"));
                    if path == "/main-body-executed" {
                        sentinel.fetch_add(1, Ordering::AcqRel);
                    }
                    let html = if path == "/challenge" {
                        "<!doctype html><title>Forbidden challenged body</title><script>localStorage.setItem('probeExecuted','yes');fetch('/main-body-executed')</script>"
                    } else {
                        "<!doctype html><title>Popup fixture</title><input id='unsaved'><p>Prior document</p>"
                    };
                    let header = if challenge {
                        "X-FairPlay-Exam: native-probe\r\n"
                    } else {
                        ""
                    };
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nCache-Control: no-store\r\n{header}Content-Length: {}\r\nConnection: close\r\n\r\n{html}",
                        html.len()
                    );
                });
            } else {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    });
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
    let policy_origin = origin.clone();
    let rules = Rules::new(move |_, _| {
        Box::new(Policy {
            origin: policy_origin.clone(),
            next: Rc::new(Cell::new(999)),
        })
    });
    shell.open_view(ViewSpec {
        id: 81,
        kind: ViewKind::Canvas,
        title: "Native response probe".into(),
        first_url: Some(format!("{origin}/initial")),
        site_name: String::new(),
        rules,
        profile: ProfileKind::Private,
    });
    pump_until("CDP probe initial document", || {
        shell
            .view_by_brain(81)
            .and_then(|view| view.main_pane())
            .is_some_and(|pane| source(&pane) == format!("{origin}/initial"))
    });
    let pane = shell.view_by_brain(81).unwrap().main_pane().unwrap();
    let webview = pane.core().unwrap();
    let tree = protocol_call(&webview, "Page.getFrameTree", serde_json::json!({}));
    let frame = tree["frameTree"]["frame"]["id"]
        .as_str()
        .expect("CDP frame tree lacks root identity")
        .to_owned();
    let probe = ResponseProbe::install(&webview, frame);
    pane.navigate(&format!("{origin}/prior")).unwrap();
    pump_until_with_detail(
        "CDP probe ordinary document",
        || source(&pane) == format!("{origin}/prior") || !probe.errors.borrow().is_empty(),
        || format!("errors={:?}", probe.errors.borrow()),
    );
    probe.wait_for("CDP ordinary response continued", |events| {
        events.iter().any(|event| {
            event.main_frame && event.resource == "Document" && !event.challenged && !event.aborted
        })
    });
    assert_eq!(source(&pane), format!("{origin}/prior"));
    let identity = "round-27-native-response-probe";
    assert_eq!(
        evaluate(
            &pane,
            &format!(
                "window.probeIdentity={{value:'{identity}'}}; document.getElementById('unsaved').value='unsubmitted answer'; localStorage.removeItem('probeExecuted'); true"
            )
        ),
        true
    );
    let history = evaluate(&pane, "history.length");
    assert_eq!(
        evaluate(
            &pane,
            "window.probeFetchDone=false; window.probeFetchError=null; fetch(location.href).then(r=>r.text()).then(()=>window.probeFetchDone=true,e=>window.probeFetchError=String(e)); const child=document.createElement('iframe'); child.src=location.href; document.body.append(child); true"
        ),
        true
    );
    let provenance = |events: &[ResponseObservation]| {
        events.iter().any(|event| {
            !event.main_frame && event.resource == "Document" && event.challenged && !event.aborted
        }) && events.iter().any(|event| {
            event.main_frame
                && matches!(event.resource.as_str(), "Fetch" | "XHR")
                && event.challenged
                && !event.aborted
        })
    };
    pump_until_with_detail(
        "CDP same-url frame and fetch provenance",
        || !probe.errors.borrow().is_empty() || provenance(&probe.observations.borrow()),
        || {
            format!(
                "observations={:?} errors={:?} server={:?} fetch_done={:?}",
                probe.observations.borrow(),
                probe.errors.borrow(),
                served_log.lock().unwrap_or_else(|e| e.into_inner()),
                evaluate(
                    &pane,
                    "[window.probeFetchDone, window.probeFetchError ?? null]"
                )
            )
        },
    );
    assert!(
        probe.errors.borrow().is_empty(),
        "CDP probe failures: {:?}",
        probe.errors.borrow()
    );
    pump_until("same-url fetch body delivered", || {
        evaluate(&pane, "window.probeFetchDone") == true
    });
    assert!(
        !probe
            .observations
            .borrow()
            .iter()
            .any(|event| event.aborted)
    );
    pane.navigate(&format!("{origin}/challenge")).unwrap();
    probe.wait_for("CDP challenged main response aborted", |events| {
        events.iter().any(|event| event.aborted)
    });
    assert_eq!(
        evaluate(
            &pane,
            "[window.probeIdentity?.value, document.getElementById('unsaved')?.value, location.pathname, history.length, localStorage.getItem('probeExecuted')]"
        ),
        serde_json::json!([identity, "unsubmitted answer", "/prior", history, null])
    );
    assert_eq!(
        executed.load(Ordering::Acquire),
        0,
        "challenged response body ran"
    );
    assert_eq!(
        probe
            .observations
            .borrow()
            .iter()
            .filter(|event| event.aborted)
            .count(),
        1
    );
    protocol_call(&webview, "Fetch.disable", serde_json::json!({}));
    drop(probe);
}
