//! One WebView2 pane: a private controller on the shared environment, strict settings, and every WebView2 event
//! turned into one call on its [`PanePolicy`] plus a [`PaneEvent`] for the shell. Nothing here decides: a refusal
//! is whatever the policy said.

use crate::policy::{NavInfo, NavKind, NavVerdict, PanePolicy, PolicyEvent, PopupVerdict};
use fp_modes::TabKind;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::*;
use windows::Win32::Foundation::{E_POINTER, RECT};
use windows::core::{BOOL, Error, HSTRING, Interface, PWSTR, Result, w};

pub type PaneId = u32;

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
    pub tab_kind: TabKind,
}

pub struct PaneSpec {
    pub params: PaneParams,
    pub policy: Box<dyn PanePolicy>,
    /// A unique name of the private profile of this pane.
    pub profile: String,
}

#[derive(Debug)]
pub enum PaneEvent {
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
    pub tab_kind: TabKind,
    controller: RefCell<Option<ICoreWebView2Controller>>,
    webview: RefCell<Option<ICoreWebView2>>,
    policy: RefCell<Box<dyn PanePolicy>>,
    methods: RefCell<HashMap<String, String>>,
    main_uri: RefCell<Option<String>>,
    pending_kind: Cell<NavKind>,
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
            tab_kind: spec.tab_kind,
            controller: RefCell::new(Some(controller.clone())),
            webview: RefCell::new(Some(webview.clone())),
            policy: RefCell::new(policy),
            methods: RefCell::new(HashMap::new()),
            main_uri: RefCell::new(None),
            pending_kind: Cell::new(NavKind::NewDocument),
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
        }
        pane.register(&webview, environment, spec.filter)?;
        Ok(pane)
    }

    fn emit(&self, event: PaneEvent) {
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
                    let mut uri = PWSTR::null();
                    args.Uri(&mut uri)?;
                    let uri = take_pwstr(uri);
                    let mut user = BOOL(0);
                    args.IsUserInitiated(&mut user)?;
                    let source = sender.as_ref().and_then(source_of);
                    let verdict = pane.policy.borrow_mut().new_window(
                        &uri,
                        user.as_bool(),
                        source.as_deref(),
                    );
                    pane.emit(PaneEvent::Popup(verdict));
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
                    if let Some(args) = args {
                        args.SetCancel(true)?;
                        args.SetHandled(true)?;
                    }
                    if let Some(pane) = weak.upgrade() {
                        pane.emit(PaneEvent::Download { allowed: false });
                    }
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
                        if document {
                            let mut methods = pane.methods.borrow_mut();
                            if methods.len() > 256 {
                                methods.clear();
                            }
                            methods.insert(strip_fragment(&uri).to_owned(), method.clone());
                        }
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
                    if let (Some(pane), Some(sender)) = (weak.upgrade(), sender) {
                        if let Some(url) = source_of(&sender) {
                            pane.policy.borrow_mut().committed(&url, 0);
                            pane.emit(PaneEvent::Committed { url });
                        }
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
                    if let (Some(pane), Some(sender)) = (weak.upgrade(), sender) {
                        if let Some(url) = source_of(&sender) {
                            pane.emit(PaneEvent::SourceChanged(url));
                        }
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
                    if args.TryGetWebMessageAsString(&mut message).is_ok() {
                        pane.emit(PaneEvent::Message {
                            source,
                            json: take_pwstr(message),
                        });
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
            let method = self.methods.borrow().get(strip_fragment(&url)).cloned();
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
        let verdict = self.policy.borrow_mut().navigation(&info);
        unsafe { args.SetCancel(!verdict.is_allow())? };
        if verdict.is_allow() {
            *self.main_uri.borrow_mut() = Some(info.url.clone());
            self.emit(PaneEvent::NavigationStarted { url: info.url });
        } else {
            self.emit(PaneEvent::Verdict(verdict));
        }
        self.flush_policy_events();
        Ok(())
    }

    // ---------------------------------------------------------------- commands

    fn webview(&self) -> Option<ICoreWebView2> {
        self.webview.borrow().clone()
    }

    pub fn navigate(&self, url: &str) -> Result<()> {
        let webview = self.webview().ok_or_else(|| Error::from(E_POINTER))?;
        unsafe { webview.Navigate(&HSTRING::from(url)) }
    }

    pub fn navigate_to_string(&self, html: &str) -> Result<()> {
        let webview = self.webview().ok_or_else(|| Error::from(E_POINTER))?;
        unsafe { webview.NavigateToString(&HSTRING::from(html)) }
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

    pub fn title(&self) -> Option<String> {
        let w = self.webview()?;
        let mut title = PWSTR::null();
        unsafe { w.DocumentTitle(&mut title).ok()? };
        Some(unsafe { take_pwstr(title) })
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
        self.blank_pending.set(true);
        *self.main_uri.borrow_mut() = None;
        crate::parking::native::park(&controller, &webview)
    }

    pub fn unpark(&self) -> Result<()> {
        let (controller, webview) = self.pair()?;
        self.blank_pending.set(false);
        crate::parking::native::resume(&controller, &webview)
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

    pub fn is_closed(&self) -> bool {
        self.controller.borrow().is_none()
    }
}

fn source_of(webview: &ICoreWebView2) -> Option<String> {
    let mut source = PWSTR::null();
    unsafe { webview.Source(&mut source).ok()? };
    Some(unsafe { take_pwstr(source) })
}
