//! The unlocked site browser's challenged-response gate (Windows side).
//!
//! WebView2 cannot cancel a response from `WebResourceResponseReceived`, so a pane that carries the
//! gate pauses every document response through the DevTools `Fetch` domain (response stage), asks
//! `fp_session::challenge_gate` what to do and settles each pause exactly once: a challenged main-frame
//! document response is failed (the previous page stays, its body never reaches a renderer) and only then
//! handed to the challenge policy; everything else continues untouched. Fail closed: the pane's queued
//! navigation is held until the gate is enabled, an unresolvable challenged pause or an unreadable
//! event closes the pane, and the old URI-equality response notification is not used on a gated pane.

use crate::pane::Pane;
use fp_session::challenge_gate::{self as rules, Decision};
use std::cell::RefCell;
use std::rc::Rc;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::*;
use windows::Win32::Foundation::E_FAIL;
use windows::core::{Error, HSTRING, Result, w};

pub(crate) struct ChallengeGate {
    receiver: ICoreWebView2DevToolsProtocolEventReceiver,
    token: i64,
}

impl Drop for ChallengeGate {
    fn drop(&mut self) {
        unsafe {
            let _ = self
                .receiver
                .remove_DevToolsProtocolEventReceived(self.token);
        }
    }
}

fn call(
    webview: &ICoreWebView2,
    method: &str,
    params: &serde_json::Value,
    completed: impl FnOnce(Result<String>) + 'static,
) -> Result<()> {
    unsafe {
        webview.CallDevToolsProtocolMethod(
            &HSTRING::from(method),
            &HSTRING::from(params.to_string()),
            &CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |status, body| {
                completed(status.map(|()| body));
                Ok(())
            })),
        )
    }
}

impl ChallengeGate {
    /// Subscribes to the pauses, learns the main frame and enables the interception. `done` runs once
    /// with the outcome; only `Ok` means interception is active.
    pub(crate) fn install(
        pane: &Rc<Pane>,
        webview: &ICoreWebView2,
        done: impl FnOnce(Result<()>) + 'static,
    ) -> Result<Self> {
        let receiver =
            unsafe { webview.GetDevToolsProtocolEventReceiver(w!("Fetch.requestPaused"))? };
        let main_frame: Rc<RefCell<Option<rules::FrameTree>>> = Rc::new(RefCell::new(None));
        let frame = main_frame.clone();
        let weak = Rc::downgrade(pane);
        let browser = webview.clone();
        let mut token = 0;
        unsafe {
            receiver.add_DevToolsProtocolEventReceived(
                &DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
                    let Some(pane) = weak.upgrade() else {
                        return Ok(());
                    };
                    let event = (|| {
                        let args = args?;
                        let mut json = windows::core::PWSTR::null();
                        args.ParameterObjectAsJson(&mut json).ok()?;
                        serde_json::from_str::<serde_json::Value>(&take_pwstr(json)).ok()
                    })();
                    let Some(paused) = event
                        .as_ref()
                        .and_then(|event| rules::parse_paused(event).ok())
                    else {
                        // Nothing can be judged, so nothing may be shown.
                        pane.gate_failed("unreadable Fetch.requestPaused event");
                        return Ok(());
                    };
                    // The frame tree is read again for every pause: the main frame's id can change
                    // when a navigation swaps browsing contexts, and a stale id would let the page
                    // bypass the gate. The pause holds the request until it is settled.
                    let known = frame.clone();
                    let request_id = paused.request_id.clone();
                    let settle_pane = pane.clone();
                    let settle_browser = browser.clone();
                    let read = call(
                        &browser,
                        "Page.getFrameTree",
                        &serde_json::json!({}),
                        move |tree| {
                            let fresh = tree.ok().and_then(|body| rules::FrameTree::parse(&body));
                            if let Some(fresh) = &fresh {
                                *known.borrow_mut() = Some(fresh.clone());
                            }
                            let decision = match fresh.or_else(|| known.borrow().clone()) {
                                Some(frames) => rules::decide_in(&paused, &frames),
                                None => {
                                    crate::diagnostics::write(
                                        "webview",
                                        "Challenge gate: frame tree unreadable, request failed",
                                    );
                                    Decision::Fail
                                }
                            };
                            settle_pane.gate_settle(&settle_browser, paused.request_id, decision);
                        },
                    );
                    if read.is_err() {
                        pane.gate_settle(&browser, request_id, Decision::Fail);
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        }
        let gate = Self { receiver, token };
        let enable = webview.clone();
        let started = call(
            webview,
            "Page.getFrameTree",
            &serde_json::json!({}),
            move |tree| {
                let id = tree.ok().and_then(|body| rules::FrameTree::parse(&body));
                let Some(id) = id else {
                    done(Err(Error::from(E_FAIL)));
                    return;
                };
                *main_frame.borrow_mut() = Some(id);
                let done = Rc::new(RefCell::new(Some(done)));
                let finished = done.clone();
                let requested = call(&enable, "Fetch.enable", &rules::enable_params(), move |r| {
                    if let Some(done) = finished.borrow_mut().take() {
                        done(r.map(|_| ()));
                    }
                });
                if let Err(error) = requested
                    && let Some(done) = done.borrow_mut().take()
                {
                    done(Err(error));
                }
            },
        );
        started?;
        Ok(gate)
    }
}

impl Pane {
    /// Settles one paused request exactly once.
    pub(crate) fn gate_settle(
        self: &Rc<Self>,
        webview: &ICoreWebView2,
        request_id: String,
        decision: Decision,
    ) {
        let (method, params) = rules::command(&request_id, &decision);
        let generation = self.generation();
        let challenged = matches!(decision, Decision::Challenged { .. });
        if challenged {
            // The cancelled navigation completes with a failure that is not an error page.
            self.expect_cancelled_completion(true);
        }
        let weak = Rc::downgrade(self);
        let settled = move |result: Result<String>| {
            let Some(pane) = weak.upgrade() else {
                return;
            };
            match (decision, result) {
                (Decision::Challenged { header, url }, Ok(_)) => {
                    pane.challenge_cancelled(header, url, generation);
                }
                (Decision::Challenged { .. }, Err(error)) => {
                    pane.expect_cancelled_completion(false);
                    pane.gate_failed(&format!(
                        "Fetch.failRequest HRESULT 0x{:08x}",
                        error.code().0 as u32
                    ));
                }
                (Decision::Fail, Ok(_)) => {
                    crate::diagnostics::write(
                        "webview",
                        "Challenge gate failed a main-frame response of unexpected shape",
                    );
                }
                (Decision::Fail, Err(error)) => {
                    pane.gate_failed(&format!(
                        "Fetch.failRequest (unexpected shape) HRESULT 0x{:08x}",
                        error.code().0 as u32
                    ));
                }
                (Decision::Release(_), Ok(_)) => {}
                (Decision::Release(_), Err(error)) => {
                    // The request is gone (superseded or cancelled): nothing is left to show or hold.
                    crate::diagnostics::write(
                        "webview",
                        &format!(
                            "Fetch pause release failed: HRESULT 0x{:08x}",
                            error.code().0 as u32
                        ),
                    );
                }
            }
        };
        let pending = Rc::new(RefCell::new(Some(settled)));
        let callback = pending.clone();
        let requested = call(webview, method, &params, move |result| {
            if let Some(settled) = callback.borrow_mut().take() {
                settled(result);
            }
        });
        if let Err(error) = requested
            && let Some(settled) = pending.borrow_mut().take()
        {
            settled(Err(error));
        }
    }
}
