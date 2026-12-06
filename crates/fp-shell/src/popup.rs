use crate::pane::Pane;
use std::rc::{Rc, Weak};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::take_pwstr;
use windows::Win32::Foundation::E_FAIL;
use windows::core::{Error, Interface, PWSTR, Result};

pub struct PendingPopup {
    pub parent_view: u32,
    pub profile: String,
    opener: Weak<Pane>,
    generation: u64,
    uri: String,
    args: ICoreWebView2NewWindowRequestedEventArgs,
    deferral: Option<ICoreWebView2Deferral>,
    created: std::time::Instant,
}

impl PendingPopup {
    pub fn new(opener: &Rc<Pane>, args: ICoreWebView2NewWindowRequestedEventArgs) -> Result<Self> {
        let core = opener.core().ok_or_else(|| Error::from(E_FAIL))?;
        unsafe {
            let profile = core.cast::<ICoreWebView2_13>()?.Profile()?;
            let mut name = PWSTR::null();
            profile.ProfileName(&mut name)?;
            let profile = take_pwstr(name);
            let mut uri = PWSTR::null();
            args.Uri(&mut uri)?;
            let uri = take_pwstr(uri);
            let deferral = Some(args.GetDeferral()?);
            Ok(Self {
                parent_view: opener.view,
                profile,
                opener: Rc::downgrade(opener),
                generation: opener.generation(),
                uri,
                args,
                deferral,
                created: std::time::Instant::now(),
            })
        }
    }

    pub fn expired(&self) -> bool {
        self.created.elapsed() >= std::time::Duration::from_secs(15)
    }

    pub fn bind(&mut self, child: &Rc<Pane>) -> Result<()> {
        let parent = self.opener.upgrade().ok_or_else(|| Error::from(E_FAIL))?;
        let core = child.core().ok_or_else(|| Error::from(E_FAIL))?;
        unsafe {
            let mut uri = PWSTR::null();
            self.args.Uri(&mut uri)?;
            let current_uri = take_pwstr(uri);
            if self.expired()
                || !crate::browser_events::popup_binding_matches(
                    self.generation,
                    parent.generation(),
                    parent.core().is_some(),
                    &self.uri,
                    &current_uri,
                )
            {
                return Err(Error::from(E_FAIL));
            }
            let profile = core.cast::<ICoreWebView2_13>()?.Profile()?;
            let mut name = PWSTR::null();
            profile.ProfileName(&mut name)?;
            if take_pwstr(name) != self.profile {
                return Err(Error::from(E_FAIL));
            }
            self.args.SetNewWindow(&core)
        }
    }
}

impl Drop for PendingPopup {
    fn drop(&mut self) {
        if let Some(deferral) = self.deferral.take() {
            unsafe {
                let _ = deferral.Complete();
            }
        }
    }
}

impl std::fmt::Debug for PendingPopup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingPopup")
            .field("parent_view", &self.parent_view)
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}
