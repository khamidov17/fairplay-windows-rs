//! One WebView2 pane: a private controller on the shared environment, strict settings, and every WebView2 event
//! turned into one call on its [`PanePolicy`] plus a [`PaneEvent`] for the shell. Nothing here decides: a refusal
//! is whatever the policy said.

use crate::policy::{NavInfo, NavKind, NavVerdict, PanePolicy, PolicyEvent, PopupVerdict};
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::{Rc, Weak};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::*;
use windows::Win32::Foundation::{E_FAIL, E_POINTER, RECT};
use windows::core::{BOOL, Error, HRESULT, HSTRING, Interface, PWSTR, Result, w};

pub type PaneId = u32;
type ReadyCallback = Box<dyn FnOnce(Result<()>)>;

/// Which requests the pane lets its policy see.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    /// No request filter (the policy decides navigations only).
    None,
    /// Document requests only: the policy learns the method of each page request.
    Documents,
    /// Every request: the policy may answer 403.
    All,
}

#[derive(Clone, Copy, Debug)]
pub struct PaneParams {
    pub view: u32,
    pub filter: Filter,
    /// Web messages from the page reach the shell (start page, the exam bridge).
    pub messages: bool,
    pub private: bool,
    pub block_clipboard: bool,
    /// Challenged main-frame responses are cancelled before they commit (the unlocked site browser).
    pub challenge_gate: bool,
}

pub struct PaneSpec {
    pub params: PaneParams,
    pub policy: Box<dyn PanePolicy>,
    /// A unique name of the private profile of this pane.
    pub profile: String,
}

#[derive(Debug)]
pub enum PaneEvent {
    Asset {
        kind: String,
        detail: String,
    },
    ApplicationPopup {
        view: u32,
        request: crate::popup::PendingPopup,
    },
    ApplicationPopupFailed {
        view: u32,
    },
    CloseRequested,
    NavigationStarted {
        url: String,
    },
    Verdict(NavVerdict),
    Popup(PopupVerdict),
    Committed {
        url: String,
    },
    DomLoaded,
    Completed {
        url: String,
        title: String,
        success: bool,
    },
    SourceChanged(String),
    TitleChanged(String),
    /// A main-frame response carried the exam header (or none): `(header, url, is_http)`.
    Response {
        header: String,
        url: String,
    },
    Message {
        source: String,
        json: String,
    },
    Failed,
    ProcessExited,
    Policy(PolicyEvent),
    Download {
        allowed: bool,
    },
}

pub trait PaneSink {
    fn client_certificate(
        &self,
        _pane: &Rc<Pane>,
        _host: &str,
        _port: i32,
        _proxy: bool,
    ) -> Option<Vec<u8>> {
        None
    }
    fn pane_event(&self, pane: &Rc<Pane>, event: PaneEvent);
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, Default)]
struct NavigationTrace {
    requests: u32,
    request_hresult: Option<i32>,
    starts: u32,
    allowed: Option<bool>,
    starting_hresult: Option<i32>,
    completions: u32,
    completed: Option<(bool, i32)>,
}

pub struct Pane {
    pub id: PaneId,
    pub view: u32,
    controller: RefCell<Option<ICoreWebView2Controller>>,
    close_result: Cell<Option<HRESULT>>,
    assets: RefCell<Option<Rc<crate::asset_server::AssetServer>>>,
    #[cfg(test)]
    profile: ICoreWebView2Profile,
    profile_name: String,
    data_cleared: Cell<bool>,
    webview: RefCell<Option<ICoreWebView2>>,
    policy: RefCell<Box<dyn PanePolicy>>,
    main_uri: RefCell<Option<String>>,
    origins: RefCell<BTreeSet<String>>,
    script_pending: Cell<usize>,
    scripts_ready: RefCell<Option<ReadyCallback>>,
    navigation_generation: Cell<u64>,
    #[cfg(test)]
    navigation_trace: Cell<NavigationTrace>,
    pending_navigation: RefCell<Option<String>>,
    pending_kind: Cell<NavKind>,
    parked: Cell<bool>,
    parked_process_exited: Cell<bool>,
    blank_pending: Cell<bool>,
    blank_id: Cell<u64>,
    sink: Weak<dyn PaneSink>,
    self_ref: RefCell<Weak<Pane>>,
    /// This pane's challenged responses are cancelled by the Fetch gate, which is their only source.
    gated: bool,
    challenge_gate: RefCell<Option<crate::challenge_gate::ChallengeGate>>,
    /// Failed completions still owed to navigations the gate cancelled (not page errors).
    cancelled_completions: Cell<u32>,
    /// The page the pane showed when it was parked for an exam lock; shown again on unpark.
    resume_url: RefCell<Option<String>>,
    #[cfg(test)]
    gate_log: RefCell<Vec<GateEvent>>,
}

/// Test observation of what the gate did.
#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GateEvent {
    Cancelled { url: String },
    Delivered { url: String },
    Failed(String),
}

fn strip_fragment(url: &str) -> &str {
    url.split('#').next().unwrap_or(url)
}

fn guard_navigation(
    args: &ICoreWebView2NavigationStartingEventArgs,
    decide: impl FnOnce() -> Result<bool>,
) -> Result<()> {
    unsafe { args.SetCancel(true)? };
    let allowed = decide()?;
    unsafe { args.SetCancel(!allowed) }
}

pub(crate) fn other_cookies(
    list: &ICoreWebView2CookieList,
    keep_host: &str,
) -> Result<Vec<ICoreWebView2Cookie>> {
    unsafe {
        let mut count = 0;
        list.Count(&mut count)?;
        if count > 4096 {
            return Err(E_FAIL.into());
        }
        let mut cookies = Vec::new();
        for index in 0..count {
            let cookie = list.GetValueAtIndex(index)?;
            let mut domain = PWSTR::null();
            cookie.Domain(&mut domain)?;
            let domain = take_pwstr(domain);
            if !fp_modes::file_access::site_data::keeps(Some(&domain), keep_host) {
                cookies.push(cookie);
            }
        }
        Ok(cookies)
    }
}

fn guard_client_certificate(
    args: &ICoreWebView2ClientCertificateRequestedEventArgs,
    decide: impl FnOnce() -> Result<Option<ICoreWebView2ClientCertificate>>,
) -> Result<()> {
    unsafe {
        args.SetCancel(true)?;
        args.SetHandled(true)?;
        if let Some(certificate) = decide()? {
            args.SetSelectedCertificate(&certificate)?;
            args.SetCancel(false)?;
        }
    }
    Ok(())
}

fn guard_resource(
    args: &ICoreWebView2WebResourceRequestedEventArgs,
    blocked: &ICoreWebView2WebResourceResponse,
    decide: impl FnOnce() -> Result<bool>,
) -> Result<()> {
    unsafe { args.SetResponse(blocked)? };
    if decide()? {
        unsafe { args.SetResponse(None::<&ICoreWebView2WebResourceResponse>)? };
    }
    Ok(())
}

pub(crate) fn initialize_controller<T>(
    controller: &ICoreWebView2Controller,
    initialize: impl FnOnce() -> Result<T>,
) -> Result<T> {
    struct Pending<'a>(Option<&'a ICoreWebView2Controller>);
    impl Drop for Pending<'_> {
        fn drop(&mut self) {
            if let Some(controller) = self.0 {
                unsafe {
                    let _ = controller.Close();
                }
            }
        }
    }
    let mut pending = Pending(Some(controller));
    let result = initialize()?;
    pending.0 = None;
    Ok(result)
}

impl Pane {
    pub(crate) fn create(
        id: PaneId,
        spec: PaneParams,
        controller: ICoreWebView2Controller,
        sink: Weak<dyn PaneSink>,
        environment: &ICoreWebView2Environment,
        policy: Box<dyn PanePolicy>,
    ) -> Result<Rc<Pane>> {
        let phase = Cell::new("core interface");
        let created: Result<Rc<Pane>> = (|| {
            let webview = unsafe { controller.CoreWebView2()? };
            phase.set("profile interface");
            let profile = unsafe { webview.cast::<ICoreWebView2_13>()?.Profile()? };
            let mut profile_name = PWSTR::null();
            unsafe { profile.ProfileName(&mut profile_name)? };
            let profile_name = take_pwstr(profile_name);
            let pane = Rc::new(Pane {
                id,
                view: spec.view,
                controller: RefCell::new(Some(controller.clone())),
                close_result: Cell::new(None),
                assets: RefCell::new(None),
                #[cfg(test)]
                profile,
                profile_name,
                data_cleared: Cell::new(false),
                webview: RefCell::new(Some(webview.clone())),
                policy: RefCell::new(policy),
                main_uri: RefCell::new(None),
                origins: RefCell::new(BTreeSet::new()),
                script_pending: Cell::new(0),
                scripts_ready: RefCell::new(None),
                navigation_generation: Cell::new(0),
                #[cfg(test)]
                navigation_trace: Cell::new(NavigationTrace::default()),
                pending_navigation: RefCell::new(None),
                pending_kind: Cell::new(NavKind::NewDocument),
                parked: Cell::new(false),
                parked_process_exited: Cell::new(false),
                blank_pending: Cell::new(false),
                blank_id: Cell::new(0),
                sink,
                self_ref: RefCell::new(Weak::new()),
                gated: spec.challenge_gate,
                challenge_gate: RefCell::new(None),
                cancelled_completions: Cell::new(0),
                resume_url: RefCell::new(None),
                #[cfg(test)]
                gate_log: RefCell::new(Vec::new()),
            });
            *pane.self_ref.borrow_mut() = Rc::downgrade(&pane);
            unsafe {
                phase.set("external drop policy");
                controller
                    .cast::<ICoreWebView2Controller4>()?
                    .SetAllowExternalDrop(false)?;
                phase.set("browser settings");
                let settings = webview.Settings()?;
                settings.SetAreDevToolsEnabled(false)?;
                settings.SetAreDefaultContextMenusEnabled(false)?;
                settings.SetAreHostObjectsAllowed(false)?;
                settings.SetIsStatusBarEnabled(false)?;
                settings.SetIsZoomControlEnabled(false)?;
                settings.SetAreDefaultScriptDialogsEnabled(true)?;
                settings.SetIsScriptEnabled(true)?;
                settings.SetIsWebMessageEnabled(spec.messages)?;
                settings
                    .cast::<ICoreWebView2Settings3>()?
                    .SetAreBrowserAcceleratorKeysEnabled(false)?;
                let settings4 = settings.cast::<ICoreWebView2Settings4>()?;
                settings4.SetIsPasswordAutosaveEnabled(false)?;
                settings4.SetIsGeneralAutofillEnabled(false)?;
                let settings7 = settings.cast::<ICoreWebView2Settings7>()?;
                settings7.SetIsSwipeNavigationEnabled(false)?;
                settings7.SetHiddenPdfToolbarItems(
                    COREWEBVIEW2_PDF_TOOLBAR_ITEMS_PRINT
                        | COREWEBVIEW2_PDF_TOOLBAR_ITEMS_SAVE
                        | COREWEBVIEW2_PDF_TOOLBAR_ITEMS_SAVE_AS,
                )?;
                let settings2 = settings.cast::<ICoreWebView2Settings2>()?;
                let mut agent = PWSTR::null();
                settings2.UserAgent(&mut agent)?;
                let agent = take_pwstr(agent);
                settings2.SetUserAgent(&HSTRING::from(format!(
                    "{agent} FairPlay/{} FairPlay-Windows",
                    fp_app::config::APP_VERSION
                )))?;
            }
            phase.set("event registration");
            pane.register(&webview, environment, spec.filter)?;
            phase.set("asset registration");
            let mut scripts = crate::application::pane_document_scripts(
                pane.policy.borrow().as_ref(),
                spec.block_clipboard,
            );
            let asset_origin = pane.policy.borrow().asset_origin().map(str::to_owned);
            if let Some(origin) = asset_origin {
                let weak = Rc::downgrade(&pane);
                let server = crate::asset_server::AssetServer::register(
                    &webview,
                    environment,
                    Rc::new(move |kind, detail| {
                        if let Some(pane) = weak.upgrade() {
                            pane.emit(PaneEvent::Asset {
                                kind: kind.into(),
                                detail: detail.into(),
                            });
                        }
                    }),
                )?;
                if let Some(script) = server.script(&origin) {
                    scripts.push(script);
                }
                *pane.assets.borrow_mut() = Some(server);
            }
            pane.script_pending
                .set(scripts.len() + usize::from(spec.challenge_gate));
            if spec.challenge_gate {
                phase.set("challenge gate");
                let weak = Rc::downgrade(&pane);
                let gate = crate::challenge_gate::ChallengeGate::install(
                    &pane,
                    &webview,
                    move |result| {
                        if let Some(pane) = weak.upgrade() {
                            pane.init_step_done(result);
                        }
                    },
                )?;
                *pane.challenge_gate.borrow_mut() = Some(gate);
            }
            phase.set("document script registration");
            for script in scripts {
                let weak = Rc::downgrade(&pane);
                unsafe {
                    webview.AddScriptToExecuteOnDocumentCreated(
                        &HSTRING::from(script),
                        &AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(
                            move |result, _| {
                                if let Some(pane) = weak.upgrade() {
                                    pane.init_step_done(result.map(|_| ()));
                                }
                                Ok(())
                            },
                        )),
                    )?;
                }
            }
            Ok(pane)
        })();
        if let Err(error) = &created {
            crate::diagnostics::write(
                "webview",
                &format!(
                    "Browser pane initialization failed: phase={} view={} pane={} HRESULT 0x{:08x}",
                    phase.get(),
                    spec.view,
                    id,
                    error.code().0 as u32
                ),
            );
        }
        created
    }

    /// One asynchronous initialization step (a document script, the challenge gate) finished; the
    /// queued navigation is released only when every step succeeded.
    fn init_step_done(self: &Rc<Self>, result: Result<()>) {
        if result.is_err() {
            self.pending_navigation.borrow_mut().take();
            let ready = self.scripts_ready.borrow_mut().take();
            if let Some(ready) = ready {
                ready(result);
            }
            self.emit(PaneEvent::Failed);
            let _ = self.close();
            return;
        }
        self.script_pending
            .set(self.script_pending.get().saturating_sub(1));
        if self.script_pending.get() == 0 {
            let ready = self.scripts_ready.borrow_mut().take();
            if let Some(ready) = ready {
                ready(Ok(()));
            }
            let navigation = self.pending_navigation.borrow_mut().take();
            if let Some(url) = navigation
                && self.navigate(&url).is_err()
            {
                self.emit(PaneEvent::Failed);
            }
        }
    }

    pub(crate) fn expect_cancelled_completion(&self, expected: bool) {
        let owed = self.cancelled_completions.get();
        self.cancelled_completions.set(if expected {
            owed.saturating_add(1)
        } else {
            owed.saturating_sub(1)
        });
    }

    /// The gate could not settle a challenged response or read an event: nothing may be shown, so the
    /// pane fails like any broken view.
    pub(crate) fn gate_failed(&self, why: &str) {
        crate::diagnostics::write(
            "webview",
            &format!(
                "Challenge gate failed: view={} pane={} {why}",
                self.view, self.id
            ),
        );
        #[cfg(test)]
        self.gate_log
            .borrow_mut()
            .push(GateEvent::Failed(why.to_owned()));
        self.emit(PaneEvent::Failed);
        let _ = self.close();
    }

    /// The challenged response was cancelled: the previous page is still the live page.
    pub(crate) fn challenge_cancelled(&self, header: String, url: String, generation: u64) {
        #[cfg(test)]
        self.gate_log
            .borrow_mut()
            .push(GateEvent::Cancelled { url: url.clone() });
        if !fp_session::challenge_gate::deliverable(
            generation,
            self.navigation_generation.get(),
            self.parked.get(),
        ) {
            return;
        }
        if let Some(source) = self
            .webview()
            .as_ref()
            .and_then(source_of)
            .filter(|source| source.starts_with("http://") || source.starts_with("https://"))
        {
            self.emit(PaneEvent::SourceChanged(source));
        }
        #[cfg(test)]
        self.gate_log
            .borrow_mut()
            .push(GateEvent::Delivered { url: url.clone() });
        self.emit(PaneEvent::Response { header, url });
    }

    #[cfg(test)]
    pub(crate) fn gate_log(&self) -> Vec<GateEvent> {
        self.gate_log.borrow().clone()
    }

    #[cfg(test)]
    pub(crate) fn diagnostic_state(&self) -> String {
        format!(
            "script_pending={} pending_navigation={} closed={:?} parked={} generation={} main_uri={} navigation={:?}",
            self.script_pending.get(),
            self.pending_navigation.borrow().is_some(),
            self.close_result.get().map(|result| result.is_ok()),
            self.parked.get(),
            self.navigation_generation.get(),
            self.main_uri.borrow().is_some(),
            self.navigation_trace.get()
        )
    }

    #[cfg(test)]
    fn trace_navigation(&self, update: impl FnOnce(&mut NavigationTrace)) {
        let mut trace = self.navigation_trace.get();
        update(&mut trace);
        self.navigation_trace.set(trace);
    }

    #[cfg(test)]
    pub(crate) fn assert_navigation_observed(&self) {
        let trace = self.navigation_trace.get();
        assert!(trace.requests > 0, "{trace:?}");
        assert_eq!(trace.request_hresult, Some(0), "{trace:?}");
        assert!(trace.starts > 0, "{trace:?}");
        assert_eq!(trace.allowed, Some(true), "{trace:?}");
        assert_eq!(trace.starting_hresult, Some(0), "{trace:?}");
    }

    fn emit(&self, event: PaneEvent) {
        if self.parked.get() {
            return;
        }
        let Some(sink) = self.sink.upgrade() else {
            return;
        };
        let Some(me) = self.self_ref.borrow().upgrade() else {
            return;
        };
        sink.pane_event(&me, event);
    }

    fn flush_policy_events(&self) {
        let events = self.policy.borrow_mut().take_events();
        for event in events {
            self.emit(PaneEvent::Policy(event));
        }
    }

    fn register(
        self: &Rc<Self>,
        webview: &ICoreWebView2,
        environment: &ICoreWebView2Environment,
        filter: Filter,
    ) -> Result<()> {
        let mut token = 0;
        unsafe {
            let weak = Rc::downgrade(self);
            webview.add_NavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |sender, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    let Some(pane) = weak.upgrade() else {
                        return guard_navigation(&args, || Ok(false));
                    };
                    #[cfg(test)]
                    pane.trace_navigation(|trace| {
                        trace.starts = trace.starts.saturating_add(1);
                        trace.allowed = None;
                        trace.starting_hresult = None;
                    });
                    let result = guard_navigation(&args, || {
                        let allowed = pane.on_navigation_starting(sender, &args)?;
                        #[cfg(test)]
                        pane.trace_navigation(|trace| trace.allowed = Some(allowed));
                        Ok(allowed)
                    });
                    #[cfg(test)]
                    pane.trace_navigation(|trace| {
                        trace.starting_hresult = Some(result.as_ref().err().map_or(0, |e| e.code().0));
                    });
                    if let Err(error) = &result {
                        crate::diagnostics::write(
                            "webview",
                            &format!(
                                "Browser navigation-start handler failed: view={} pane={} HRESULT 0x{:08x}",
                                pane.view, pane.id, error.code().0 as u32
                            ),
                        );
                    }
                    result
                })),
                &mut token,
            )?;
            let weak = Rc::downgrade(self);
            webview.add_FrameNavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |sender, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    guard_navigation(&args, || {
                        let Some(pane) = weak.upgrade() else {
                            return Ok(false);
                        };
                        if pane.parked.get() {
                            return Ok(false);
                        }
                        let info = pane.nav_info(sender.as_ref(), &args, false)?;
                        Ok(pane.policy.borrow_mut().frame_navigation(&info))
                    })
                })),
                &mut token,
            )?;
            let weak = Rc::downgrade(self);
            webview.add_NewWindowRequested(
                &NewWindowRequestedEventHandler::create(Box::new(move |sender, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    args.SetHandled(true)?;
                    let Some(pane) = weak.upgrade() else {
                        return Ok(());
                    };
                    if pane.parked.get() {
                        return Ok(());
                    }
                    let mut uri = PWSTR::null();
                    args.Uri(&mut uri)?;
                    let uri = take_pwstr(uri);
                    let mut user = BOOL(0);
                    args.IsUserInitiated(&mut user)?;
                    let source = args
                        .cast::<ICoreWebView2NewWindowRequestedEventArgs3>()
                        .and_then(|args| args.OriginalSourceFrameInfo())
                        .ok()
                        .and_then(|frame| {
                            let mut source = PWSTR::null();
                            frame.Source(&mut source).ok()?;
                            Some(take_pwstr(source))
                        });
                    let _ = sender;
                    let verdict = pane.policy.borrow_mut().new_window(
                        &uri,
                        user.as_bool(),
                        source.as_deref(),
                    );
                    match verdict {
                        PopupVerdict::ApplicationChild { view } => {
                            match crate::popup::PendingPopup::new(&pane, args.clone()) {
                                Ok(request) => {
                                    pane.emit(PaneEvent::ApplicationPopup { view, request })
                                }
                                Err(_) => pane.emit(PaneEvent::ApplicationPopupFailed { view }),
                            }
                        }
                        verdict => pane.emit(PaneEvent::Popup(verdict)),
                    }
                    pane.flush_policy_events();
                    Ok(())
                })),
                &mut token,
            )?;
            webview.add_PermissionRequested(
                &PermissionRequestedEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            let weak = Rc::downgrade(self);
            webview.cast::<ICoreWebView2_4>()?.add_DownloadStarting(
                &DownloadStartingEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    args.SetCancel(true)?;
                    args.SetHandled(true)?;
                    let Some(pane) = weak
                        .upgrade()
                        .filter(|pane| !pane.parked.get() && pane.webview().is_some())
                    else {
                        return Ok(());
                    };
                    let operation = args.DownloadOperation()?;
                    let mut uri = PWSTR::null();
                    operation.Uri(&mut uri)?;
                    let uri = take_pwstr(uri);
                    let mut total = -1;
                    operation.TotalBytesToReceive(&mut total)?;
                    let mut suggested = PWSTR::null();
                    args.ResultFilePath(&mut suggested)?;
                    let suggested = take_pwstr(suggested);
                    let name = std::path::Path::new(&suggested)
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or_default();
                    let decision = pane.policy.borrow_mut().download(&uri, name, total);
                    let fp_app::api::DownloadDecision::Save { folder, name } = decision else {
                        pane.emit(PaneEvent::Download { allowed: false });
                        return Ok(());
                    };
                    let Some(reservation) = crate::download_file::reserve(&folder, &name) else {
                        return Ok(());
                    };
                    args.SetResultFilePath(&HSTRING::from(folder.join(&name).as_os_str()))?;
                    let mut token = 0;
                    operation.add_BytesReceivedChanged(
                        &BytesReceivedChangedEventHandler::create(Box::new(|sender, _| {
                            if let Some(operation) = sender {
                                let mut bytes = 0;
                                if operation.BytesReceived(&mut bytes).is_err()
                                    || !(0..=fp_modes::download::MAX_BYTES).contains(&bytes)
                                {
                                    let _ = operation.Cancel();
                                }
                            }
                            Ok(())
                        })),
                        &mut token,
                    )?;
                    let weak = Rc::downgrade(&pane);
                    let completed = Cell::new(false);
                    let reservation = RefCell::new(Some(reservation));
                    operation.add_StateChanged(
                        &StateChangedEventHandler::create(Box::new(move |sender, _| {
                            let Some(operation) = sender else {
                                return Ok(());
                            };
                            let mut state = COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS;
                            operation.State(&mut state)?;
                            if state != COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS
                                && !completed.replace(true)
                            {
                                if let Some(reservation) = reservation.borrow_mut().take() {
                                    reservation
                                        .finish(state == COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED);
                                }
                                if let Some(pane) = weak.upgrade() {
                                    pane.policy.borrow_mut().download_finished(
                                        pane.id as u64,
                                        state == COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED,
                                    );
                                }
                            }
                            Ok(())
                        })),
                        &mut token,
                    )?;
                    args.SetCancel(false)?;
                    pane.emit(PaneEvent::Download { allowed: true });
                    Ok(())
                })),
                &mut token,
            )?;
            webview
                .cast::<ICoreWebView2_18>()?
                .add_LaunchingExternalUriScheme(
                    &LaunchingExternalUriSchemeEventHandler::create(Box::new(|_, args| {
                        if let Some(args) = args {
                            args.SetCancel(true)?;
                        }
                        Ok(())
                    })),
                    &mut token,
                )?;
            if filter != Filter::None {
                let context = if filter == Filter::All {
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL
                } else {
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT
                };
                let blocked = environment.CreateWebResourceResponse(
                    None,
                    403,
                    w!("Blocked"),
                    w!("Content-Length: 0\r\n"),
                )?;
                webview.AddWebResourceRequestedFilter(w!("*"), context)?;
                let weak = Rc::downgrade(self);
                webview.add_WebResourceRequested(
                    &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                        let Some(args) = args else {
                            return Ok(());
                        };
                        guard_resource(&args, &blocked, || {
                            let Some(pane) = weak.upgrade() else {
                                return Ok(false);
                            };
                            if pane.parked.get() {
                                return Ok(false);
                            }
                            let request = args.Request()?;
                            let mut uri = PWSTR::null();
                            request.Uri(&mut uri)?;
                            let uri = take_pwstr(uri);
                            let mut method = PWSTR::null();
                            request.Method(&mut method)?;
                            let method = take_pwstr(method);
                            let mut context = COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL;
                            args.ResourceContext(&mut context)?;
                            let document = context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT;
                            Ok(filter != Filter::All
                                || pane
                                    .policy
                                    .borrow_mut()
                                    .resource(&uri, document, Some(&method)))
                        })
                    })),
                    &mut token,
                )?;
            }
            let weak = Rc::downgrade(self);
            webview
                .cast::<ICoreWebView2_5>()?
                .add_ClientCertificateRequested(
                    &ClientCertificateRequestedEventHandler::create(Box::new(move |_, args| {
                        let Some(args) = args else {
                            return Ok(());
                        };
                        guard_client_certificate(&args, || {
                            let Some(pane) = weak.upgrade().filter(|pane| !pane.parked.get())
                            else {
                                return Ok(None);
                            };
                            let Some(sink) = pane.sink.upgrade() else {
                                return Ok(None);
                            };
                            let mut host = PWSTR::null();
                            args.Host(&mut host)?;
                            let host = take_pwstr(host);
                            let mut port = 0;
                            args.Port(&mut port)?;
                            let mut proxy = BOOL(1);
                            args.IsProxy(&mut proxy)?;
                            let Some(own) =
                                sink.client_certificate(&pane, &host, port, proxy.as_bool())
                            else {
                                return Ok(None);
                            };
                            let fingerprint =
                                fp_windows::native_identity::device_fingerprint(&own).ok();
                            let profile = fp_core::native_profile::NativeProfile::bundled().ok();
                            let mut renewed = None;
                            let candidates = args.MutuallyTrustedCertificates()?;
                            let mut count = 0;
                            candidates.Count(&mut count)?;
                            if count > 256 {
                                return Ok(None);
                            }
                            for index in 0..count {
                                let candidate = candidates.GetValueAtIndex(index)?;
                                let mut pem = PWSTR::null();
                                candidate.ToPemEncoding(&mut pem)?;
                                if let Some(der) =
                                    crate::browser_events::certificate_der(&take_pwstr(pem))
                                {
                                    if der == own {
                                        return Ok(Some(candidate));
                                    }
                                    if renewed.is_none()
                                        && fingerprint.is_some()
                                        && fp_windows::native_identity::device_fingerprint(&der)
                                            .ok()
                                            == fingerprint
                                        && profile.as_ref().is_some_and(|profile| {
                                            fp_windows::tls::verify_native_certificate(
                                                profile, &der, false,
                                            )
                                            .is_ok()
                                        })
                                    {
                                        renewed = Some(candidate);
                                    }
                                }
                            }
                            Ok(renewed)
                        })
                    })),
                    &mut token,
                )?;
            let weak = Rc::downgrade(self);
            webview.cast::<ICoreWebView2_14>()?.add_ServerCertificateErrorDetected(
                &ServerCertificateErrorDetectedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()); };
                    args.SetAction(COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_CANCEL)?;
                    let Some(pane) = weak.upgrade().filter(|pane| !pane.parked.get()) else { return Ok(()); };
                    let mut uri = PWSTR::null();
                    args.RequestUri(&mut uri)?;
                    let uri = take_pwstr(uri);
                    let mut status = COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN;
                    args.ErrorStatus(&mut status)?;
                    let certificate = args.ServerCertificate()?;
                    let mut pem = PWSTR::null();
                    certificate.ToPemEncoding(&mut pem)?;
                    let Some(leaf) = crate::browser_events::certificate_der(&take_pwstr(pem)) else { return Ok(()); };
                    let chain = certificate.PemEncodedIssuerCertificateChain()?;
                    let mut count = 0;
                    chain.Count(&mut count)?;
                    if count as usize >= fp_core::transport_policy::MAX_CHAIN_CERTIFICATES { return Ok(()); }
                    let mut issuers = Vec::with_capacity(count as usize);
                    for index in 0..count {
                        let mut pem = PWSTR::null();
                        chain.GetValueAtIndex(index, &mut pem)?;
                        let Some(der) = crate::browser_events::certificate_der(&take_pwstr(pem)) else { return Ok(()); };
                        issuers.push(der);
                    }
                    let action = pane.policy.borrow_mut().certificate_error(
                        &uri, &leaf, &issuers,
                        status == COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_COMMON_NAME_IS_INCORRECT,
                    );
                    args.SetAction(match action {
                        fp_app::api::CertificateAction::Cancel => COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_CANCEL,
                        fp_app::api::CertificateAction::Default => COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_DEFAULT,
                        fp_app::api::CertificateAction::Allow => COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_ALWAYS_ALLOW,
                    })?;
                    Ok(())
                })),
                &mut token,
            )?;
            let weak = Rc::downgrade(self);
            webview.add_ContentLoading(
                &ContentLoadingEventHandler::create(Box::new(move |sender, _| {
                    if let (Some(pane), Some(sender)) = (weak.upgrade(), sender)
                        && let Some(url) = source_of(&sender)
                    {
                        if pane.parked.get() {
                            return Ok(());
                        }
                        if let Ok(parsed) = url::Url::parse(&url)
                            && matches!(parsed.scheme(), "http" | "https")
                        {
                            pane.origins
                                .borrow_mut()
                                .insert(parsed.origin().ascii_serialization());
                        }
                        let script = {
                            let mut policy = pane.policy.borrow_mut();
                            policy.committed(&url, 0);
                            policy.committed_script(&url)
                        };
                        if let Some(script) = script {
                            pane.execute_script(&script);
                        }
                        pane.emit(PaneEvent::Committed { url });
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            let weak = Rc::downgrade(self);
            webview.cast::<ICoreWebView2_2>()?.add_DOMContentLoaded(
                &DOMContentLoadedEventHandler::create(Box::new(move |_, _| {
                    if let Some(pane) = weak.upgrade() {
                        pane.emit(PaneEvent::DomLoaded);
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            let weak = Rc::downgrade(self);
            webview.add_SourceChanged(
                &SourceChangedEventHandler::create(Box::new(move |sender, _| {
                    if let (Some(pane), Some(sender)) = (weak.upgrade(), sender)
                        && let Some(url) = source_of(&sender)
                    {
                        pane.emit(PaneEvent::SourceChanged(url));
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            let weak = Rc::downgrade(self);
            webview.add_DocumentTitleChanged(
                &DocumentTitleChangedEventHandler::create(Box::new(move |sender, _| {
                    if let (Some(pane), Some(sender)) = (weak.upgrade(), sender) {
                        let mut title = PWSTR::null();
                        sender.DocumentTitle(&mut title)?;
                        pane.emit(PaneEvent::TitleChanged(take_pwstr(title)));
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            let weak = Rc::downgrade(self);
            webview
                .cast::<ICoreWebView2_2>()?
                .add_WebResourceResponseReceived(
                    &WebResourceResponseReceivedEventHandler::create(Box::new(move |_, args| {
                        let (Some(pane), Some(args)) = (weak.upgrade(), args) else {
                            return Ok(());
                        };
                        if pane.gated {
                            // The Fetch gate is the only source of challenged responses here.
                            return Ok(());
                        }
                        let request = args.Request()?;
                        let mut uri = PWSTR::null();
                        request.Uri(&mut uri)?;
                        let uri = take_pwstr(uri);
                        let main = pane.main_uri.borrow().clone();
                        let Some(main) = main else {
                            return Ok(());
                        };
                        if strip_fragment(&uri) != strip_fragment(&main) {
                            return Ok(());
                        }
                        let response = args.Response()?;
                        let headers = response.Headers()?;
                        let mut value = PWSTR::null();
                        if headers.GetHeader(w!("X-FairPlay-Exam"), &mut value).is_ok() {
                            let value = take_pwstr(value);
                            if !value.is_empty() {
                                pane.emit(PaneEvent::Response {
                                    header: value,
                                    url: uri,
                                });
                            }
                        }
                        Ok(())
                    })),
                    &mut token,
                )?;
            let weak = Rc::downgrade(self);
            webview.add_NavigationCompleted(
                &NavigationCompletedEventHandler::create(Box::new(move |sender, args| {
                    let (Some(pane), Some(args), Some(sender)) = (weak.upgrade(), args, sender)
                    else {
                        return Ok(());
                    };
                    let mut id = 0;
                    args.NavigationId(&mut id)?;
                    if pane.blank_id.get() == id && id != 0 {
                        pane.blank_id.set(0);
                        return Ok(());
                    }
                    if pane.parked.get() {
                        return Ok(());
                    }
                    let mut success = BOOL(0);
                    args.IsSuccess(&mut success)?;
                    if !success.as_bool() && pane.cancelled_completions.get() > 0 {
                        // The gate cancelled this navigation on purpose: the previous page stays,
                        // with no error page and no failure for the policy.
                        pane.expect_cancelled_completion(false);
                        return Ok(());
                    }
                    let url = source_of(&sender).unwrap_or_default();
                    let mut title = PWSTR::null();
                    let title = if sender.DocumentTitle(&mut title).is_ok() {
                        take_pwstr(title)
                    } else {
                        String::new()
                    };
                    let mut status = 0;
                    let http_status = args
                        .cast::<ICoreWebView2NavigationCompletedEventArgs2>()
                        .ok()
                        .and_then(|args| args.HttpStatusCode(&mut status).ok())
                        .and_then(|()| u16::try_from(status).ok())
                        .filter(|status| *status >= 100);
                    let mut error = COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN;
                    if !success.as_bool() || cfg!(test) {
                        let _ = args.WebErrorStatus(&mut error);
                    }
                    #[cfg(test)]
                    pane.trace_navigation(|trace| {
                        trace.completions = trace.completions.saturating_add(1);
                        trace.completed = Some((success.as_bool(), error.0));
                    });
                    if !success.as_bool() {
                        let (connection, cancelled, tls) = navigation_failure(error);
                        pane.policy
                            .borrow_mut()
                            .navigation_failure(&url, id, connection, cancelled, tls);
                    }
                    pane.policy.borrow_mut().navigation_result(
                        &url,
                        id,
                        success.as_bool(),
                        http_status,
                    );
                    pane.emit(PaneEvent::Completed {
                        url,
                        title,
                        success: success.as_bool(),
                    });
                    pane.flush_policy_events();
                    Ok(())
                })),
                &mut token,
            )?;
            let weak = Rc::downgrade(self);
            webview.add_WebMessageReceived(
                &WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
                    let (Some(pane), Some(args)) = (weak.upgrade(), args) else {
                        return Ok(());
                    };
                    let mut source = PWSTR::null();
                    args.Source(&mut source)?;
                    let source = take_pwstr(source);
                    let mut message = PWSTR::null();
                    args.WebMessageAsJson(&mut message)?;
                    if let Some(json) = crate::browser_events::bridge_message(&take_pwstr(message))
                    {
                        pane.emit(PaneEvent::Message { source, json });
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            let weak = Rc::downgrade(self);
            webview.add_WindowCloseRequested(
                &WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
                    if let Some(pane) = weak.upgrade() {
                        pane.emit(PaneEvent::CloseRequested);
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            let weak = Rc::downgrade(self);
            webview.add_ProcessFailed(
                &ProcessFailedEventHandler::create(Box::new(move |_, args| {
                    let (Some(pane), Some(args)) = (weak.upgrade(), args) else {
                        return Ok(());
                    };
                    let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND_UNKNOWN_PROCESS_EXITED;
                    args.ProcessFailedKind(&mut kind)?;
                    pane.process_failed(kind);
                    Ok(())
                })),
                &mut token,
            )?;
        }
        Ok(())
    }

    fn process_failed(&self, kind: COREWEBVIEW2_PROCESS_FAILED_KIND) {
        if recoverable_process_exit(kind) {
            if self.parked.get() {
                self.parked_process_exited.set(true);
            }
            self.emit(PaneEvent::ProcessExited);
        }
    }

    fn nav_info(
        &self,
        sender: Option<&ICoreWebView2>,
        args: &ICoreWebView2NavigationStartingEventArgs,
        main_frame: bool,
    ) -> Result<NavInfo> {
        unsafe {
            let mut uri = PWSTR::null();
            args.Uri(&mut uri)?;
            let url = take_pwstr(uri);
            let mut id = 0;
            args.NavigationId(&mut id)?;
            let mut redirected = BOOL(0);
            args.IsRedirected(&mut redirected)?;
            let mut user = BOOL(0);
            args.IsUserInitiated(&mut user)?;
            let mut kind = NavKind::NewDocument;
            if let Ok(args3) = args.cast::<ICoreWebView2NavigationStartingEventArgs3>() {
                let mut k = COREWEBVIEW2_NAVIGATION_KIND_NEW_DOCUMENT;
                if args3.NavigationKind(&mut k).is_ok() {
                    kind = if k == COREWEBVIEW2_NAVIGATION_KIND_RELOAD {
                        NavKind::Reload
                    } else if k == COREWEBVIEW2_NAVIGATION_KIND_BACK_OR_FORWARD {
                        NavKind::BackOrForward
                    } else {
                        NavKind::NewDocument
                    };
                }
            }
            if main_frame && self.pending_kind.get() != NavKind::NewDocument {
                kind = self.pending_kind.replace(NavKind::NewDocument);
            }
            let mut names = Vec::new();
            if let Ok(headers) = args.RequestHeaders() {
                for name in ["Origin", "Content-Type"] {
                    let mut found = BOOL(0);
                    if headers.Contains(&HSTRING::from(name), &mut found).is_ok() && found.as_bool()
                    {
                        names.push(name);
                    }
                }
            }
            let method = Some(crate::browser_events::navigation_method(names).to_owned());
            Ok(NavInfo {
                url,
                main_frame,
                id,
                redirected: redirected.as_bool(),
                user_initiated: user.as_bool(),
                method,
                kind,
                source: sender.and_then(source_of),
            })
        }
    }

    fn on_navigation_starting(
        &self,
        sender: Option<ICoreWebView2>,
        args: &ICoreWebView2NavigationStartingEventArgs,
    ) -> Result<bool> {
        let info = self.nav_info(sender.as_ref(), args, true)?;
        if fp_core::app_assets::is_asset_url(&info.url) {
            return Ok(false);
        }
        if self.blank_pending.get() && info.url == "about:blank" {
            self.blank_pending.set(false);
            self.blank_id.set(info.id);
            return Ok(true);
        }
        if self.parked.get() {
            return Ok(false);
        }
        let verdict = self.policy.borrow_mut().navigation(&info);
        let allowed = verdict.is_allow();
        if allowed {
            let generation = self
                .navigation_generation
                .get()
                .checked_add(1)
                .ok_or_else(|| Error::from(E_FAIL))?;
            self.navigation_generation.set(generation);
            self.cancelled_completions.set(0);
            *self.main_uri.borrow_mut() = Some(info.url.clone());
            self.emit(PaneEvent::NavigationStarted { url: info.url });
        } else {
            self.emit(PaneEvent::Verdict(verdict));
        }
        self.flush_policy_events();
        Ok(allowed)
    }

    // ---------------------------------------------------------------- commands

    pub(crate) fn generation(&self) -> u64 {
        self.navigation_generation.get()
    }

    pub(crate) fn core(&self) -> Option<ICoreWebView2> {
        self.webview()
    }

    pub(crate) fn when_scripts_ready(&self, ready: ReadyCallback) {
        if self.webview().is_none() {
            ready(Err(Error::from(E_POINTER)));
        } else if self.script_pending.get() == 0 {
            ready(Ok(()));
        } else {
            *self.scripts_ready.borrow_mut() = Some(ready);
        }
    }

    fn webview(&self) -> Option<ICoreWebView2> {
        self.webview.borrow().clone()
    }

    pub(crate) fn native_session(
        self: &Rc<Self>,
        app_view: u32,
        request: crate::native_browser::Request,
        host: std::sync::Arc<fp_app::host::Host>,
    ) {
        let fail = |request: crate::native_browser::Request| {
            request.complete(Err(fp_app::ports::NetFailure::Cancelled))
        };
        let Some(webview) = self.webview().filter(|_| {
            !self.parked.get() && request.live() && host.native_browser_main() == Some(app_view)
        }) else {
            fail(request);
            return;
        };
        let generation = self.navigation_generation.get();
        let weak = Rc::downgrade(self);
        let target = request.target.clone();
        let pending = Rc::new(RefCell::new(Some(request)));
        let callback_pending = pending.clone();
        let result = unsafe {
            webview
                .cast::<ICoreWebView2_2>()
                .and_then(|webview| webview.CookieManager())
                .and_then(|manager| {
                    manager.GetCookies(
                        &HSTRING::from(target),
                        &GetCookiesCompletedHandler::create(Box::new(move |status, cookies| {
                            let Some(request) = callback_pending.borrow_mut().take() else {
                                return Ok(());
                            };
                            let allowed = weak.upgrade().is_some_and(|pane| {
                                !pane.parked.get()
                                    && pane.webview().is_some()
                                    && pane.navigation_generation.get() == generation
                                    && host.native_browser_main() == Some(app_view)
                            });
                            let result = if allowed && request.live() {
                                status
                                    .and_then(|()| cookies.ok_or_else(|| Error::from(E_FAIL)))
                                    .and_then(|list| crate::native_browser::cookies(&list))
                                    .map_err(|_| fp_app::ports::NetFailure::Refused)
                            } else {
                                Err(fp_app::ports::NetFailure::Cancelled)
                            };
                            request.complete(result);
                            Ok(())
                        })),
                    )
                })
        };
        if result.is_err()
            && let Some(request) = pending.borrow_mut().take()
        {
            fail(request);
        }
    }

    #[cfg(test)]
    pub(crate) fn security_settings_match(&self) -> Result<bool> {
        let webview = self.webview().ok_or_else(|| Error::from(E_POINTER))?;
        unsafe {
            let settings = webview.Settings()?;
            let mut devtools = BOOL(1);
            let mut zoom = BOOL(1);
            let mut shortcuts = BOOL(1);
            let mut autofill = BOOL(1);
            let mut passwords = BOOL(1);
            let mut swipe = BOOL(1);
            let mut pdf = COREWEBVIEW2_PDF_TOOLBAR_ITEMS_NONE;
            settings.AreDevToolsEnabled(&mut devtools)?;
            settings.IsZoomControlEnabled(&mut zoom)?;
            let settings7 = settings.cast::<ICoreWebView2Settings7>()?;
            settings7.AreBrowserAcceleratorKeysEnabled(&mut shortcuts)?;
            settings7.IsGeneralAutofillEnabled(&mut autofill)?;
            settings7.IsPasswordAutosaveEnabled(&mut passwords)?;
            settings7.IsSwipeNavigationEnabled(&mut swipe)?;
            settings7.HiddenPdfToolbarItems(&mut pdf)?;
            let mut agent = PWSTR::null();
            settings7.UserAgent(&mut agent)?;
            let agent = take_pwstr(agent);
            Ok(!devtools.as_bool()
                && !zoom.as_bool()
                && !shortcuts.as_bool()
                && !autofill.as_bool()
                && !passwords.as_bool()
                && !swipe.as_bool()
                && pdf
                    == (COREWEBVIEW2_PDF_TOOLBAR_ITEMS_PRINT
                        | COREWEBVIEW2_PDF_TOOLBAR_ITEMS_SAVE
                        | COREWEBVIEW2_PDF_TOOLBAR_ITEMS_SAVE_AS)
                && agent.ends_with(&format!(
                    " FairPlay/{} FairPlay-Windows",
                    fp_app::config::APP_VERSION
                )))
        }
    }

    pub fn navigate(&self, url: &str) -> Result<()> {
        let webview = self.webview().ok_or_else(|| Error::from(E_POINTER))?;
        if self.script_pending.get() != 0 {
            *self.pending_navigation.borrow_mut() = Some(url.into());
            return Ok(());
        }
        #[cfg(test)]
        self.trace_navigation(|trace| {
            trace.requests = trace.requests.saturating_add(1);
            trace.request_hresult = None;
        });
        let result = unsafe { webview.Navigate(&HSTRING::from(url)) };
        #[cfg(test)]
        self.trace_navigation(|trace| {
            trace.request_hresult = Some(result.as_ref().err().map_or(0, |e| e.code().0));
        });
        result
    }

    pub fn navigate_to_string(&self, html: &str) -> Result<()> {
        let webview = self.webview().ok_or_else(|| Error::from(E_POINTER))?;
        unsafe { webview.NavigateToString(&HSTRING::from(html)) }
    }

    pub fn stop(&self) {
        if let Some(webview) = self.webview() {
            unsafe {
                let _ = webview.Stop();
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn data_cleared(&self) -> bool {
        self.data_cleared.get()
    }

    pub(crate) fn profile_name(&self) -> &str {
        &self.profile_name
    }

    #[cfg(test)]
    pub(crate) fn profile(&self) -> ICoreWebView2Profile {
        self.profile.clone()
    }

    pub(crate) fn mark_data_cleared(&self, ok: bool) {
        self.data_cleared.set(ok);
    }

    pub(crate) fn clear_other_cookies(
        self: &Rc<Self>,
        app_view: u32,
        request: u64,
        keep_host: String,
        host: std::sync::Arc<fp_app::host::Host>,
        done: Box<dyn FnOnce(bool)>,
    ) {
        let Some(webview) = self.webview().filter(|_| {
            !self.parked.get()
                && host.with_other_cookie_cleanup(app_view, request, &keep_host, || true)
        }) else {
            done(false);
            return;
        };
        let completed = Rc::new(RefCell::new(Some(done)));
        let returned = completed.clone();
        let weak = Rc::downgrade(self);
        let result = unsafe {
            webview
                .cast::<ICoreWebView2_2>()
                .and_then(|webview| webview.CookieManager())
                .and_then(|manager| {
                    let deleting = manager.clone();
                    manager.GetCookies(
                        w!(""),
                        &GetCookiesCompletedHandler::create(Box::new(move |status, list| {
                            let Some(done) = returned.borrow_mut().take() else {
                                return Ok(());
                            };
                            let candidates = status
                                .and_then(|()| list.ok_or_else(|| Error::from(E_FAIL)))
                                .and_then(|list| other_cookies(&list, &keep_host));
                            let ok = weak
                                .upgrade()
                                .filter(|pane| !pane.parked.get() && pane.webview().is_some())
                                .is_some_and(|_| {
                                    let Ok(candidates) = candidates else {
                                        return false;
                                    };
                                    host.with_other_cookie_cleanup(
                                        app_view,
                                        request,
                                        &keep_host,
                                        || {
                                            candidates
                                                .iter()
                                                .all(|cookie| deleting.DeleteCookie(cookie).is_ok())
                                        },
                                    )
                                });
                            done(ok);
                            Ok(())
                        })),
                    )
                })
        };
        if result.is_err()
            && let Some(done) = completed.borrow_mut().take()
        {
            done(false);
        }
    }

    pub fn clear_site_data(&self, keep_hosts: &[String]) {
        let Some(webview) = self.webview() else {
            return;
        };
        for origin in self.origins.borrow().iter() {
            if url::Url::parse(origin)
                .ok()
                .and_then(|url| url.host_str().map(str::to_owned))
                .is_some_and(|host| {
                    keep_hosts
                        .iter()
                        .any(|keep| keep.eq_ignore_ascii_case(&host))
                })
            {
                continue;
            }
            let params = serde_json::json!({"origin": origin, "storageTypes": "all"}).to_string();
            unsafe {
                let _ = webview.CallDevToolsProtocolMethod(
                    w!("Storage.clearDataForOrigin"),
                    &HSTRING::from(params),
                    &CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|result, _| {
                        if result.is_err() {
                            eprintln!("Browser site data cleanup failed.");
                        }
                        Ok(())
                    })),
                );
            }
        }
    }

    pub fn reload(&self) {
        self.pending_kind.set(NavKind::Reload);
        if let Some(webview) = self.webview() {
            unsafe {
                let _ = webview.Reload();
            }
        }
    }

    pub fn go_back(&self) {
        self.pending_kind.set(NavKind::BackOrForward);
        if let Some(webview) = self.webview() {
            unsafe {
                let _ = webview.GoBack();
            }
        }
    }

    pub fn go_forward(&self) {
        self.pending_kind.set(NavKind::BackOrForward);
        if let Some(webview) = self.webview() {
            unsafe {
                let _ = webview.GoForward();
            }
        }
    }

    pub fn can_go_back(&self) -> bool {
        let mut value = BOOL(0);
        self.webview()
            .is_some_and(|w| unsafe { w.CanGoBack(&mut value).is_ok() && value.as_bool() })
    }

    pub fn can_go_forward(&self) -> bool {
        let mut value = BOOL(0);
        self.webview()
            .is_some_and(|w| unsafe { w.CanGoForward(&mut value).is_ok() && value.as_bool() })
    }

    pub fn has_page(&self) -> bool {
        self.source()
            .is_some_and(|s| !s.is_empty() && s != "about:blank")
    }

    pub fn source(&self) -> Option<String> {
        self.webview().and_then(|w| source_of(&w))
    }

    pub fn execute_script(&self, script: &str) {
        if let Some(webview) = self.webview() {
            unsafe {
                let _ = webview.ExecuteScript(
                    &HSTRING::from(script),
                    &ExecuteScriptCompletedHandler::create(Box::new(|_, _| Ok(()))),
                );
            }
        }
    }

    /// Runs a script and hands its JSON result to `done`.
    pub(crate) fn read_script(
        &self,
        script: &str,
        done: Box<dyn FnOnce(String, std::result::Result<String, String>)>,
    ) {
        let Some(webview) = self.webview().filter(|_| !self.parked.get()) else {
            done(String::new(), Err("page unavailable".into()));
            return;
        };
        let source = self.source().unwrap_or_default();
        let generation = self.generation();
        let weak = self.self_ref.borrow().clone();
        let callback = Rc::new(RefCell::new(Some(done)));
        let completion = callback.clone();
        let expected = source.clone();
        let result = unsafe {
            webview.ExecuteScript(
                &HSTRING::from(script),
                &ExecuteScriptCompletedHandler::create(Box::new(move |status, result| {
                    let Some(done) = completion.borrow_mut().take() else {
                        return Ok(());
                    };
                    let valid = weak.upgrade().is_some_and(|pane| {
                        !pane.parked.get()
                            && pane.core().is_some()
                            && pane.generation() == generation
                            && pane.source().as_deref() == Some(expected.as_str())
                    });
                    let result =
                        if valid && status.is_ok() && result.len() <= fp_core::draft::MAX_PLAIN {
                            Ok(result)
                        } else {
                            Err("page changed or script failed".into())
                        };
                    done(expected, result);
                    Ok(())
                })),
            )
        };
        if result.is_err()
            && let Some(done) = callback.borrow_mut().take()
        {
            done(source, Err("script unavailable".into()));
        }
    }

    pub fn eval(&self, script: &str, done: Box<dyn FnOnce(String)>) {
        if let Some(webview) = self.webview() {
            unsafe {
                let _ = webview.ExecuteScript(
                    &HSTRING::from(script),
                    &ExecuteScriptCompletedHandler::create(Box::new(move |_, result| {
                        done(result);
                        Ok(())
                    })),
                );
            }
        }
    }

    pub fn set_bounds(&self, rect: RECT) {
        if let Some(controller) = self.controller.borrow().as_ref() {
            unsafe {
                let _ = controller.SetBounds(rect);
            }
        }
    }

    pub fn set_visible(&self, visible: bool) {
        if let Some(controller) = self.controller.borrow().as_ref() {
            unsafe {
                let _ = controller.SetIsVisible(visible);
            }
        }
    }

    pub fn focus(&self) {
        if let Some(controller) = self.controller.borrow().as_ref() {
            unsafe {
                let _ = controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
            }
        }
    }

    /// Home: the page stops, a blank page shows, the sound is off and the pane is hidden; it stays warm for reuse.
    /// Clears the personal data of this pane's profile (everything except the HTTP disk cache,
    /// see `fp_session::connect_profile`). `done(true)` only when WebView2 accepted the request and
    /// acknowledged it; a synchronous failure calls `done(false)` before this returns, never from
    /// inside a COM callback.
    pub(crate) fn clear_personal_data(&self, done: Box<dyn FnOnce(bool)>) {
        let started = self
            .webview()
            .ok_or_else(|| Error::from(E_POINTER))
            .and_then(|webview| unsafe {
                webview
                    .cast::<ICoreWebView2_13>()?
                    .Profile()?
                    .cast::<ICoreWebView2Profile2>()
            });
        let profile = match started {
            Ok(started) => started,
            Err(error) => {
                crate::diagnostics::write(
                    "webview",
                    &format!(
                        "connect profile clear unavailable: HRESULT 0x{:08x}",
                        error.code().0 as u32
                    ),
                );
                done(false);
                return;
            }
        };
        let slot = Rc::new(RefCell::new(Some(done)));
        let callback = slot.clone();
        let asked = std::time::Instant::now();
        crate::diagnostics::write("webview", "connect profile clear requested");
        let requested = unsafe {
            profile.ClearBrowsingData(
                COREWEBVIEW2_BROWSING_DATA_KINDS(fp_session::connect_profile::PERSONAL_DATA as i32),
                &ClearBrowsingDataCompletedHandler::create(Box::new(move |result| {
                    if let Some(done) = callback.borrow_mut().take() {
                        crate::diagnostics::write(
                            "webview",
                            &format!(
                                "connect profile clear answered after {} ms (ok={})",
                                asked.elapsed().as_millis(),
                                result.is_ok()
                            ),
                        );
                        if let Err(error) = &result {
                            crate::diagnostics::write(
                                "webview",
                                &format!(
                                    "connect profile clear failed: HRESULT 0x{:08x}",
                                    error.code().0 as u32
                                ),
                            );
                        }
                        done(result.is_ok());
                    }
                    Ok(())
                })),
            )
        };
        if let Err(error) = requested {
            crate::diagnostics::write(
                "webview",
                &format!(
                    "connect profile clear could not start: HRESULT 0x{:08x}",
                    error.code().0 as u32
                ),
            );
            if let Some(done) = slot.borrow_mut().take() {
                done(false);
            }
        }
    }

    pub fn park(&self) -> Result<()> {
        self.park_resuming(false)
    }

    /// Parks the pane. With `resume`, the http(s) page it shows is remembered and shown again on
    /// unpark (the unlocked browser while an exam lock is up). A cancelled challenged navigation never
    /// changed the document, so the remembered page is never the challenged one.
    pub fn park_resuming(&self, resume: bool) -> Result<()> {
        let (controller, webview) = self.pair()?;
        if !self.parked.get() {
            *self.resume_url.borrow_mut() = if resume {
                source_of(&webview)
                    .filter(|url| url.starts_with("http://") || url.starts_with("https://"))
            } else {
                None
            };
        }
        let generation = self
            .navigation_generation
            .get()
            .checked_add(1)
            .ok_or_else(|| Error::from(E_FAIL))?;
        self.navigation_generation.set(generation);
        self.parked.set(true);
        self.blank_pending.set(true);
        self.pending_navigation.borrow_mut().take();
        *self.main_uri.borrow_mut() = None;
        crate::parking::native::park(&controller, &webview)
    }

    pub fn unpark(&self) -> Result<()> {
        if self.parked_process_exited.get() {
            return Err(E_FAIL.into());
        }
        let (controller, webview) = self.pair()?;
        crate::parking::native::resume(&controller, &webview)?;
        self.parked.set(false);
        let resume = self.resume_url.borrow_mut().take();
        if let Some(url) = resume {
            if self.blank_pending.get() || self.blank_id.get() != 0 {
                // The blank page is still loading: a plain navigation is the only safe way back.
                self.navigate(&url)?;
            } else {
                // Replace the blank entry so the return adds no history entry.
                let script = format!("location.replace({})", serde_json::Value::String(url));
                self.eval(&script, Box::new(|_| {}));
            }
        }
        Ok(())
    }

    fn pair(&self) -> Result<(ICoreWebView2Controller, ICoreWebView2)> {
        let controller = self
            .controller
            .borrow()
            .clone()
            .ok_or_else(|| Error::from(E_POINTER))?;
        let webview = self.webview().ok_or_else(|| Error::from(E_POINTER))?;
        Ok((controller, webview))
    }

    pub fn close(&self) -> Result<()> {
        self.close_with(|controller| unsafe { controller.Close() })
    }

    pub(crate) fn close_with(
        &self,
        close: impl FnOnce(&ICoreWebView2Controller) -> Result<()>,
    ) -> Result<()> {
        if let Some(result) = self.close_result.get() {
            return result.ok();
        }
        self.close_result.set(Some(E_FAIL));
        self.parked.set(true);
        self.blank_pending.set(false);
        self.pending_navigation.borrow_mut().take();
        let ready = self.scripts_ready.borrow_mut().take();
        let assets = self.assets.borrow_mut().take();
        let gate = self.challenge_gate.borrow_mut().take();
        drop(gate);
        let controller = self.controller.borrow_mut().take();
        let _ = self.webview.borrow_mut().take();
        let result = match controller {
            Some(controller) => close(&controller),
            None => Ok(()),
        };
        self.close_result
            .set(Some(result.as_ref().err().map_or(HRESULT(0), Error::code)));
        if let Some(assets) = assets {
            assets.close();
        }
        if let Some(ready) = ready {
            ready(Err(Error::from(E_POINTER)));
        }
        result
    }
}

fn recoverable_process_exit(kind: COREWEBVIEW2_PROCESS_FAILED_KIND) -> bool {
    matches!(
        kind,
        COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED
            | COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED
    )
}

fn source_of(webview: &ICoreWebView2) -> Option<String> {
    let mut source = PWSTR::null();
    unsafe { webview.Source(&mut source).ok()? };
    Some(take_pwstr(source))
}

#[cfg(test)]
pub(crate) mod callback_tests {
    use super::*;
    use windows::Win32::System::Com::IStream;
    use windows::core::{PCWSTR, Ref, implement};

    #[test]
    fn only_browser_and_main_renderer_exit_trigger_recovery() {
        for kind in [
            COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
        ] {
            assert!(recoverable_process_exit(kind));
        }
        for kind in [
            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE,
            COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND_UTILITY_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND_SANDBOX_HELPER_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND_PPAPI_PLUGIN_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND_PPAPI_BROKER_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND_UNKNOWN_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND(-1),
        ] {
            assert!(!recoverable_process_exit(kind));
        }
    }

    pub(crate) fn parked_renderer_exit_refuses_reuse(pane: &Rc<Pane>) {
        pane.park().unwrap();
        pane.process_failed(COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED);
        pane.unpark().unwrap();
        assert!(!pane.parked.get());
        pane.park().unwrap();
        pane.process_failed(COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED);
        assert!(pane.unpark().is_err());
        assert!(pane.parked.get());
        assert!(pane.unpark().is_err());
    }

    pub(crate) fn park_clearing_deferred_navigation(pane: &Rc<Pane>) {
        assert_eq!(pane.script_pending.get(), 0);
        pane.script_pending.set(1);
        pane.navigate("https://parked-pane.invalid/").unwrap();
        assert!(pane.pending_navigation.borrow().is_some());
        pane.park().unwrap();
        assert!(pane.pending_navigation.borrow().is_none());
        pane.script_pending.set(0);
    }

    pub(crate) fn on_pending_close(pane: &Rc<Pane>, done: impl FnOnce() + 'static) {
        assert_eq!(pane.script_pending.get(), 0);
        pane.script_pending.set(1);
        pane.when_scripts_ready(Box::new(move |result| {
            assert!(result.is_err());
            done();
        }));
    }

    pub(crate) fn assert_pending_close_is_cancelled_once(pane: &Rc<Pane>) {
        assert!(pane.core().is_some());
        assert_eq!(pane.script_pending.get(), 0);
        pane.script_pending.set(1);
        pane.navigate("https://closed-pane.invalid/").unwrap();
        assert!(pane.pending_navigation.borrow().is_some());
        let calls = Rc::new(Cell::new(0));
        let observed = calls.clone();
        let weak = Rc::downgrade(pane);
        pane.when_scripts_ready(Box::new(move |result| {
            assert!(result.is_err());
            observed.set(observed.get() + 1);
            let pane = weak.upgrade().unwrap();
            assert!(pane.core().is_none());
            assert!(pane.pending_navigation.borrow().is_none());
            assert!(pane.close().is_ok());
        }));
        assert_eq!(calls.get(), 0);
        assert!(pane.close().is_ok());
        assert_eq!(calls.get(), 1);
        assert!(pane.close().is_ok());
        assert_eq!(calls.get(), 1);
        assert!(pane.scripts_ready.borrow().is_none());
        assert!(pane.navigate("https://closed-pane.invalid/late").is_err());
        assert!(pane.pending_navigation.borrow().is_none());
    }

    pub(crate) fn assert_asset_close_is_reentrant(
        pane: &Rc<Pane>,
        assets: &Rc<crate::asset_server::AssetServer>,
    ) {
        let previous = pane.assets.replace(Some(assets.clone()));
        if let Some(previous) = previous {
            previous.close();
        }
        let reentry_ok = Rc::new(Cell::new(true));
        let observed = reentry_ok.clone();
        let weak = Rc::downgrade(pane);
        crate::asset_server::test_queue_bounds(
            assets,
            Rc::new(move || {
                let pane = weak.upgrade().unwrap();
                let available = pane.assets.try_borrow_mut().is_ok();
                if available {
                    if pane.close().is_err() {
                        observed.set(false);
                    }
                } else {
                    observed.set(false);
                }
            }),
        );
        assert!(
            reentry_ok.get(),
            "Asset completion could not reenter pane close"
        );
        assert!(pane.assets.borrow().is_none());
        assert!(pane.core().is_none());
    }

    #[implement(ICoreWebView2NavigationStartingEventArgs)]
    struct BrokenNavigation {
        cancelled: Rc<Cell<bool>>,
    }

    impl ICoreWebView2NavigationStartingEventArgs_Impl for BrokenNavigation_Impl {
        fn Uri(&self, _: *mut PWSTR) -> Result<()> {
            Err(E_FAIL.into())
        }
        fn IsUserInitiated(&self, _: *mut BOOL) -> Result<()> {
            Err(E_FAIL.into())
        }
        fn IsRedirected(&self, _: *mut BOOL) -> Result<()> {
            Err(E_FAIL.into())
        }
        fn RequestHeaders(&self) -> Result<ICoreWebView2HttpRequestHeaders> {
            Err(E_FAIL.into())
        }
        fn Cancel(&self, value: *mut BOOL) -> Result<()> {
            unsafe {
                *value = self.cancelled.get().into();
            }
            Ok(())
        }
        fn SetCancel(&self, value: BOOL) -> Result<()> {
            self.cancelled.set(value.as_bool());
            Ok(())
        }
        fn NavigationId(&self, _: *mut u64) -> Result<()> {
            Err(E_FAIL.into())
        }
    }

    #[implement(ICoreWebView2WebResourceResponse)]
    struct BlockedResponse;

    impl ICoreWebView2WebResourceResponse_Impl for BlockedResponse_Impl {
        fn Content(&self) -> Result<IStream> {
            Err(E_FAIL.into())
        }
        fn SetContent(&self, _: Ref<IStream>) -> Result<()> {
            Err(E_FAIL.into())
        }
        fn Headers(&self) -> Result<ICoreWebView2HttpResponseHeaders> {
            Err(E_FAIL.into())
        }
        fn StatusCode(&self, value: *mut i32) -> Result<()> {
            unsafe {
                *value = 403;
            }
            Ok(())
        }
        fn SetStatusCode(&self, _: i32) -> Result<()> {
            Err(E_FAIL.into())
        }
        fn ReasonPhrase(&self, _: *mut PWSTR) -> Result<()> {
            Err(E_FAIL.into())
        }
        fn SetReasonPhrase(&self, _: &PCWSTR) -> Result<()> {
            Err(E_FAIL.into())
        }
    }

    #[implement(ICoreWebView2WebResourceRequestedEventArgs)]
    struct BrokenResource {
        response: Rc<RefCell<Option<ICoreWebView2WebResourceResponse>>>,
    }

    impl ICoreWebView2WebResourceRequestedEventArgs_Impl for BrokenResource_Impl {
        fn Request(&self) -> Result<ICoreWebView2WebResourceRequest> {
            Err(E_FAIL.into())
        }
        fn Response(&self) -> Result<ICoreWebView2WebResourceResponse> {
            self.response
                .borrow()
                .clone()
                .ok_or_else(|| E_POINTER.into())
        }
        fn SetResponse(&self, response: Ref<ICoreWebView2WebResourceResponse>) -> Result<()> {
            *self.response.borrow_mut() = response.as_ref().cloned();
            Ok(())
        }
        fn GetDeferral(&self) -> Result<ICoreWebView2Deferral> {
            Err(E_FAIL.into())
        }
        fn ResourceContext(&self, _: *mut COREWEBVIEW2_WEB_RESOURCE_CONTEXT) -> Result<()> {
            Err(E_FAIL.into())
        }
    }

    #[test]
    fn navigation_getter_errors_remain_cancelled_and_only_explicit_allow_clears() {
        let cancelled = Rc::new(Cell::new(false));
        let args: ICoreWebView2NavigationStartingEventArgs = BrokenNavigation {
            cancelled: cancelled.clone(),
        }
        .into();
        assert!(
            guard_navigation(&args, || {
                let mut uri = PWSTR::null();
                unsafe {
                    args.Uri(&mut uri)?;
                }
                Ok(true)
            })
            .is_err()
        );
        assert!(cancelled.get());
        guard_navigation(&args, || Ok(false)).unwrap();
        assert!(cancelled.get());
        guard_navigation(&args, || Ok(true)).unwrap();
        assert!(!cancelled.get());
    }

    #[test]
    fn resource_getter_errors_keep_403_and_only_explicit_allow_clears() {
        let response = Rc::new(RefCell::new(None));
        let args: ICoreWebView2WebResourceRequestedEventArgs = BrokenResource {
            response: response.clone(),
        }
        .into();
        let blocked: ICoreWebView2WebResourceResponse = BlockedResponse.into();
        assert!(
            guard_resource(&args, &blocked, || {
                unsafe {
                    args.Request()?;
                }
                Ok(true)
            })
            .is_err()
        );
        let mut status = 0;
        unsafe {
            args.Response().unwrap().StatusCode(&mut status).unwrap();
        }
        assert_eq!(status, 403);
        guard_resource(&args, &blocked, || Ok(false)).unwrap();
        assert!(response.borrow().is_some());
        guard_resource(&args, &blocked, || Ok(true)).unwrap();
        assert!(response.borrow().is_none());
    }
}

fn navigation_failure(error: COREWEBVIEW2_WEB_ERROR_STATUS) -> (bool, bool, bool) {
    let connection = matches!(
        error,
        COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED
            | COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_RESET
            | COREWEBVIEW2_WEB_ERROR_STATUS_DISCONNECTED
            | COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT
            | COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED
            | COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT
            | COREWEBVIEW2_WEB_ERROR_STATUS_SERVER_UNREACHABLE
    );
    let cancelled = error == COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED;
    let tls = matches!(
        error,
        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_COMMON_NAME_IS_INCORRECT
            | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED
            | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID
            | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_REVOKED
            | COREWEBVIEW2_WEB_ERROR_STATUS_CLIENT_CERTIFICATE_CONTAINS_ERRORS
    );
    (connection, cancelled, tls)
}

#[cfg(test)]
mod navigation_failure_tests {
    use super::*;
    #[test]
    fn tls_cancellation_and_unknown_errors_never_offer_network_recovery() {
        assert_eq!(
            navigation_failure(COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT),
            (true, false, false)
        );
        assert_eq!(
            navigation_failure(COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID),
            (false, false, true)
        );
        assert_eq!(
            navigation_failure(COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED),
            (false, true, false)
        );
        assert_eq!(
            navigation_failure(COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN),
            (false, false, false)
        );
    }
}

#[cfg(test)]
#[test]
fn invalid_http_response_does_not_invite_vpn_recovery() {
    assert_eq!(
        navigation_failure(COREWEBVIEW2_WEB_ERROR_STATUS_ERROR_HTTP_INVALID_SERVER_RESPONSE),
        (false, false, false)
    );
}

#[cfg(test)]
mod client_certificate_tests {
    use super::*;
    use windows::core::{Ref, implement};

    #[implement(ICoreWebView2ClientCertificateRequestedEventArgs)]
    struct BrokenRequest {
        cancelled: Rc<Cell<bool>>,
        handled: Rc<Cell<bool>>,
    }
    impl ICoreWebView2ClientCertificateRequestedEventArgs_Impl for BrokenRequest_Impl {
        fn Host(&self, _: *mut PWSTR) -> Result<()> {
            Err(E_FAIL.into())
        }
        fn Port(&self, _: *mut i32) -> Result<()> {
            Err(E_FAIL.into())
        }
        fn IsProxy(&self, _: *mut BOOL) -> Result<()> {
            Err(E_FAIL.into())
        }
        fn AllowedCertificateAuthorities(&self) -> Result<ICoreWebView2StringCollection> {
            Err(E_FAIL.into())
        }
        fn MutuallyTrustedCertificates(&self) -> Result<ICoreWebView2ClientCertificateCollection> {
            Err(E_FAIL.into())
        }
        fn SelectedCertificate(&self) -> Result<ICoreWebView2ClientCertificate> {
            Err(E_FAIL.into())
        }
        fn SetSelectedCertificate(&self, _: Ref<ICoreWebView2ClientCertificate>) -> Result<()> {
            Err(E_FAIL.into())
        }
        fn Cancel(&self, value: *mut BOOL) -> Result<()> {
            unsafe {
                value.write(self.cancelled.get().into());
            }
            Ok(())
        }
        fn SetCancel(&self, value: BOOL) -> Result<()> {
            self.cancelled.set(value.as_bool());
            Ok(())
        }
        fn Handled(&self, value: *mut BOOL) -> Result<()> {
            unsafe {
                value.write(self.handled.get().into());
            }
            Ok(())
        }
        fn SetHandled(&self, value: BOOL) -> Result<()> {
            self.handled.set(value.as_bool());
            Ok(())
        }
        fn GetDeferral(&self) -> Result<ICoreWebView2Deferral> {
            Err(E_FAIL.into())
        }
    }

    #[test]
    fn getter_failure_and_missing_identity_never_show_personal_certificate_picker() {
        let cancelled = Rc::new(Cell::new(false));
        let handled = Rc::new(Cell::new(false));
        let args: ICoreWebView2ClientCertificateRequestedEventArgs = BrokenRequest {
            cancelled: cancelled.clone(),
            handled: handled.clone(),
        }
        .into();
        assert!(
            guard_client_certificate(&args, || {
                unsafe {
                    args.Host(&mut PWSTR::null())?;
                }
                Ok(None)
            })
            .is_err()
        );
        assert!(cancelled.get() && handled.get());
        cancelled.set(false);
        handled.set(false);
        guard_client_certificate(&args, || Ok(None)).unwrap();
        assert!(cancelled.get() && handled.get());
    }
}

// The portable constants of `fp_session::connect_profile` are the SDK values.
const _: () = {
    use fp_session::connect_profile::kinds;
    assert!(kinds::ALL_SITE as i32 == COREWEBVIEW2_BROWSING_DATA_KINDS_ALL_SITE.0);
    assert!(kinds::SERVICE_WORKERS as i32 == COREWEBVIEW2_BROWSING_DATA_KINDS_SERVICE_WORKERS.0);
    assert!(kinds::DOWNLOAD_HISTORY as i32 == COREWEBVIEW2_BROWSING_DATA_KINDS_DOWNLOAD_HISTORY.0);
    assert!(kinds::GENERAL_AUTOFILL as i32 == COREWEBVIEW2_BROWSING_DATA_KINDS_GENERAL_AUTOFILL.0);
    assert!(
        kinds::PASSWORD_AUTOSAVE as i32 == COREWEBVIEW2_BROWSING_DATA_KINDS_PASSWORD_AUTOSAVE.0
    );
    assert!(kinds::BROWSING_HISTORY as i32 == COREWEBVIEW2_BROWSING_DATA_KINDS_BROWSING_HISTORY.0);
    assert!(kinds::SETTINGS as i32 == COREWEBVIEW2_BROWSING_DATA_KINDS_SETTINGS.0);
    assert!(kinds::DISK_CACHE as i32 == COREWEBVIEW2_BROWSING_DATA_KINDS_DISK_CACHE.0);
    assert!(kinds::ALL_PROFILE as i32 == COREWEBVIEW2_BROWSING_DATA_KINDS_ALL_PROFILE.0);
};
