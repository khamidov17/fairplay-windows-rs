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
    receivers: Vec<(ICoreWebView2DevToolsProtocolEventReceiver, i64)>,
}

impl Drop for ChallengeGate {
    fn drop(&mut self) {
        for (receiver, token) in &self.receivers {
            unsafe {
                let _ = receiver.remove_DevToolsProtocolEventReceived(*token);
            }
        }
    }
}

fn event_params(
    args: Option<ICoreWebView2DevToolsProtocolEventReceivedEventArgs>,
) -> Option<serde_json::Value> {
    let args = args?;
    let mut json = windows::core::PWSTR::null();
    unsafe { args.ParameterObjectAsJson(&mut json).ok()? };
    serde_json::from_str::<serde_json::Value>(&take_pwstr(json)).ok()
}

fn subscribe(
    webview: &ICoreWebView2,
    name: windows::core::PCWSTR,
    mut handler: impl FnMut(Option<serde_json::Value>) + 'static,
) -> Result<(ICoreWebView2DevToolsProtocolEventReceiver, i64)> {
    let receiver = unsafe { webview.GetDevToolsProtocolEventReceiver(name)? };
    let mut token = 0;
    unsafe {
        receiver.add_DevToolsProtocolEventReceived(
            &DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
                handler(event_params(args));
                Ok(())
            })),
            &mut token,
        )?;
    }
    Ok((receiver, token))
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
    /// Subscribes to the pauses and to the page's frame events, learns the frame tree and enables the
    /// interception. `done` runs once with the outcome; only `Ok` means interception is active.
    pub(crate) fn install(
        pane: &Rc<Pane>,
        webview: &ICoreWebView2,
        done: impl FnOnce(Result<()>) + 'static,
    ) -> Result<Self> {
        let frames: Rc<RefCell<Option<rules::FrameTree>>> = Rc::new(RefCell::new(None));
        let weak = Rc::downgrade(pane);
        let browser = webview.clone();
        let known = frames.clone();
        let paused_receiver = subscribe(webview, w!("Fetch.requestPaused"), move |event| {
            let Some(pane) = weak.upgrade() else {
                return;
            };
            let paused = event
                .as_ref()
                .and_then(|event| rules::parse_paused(event).ok());
            let tree = known.borrow().clone();
            let (Some(paused), Some(tree)) = (paused, tree) else {
                // Nothing can be judged, so nothing may be shown.
                pane.gate_failed("unreadable Fetch.requestPaused event");
                return;
            };
            // The tree follows the page's frame events, so a main frame whose id changed with a
            // browsing-context swap is known (and an unknown frame is judged as the page).
            let decision = rules::decide_in(&paused, &tree);
            pane.gate_settle(&browser, paused.request_id, decision);
        })?;
        let mut receivers = vec![paused_receiver];
        let tracked =
            |name: windows::core::PCWSTR, update: fn(&mut rules::FrameTree, &serde_json::Value)| {
                let frames = frames.clone();
                subscribe(webview, name, move |params| {
                    if let (Some(params), Some(tree)) = (params, frames.borrow_mut().as_mut()) {
                        update(tree, &params);
                    }
                })
            };
        receivers.push(tracked(
            w!("Page.frameNavigated"),
            rules::FrameTree::navigated,
        )?);
        receivers.push(tracked(
            w!("Page.frameAttached"),
            rules::FrameTree::attached,
        )?);
        receivers.push(tracked(
            w!("Page.frameDetached"),
            rules::FrameTree::detached,
        )?);
        let gate = Self { receivers };
        let done: Done = Rc::new(RefCell::new(Some(Box::new(done))));
        let (for_tree, for_enable, for_page) = (done.clone(), done.clone(), done.clone());
        let browser = webview.clone();
        let enable = webview.clone();
        let started = call(
            webview,
            "Page.enable",
            &serde_json::json!({}),
            move |page| {
                if page.is_err() {
                    finish(&for_page, Err(Error::from(E_FAIL)));
                    return;
                }
                let requested = call(
                    &browser,
                    "Page.getFrameTree",
                    &serde_json::json!({}),
                    move |tree| {
                        let Some(tree) = tree.ok().and_then(|body| rules::FrameTree::parse(&body))
                        else {
                            finish(&for_tree, Err(Error::from(E_FAIL)));
                            return;
                        };
                        *frames.borrow_mut() = Some(tree);
                        let finished = for_enable.clone();
                        let requested =
                            call(&enable, "Fetch.enable", &rules::enable_params(), move |r| {
                                finish(&finished, r.map(|_| ()));
                            });
                        if let Err(error) = requested {
                            finish(&for_enable, Err(error));
                        }
                    },
                );
                if let Err(error) = requested {
                    finish(&for_page, Err(error));
                }
            },
        );
        if let Err(error) = started {
            finish(&done, Err(error));
        }
        Ok(gate)
    }
}

type Done = Rc<RefCell<Option<Box<dyn FnOnce(Result<()>)>>>>;

fn finish(done: &Done, result: Result<()>) {
    let taken = done.borrow_mut().take();
    if let Some(done) = taken {
        done(result);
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
