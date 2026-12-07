use crate::lifecycle::{BrowserLifecycle, ShutdownBudget};
use crate::profile::Profile;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::*;
use windows::Win32::Foundation::E_POINTER;
use windows::core::{Error, HSTRING, Interface, PCWSTR, Result, w};

type Ready = Box<dyn FnOnce(Result<ICoreWebView2Environment>)>;
pub struct Context {
    profile: RefCell<Profile>,
    environment: RefCell<Option<ICoreWebView2Environment>>,
    pending: RefCell<Vec<Ready>>,
    lifecycle: RefCell<BrowserLifecycle>,
    requested: Cell<bool>,
    stopped: Cell<bool>,
    epoch: Cell<u64>,
    #[cfg(test)]
    last_error: Cell<Option<i32>>,
    exited: Rc<dyn Fn()>,
}
impl Context {
    pub fn new(path: PathBuf, exited: Rc<dyn Fn()>) -> Result<Rc<Self>> {
        let profile = Profile::persistent_at(path)
            .map_err(|_| Error::from(windows::Win32::Foundation::E_FAIL))?;
        Ok(Rc::new(Self {
            profile: RefCell::new(profile),
            environment: RefCell::new(None),
            pending: RefCell::new(Vec::new()),
            lifecycle: RefCell::new(BrowserLifecycle::default()),
            requested: Cell::new(false),
            stopped: Cell::new(false),
            epoch: Cell::new(0),
            #[cfg(test)]
            last_error: Cell::new(None),
            exited,
        }))
    }
    #[cfg(test)]
    pub(crate) fn diagnostic(&self) -> String {
        let environment = self.current();
        let processes = crate::lifecycle::process_snapshot(environment.as_ref());
        format!(
            "requested={} stopped={} epoch={} pending={} error={:?} processes={} lifecycle={:?}",
            self.requested.get(),
            self.stopped.get(),
            self.epoch.get(),
            self.pending.borrow().len(),
            self.last_error
                .get()
                .map(|code| format!("0x{:08x}", code as u32)),
            processes,
            self.lifecycle.borrow()
        )
    }

    fn record_environment_error(&self, error: &Error) {
        #[cfg(test)]
        self.last_error.set(Some(error.code().0));
        crate::diagnostics::write(
            "webview",
            &format!(
                "University browser environment failed: HRESULT 0x{:08x}",
                error.code().0 as u32
            ),
        );
    }

    pub fn current(&self) -> Option<ICoreWebView2Environment> {
        self.environment.borrow().clone()
    }
    pub fn settled(&self) -> bool {
        self.lifecycle.borrow().settled()
    }
    pub fn expired(&self, budget: &mut ShutdownBudget, now: Duration) -> bool {
        budget.expired(&self.lifecycle.borrow(), now)
    }
    pub fn stop(&self) {
        self.stopped.set(true);
        let pending = self.pending.take();
        for done in pending {
            done(Err(Error::from(E_POINTER)));
        }
    }
    pub fn release(&self) -> bool {
        self.profile.borrow_mut().cleanup(self.settled()).is_ok()
    }
    pub fn environment(self: &Rc<Self>, done: Ready) {
        if self.stopped.get() {
            done(Err(Error::from(E_POINTER)));
            return;
        }
        if let Some(environment) = self.current() {
            done(Ok(environment));
            return;
        }
        if self.pending.borrow().len() >= 64 {
            done(Err(Error::from(E_POINTER)));
            return;
        }
        self.pending.borrow_mut().push(done);
        if self.requested.replace(true) {
            return;
        }
        let epoch = self.epoch.get().saturating_add(1);
        self.epoch.set(epoch);
        self.profile.borrow_mut().browser_requested();
        self.lifecycle.borrow_mut().environment_requested();
        let options: ICoreWebView2EnvironmentOptions =
            CoreWebView2EnvironmentOptions::default().into();
        let weak = Rc::downgrade(self);
        let profile_path = HSTRING::from(self.profile.borrow().path().as_os_str());
        let result = (|| unsafe {
            options.SetAdditionalBrowserArguments(w!("--disable-features=Translate,TouchpadOverscrollHistoryNavigation --disable-background-networking"))?;
            options
                .cast::<ICoreWebView2EnvironmentOptions2>()?
                .SetExclusiveUserDataFolderAccess(true)?;
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                &profile_path,
                &options,
                &CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
                    move |status, environment| {
                        let Some(context) = weak.upgrade() else {
                            return Ok(());
                        };
                        context.lifecycle.borrow_mut().environment_completed();
                        context.requested.set(false);
                        let result = status
                            .and_then(|()| environment.ok_or_else(|| Error::from(E_POINTER)))
                            .and_then(|environment| {
                                let weak = Rc::downgrade(&context);
                                let mut token = 0;
                                environment
                                    .cast::<ICoreWebView2Environment5>()?
                                    .add_BrowserProcessExited(
                                        &BrowserProcessExitedEventHandler::create(Box::new(
                                            move |_, _| {
                                                if let Some(context) = weak.upgrade()
                                                    && context.epoch.get() == epoch
                                                {
                                                    context.lifecycle.borrow_mut().browser_exited();
                                                    context.environment.take();
                                                    if !context.stopped.get() {
                                                        (context.exited)();
                                                    }
                                                }
                                                Ok(())
                                            },
                                        )),
                                        &mut token,
                                    )?;
                                *context.environment.borrow_mut() = Some(environment.clone());
                                Ok(environment)
                            });
                        if let Err(error) = &result {
                            context.record_environment_error(error);
                        }
                        let pending = context.pending.take();
                        for done in pending {
                            done(result.clone());
                        }
                        Ok(())
                    },
                )),
            )
        })();
        if let Err(error) = result {
            self.record_environment_error(&error);
            self.requested.set(false);
            self.lifecycle.borrow_mut().environment_completed();
            let pending = self.pending.take();
            for done in pending {
                done(Err(error.clone()));
            }
        }
    }
}
