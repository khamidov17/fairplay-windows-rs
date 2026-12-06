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
use windows::core::{BOOL, Error, HSTRING, Interface, PWSTR, Result, w};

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
}

pub struct PaneSpec {
    pub params: PaneParams,
    pub policy: Box<dyn PanePolicy>,
    /// A unique name of the private profile of this pane.
    pub profile: String,
}

#[derive(Debug)]
pub enum PaneEvent {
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
    Policy(PolicyEvent),
    Download {
        allowed: bool,
    },
}

pub trait PaneSink {
    fn pane_event(&self, pane: &Rc<Pane>, event: PaneEvent);
}

pub struct Pane {
    pub id: PaneId,
    pub view: u32,
    controller: RefCell<Option<ICoreWebView2Controller>>,
    profile: ICoreWebView2Profile,
    data_cleared: Cell<bool>,
    webview: RefCell<Option<ICoreWebView2>>,
    policy: RefCell<Box<dyn PanePolicy>>,
    main_uri: RefCell<Option<String>>,
    origins: RefCell<BTreeSet<String>>,
    script_pending: Cell<usize>,
    scripts_ready: RefCell<Option<ReadyCallback>>,
    navigation_generation: Cell<u64>,
    pending_navigation: RefCell<Option<String>>,
    pending_kind: Cell<NavKind>,
    parked: Cell<bool>,
    blank_pending: Cell<bool>,
    blank_id: Cell<u64>,
    sink: Weak<dyn PaneSink>,
    self_ref: RefCell<Weak<Pane>>,
}

fn strip_fragment(url: &str) -> &str {
    url.split('#').next().unwrap_or(url)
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
        let webview = unsafe { controller.CoreWebView2()? };
        let pane = Rc::new(Pane {
            id,
            view: spec.view,
            controller: RefCell::new(Some(controller.clone())),
            profile: unsafe { webview.cast::<ICoreWebView2_13>()?.Profile()? },
            data_cleared: Cell::new(false),
            webview: RefCell::new(Some(webview.clone())),
            policy: RefCell::new(policy),
            main_uri: RefCell::new(None),
            origins: RefCell::new(BTreeSet::new()),
            script_pending: Cell::new(0),
            scripts_ready: RefCell::new(None),
            navigation_generation: Cell::new(0),
            pending_navigation: RefCell::new(None),
            pending_kind: Cell::new(NavKind::NewDocument),
            parked: Cell::new(false),
            blank_pending: Cell::new(false),
            blank_id: Cell::new(0),
            sink,
            self_ref: RefCell::new(Weak::new()),
        });
        *pane.self_ref.borrow_mut() = Rc::downgrade(&pane);
        unsafe {
            controller
                .cast::<ICoreWebView2Controller4>()?
                .SetAllowExternalDrop(false)?;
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
        pane.register(&webview, environment, spec.filter)?;
        let scripts = pane.policy.borrow().document_scripts();
        pane.script_pending.set(scripts.len());
        for script in scripts {
            let weak = Rc::downgrade(&pane);
            unsafe {
                webview.AddScriptToExecuteOnDocumentCreated(
                    &HSTRING::from(script),
                    &AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(
                        move |result, _| {
                            let Some(pane) = weak.upgrade() else {
                                return Ok(());
                            };
                            if result.is_err() {
                                pane.pending_navigation.borrow_mut().take();
                                let ready = pane.scripts_ready.borrow_mut().take();
                                if let Some(ready) = ready {
                                    ready(result);
                                }
                                pane.emit(PaneEvent::Failed);
                                let _ = pane.close();
                                return Ok(());
                            }
                            pane.script_pending
                                .set(pane.script_pending.get().saturating_sub(1));
                            if pane.script_pending.get() == 0 {
                                let ready = pane.scripts_ready.borrow_mut().take();
                                if let Some(ready) = ready {
                                    ready(Ok(()));
                                }
                                let navigation = pane.pending_navigation.borrow_mut().take();
                                if let Some(url) = navigation
                                    && pane.navigate(&url).is_err()
                                {
                                    pane.emit(PaneEvent::Failed);
                                }
                            }
                            Ok(())
                        },
                    )),
                )?;
            }
        }
        Ok(pane)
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
                    let (Some(pane), Some(args)) = (weak.upgrade(), args) else {
                        return Ok(());
                    };
                    pane.on_navigation_starting(sender, &args)
                })),
                &mut token,
            )?;
            let weak = Rc::downgrade(self);
            webview.add_FrameNavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |sender, args| {
                    let (Some(pane), Some(args)) = (weak.upgrade(), args) else {
                        return Ok(());
                    };
                    if pane.parked.get() {
                        args.SetCancel(true)?;
                        return Ok(());
                    }
                    let info = pane.nav_info(sender.as_ref(), &args, false)?;
                    let allowed = pane.policy.borrow_mut().frame_navigation(&info);
                    args.SetCancel(!allowed)?;
                    Ok(())
                })),
                &mut token,
            )?;
            let weak = Rc::downgrade(self);
            webview.add_NewWindowRequested(
                &NewWindowRequestedEventHandler::create(Box::new(move |sender, args| {
                    let (Some(pane), Some(args)) = (weak.upgrade(), args) else {
                        return Ok(());
                    };
                    args.SetHandled(true)?;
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
                    let Some(pane) = weak.upgrade() else {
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
                                reservation.borrow_mut().take();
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
                        let (Some(pane), Some(args)) = (weak.upgrade(), args) else {
                            return Ok(());
                        };
                        if pane.parked.get() {
                            args.SetResponse(&blocked)?;
                            return Ok(());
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
                        if filter == Filter::All
                            && !pane
                                .policy
                                .borrow_mut()
                                .resource(&uri, document, Some(&method))
                        {
                            args.SetResponse(&blocked)?;
                        }
                        Ok(())
                    })),
                    &mut token,
                )?;
            }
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
                    let url = source_of(&sender).unwrap_or_default();
                    let mut title = PWSTR::null();
                    let title = if sender.DocumentTitle(&mut title).is_ok() {
                        take_pwstr(title)
                    } else {
                        String::new()
                    };
                    pane.policy.borrow_mut().ended(&url, id, success.as_bool());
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
                &ProcessFailedEventHandler::create(Box::new(move |_, _| {
                    if let Some(pane) = weak.upgrade() {
                        pane.emit(PaneEvent::Failed);
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        }
        Ok(())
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
    ) -> Result<()> {
        let info = self.nav_info(sender.as_ref(), args, true)?;
        if self.blank_pending.get() && info.url == "about:blank" {
            self.blank_pending.set(false);
            self.blank_id.set(info.id);
            return Ok(());
        }
        if self.parked.get() {
            unsafe {
                args.SetCancel(true)?;
            }
            return Ok(());
        }
        let verdict = self.policy.borrow_mut().navigation(&info);
        unsafe { args.SetCancel(!verdict.is_allow())? };
        if verdict.is_allow() {
            let generation = self
                .navigation_generation
                .get()
                .checked_add(1)
                .ok_or_else(|| Error::from(E_FAIL))?;
            self.navigation_generation.set(generation);
            *self.main_uri.borrow_mut() = Some(info.url.clone());
            self.emit(PaneEvent::NavigationStarted { url: info.url });
        } else {
            self.emit(PaneEvent::Verdict(verdict));
        }
        self.flush_policy_events();
        Ok(())
    }

    // ---------------------------------------------------------------- commands

    pub(crate) fn generation(&self) -> u64 {
        self.navigation_generation.get()
    }

    pub(crate) fn core(&self) -> Option<ICoreWebView2> {
        self.webview()
    }

    pub(crate) fn when_scripts_ready(&self, ready: ReadyCallback) {
        if self.script_pending.get() == 0 {
            ready(Ok(()));
        } else {
            *self.scripts_ready.borrow_mut() = Some(ready);
        }
    }

    fn webview(&self) -> Option<ICoreWebView2> {
        self.webview.borrow().clone()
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
        if self.script_pending.get() != 0 {
            *self.pending_navigation.borrow_mut() = Some(url.into());
            return Ok(());
        }
        let webview = self.webview().ok_or_else(|| Error::from(E_POINTER))?;
        unsafe { webview.Navigate(&HSTRING::from(url)) }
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

    pub(crate) fn clear_all(self: &Rc<Self>, done: Box<dyn FnOnce(bool)>) {
        if self.close().is_err() {
            done(false);
            return;
        }
        if self.data_cleared.get() {
            done(true);
            return;
        }
        let callback = Rc::new(RefCell::new(Some(done)));
        let completed = callback.clone();
        let weak = Rc::downgrade(self);
        let result = self
            .profile
            .cast::<ICoreWebView2Profile2>()
            .and_then(|profile| unsafe {
                profile.ClearBrowsingDataAll(&ClearBrowsingDataCompletedHandler::create(Box::new(
                    move |result| {
                        if let Some(pane) = weak.upgrade() {
                            pane.data_cleared.set(result.is_ok());
                        }
                        let done = completed.borrow_mut().take();
                        if let Some(done) = done {
                            done(result.is_ok());
                        }
                        Ok(())
                    },
                )))
            });
        if result.is_err() {
            let done = callback.borrow_mut().take();
            if let Some(done) = done {
                done(false);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn data_cleared(&self) -> bool {
        self.data_cleared.get()
    }

    pub(crate) fn profile(&self) -> ICoreWebView2Profile {
        self.profile.clone()
    }

    pub(crate) fn mark_data_cleared(&self, ok: bool) {
        self.data_cleared.set(ok);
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
    pub fn park(&self) -> Result<()> {
        let (controller, webview) = self.pair()?;
        self.parked.set(true);
        self.blank_pending.set(true);
        *self.main_uri.borrow_mut() = None;
        crate::parking::native::park(&controller, &webview)
    }

    pub fn unpark(&self) -> Result<()> {
        let (controller, webview) = self.pair()?;
        crate::parking::native::resume(&controller, &webview)?;
        self.parked.set(false);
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

    /// Closing the controller ends the private profile with it: cookies, storage and cache of this pane go.
    pub fn close(&self) -> Result<()> {
        let controller = self.controller.borrow_mut().take();
        let _ = self.webview.borrow_mut().take();
        match controller {
            Some(controller) => unsafe { controller.Close() },
            None => Ok(()),
        }
    }
}

fn source_of(webview: &ICoreWebView2) -> Option<String> {
    let mut source = PWSTR::null();
    unsafe { webview.Source(&mut source).ok()? };
    Some(take_pwstr(source))
}
