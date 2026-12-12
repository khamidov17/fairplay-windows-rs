//! The production FairPlay window: one native top-level window with the views of `ui.rs` stacked in it. The shell
//! turns every window and WebView2 event into one call on the [`Brain`] and executes the commands that come back;
//! it keeps no exam logic of its own.

use crate::brain::{Brain, Overlay, ShellCommand, ViewCommand, ViewEvent, ViewSpec};
use crate::gui::*;
use crate::lifecycle::BrowserLifecycle;
use crate::navigation::OfflineNavigation;
use crate::pages;
use crate::pane::{Filter, Pane, PaneEvent, PaneParams, PaneSink, PaneSpec};
use crate::policy::{HostedPagePolicy, NavVerdict, PopupVerdict, Rules};
use crate::profile::Profile;
use crate::ui::{self, Slot, Tool, ViewKind, toolbar_spec};
use fp_modes::TabKind;
use fp_session::site_browser::SiteEffect;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use url::Url;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::*;
use windows::Win32::Foundation::{
    E_FAIL, E_POINTER, ERROR_CLASS_ALREADY_EXISTS, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT,
    RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{FillRect, HDC, SetBkMode, SetTextColor, TRANSPARENT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemServices::{
    SS_CENTER, SS_CENTERIMAGE, SS_ENDELLIPSIS, SS_LEFT, SS_NOPREFIX,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus, VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, HSTRING, Interface, PCWSTR, Result, w};

pub const WM_ADDRESS: u32 = WM_APP + 1;
pub const WM_ADDRESS_CANCEL: u32 = WM_APP + 4;
/// How long a private profile clear plus delete may take before it is abandoned (the profile then stays in the
/// ledger and is swept at the next start). Measured on GitHub windows-latest, standard user: 1.6-3.4 s typical,
/// with a tail of 4.3, 6.0, 7.5 and 11.7 s, and one clear that had not answered after 10 s. 10 s abandoned
/// cleanups that were merely slow; 30 s is 2.5 times the worst answer seen.
const PROFILE_WIPE_BUDGET: Duration = Duration::from_secs(30);
const TICK: usize = 1;
const INIT: usize = 2;
/// Retries the window destruction while a personal-data clear is still running at close.
const CLOSE_RETRY: usize = 3;
const TAB_BASE: u16 = 400;
const ID_ADDRESS: u16 = 150;
pub const DIALOG_BASE: u32 = 1_000_000;
pub const INIT_TIMEOUT_MS: u32 = 30_000;
const CLASS: PCWSTR = w!("FairPlayWindow");
const VERSION_ROW: i32 = 22;
const TAB_ROW: i32 = 30;
const MESSAGE_ROW: i32 = 34;
const EN_SETFOCUS: u16 = 0x0100;
const EN_KILLFOCUS: u16 = 0x0200;
const EM_SETSEL: u32 = 0x00B1;
const EM_SETCUEBANNER: u32 = 0x1501;

thread_local! {
    static SHELL: RefCell<Weak<Shell>> = const { RefCell::new(Weak::new()) };
    static OLD_EDIT: Cell<isize> = const { Cell::new(0) };
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunMode {
    Normal,
    SelfTest,
    /// The headless smoke: start page, site browser on a local page, Home, reuse, clean close.
    Smoke {
        site: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Smoke {
    Start,
    Site,
    Reuse,
}

type PaneDone = Box<dyn FnOnce(&Rc<Shell>, Result<Rc<Pane>>)>;
type ProfileCleanupDone = Box<dyn FnOnce(bool)>;

struct PendingPane {
    parent: HWND,
    spec: PaneSpec,
    done: PaneDone,
}

struct PendingProfileWipe {
    pane: Rc<Pane>,
    deadline: Instant,
    clear_only: bool,
    done: ProfileCleanupDone,
}

/// Panes of the last view of the connect profile: closed once the personal data is cleared (or
/// at the deadline, whichever comes first).
struct PendingConnectClear {
    panes: Vec<Rc<Pane>>,
    deadline: Instant,
}

struct ControllerCompletion<'a>(&'a Shell);

impl Drop for ControllerCompletion<'_> {
    fn drop(&mut self) {
        self.0.controller_completed();
    }
}

pub struct Shell {
    pub hwnd: HWND,
    instance: HINSTANCE,
    pub brain: RefCell<Box<dyn Brain>>,
    mode: RunMode,
    smoke: Cell<Smoke>,
    start_health: RefCell<crate::browser_events::StartPageReadiness>,
    env: RefCell<Option<ICoreWebView2Environment>>,
    lifecycle: RefCell<BrowserLifecycle>,
    exit_witness: RefCell<crate::lifecycle::ExitWitness>,
    /// The browser process of the environment, watched by handle so an empty runtime process list is not
    /// mistaken for an exited browser.
    browser_process: RefCell<Option<crate::lifecycle::BrowserProcess>>,
    /// A private profile cleanup ran out of its budget; the profile stays in the ledger for the next start.
    cleanup_gave_up: Cell<bool>,
    pending_controllers: Cell<u32>,
    profile_ledger: RefCell<Option<Rc<crate::private_profiles::Ledger>>>,
    profile_deletions: RefCell<Vec<Rc<crate::private_profiles::Deletion>>>,
    profile_sweep: RefCell<VecDeque<String>>,
    pending_profile_wipes: RefCell<Vec<PendingProfileWipe>>,
    /// Views that use the one shared connect profile (portable rule: `fp_session::connect_profile`).
    connect_users: RefCell<fp_session::connect_profile::Users>,
    pending_connect_clears: Rc<RefCell<Vec<PendingConnectClear>>>,
    active_profile_wipes: RefCell<BTreeSet<u32>>,
    fallback_profile: RefCell<Option<Profile>>,
    profile_retry_allowed: Cell<bool>,
    profile_retry_attempted: Cell<bool>,
    pending_panes: RefCell<Vec<PendingPane>>,
    views: RefCell<Vec<Rc<View>>>,
    next_key: Cell<u32>,
    next_pane: Cell<u32>,
    pub(crate) dialogs: RefCell<Vec<Rc<crate::dialogs::HtmlDialog>>>,
    pub(crate) next_dialog: Cell<u32>,
    gdi: RefCell<Gdi>,
    version: HWND,
    start_nav: Rc<RefCell<OfflineNavigation>>,
    created: Instant,
    pub stopping: Cell<bool>,
    result: Cell<i32>,
    links: Arc<Mutex<VecDeque<String>>>,
    me: RefCell<Weak<Shell>>,
    stage: Cell<&'static str>,
    application_surface: RefCell<Option<Arc<crate::surface::NativeSurface>>>,
    native_browser: RefCell<Option<Arc<crate::native_browser::BrowserSession>>>,
    native_gateway: RefCell<Option<Arc<fp_app::win::WinOjGateway>>>,
    native_context: RefCell<Option<Rc<crate::native_context::Context>>>,
    #[cfg(test)]
    native_context_path: RefCell<Option<std::path::PathBuf>>,
    private_nonce: String,
    application_buttons: RefCell<Vec<(HWND, fp_app::api::ToolbarButton)>>,
    pending_popups: RefCell<HashMap<u32, crate::popup::PendingPopup>>,
    popup_parents: RefCell<HashMap<u32, u32>>,
    cancelled_popups: RefCell<BTreeSet<u32>>,
}

fn is_http(url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "http" | "https"))
}

fn loword(v: usize) -> u16 {
    (v & 0xffff) as u16
}

fn hiword(v: usize) -> u16 {
    ((v >> 16) & 0xffff) as u16
}

fn filter_for(kind: ViewKind) -> Filter {
    match kind {
        ViewKind::Start | ViewKind::Site | ViewKind::ServerPage => Filter::None,
        ViewKind::ConnectExam | ViewKind::GenericExam | ViewKind::Canvas | ViewKind::Homework => {
            Filter::Documents
        }
        ViewKind::University | ViewKind::Box => Filter::All,
    }
}

fn messages_for(kind: ViewKind) -> bool {
    matches!(kind, ViewKind::Start | ViewKind::ServerPage)
}

impl Shell {
    pub fn create(
        brain: Box<dyn Brain>,
        mode: RunMode,
        links: Arc<Mutex<VecDeque<String>>>,
        show: bool,
    ) -> Result<Rc<Shell>> {
        unsafe {
            let private_nonce = format!("{:?}", windows::Win32::System::Com::CoCreateGuid()?);
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                hIcon: LoadIconW(Some(instance), PCWSTR(101usize as *const u16))
                    .unwrap_or_default(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: CLASS,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                return Err(Error::from_thread());
            }
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                CLASS,
                &HSTRING::from(ui::APP_TITLE),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                1280,
                820,
                None,
                None,
                Some(instance),
                None,
            )?;
            let dpi = GetDpiForWindow(hwnd).max(96);
            let gdi = Gdi::new(dpi);
            let version = child(
                hwnd,
                instance,
                w!("STATIC"),
                &format!("{} {}", ui::APP_TITLE, fp_app::config::APP_VERSION),
                WS_VISIBLE | WINDOW_STYLE(SS_LEFT.0 | SS_NOPREFIX.0),
                WINDOW_EX_STYLE::default(),
                0,
                gdi.font,
            )?;
            let shell = Rc::new(Shell {
                hwnd,
                instance,
                brain: RefCell::new(brain),
                mode,
                smoke: Cell::new(Smoke::Start),
                start_health: RefCell::new(crate::browser_events::StartPageReadiness::default()),
                env: RefCell::new(None),
                lifecycle: RefCell::new(BrowserLifecycle::default()),
                exit_witness: RefCell::new(crate::lifecycle::ExitWitness::default()),
                browser_process: RefCell::new(None),
                cleanup_gave_up: Cell::new(false),
                pending_controllers: Cell::new(0),
                profile_ledger: RefCell::new(None),
                profile_deletions: RefCell::new(Vec::new()),
                profile_sweep: RefCell::new(VecDeque::new()),
                pending_profile_wipes: RefCell::new(Vec::new()),
                connect_users: RefCell::new(fp_session::connect_profile::Users::default()),
                pending_connect_clears: Rc::new(RefCell::new(Vec::new())),
                active_profile_wipes: RefCell::new(BTreeSet::new()),
                fallback_profile: RefCell::new(None),
                profile_retry_allowed: Cell::new(false),
                profile_retry_attempted: Cell::new(false),
                pending_panes: RefCell::new(Vec::new()),
                views: RefCell::new(Vec::new()),
                next_key: Cell::new(1),
                next_pane: Cell::new(1),
                dialogs: RefCell::new(Vec::new()),
                next_dialog: Cell::new(1),
                gdi: RefCell::new(gdi),
                version,
                start_nav: Rc::new(RefCell::new(OfflineNavigation::default())),
                created: Instant::now(),
                stopping: Cell::new(false),
                result: Cell::new(1),
                links,
                me: RefCell::new(Weak::new()),
                stage: Cell::new("native window"),
                application_surface: RefCell::new(None),
                native_browser: RefCell::new(None),
                native_gateway: RefCell::new(None),
                native_context: RefCell::new(None),
                #[cfg(test)]
                native_context_path: RefCell::new(None),
                private_nonce,
                application_buttons: RefCell::new(Vec::new()),
                pending_popups: RefCell::new(HashMap::new()),
                popup_parents: RefCell::new(HashMap::new()),
                cancelled_popups: RefCell::new(BTreeSet::new()),
            });
            *shell.me.borrow_mut() = Rc::downgrade(&shell);
            SHELL.with(|slot| *slot.borrow_mut() = Rc::downgrade(&shell));
            SetTimer(Some(hwnd), INIT, INIT_TIMEOUT_MS, None);
            SetTimer(Some(hwnd), TICK, 250, None);
            if show {
                let _ = ShowWindow(hwnd, SW_SHOW);
            }
            Ok(shell)
        }
    }

    pub(crate) fn native_owner(brain: Box<dyn Brain>) -> Result<Rc<Shell>> {
        let shell = Self::create(
            brain,
            RunMode::Normal,
            Arc::new(Mutex::new(VecDeque::new())),
            false,
        )?;
        unsafe {
            KillTimer(Some(shell.hwnd), INIT)?;
            KillTimer(Some(shell.hwnd), TICK)?;
        }
        Ok(shell)
    }

    pub fn rc(&self) -> Rc<Shell> {
        self.me.borrow().upgrade().expect("the shell is alive")
    }

    pub fn result(&self) -> i32 {
        self.result.get()
    }

    pub fn lifecycle_settled(&self) -> bool {
        self.poll_profile_deletions();
        if self.stopping.get() && self.lifecycle.borrow().exit_awaited() {
            let count = crate::lifecycle::process_count(self.env.borrow().as_ref());
            let alive = self
                .browser_process
                .borrow()
                .as_ref()
                .map(|process| process.alive());
            self.exit_witness.borrow_mut().observe_process(
                &mut self.lifecycle.borrow_mut(),
                count,
                alive,
                Instant::now(),
            );
        }
        self.lifecycle.borrow().settled()
            && self.pending_controllers.get() == 0
            && self.pending_connect_clears.borrow().is_empty()
            && self
                .native_context
                .borrow()
                .as_ref()
                .is_none_or(|context| context.settled())
    }

    /// Called by the shutdown wait. Once a private profile cleanup has been given up (its profile is retried at
    /// the next start), waiting for a graceful browser exit only keeps the app and a half-finished browser
    /// alive; the browser process this app started is ended. Returns true when it did.
    pub fn end_browser_after_given_up_cleanup(&self) -> bool {
        if !self.cleanup_gave_up.get() {
            return false;
        }
        let process = self.browser_process.borrow();
        let Some(process) = process.as_ref() else {
            return false;
        };
        if !process.alive() {
            return false;
        }
        let ended = process.terminate();
        crate::diagnostics::write(
            "webview",
            &format!(
                "a private profile cleanup was given up; the browser process was ended (ok={ended})"
            ),
        );
        true
    }

    pub fn budget_expired(&self, budget: &mut crate::lifecycle::ShutdownBudget) -> bool {
        if let Some(context) = self.native_context.borrow().as_ref()
            && !context.settled()
        {
            return context.expired(budget, self.created.elapsed());
        }
        budget.expired(&self.lifecycle.borrow(), self.created.elapsed())
    }

    pub fn shutdown_budget(&self) -> crate::lifecycle::ShutdownBudget {
        crate::lifecycle::ShutdownBudget::new(self.created.elapsed())
    }

    pub fn lifecycle_stage(&self) -> &'static str {
        self.lifecycle.borrow().pending_stage()
    }

    pub fn font(&self) -> windows::Win32::Graphics::Gdi::HFONT {
        self.gdi.borrow().font
    }

    pub fn instance(&self) -> HINSTANCE {
        self.instance
    }

    pub fn fail(&self, error: Error) {
        crate::diagnostics::write(
            "error",
            &format!(
                "FairPlay failed at {} (HRESULT 0x{:08x}).",
                self.stage.get(),
                error.code().0 as u32
            ),
        );
        let code = crate::browser_events::SelfTestFailure::Engine
            .exit_code(self.mode == RunMode::SelfTest);
        self.result.set(code);
        self.finish(code);
    }

    // ---------------------------------------------------------------- engine

    pub fn start_engine(self: &Rc<Self>, profile: &Profile) -> Result<()> {
        self.profile_retry_allowed.set(
            profile.is_persistent()
                && self.mode == RunMode::Normal
                && !self.profile_retry_attempted.get(),
        );
        let ledger = profile.ledger();
        let sweep = ledger.sweep_batch().map_err(|_| {
            crate::diagnostics::write(
                "webview",
                "private browser cleanup cursor could not be safely advanced",
            );
            Error::from(E_FAIL)
        })?;
        *self.profile_sweep.borrow_mut() = sweep.into_iter().collect();
        *self.profile_ledger.borrow_mut() = Some(ledger);
        self.stage.set("environment creation");
        let weak = Rc::downgrade(self);
        let options: ICoreWebView2EnvironmentOptions =
            CoreWebView2EnvironmentOptions::default().into();
        unsafe {
            options.SetAdditionalBrowserArguments(w!("--disable-features=Translate,TouchpadOverscrollHistoryNavigation --disable-background-networking"))?;
            options
                .cast::<ICoreWebView2EnvironmentOptions2>()?
                .SetExclusiveUserDataFolderAccess(true)?;
            self.lifecycle.borrow_mut().environment_requested();
            let result = CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                &HSTRING::from(profile.path().as_os_str()),
                &options,
                &CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
                    move |status, environment| {
                        let Some(shell) = weak.upgrade() else {
                            return Ok(());
                        };
                        shell.lifecycle.borrow_mut().environment_completed();
                        match status
                            .and_then(|()| environment.ok_or_else(|| Error::from(E_POINTER)))
                        {
                            Ok(environment) => {
                                shell.profile_retry_allowed.set(false);
                                if let Err(error) = shell.environment_ready(environment) {
                                    shell.fail(error);
                                }
                            }
                            Err(error) => match shell.retry_profile(&error) {
                                Ok(true) => {}
                                Ok(false) => shell.fail(error),
                                Err(retry_error) => shell.fail(retry_error),
                            },
                        }
                        Ok(())
                    },
                )),
            );
            if let Err(error) = &result {
                self.lifecycle.borrow_mut().environment_completed();
                if self.retry_profile(error)? {
                    return Ok(());
                }
            }
            result
        }
    }

    fn retry_profile(self: &Rc<Self>, error: &Error) -> Result<bool> {
        if self.stopping.get()
            || !self.profile_retry_allowed.replace(false)
            || self.profile_retry_attempted.replace(true)
        {
            return Ok(false);
        }
        crate::diagnostics::write(
            "webview-init",
            &format!(
                "persistent profile environment failed; retrying temporary profile (HRESULT 0x{:08x})",
                error.code().0 as u32
            ),
        );
        self.application_event(fp_app::api::Event::GuardEvent {
            kind: "client_webview_profile_error".into(),
            detail: "persistent browser profile unavailable".into(),
        });
        let mut profile = Profile::new().map_err(|_| Error::from(E_FAIL))?;
        profile.browser_requested();
        *self.fallback_profile.borrow_mut() = Some(profile);
        let profile = self.fallback_profile.borrow();
        self.start_engine(profile.as_ref().expect("temporary profile installed"))?;
        Ok(true)
    }

    pub(crate) fn cleanup_fallback_profile(&self, stopped: bool) -> bool {
        if let Some(context) = self.native_context.borrow().as_ref()
            && (!stopped || !context.release())
        {
            return false;
        }
        let mut profile = self.fallback_profile.borrow_mut();
        if let Some(profile) = profile.as_mut()
            && profile.cleanup(stopped).is_err()
        {
            crate::diagnostics::write(
                "webview",
                "temporary fallback profile cleanup retained uncertain data",
            );
            return false;
        }
        profile.take();
        true
    }

    fn environment_ready(self: &Rc<Self>, environment: ICoreWebView2Environment) -> Result<()> {
        self.stage.set("environment ready");
        let weak_exit = Rc::downgrade(self);
        let mut token = 0;
        unsafe {
            environment
                .cast::<ICoreWebView2Environment5>()?
                .add_BrowserProcessExited(
                    &BrowserProcessExitedEventHandler::create(Box::new(move |_, _| {
                        if let Some(shell) = weak_exit.upgrade() {
                            shell.lifecycle.borrow_mut().browser_exited();
                            if !shell.stopping.get() {
                                shell.stage.set("browser process exit");
                                shell.fail(Error::from(E_FAIL));
                            }
                        }
                        Ok(())
                    })),
                    &mut token,
                )?;
        }
        *self.env.borrow_mut() = Some(environment);
        let pending: Vec<PendingPane> = std::mem::take(&mut *self.pending_panes.borrow_mut());
        for p in pending {
            self.make_pane(p.parent, p.spec, p.done);
        }
        self.sweep_next_profile();
        Ok(())
    }

    pub fn create_pane(self: &Rc<Self>, parent: HWND, spec: PaneSpec, done: PaneDone) {
        if self
            .view_by_key(spec.params.view)
            .is_some_and(|view| view.state.borrow().university_profile)
        {
            let context = match self.university_context() {
                Ok(context) => context,
                Err(error) => {
                    done(self, Err(error));
                    return;
                }
            };
            let weak = Rc::downgrade(self);
            context.environment(Box::new(move |environment| {
                if let Some(shell) = weak.upgrade() {
                    match environment {
                        Ok(environment) => shell.make_pane_in(parent, spec, done, environment),
                        Err(error) => done(&shell, Err(error)),
                    }
                }
            }));
            return;
        }
        if self.env.borrow().is_some() {
            self.make_pane(parent, spec, done);
        } else {
            self.pending_panes
                .borrow_mut()
                .push(PendingPane { parent, spec, done });
        }
    }

    fn university_context(self: &Rc<Self>) -> Result<Rc<crate::native_context::Context>> {
        if let Some(context) = self.native_context.borrow().clone() {
            return Ok(context);
        }
        #[cfg(test)]
        let override_path = self.native_context_path.borrow().clone();
        #[cfg(not(test))]
        let override_path: Option<std::path::PathBuf> = None;
        let path = match override_path {
            Some(path) => path,
            None => fp_app::win::data_dir()
                .map_err(|_| Error::from(E_FAIL))?
                .join("university-browser"),
        };
        let weak = Rc::downgrade(self);
        let context = crate::native_context::Context::new(
            path,
            Rc::new(move || {
                if let Some(shell) = weak.upgrade().filter(|shell| !shell.stopping.get()) {
                    let views: Vec<_> = shell
                        .views()
                        .into_iter()
                        .filter(|view| view.state.borrow().university_profile)
                        .map(|view| view.brain_id)
                        .collect();
                    for view in views {
                        shell.application_event(fp_app::api::Event::ProcessFailed {
                            view,
                            kind: fp_app::api::ProcessFailure::Crashed,
                        });
                    }
                }
            }),
        )?;
        *self.native_context.borrow_mut() = Some(context.clone());
        Ok(context)
    }

    fn make_pane(self: &Rc<Self>, parent: HWND, spec: PaneSpec, done: PaneDone) {
        if self.stopping.get() {
            return;
        }
        let Some(environment) = self.env.borrow().clone() else {
            return;
        };
        self.make_pane_in(parent, spec, done, environment);
    }

    fn make_pane_in(
        self: &Rc<Self>,
        parent: HWND,
        spec: PaneSpec,
        done: PaneDone,
        environment: ICoreWebView2Environment,
    ) {
        if self.stopping.get() {
            return;
        }
        if spec.params.view < DIALOG_BASE && self.view_by_key(spec.params.view).is_none() {
            done(self, Err(Error::from(E_FAIL)));
            return;
        }
        let id = self.next_pane.get();
        self.next_pane.set(id + 1);
        let popup_profile = self.view_by_key(spec.params.view).and_then(|view| {
            self.pending_popups
                .borrow()
                .get(&view.brain_id)
                .map(|popup| popup.profile.clone())
        });
        let borrowed_owner = self
            .view_by_key(spec.params.view)
            .and_then(|view| view.state.borrow().borrowed_private_owner);
        let borrowed_profile = borrowed_owner
            .and_then(|owner| self.view_by_key(owner))
            .filter(|owner| !owner.state.borrow().closing)
            .and_then(|owner| owner.state.borrow().private_profile.clone());
        if borrowed_owner.is_some() && borrowed_profile.is_none() {
            done(self, Err(Error::from(E_FAIL)));
            return;
        }
        let popup_profile = popup_profile.or(borrowed_profile);
        let private_owner = spec.params.private && popup_profile.is_none();
        let profile = if let Some(profile) = popup_profile {
            profile
        } else if spec.params.private {
            format!("fpv{}-{}-{id}", spec.params.view, self.private_nonce)
        } else {
            spec.profile.clone()
        };
        if private_owner
            && self
                .profile_ledger
                .borrow()
                .as_ref()
                .is_none_or(|ledger| ledger.add(&profile).is_err())
        {
            done(self, Err(Error::from(E_FAIL)));
            return;
        }
        if private_owner && let Some(view) = self.view_by_key(spec.params.view) {
            view.state.borrow_mut().private_profile = Some(profile.clone());
        }
        let private = spec.params.private;
        let slot = Rc::new(RefCell::new(Some((spec, done))));
        let weak = Rc::downgrade(self);
        let slot_cb = slot.clone();
        let env_cb = environment.clone();
        let requested = Cell::new(false);
        let started = (|| -> Result<()> {
            let env10 = environment.cast::<ICoreWebView2Environment10>()?;
            unsafe {
                let options = env10.CreateCoreWebView2ControllerOptions()?;
                options.SetIsInPrivateModeEnabled(private)?;
                options.SetProfileName(&HSTRING::from(profile.as_str()))?;
                requested.set(true);
                self.lifecycle.borrow_mut().controller_requested();
                self.pending_controllers
                    .set(self.pending_controllers.get() + 1);
                env10.CreateCoreWebView2ControllerWithOptions(
                    parent,
                    &options,
                    &CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                        move |status, controller| {
                            let Some(shell) = weak.upgrade() else {
                                if let Some(controller) = controller {
                                    let _ = controller.Close();
                                }
                                return Ok(());
                            };
                            let pending = slot_cb.borrow_mut().take();
                            let Some((spec, done)) = pending else {
                                shell.close_unowned_controller(controller);
                                return Ok(());
                            };
                            let _completion = ControllerCompletion(&shell);
                            if shell.stopping.get() {
                                if let Some(controller) = controller {
                                    let _ = controller.Close();
                                }
                                return Ok(());
                            }
                            let sink: Weak<dyn PaneSink> = {
                                let rc: Rc<dyn PaneSink> = shell.clone();
                                Rc::downgrade(&rc)
                            };
                            let phase = Cell::new("controller completion");
                            let created = match controller {
                                Some(controller) => {
                                    crate::pane::initialize_controller(&controller, || {
                                        status?;
                                        phase.set("controller visibility");
                                        controller.SetIsVisible(false)?;
                                        phase.set("pane initialization");
                                        Pane::create(
                                            id,
                                            spec.params,
                                            controller.clone(),
                                            sink,
                                            &env_cb,
                                            spec.policy,
                                        )
                                    })
                                }
                                None => Err(status.err().unwrap_or_else(|| Error::from(E_POINTER))),
                            };
                            if let Err(error) = &created {
                                report_controller_failure(parent, phase.get(), error);
                            }
                            done(&shell, created);
                            Ok(())
                        },
                    )),
                )
            }
        })();
        if let Err(error) = started {
            report_controller_failure(parent, "controller request", &error);
            let callback = if requested.get() {
                self.take_controller_completion(&slot)
            } else {
                slot.borrow_mut().take()
            };
            if let Some((_, done)) = callback {
                done(self, Err(error));
            }
        }
    }

    fn take_controller_completion<T>(&self, slot: &RefCell<Option<T>>) -> Option<T> {
        let pending = slot.borrow_mut().take();
        if pending.is_some() {
            self.controller_completed();
        }
        pending
    }

    fn close_unowned_controller(&self, controller: Option<ICoreWebView2Controller>) {
        if let Some(controller) = controller {
            self.lifecycle.borrow_mut().controller_callback_started();
            self.pending_controllers
                .set(self.pending_controllers.get() + 1);
            let _completion = ControllerCompletion(self);
            unsafe {
                let _ = controller.Close();
            }
        }
    }

    fn controller_completed(&self) {
        let left = self.pending_controllers.get().saturating_sub(1);
        self.pending_controllers.set(left);
        if left == 0 {
            self.lifecycle.borrow_mut().controller_completed();
        }
    }

    // ---------------------------------------------------------------- views

    fn views(&self) -> Vec<Rc<View>> {
        self.views.borrow().clone()
    }

    fn view_by_key(&self, key: u32) -> Option<Rc<View>> {
        self.views.borrow().iter().find(|v| v.key == key).cloned()
    }

    fn view_of_kind(&self, kind: ViewKind) -> Option<Rc<View>> {
        self.views.borrow().iter().find(|v| v.kind == kind).cloned()
    }

    fn view_by_brain(&self, id: u32) -> Option<Rc<View>> {
        self.views
            .borrow()
            .iter()
            .find(|v| v.brain_id == id && id != 0)
            .cloned()
    }

    fn top_view(&self) -> Option<Rc<View>> {
        self.views
            .borrow()
            .iter()
            .rev()
            .find(|v| v.state.borrow().shown)
            .cloned()
    }

    fn create_view(
        &self,
        kind: ViewKind,
        brain_id: u32,
        rules: Rules,
        title: &str,
    ) -> Result<Rc<View>> {
        let spec = toolbar_spec(kind);
        let gdi = self.gdi.borrow();
        let hwnd = self.hwnd;
        let inst = self.instance;
        let key = self.next_key.get();
        self.next_key.set(key + 1);
        let tab_stop = WS_TABSTOP;
        let mut buttons = Vec::new();
        for tool in spec.left.iter().chain(spec.right.iter()) {
            let b = child(
                hwnd,
                inst,
                w!("BUTTON"),
                ui::tool_label(*tool, kind),
                WINDOW_STYLE(BS_PUSHBUTTON as u32) | tab_stop,
                WINDOW_EX_STYLE::default(),
                tool.id(),
                gdi.font,
            )?;
            buttons.push((*tool, b));
        }
        let mut slots = Vec::new();
        let mut address = None;
        for slot in spec.slots {
            let (text, font) = match slot {
                Slot::Badge => (ui::BADGE_TEXT, gdi.bold),
                Slot::LockedTag => (ui::LOCKED_TEXT, gdi.bold),
                Slot::Title => (title, gdi.bold),
                Slot::Clock => ("--:--", gdi.mono),
                _ => ("", gdi.font),
            };
            if *slot == Slot::Address {
                let edit = child(
                    hwnd,
                    inst,
                    w!("EDIT"),
                    "",
                    WINDOW_STYLE(ES_AUTOHSCROLL as u32) | tab_stop,
                    WS_EX_CLIENTEDGE,
                    ID_ADDRESS,
                    gdi.font,
                )?;
                unsafe {
                    SendMessageW(
                        edit,
                        EM_SETCUEBANNER,
                        Some(WPARAM(1)),
                        Some(LPARAM(w!("Search or enter website").as_ptr() as isize)),
                    );
                    let old = SetWindowLongPtrW(
                        edit,
                        GWLP_WNDPROC,
                        edit_proc as *const () as usize as isize,
                    );
                    OLD_EDIT.with(|c| c.set(old));
                }
                address = Some(edit);
                slots.push((*slot, edit));
                continue;
            }
            let s = child(
                hwnd,
                inst,
                w!("STATIC"),
                text,
                WINDOW_STYLE(SS_LEFT.0 | SS_NOPREFIX.0 | SS_ENDELLIPSIS.0),
                WINDOW_EX_STYLE::default(),
                0,
                font,
            )?;
            slots.push((*slot, s));
        }
        let message = if spec.message_bar {
            Some(child(
                hwnd,
                inst,
                w!("STATIC"),
                "",
                WINDOW_STYLE(SS_LEFT.0 | SS_NOPREFIX.0 | SS_CENTERIMAGE.0),
                WINDOW_EX_STYLE::default(),
                0,
                gdi.font,
            )?)
        } else {
            None
        };
        let bar = if spec.loading_bar {
            Some(child(
                hwnd,
                inst,
                w!("STATIC"),
                "",
                WINDOW_STYLE(SS_LEFT.0),
                WINDOW_EX_STYLE::default(),
                0,
                gdi.font,
            )?)
        } else {
            None
        };
        let cover = child(
            hwnd,
            inst,
            w!("STATIC"),
            "",
            WINDOW_STYLE(SS_CENTER.0 | SS_CENTERIMAGE.0 | SS_NOPREFIX.0),
            WINDOW_EX_STYLE::default(),
            0,
            gdi.bold,
        )?;
        drop(gdi);
        let view = Rc::new(View {
            key,
            brain_id,
            kind,
            spec,
            rules,
            buttons,
            slots,
            address,
            message,
            bar,
            cover,
            tabs: RefCell::new(Vec::new()),
            overlay_controls: RefCell::new(Vec::new()),
            panes: RefCell::new(Vec::new()),
            active: Cell::new(0),
            state: RefCell::new(ViewState::new()),
            closed_controls: Cell::new(false),
            tab_count: Rc::new(Cell::new(0)),
        });
        view.state.borrow_mut().title = title.to_owned();
        self.views.borrow_mut().push(view.clone());
        Ok(view)
    }

    /// Opens one more pane in a view; `url` is loaded as soon as the pane exists.
    fn add_pane(self: &Rc<Self>, view: &Rc<View>, tab_kind: TabKind, url: Option<String>) {
        let policy: Box<dyn crate::policy::PanePolicy> = if view.kind == ViewKind::Start {
            Box::new(HostedPagePolicy::new(self.start_nav.clone()))
        } else {
            view.rules.policy(tab_kind, view.tab_count.clone())
        };
        let spec = PaneSpec {
            params: PaneParams {
                view: view.key,
                filter: if self.mode == RunMode::SelfTest
                    || (self.brain.borrow().application().is_some() && view.kind != ViewKind::Start)
                {
                    Filter::All
                } else {
                    filter_for(view.kind)
                },
                messages: messages_for(view.kind),
                // The connect profile is a normal (not InPrivate) persistent profile.
                private: {
                    let st = view.state.borrow();
                    !(st.shared_profile || st.connect_profile)
                },
                block_clipboard: view.kind == ViewKind::ConnectExam,
                challenge_gate: view.kind == ViewKind::Site,
            },
            policy,
            profile: if view.state.borrow().connect_profile {
                fp_session::connect_profile::PROFILE_NAME.to_owned()
            } else if view.state.borrow().shared_profile {
                "Default".to_owned()
            } else {
                format!("fpv{}", view.key)
            },
        };
        view.tab_count.set(view.tab_count.get() + 1);
        let view_key = view.key;
        self.create_pane(
            self.hwnd,
            spec,
            Box::new(move |shell, created| {
                let Some(view) = shell.view_by_key(view_key) else {
                    if let Ok(pane) = created {
                        let _ = pane.close();
                    }
                    return;
                };
                match created {
                    Ok(pane) => {
                        view.panes.borrow_mut().push(pane.clone());
                        let first = view.panes.borrow().len() == 1;
                        if first {
                            view.active.set(0);
                        }
                        let url = url.or_else(|| view.state.borrow_mut().pending_url.take());
                        // The first view of the connect profile in this run clears whatever
                        // personal data an earlier run left, before any page (and before the
                        // application learns the view is ready to navigate).
                        let clear_first = first
                            && std::mem::take(&mut view.state.borrow_mut().clear_before_first_page);
                        let proceed = {
                            let view = view.clone();
                            let pane = pane.clone();
                            move |shell: &Rc<Shell>| {
                                let awaiting_popup =
                                    shell.pending_popups.borrow().contains_key(&view.brain_id);
                                if first && awaiting_popup {
                                    let weak_shell = Rc::downgrade(shell);
                                    let weak_pane = Rc::downgrade(&pane);
                                    let child = view.brain_id;
                                    pane.when_scripts_ready(Box::new(move |ready| {
                                        if let (Some(shell), Some(pane)) =
                                            (weak_shell.upgrade(), weak_pane.upgrade())
                                        {
                                            shell.complete_popup(child, &pane, ready);
                                        }
                                    }));
                                } else if first && view.brain_id != 0 {
                                    shell.application_event(fp_app::api::Event::ViewReady {
                                        view: view.brain_id,
                                    });
                                }
                                if view.kind == ViewKind::Start {
                                    shell.start_nav.borrow_mut().arm();
                                    let _ = pane.navigate_to_string(pages::START_HTML);
                                } else if let Some(url) = url
                                    && let Err(error) = pane.navigate(&url)
                                {
                                    crate::diagnostics::write("webview", &format!(
                                        "Browser initial navigation failed: view={} key={} HRESULT 0x{:08x}",
                                        view.brain_id, view.key, error.code().0 as u32
                                    ));
                                    shell.application_event(fp_app::api::Event::ViewFailed {
                                        view: view.brain_id,
                                        reason: "browser navigation failed".into(),
                                    });
                                }
                                shell.refresh_tabs(&view);
                                shell.layout();
                            }
                        };
                        if clear_first {
                            let weak = Rc::downgrade(shell);
                            let key = view.key;
                            pane.clear_personal_data(Box::new(move |_cleared| {
                                // A failed clear is logged by the pane; the view still opens (as C#).
                                if let Some(shell) = weak.upgrade().filter(|shell| {
                                    !shell.stopping.get()
                                        && shell
                                            .view_by_key(key)
                                            .is_some_and(|view| !view.state.borrow().closing)
                                }) {
                                    proceed(&shell);
                                }
                            }));
                        } else {
                            proceed(shell);
                        }
                    }
                    Err(error) => {
                        crate::diagnostics::write(
                            "webview",
                            &format!(
                                "Browser pane creation failed: view={} key={} university={} HRESULT 0x{:08x}",
                                view.brain_id,
                                view.key,
                                view.state.borrow().university_profile,
                                error.code().0 as u32
                            ),
                        );
                        shell.application_event(fp_app::api::Event::ViewFailed {
                            view: view.brain_id,
                            reason: format!(
                                "browser creation failed: {:08x}",
                                error.code().0 as u32
                            ),
                        });
                        view.tab_count.set(view.tab_count.get().saturating_sub(1));
                        if view.kind == ViewKind::Site {
                            shell.set_message(&view, ui::SITE_FAILED, true);
                        } else if view.kind == ViewKind::Start {
                            shell.fail(error);
                        }
                    }
                }
            }),
        );
    }

    /// What a shutdown that is still waiting is waiting for (written to the diagnostic log every few seconds):
    /// the lifecycle, each profile operation's state, the pending connect clears and wipes, and what the browser
    /// processes are doing (CPU time and disk bytes), so a slow browser is told apart from a blocked one.
    pub(crate) fn report_shutdown_wait(&self, label: &str) {
        let deletions: Vec<String> = self
            .profile_deletions
            .borrow()
            .iter()
            .map(|deletion| deletion.diagnostic_state())
            .collect();
        let write = |text: String| crate::diagnostics::write("webview", &text);
        write(format!(
            "{label}: stage={} connect_clears={} queued_wipes={} active_wipes={} pending_controllers={} {}",
            self.lifecycle.borrow().pending_stage(),
            self.pending_connect_clears.borrow().len(),
            self.pending_profile_wipes.borrow().len(),
            self.active_profile_wipes.borrow().len(),
            self.pending_controllers.get(),
            crate::lifecycle::process_snapshot(self.env.borrow().as_ref()),
        ));
        for deletion in deletions {
            write(format!("{label}: deletion {deletion}"));
        }
        write(format!(
            "{label}: {}",
            crate::lifecycle::process_activity(self.env.borrow().as_ref())
        ));
        write(format!("{label}: {}", self.lifecycle.borrow().trace_text()));
    }

    pub(crate) fn lifecycle_diagnostic(&self) -> String {
        let environment = self.env.borrow().clone();
        let processes = crate::lifecycle::process_snapshot(environment.as_ref());
        format!(
            "processes={} stage={} state={:?}",
            processes,
            self.stage.get(),
            self.lifecycle.borrow()
        )
    }

    /// A view of the shared connect profile opens (owner decision 2026-12-07). The first one of the
    /// run clears stale personal data before its first page.
    fn join_connect_profile(&self, view: &Rc<View>) {
        let joined = self.connect_users.borrow_mut().acquire();
        let mut state = view.state.borrow_mut();
        state.connect_profile = true;
        state.clear_before_first_page = joined == fp_session::connect_profile::Joined::First;
    }

    /// The last view of the connect profile closes: the personal data is cleared (the disk cache
    /// stays) while its page still exists, then its panes close. A clear that does not answer
    /// within the deadline does not keep the panes open.
    fn clear_connect_profile_then_close(&self, panes: Vec<Rc<Pane>>) {
        let Some(first) = panes.first().cloned() else {
            return;
        };
        self.pending_connect_clears
            .borrow_mut()
            .push(PendingConnectClear {
                panes,
                deadline: Instant::now() + Duration::from_secs(10),
            });
        let pending = self.pending_connect_clears.clone();
        let identity = first.clone();
        first.clear_personal_data(Box::new(move |_cleared| {
            let entry = {
                let mut list = pending.borrow_mut();
                list.iter()
                    .position(|entry| entry.panes.iter().any(|pane| Rc::ptr_eq(pane, &identity)))
                    .map(|index| list.remove(index))
            };
            if let Some(entry) = entry {
                for pane in entry.panes {
                    let _ = pane.close();
                }
            }
        }));
    }

    /// Closes the panes of the connect clears whose deadline passed without an answer.
    fn close_expired_connect_clears(&self) {
        let now = Instant::now();
        let due: Vec<PendingConnectClear> = {
            let mut list = self.pending_connect_clears.borrow_mut();
            let all = std::mem::take(&mut *list);
            let (due, keep): (Vec<_>, Vec<_>) =
                all.into_iter().partition(|entry| entry.deadline <= now);
            *list = keep;
            due
        };
        for entry in due {
            crate::diagnostics::write(
                "webview",
                "connect profile clear did not answer in time; its panes were closed",
            );
            for pane in entry.panes {
                let _ = pane.close();
            }
        }
    }

    fn poll_profile_deletions(&self) {
        self.close_expired_connect_clears();
        let queued = std::mem::take(&mut *self.pending_profile_wipes.borrow_mut());
        for wipe in queued {
            if Instant::now() >= wipe.deadline {
                wipe.pane.mark_data_cleared(false);
                self.active_profile_wipes.borrow_mut().remove(&wipe.pane.id);
                self.lifecycle.borrow_mut().cleanup_completed();
                (wipe.done)(false);
                crate::diagnostics::write(
                    "webview",
                    "private profile cleanup timed out waiting for controller completion",
                );
            } else if self.pending_controllers.get() == 0 {
                self.start_profile_wipe(wipe);
            } else {
                self.pending_profile_wipes.borrow_mut().push(wipe);
            }
        }
        let pending = self.profile_deletions.borrow().clone();
        for deletion in pending {
            deletion.poll();
        }
        self.profile_deletions
            .borrow_mut()
            .retain(|deletion| !deletion.finished());
    }

    fn delete_profile_before(
        &self,
        profile: ICoreWebView2Profile,
        done: Box<dyn FnOnce(bool)>,
        deadline: Instant,
        close_controller: Box<dyn FnOnce() -> Result<()>>,
        clear_only: bool,
    ) {
        let ledger = self.profile_ledger.borrow().clone();
        let Some(ledger) = ledger else {
            let _ = close_controller();
            done(false);
            return;
        };
        self.lifecycle.borrow_mut().cleanup_requested();
        let weak = self.me.borrow().clone();
        let start = if clear_only {
            crate::private_profiles::Deletion::start_clear
        } else {
            crate::private_profiles::Deletion::start
        };
        let deletion = start(
            profile,
            ledger,
            Box::new(move |ok| {
                if let Some(shell) = weak.upgrade() {
                    shell.lifecycle.borrow_mut().cleanup_completed();
                }
                done(ok);
            }),
            deadline,
            close_controller,
        );
        self.profile_deletions.borrow_mut().push(deletion);
    }

    pub(crate) fn wipe_pane(&self, pane: &Rc<Pane>) {
        self.clean_pane(pane, false, Box::new(|_| {}));
    }

    fn clean_pane(&self, pane: &Rc<Pane>, clear_only: bool, done: ProfileCleanupDone) {
        let inserted = self.active_profile_wipes.borrow_mut().insert(pane.id);
        if !inserted {
            done(false);
            return;
        }
        let wipe = PendingProfileWipe {
            pane: pane.clone(),
            deadline: Instant::now() + PROFILE_WIPE_BUDGET,
            clear_only,
            done,
        };
        self.lifecycle.borrow_mut().cleanup_requested();
        if pane.close().is_err() {
            self.active_profile_wipes.borrow_mut().remove(&pane.id);
            self.lifecycle.borrow_mut().cleanup_completed();
            (wipe.done)(false);
            return;
        }
        if self.pending_controllers.get() == 0 {
            self.start_profile_wipe(wipe);
        } else {
            self.pending_profile_wipes.borrow_mut().push(wipe);
        }
    }

    fn start_profile_wipe(&self, wipe: PendingProfileWipe) {
        let weak = Rc::downgrade(&wipe.pane);
        let shell = self.me.borrow().clone();
        let pane_id = wipe.pane.id;
        crate::diagnostics::write(
            "webview",
            &format!(
                "profile wipe: cleanup controller requested {} ms after the wipe request",
                Instant::now()
                    .saturating_duration_since(wipe.deadline - PROFILE_WIPE_BUDGET)
                    .as_millis()
            ),
        );
        let owner = self.me.borrow().upgrade();
        let done: Box<dyn FnOnce(bool)> = Box::new(move |ok| {
            if let Some(shell) = shell.upgrade() {
                shell.active_profile_wipes.borrow_mut().remove(&pane_id);
            }
            if let Some(pane) = weak.upgrade() {
                pane.mark_data_cleared(ok);
            }
            if !ok {
                eprintln!("Private browser profile cleanup will be retried on the next start.");
                if let Some(shell) = shell.upgrade() {
                    shell.cleanup_gave_up.set(true);
                }
            }
            (wipe.done)(ok);
        });
        if let Some(owner) = owner {
            owner.create_profile_operation(
                wipe.pane.profile_name().to_owned(),
                done,
                wipe.deadline,
                wipe.clear_only,
            );
        } else {
            done(false);
        }
        self.lifecycle.borrow_mut().cleanup_completed();
    }

    fn sweep_next_profile(self: &Rc<Self>) {
        if self.stopping.get() {
            return;
        }
        let next = self.profile_sweep.borrow_mut().pop_front();
        let Some(name) = next else {
            return;
        };
        let weak = Rc::downgrade(self);
        self.create_profile_cleanup(
            name,
            Box::new(move |ok| {
                if !ok {
                    eprintln!("An old private browser profile remains queued for cleanup.");
                }
                if let Some(shell) = weak.upgrade() {
                    shell.sweep_next_profile();
                }
            }),
            Instant::now() + PROFILE_WIPE_BUDGET,
        );
    }

    fn create_profile_cleanup(
        self: &Rc<Self>,
        name: String,
        done: Box<dyn FnOnce(bool)>,
        deadline: Instant,
    ) {
        self.create_profile_operation(name, done, deadline, false);
    }

    fn create_profile_operation(
        self: &Rc<Self>,
        name: String,
        done: ProfileCleanupDone,
        deadline: Instant,
        clear_only: bool,
    ) {
        let environment = self.env.borrow().clone();
        let valid = self.profile_ledger.borrow().as_ref().is_some_and(|ledger| {
            ledger
                .names()
                .iter()
                .any(|entry| entry.eq_ignore_ascii_case(&name))
        });
        let Some(environment) = environment.filter(|_| valid && Instant::now() < deadline) else {
            done(false);
            return;
        };
        let weak = Rc::downgrade(self);
        let slot = Rc::new(RefCell::new(Some(done)));
        let slot_cb = slot.clone();
        let requested = Cell::new(false);
        let controller_requested_at = Instant::now();
        let result = (|| -> Result<()> {
            let environment = environment.cast::<ICoreWebView2Environment10>()?;
            unsafe {
                let options = environment.CreateCoreWebView2ControllerOptions()?;
                options.SetIsInPrivateModeEnabled(true)?;
                options.SetProfileName(&HSTRING::from(name))?;
                requested.set(true);
                self.lifecycle.borrow_mut().controller_requested();
                self.pending_controllers
                    .set(self.pending_controllers.get() + 1);
                environment.CreateCoreWebView2ControllerWithOptions(
                    HWND_MESSAGE,
                    &options,
                    &CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                        move |status, controller| {
                            crate::diagnostics::write(
                                "webview",
                                &format!(
                                    "profile wipe: cleanup controller ready after {} ms (ok={})",
                                    controller_requested_at.elapsed().as_millis(),
                                    status.is_ok()
                                ),
                            );
                            if let Some(shell) = weak.upgrade() {
                                shell.complete_profile_cleanup_request(
                                    &slot_cb, status, controller, deadline, clear_only,
                                );
                            } else if let Some(controller) = controller {
                                let _ = controller.Close();
                            }
                            Ok(())
                        },
                    )),
                )
            }
        })();
        if result.is_err() {
            let done = if requested.get() {
                self.take_controller_completion(&slot)
            } else {
                slot.borrow_mut().take()
            };
            if let Some(done) = done {
                done(false);
            }
        }
    }

    fn complete_profile_cleanup_request(
        &self,
        slot: &RefCell<Option<ProfileCleanupDone>>,
        status: Result<()>,
        controller: Option<ICoreWebView2Controller>,
        deadline: Instant,
        clear_only: bool,
    ) {
        let done = slot.borrow_mut().take();
        if let Some(done) = done {
            let _completion = ControllerCompletion(self);
            self.complete_profile_cleanup(
                status,
                controller,
                done,
                deadline,
                |controller| unsafe { controller.Close() },
                clear_only,
            );
        } else {
            self.close_unowned_controller(controller);
        }
    }

    fn complete_profile_cleanup(
        &self,
        status: Result<()>,
        controller: Option<ICoreWebView2Controller>,
        done: Box<dyn FnOnce(bool)>,
        deadline: Instant,
        close: impl FnOnce(&ICoreWebView2Controller) -> Result<()> + 'static,
        clear_only: bool,
    ) {
        let profile = status.and_then(|()| {
            let controller = controller.as_ref().ok_or_else(|| Error::from(E_POINTER))?;
            unsafe {
                controller.SetIsVisible(false)?;
                controller
                    .CoreWebView2()?
                    .cast::<ICoreWebView2_13>()?
                    .Profile()
            }
        });
        match profile {
            Ok(profile) => self.delete_profile_before(
                profile,
                done,
                deadline,
                Box::new(move || controller.as_ref().map(close).transpose().map(|_| ())),
                clear_only,
            ),
            Err(_) => {
                if let Some(controller) = controller {
                    let _ = close(&controller);
                }
                done(false);
            }
        }
    }

    fn show_view(&self, view: &Rc<View>) {
        {
            let mut views = self.views.borrow_mut();
            if let Some(pos) = views.iter().position(|v| v.key == view.key) {
                let v = views.remove(pos);
                views.push(v);
            }
        }
        view.state.borrow_mut().shown = true;
        self.layout();
        self.update_history_buttons(view);
        if let Some(pane) = view.active_pane() {
            pane.focus();
        }
    }

    fn hide_view_logically(&self, view: &Rc<View>) {
        view.state.borrow_mut().shown = false;
        self.layout();
    }

    fn remove_view(self: &Rc<Self>, view: &Rc<View>, wipe: bool) {
        let already_closing = view.state.borrow().closing;
        view.state.borrow_mut().closing = true;
        // The connect profile is shared by the site browser, the exam lock and its tabs: a close
        // never wipes it on request (the lock never clears it); only the last view to close
        // clears the personal data.
        let connect = view.state.borrow().connect_profile;
        let clear_connect = connect
            && !already_closing
            && fp_session::connect_profile::close_action(
                wipe,
                self.connect_users.borrow_mut().release(),
            ) == fp_session::connect_profile::CloseAction::ClearPersonalDataThenClose;
        let wipe = wipe && !connect && view.state.borrow().borrowed_private_owner.is_none();
        let children: Vec<_> = self
            .popup_parents
            .borrow()
            .iter()
            .filter_map(|(child, parent)| (*parent == view.key).then_some(*child))
            .collect();
        for child in children {
            if let Some(child_view) = self.view_by_brain(child) {
                self.remove_view(&child_view, false);
            } else {
                self.cancelled_popups.borrow_mut().insert(child);
                let request = self.pending_popups.borrow_mut().remove(&child);
                drop(request);
                self.popup_parents.borrow_mut().remove(&child);
            }
        }
        let request = self.pending_popups.borrow_mut().remove(&view.brain_id);
        drop(request);
        self.popup_parents.borrow_mut().remove(&view.brain_id);
        let panes: Vec<_> = view.panes.borrow_mut().drain(..).collect();
        if clear_connect && !self.stopping.get() && !panes.is_empty() {
            self.clear_connect_profile_then_close(panes);
        } else {
            for pane in panes {
                if wipe && !view.state.borrow().university_profile {
                    self.wipe_pane(&pane);
                } else {
                    let _ = pane.close();
                }
            }
        }
        view.destroy_controls();
        self.views.borrow_mut().retain(|v| v.key != view.key);
        self.layout();
    }

    // ---------------------------------------------------------------- layout and paint

    pub fn layout(&self) {
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut rc);
        }
        let (w, mut h) = (rc.right, rc.bottom);
        {
            let buttons = self.application_buttons.borrow();
            let panel = self
                .top_view()
                .is_some_and(|view| crate::panel_policy::owns_controls(view.kind));
            if panel {
                for (hwnd, _) in buttons.iter() {
                    hide(*hwnd);
                }
            } else if !buttons.is_empty() {
                h = (h - 40).max(0);
                let width = (w / buttons.len() as i32).max(40);
                for (index, (hwnd, _)) in buttons.iter().enumerate() {
                    place(*hwnd, index as i32 * width + 4, h + 4, width - 8, 30, true);
                }
            }
        }
        let dpi = self.gdi.borrow().dpi;
        let ver = scale(VERSION_ROW, dpi);
        place(
            self.version,
            scale(16, dpi),
            h - ver + scale(3, dpi),
            (w - scale(32, dpi)).max(0),
            scale(18, dpi),
            true,
        );
        let top = self.top_view();
        for view in self.views() {
            if top.as_ref().is_some_and(|t| t.key == view.key) {
                self.layout_view(&view, w, (h - ver).max(0), dpi);
            } else {
                self.hide_view_physically(&view);
            }
        }
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(self.hwnd), None, true);
        }
    }

    fn hide_view_physically(&self, view: &View) {
        for c in view.all_controls() {
            hide(c);
        }
        for pane in view.panes.borrow().iter() {
            pane.set_visible(false);
        }
    }

    fn layout_view(&self, view: &Rc<View>, w: i32, h: i32, dpi: u32) {
        for c in view.all_controls() {
            hide(c);
        }
        let st_hidden;
        let overlay;
        let cover;
        let message;
        {
            let st = view.state.borrow();
            st_hidden = st.hidden.clone();
            overlay = st.overlay.is_some();
            cover = st.cover.is_some();
            message = st.message.is_some();
        }
        let tb_h = scale(view.spec.height, dpi);
        let (pad, gap) = (
            scale(if view.kind == ViewKind::Site { 12 } else { 16 }, dpi),
            scale(6, dpi),
        );
        let bh = scale(34, dpi);
        let by = ((tb_h - bh) / 2).max(0);
        let mut x = pad;
        let label_of = |tool: Tool| {
            view.state
                .borrow()
                .labels
                .get(&tool)
                .cloned()
                .unwrap_or_else(|| ui::tool_label(tool, view.kind).to_owned())
        };
        if tb_h > 0 {
            for tool in view.spec.left {
                let Some(hwnd) = view.button(*tool) else {
                    continue;
                };
                if st_hidden.contains(tool) {
                    continue;
                }
                let label = label_of(*tool);
                set_text(hwnd, &label);
                let bw = button_width(&label, dpi);
                place(hwnd, x, by, bw, bh, true);
                x += bw + gap;
            }
            let mut right = w - pad;
            for tool in view.spec.right.iter().rev() {
                let Some(hwnd) = view.button(*tool) else {
                    continue;
                };
                if st_hidden.contains(tool) {
                    continue;
                }
                let label = label_of(*tool);
                set_text(hwnd, &label);
                let bw = button_width(&label, dpi);
                right -= bw;
                place(hwnd, right, by, bw, bh, true);
                right -= gap;
            }
            let st = view.state.borrow();
            let stretch = match view.kind {
                ViewKind::Site => Slot::Address,
                ViewKind::University => Slot::Status,
                ViewKind::Box | ViewKind::Homework => Slot::Title,
                _ => Slot::Notice,
            };
            let fixed = |slot: Slot| -> i32 {
                match slot {
                    Slot::Badge if st.connected => scale(176, dpi),
                    Slot::Badge => 0,
                    Slot::Title if stretch != Slot::Title => scale(300, dpi),
                    Slot::Clock => scale(78, dpi),
                    Slot::LockedTag => scale(60, dpi),
                    _ => 0,
                }
            };
            let total_fixed: i32 = view
                .spec
                .slots
                .iter()
                .filter(|s| **s != stretch)
                .map(|s| fixed(*s))
                .sum();
            let free = (right - x - total_fixed - gap).max(scale(40, dpi));
            let mut sx = x;
            for slot in view.spec.slots {
                let Some(hwnd) = view.slot(*slot) else {
                    continue;
                };
                let width = if *slot == stretch { free } else { fixed(*slot) };
                if width == 0 {
                    continue;
                }
                let (sy, sh) = if *slot == Slot::Address {
                    (by, bh)
                } else {
                    (0, tb_h)
                };
                place(hwnd, sx, sy, width, sh, true);
                sx += width + gap;
            }
            if let Some(edit) = view.address
                && !st.editing
            {
                let text = if st.full_address.is_empty() {
                    String::new()
                } else {
                    fp_session::site_browser::short_address(&st.full_address)
                };
                if get_text(edit) != text {
                    set_text(edit, &text);
                }
            }
            for (slot, hwnd) in &view.slots {
                match slot {
                    Slot::Notice => set_text(*hwnd, &st.notice),
                    Slot::Title => set_text(*hwnd, &st.title),
                    Slot::Clock => set_text(*hwnd, &st.clock),
                    Slot::Status => set_text(*hwnd, &st.status),
                    _ => {}
                }
            }
        }
        let mut y = tb_h;
        if view.spec.tabs {
            let tabs = view.tabs.borrow();
            let mut tx = pad;
            for hwnd in tabs.iter() {
                let tw = scale(140, dpi);
                place(
                    *hwnd,
                    tx,
                    y + scale(2, dpi),
                    tw,
                    scale(TAB_ROW - 4, dpi),
                    true,
                );
                tx += tw + scale(4, dpi);
            }
            y += scale(TAB_ROW, dpi);
        }
        if let Some(bar) = view.bar {
            let st = view.state.borrow();
            let fw = if st.bar.visible() {
                (w as f64 * st.bar.fraction()) as i32
            } else {
                0
            };
            place(bar, 0, y, fw, scale(2, dpi), fw > 0);
            y += scale(2, dpi);
        }
        if let Some(msg) = view.message
            && message
        {
            let st = view.state.borrow();
            if let Some((text, _)) = &st.message {
                set_text(msg, text);
            }
            place(msg, 0, y, w, scale(MESSAGE_ROW, dpi), true);
            y += scale(MESSAGE_ROW, dpi);
        }
        let content = RECT {
            left: 0,
            top: y,
            right: w,
            bottom: h.max(y),
        };
        {
            let mut st = view.state.borrow_mut();
            st.toolbar = RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: tb_h,
            };
            st.content = content;
        }
        let covered = overlay || cover;
        if cover {
            if let Some(text) = view.state.borrow().cover.clone() {
                set_text(view.cover, &text);
            }
            place(
                view.cover,
                content.left,
                content.top,
                content.right - content.left,
                content.bottom - content.top,
                true,
            );
        }
        if overlay {
            self.layout_overlay(view, content, dpi);
        }
        let active = view.active.get();
        for (i, pane) in view.panes.borrow().iter().enumerate() {
            let visible = i == active && !covered && !view.state.borrow().parked;
            pane.set_bounds(content);
            pane.set_visible(visible);
        }
    }

    fn layout_overlay(&self, view: &Rc<View>, content: RECT, dpi: u32) {
        let controls = view.overlay_controls.borrow();
        let cw = content.right - content.left;
        let box_w = scale(560, dpi)
            .min(cw - scale(64, dpi))
            .max(scale(200, dpi));
        let left = content.left + (cw - box_w) / 2;
        let mut y = content.top + (content.bottom - content.top) / 2 - scale(110, dpi);
        let buttons: Vec<_> = controls.iter().filter(|(t, _)| t.is_some()).collect();
        for (tool, hwnd) in controls.iter() {
            if tool.is_some() {
                continue;
            }
            let hh = if y == content.top + (content.bottom - content.top) / 2 - scale(110, dpi) {
                scale(40, dpi)
            } else {
                scale(90, dpi)
            };
            place(*hwnd, left, y, box_w, hh, true);
            y += hh + scale(8, dpi);
        }
        y += scale(18, dpi);
        let total: i32 = buttons
            .iter()
            .map(|(_, h)| button_width(&get_text(*h), dpi) + scale(10, dpi))
            .sum();
        let mut x = left + (box_w - total) / 2;
        for (_, hwnd) in buttons {
            let bw = button_width(&get_text(*hwnd), dpi);
            place(*hwnd, x, y, bw, scale(36, dpi), true);
            x += bw + scale(10, dpi);
        }
    }

    fn paint_background(&self, hdc: HDC) {
        let mut rc = RECT::default();
        let gdi = self.gdi.borrow();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut rc);
            FillRect(hdc, &rc, gdi.window);
            if let Some(view) = self.top_view() {
                let st = view.state.borrow();
                if st.toolbar.bottom > 0 {
                    FillRect(hdc, &st.toolbar, gdi.bar);
                    let line = RECT {
                        top: st.toolbar.bottom - 1,
                        ..st.toolbar
                    };
                    FillRect(hdc, &line, gdi.line);
                }
                if st.overlay.is_some() {
                    FillRect(hdc, &st.content, gdi.overlay);
                }
            }
        }
    }

    fn control_colours(&self, hdc: HDC, control: HWND) -> LRESULT {
        let gdi = self.gdi.borrow();
        unsafe {
            SetBkMode(hdc, TRANSPARENT);
            if control == self.version {
                SetTextColor(hdc, rgb((0x3A, 0x44, 0x52)));
                return LRESULT(gdi.window.0 as isize);
            }
            if let Some(view) = self.top_view() {
                let st = view.state.borrow();
                if view.bar == Some(control) {
                    return LRESULT(gdi.blue.0 as isize);
                }
                if view.message == Some(control) {
                    SetTextColor(hdc, rgb(ui::colour::INK));
                    let error = st.message.as_ref().is_some_and(|(_, e)| *e);
                    return LRESULT(if error { gdi.error.0 } else { gdi.message.0 } as isize);
                }
                if control == view.cover {
                    SetTextColor(hdc, rgb(ui::colour::INK));
                    return LRESULT(gdi.bar.0 as isize);
                }
                if view
                    .overlay_controls
                    .borrow()
                    .iter()
                    .any(|(_, h)| *h == control)
                {
                    SetTextColor(hdc, rgb((0xFF, 0xFF, 0xFF)));
                    return LRESULT(gdi.overlay.0 as isize);
                }
                for (slot, hwnd) in &view.slots {
                    if *hwnd == control {
                        let colour = match slot {
                            Slot::Badge | Slot::LockedTag => ui::colour::BADGE,
                            Slot::Notice => ui::colour::NOTICE,
                            _ => ui::colour::INK,
                        };
                        SetTextColor(hdc, rgb(colour));
                        return LRESULT(gdi.bar.0 as isize);
                    }
                }
            }
            SetTextColor(hdc, rgb(ui::colour::INK));
            LRESULT(gdi.bar.0 as isize)
        }
    }

    // ---------------------------------------------------------------- brain and commands

    pub fn install_application(
        self: &Rc<Self>,
        config: Arc<fp_app::config::AppConfig>,
        native_relock: bool,
    ) -> std::result::Result<(), String> {
        let surface = Arc::new(crate::surface::NativeSurface::new(self.hwnd));
        if config.is_dev() {
            crate::surface::spawn_ui_probe(self.hwnd.0 as isize);
        }
        let poster = fp_app::host::Poster::new();
        let ports = fp_app::win::platform(&config, surface.clone(), poster.clone())
            .map_err(|error| error.to_string())?;
        let native_browser = Arc::new(crate::native_browser::BrowserSession::default());
        let native_gateway = match fp_app::win::WinOjGateway::new(
            config.clone(),
            ports.clock.clone(),
            native_browser.clone(),
        ) {
            Ok(gateway) => Some(gateway),
            Err(_) => {
                crate::diagnostics::write(
                    "identity",
                    "native browser identity could not be prepared",
                );
                None
            }
        };
        *self.native_browser.borrow_mut() = Some(native_browser);
        *self.native_gateway.borrow_mut() = native_gateway.clone();
        let queue = crate::application::CommandQueue::default();
        let server_origin = fp_modes::file_access::origin(config.server_url());
        let remember_poster = poster.clone();
        let remember = Arc::new(fp_app::win::WinRememberDevice::new(
            fp_app::win::data_dir().map_err(|error| error.to_string())?,
            self.hwnd.0 as isize,
            Arc::new(move || remember_poster.send(fp_app::api::Event::RememberAvailabilityChanged)),
        ));
        let host = Arc::new(fp_app::host::Host::start_with_services(
            ports,
            config,
            crate::application::command_sink(queue.clone()),
            &poster,
            native_relock,
            Some(remember),
            native_gateway.map(|gateway| gateway as Arc<dyn fp_app::oj_gateway::OjGateway>),
        ));
        *self.brain.borrow_mut() = Box::new(crate::application::ApplicationBrain::new(
            host,
            queue,
            server_origin,
        ));
        *self.application_surface.borrow_mut() = Some(surface);
        Ok(())
    }

    pub fn application_event(self: &Rc<Self>, event: fp_app::api::Event) {
        if matches!(event, fp_app::api::Event::StartPageReady) {
            if self.mode == RunMode::SelfTest {
                self.finish(0);
                return;
            }
            if self.mode == RunMode::Normal {
                crate::desktop::rendered();
            }
        }
        let host = self.brain.borrow().application();
        if let Some(host) = host {
            host.send(event);
            self.ask(|_| Vec::new());
        }
    }

    fn application_toolbar(&self, state: fp_app::api::ToolbarState) {
        if let Some(view) = self.top_view().filter(|view| {
            view.kind != ViewKind::Start && !crate::panel_policy::owns_controls(view.kind)
        }) {
            let mut current = view.state.borrow_mut();
            if let Some(address) = state.address {
                current.full_address = address;
            }
            current.clock = state.time_text.unwrap_or_default();
            current.message = state.status.map(|text| (text, state.status_is_error));
            current
                .hidden
                .extend(ui::ALL_TOOLS.into_iter().filter(|tool| {
                    !matches!(tool, Tool::Home | Tool::Back | Tool::Forward | Tool::Reload)
                }));
            current.enabled.insert(Tool::Back, state.can_back);
            current.enabled.insert(Tool::Forward, state.can_forward);
            if let Some(edit) = view.address {
                unsafe {
                    let _ = EnableWindow(edit, state.address_editable);
                }
            }
            if let Some(fraction) = state.loading {
                if !current.bar.visible() {
                    current.bar.start();
                }
                current.bar.advance(fraction as f64);
                current.bar_hide = None;
            } else {
                current.bar.reset();
            }
        }
        let unchanged = self
            .application_buttons
            .borrow()
            .iter()
            .map(|(_, b)| b)
            .eq(state.buttons.iter());
        if !unchanged {
            for (hwnd, _) in self.application_buttons.borrow_mut().drain(..) {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            }
            for (index, button) in state.buttons.into_iter().take(32).enumerate() {
                if let Ok(hwnd) = child(
                    self.hwnd,
                    self.instance,
                    w!("BUTTON"),
                    &button.label,
                    WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
                    WINDOW_EX_STYLE::default(),
                    6000 + index as u16,
                    self.font(),
                ) {
                    unsafe {
                        let _ = EnableWindow(hwnd, button.enabled);
                    }
                    self.application_buttons.borrow_mut().push((hwnd, button));
                }
            }
        }
        self.layout();
        if let Some(view) = self.top_view() {
            self.update_history_buttons(&view);
        }
    }

    fn application_command(self: &Rc<Self>, command: fp_app::api::UiCommand) {
        use fp_app::api::{Event, UiCommand};
        match command {
            UiCommand::OpenView {
                view,
                kind,
                profile,
            } => {
                if self.cancelled_popups.borrow_mut().remove(&view) {
                    self.application_event(Event::ViewFailed {
                        view,
                        reason: "the popup owner closed".into(),
                    });
                    return;
                }
                let Some(rules) = self
                    .brain
                    .borrow()
                    .application_rules(view, kind == fp_app::api::ViewKind::ServerPage)
                else {
                    return;
                };
                let kind = match kind {
                    fp_app::api::ViewKind::ServerPage => ViewKind::ServerPage,
                    fp_app::api::ViewKind::OjNative => ViewKind::University,
                    fp_app::api::ViewKind::Site => ViewKind::Site,
                    fp_app::api::ViewKind::ConnectExam => ViewKind::ConnectExam,
                    fp_app::api::ViewKind::Canvas => ViewKind::Canvas,
                    fp_app::api::ViewKind::External => ViewKind::GenericExam,
                    fp_app::api::ViewKind::Box => ViewKind::Box,
                    fp_app::api::ViewKind::Homework => ViewKind::Homework,
                };
                self.open_view_with_visibility(
                    ViewSpec {
                        id: view,
                        kind,
                        title: ui::APP_TITLE.into(),
                        first_url: None,
                        site_name: String::new(),
                        rules,
                        profile,
                    },
                    false,
                );
            }
            UiCommand::CloseView { view, wipe } => {
                if let Some(view) = self.view_by_brain(view) {
                    self.remove_view(&view, wipe);
                } else {
                    let request = self.pending_popups.borrow_mut().remove(&view);
                    if request.is_some() {
                        self.popup_parents.borrow_mut().remove(&view);
                        self.cancelled_popups.borrow_mut().insert(view);
                    }
                    drop(request);
                }
            }
            UiCommand::ShowView { view } => {
                if let Some(view) = self.view_by_brain(view) {
                    let failed = view.main_pane().is_some_and(|pane| pane.unpark().is_err());
                    if failed {
                        self.application_event(Event::ViewFailed {
                            view: view.brain_id,
                            reason: "browser could not resume".into(),
                        });
                        return;
                    }
                    view.state.borrow_mut().parked = false;
                    self.show_view(&view);
                }
            }
            UiCommand::CoverView { view, text } => {
                if let Some(view) = self.view_by_brain(view) {
                    self.view_command(&view, ViewCommand::Cover(text));
                }
            }
            UiCommand::ParkView { view, resume } => {
                if let Some(view) = self.view_by_brain(view) {
                    let failed = view
                        .panes
                        .borrow()
                        .iter()
                        .any(|pane| pane.park_resuming(resume).is_err());
                    if failed {
                        self.application_event(Event::ViewFailed {
                            view: view.brain_id,
                            reason: "browser could not be parked".into(),
                        });
                        return;
                    }
                    {
                        let mut state = view.state.borrow_mut();
                        state.parked = true;
                        state.bar.reset();
                        state.bar_hide = None;
                    }
                    self.hide_view_logically(&view);
                }
            }
            UiCommand::Navigate { view, url } => {
                if let Some(view) = self.view_by_brain(view) {
                    self.view_command(&view, ViewCommand::Navigate(url));
                }
            }
            UiCommand::Reload { view } => {
                if let Some(view) = self.view_by_brain(view) {
                    self.view_command(&view, ViewCommand::Reload);
                }
            }
            UiCommand::GoBack { view } => {
                if let Some(view) = self.view_by_brain(view) {
                    self.view_command(&view, ViewCommand::GoBack);
                }
            }
            UiCommand::GoForward { view } => {
                if let Some(view) = self.view_by_brain(view) {
                    self.view_command(&view, ViewCommand::GoForward);
                }
            }
            UiCommand::StopLoading { view } => {
                if let Some(pane) = self.view_by_brain(view).and_then(|view| view.active_pane()) {
                    pane.stop();
                }
            }
            UiCommand::ReadScript {
                view,
                request,
                script,
            } => {
                let pane = self
                    .view_by_brain(view)
                    .and_then(|owner| owner.active_pane());
                let host = self.brain.borrow().application();
                let issued = host.as_ref().zip(pane).is_some_and(|(host, pane)| {
                    host.with_draft_script(view, request, |expected| {
                        if pane.source().as_deref() != Some(expected) {
                            return false;
                        }
                        let returned = host.clone();
                        pane.read_script(
                            &script,
                            Box::new(move |source, result| {
                                returned.script_result(view, request, source, result);
                            }),
                        );
                        true
                    })
                });
                if !issued {
                    self.application_event(Event::ScriptResult {
                        view,
                        request,
                        source: String::new(),
                        result: Err("page unavailable".into()),
                    });
                }
            }
            UiCommand::RunScript { view, script } => {
                if let Some(view) = self.view_by_brain(view) {
                    self.view_command(&view, ViewCommand::Script(script));
                }
            }
            UiCommand::ClearOtherCookies {
                view,
                request,
                keep_host,
            } => {
                let host = self.brain.borrow().application();
                if let (Some(host), Some(pane)) = (
                    host,
                    self.view_by_brain(view).and_then(|owner| owner.main_pane()),
                ) {
                    let weak = Rc::downgrade(self);
                    pane.clear_other_cookies(
                        view,
                        request,
                        keep_host,
                        host,
                        Box::new(move |ok| {
                            if let Some(shell) =
                                weak.upgrade().filter(|shell| !shell.stopping.get())
                            {
                                shell.application_event(Event::OtherCookiesCleared {
                                    view,
                                    request,
                                    ok,
                                });
                            }
                        }),
                    );
                } else {
                    self.application_event(Event::OtherCookiesCleared {
                        view,
                        request,
                        ok: false,
                    });
                }
            }
            UiCommand::ClearSiteData { view, keep_hosts } => {
                if let Some(owner) = self.view_by_brain(view) {
                    // The lock never clears the shared connect profile (nor its sign-in).
                    if owner.state.borrow().university_profile
                        || owner.state.borrow().connect_profile
                        || (keep_hosts.is_empty()
                            && (owner.state.borrow().shared_profile
                                || owner.state.borrow().borrowed_private_owner.is_some()))
                    {
                        self.application_event(Event::SiteDataCleared { view, ok: false });
                        return;
                    }
                    let panes: Vec<_> = owner.panes.borrow().iter().cloned().collect();
                    if keep_hosts.is_empty() {
                        let children: Vec<_> = self
                            .popup_parents
                            .borrow()
                            .iter()
                            .filter_map(|(child, parent)| (*parent == owner.key).then_some(*child))
                            .collect();
                        for child in children {
                            if let Some(child) = self.view_by_brain(child) {
                                self.remove_view(&child, false);
                            } else {
                                self.cancelled_popups.borrow_mut().insert(child);
                                let request = self.pending_popups.borrow_mut().remove(&child);
                                drop(request);
                                self.popup_parents.borrow_mut().remove(&child);
                            }
                        }
                        if panes.is_empty() {
                            self.application_event(Event::SiteDataCleared { view, ok: false });
                        } else {
                            let remaining = Rc::new(Cell::new(panes.len()));
                            let successful = Rc::new(Cell::new(true));
                            for pane in panes {
                                let remaining = remaining.clone();
                                let successful = successful.clone();
                                let shell = Rc::downgrade(self);
                                self.clean_pane(
                                    &pane,
                                    true,
                                    Box::new(move |ok| {
                                        successful.set(successful.get() && ok);
                                        remaining.set(remaining.get().saturating_sub(1));
                                        if remaining.get() == 0
                                            && let Some(shell) = shell.upgrade()
                                        {
                                            shell.application_event(Event::SiteDataCleared {
                                                view,
                                                ok: successful.get(),
                                            });
                                        }
                                    }),
                                );
                            }
                        }
                    } else {
                        for pane in panes {
                            pane.clear_site_data(&keep_hosts);
                        }
                    }
                } else {
                    self.application_event(Event::SiteDataCleared { view, ok: false });
                }
            }
            UiCommand::ShowMenu { id, title, items } => {
                let button = crate::app_dialog::menu(self, id, &title, &items);
                self.application_event(Event::DialogResult {
                    id,
                    result: fp_app::api::DialogResult {
                        button,
                        text: None,
                        checked: Vec::new(),
                    },
                });
            }
            UiCommand::ShowDialog { id, spec } => {
                if crate::app_dialog::show(self, id, spec).is_err() {
                    self.application_event(Event::DialogResult {
                        id,
                        result: fp_app::api::DialogResult {
                            button: None,
                            text: None,
                            checked: Vec::new(),
                        },
                    });
                }
            }
            UiCommand::CloseDialog { id } => crate::app_dialog::close(id),
            UiCommand::UpdateDownloadProgress {
                id,
                downloaded,
                total,
            } => {
                crate::app_dialog::update_download_progress(id, downloaded, total);
            }
            UiCommand::SetToolbar(state) => self.application_toolbar(state),
            UiCommand::Notice { text, error } => {
                if let Some(view) = self.top_view() {
                    self.set_message(&view, &text, error);
                }
            }
            UiCommand::ShowStart { .. } => {
                self.application_toolbar(fp_app::api::ToolbarState::default());
                self.show_start();
            }
            UiCommand::SetExternalStrip {
                title,
                deadline_text,
                can_finish,
            } => {
                if let Some(view) = self.top_view() {
                    self.view_command(&view, ViewCommand::SetTitle(title));
                    self.view_command(
                        &view,
                        ViewCommand::SetClock(deadline_text.unwrap_or_default()),
                    );
                    self.view_command(&view, ViewCommand::ButtonEnabled(Tool::Finish, can_finish));
                }
            }
            UiCommand::WindowMode { locked, .. } => {
                if locked {
                    crate::app_dialog::close_device_checks();
                    for view in self.views() {
                        for pane in view.panes.borrow().iter() {
                            pane.execute_script(&fp_modes::file_access::set_script(false));
                        }
                    }
                }
                self.layout();
            }
            UiCommand::BringToFront => self.bring_to_front(),
            UiCommand::CloseWindow { handle } => unsafe {
                let _ = PostMessageW(Some(HWND(handle as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0));
            },
            UiCommand::OpenSystemUrl { url } => {
                if self
                    .application_surface
                    .borrow()
                    .as_ref()
                    .is_some_and(|surface| !surface.locked())
                    && Url::parse(&url).is_ok_and(|url| matches!(url.scheme(), "https" | "http"))
                {
                    unsafe {
                        windows::Win32::UI::Shell::ShellExecuteW(
                            Some(self.hwnd),
                            w!("open"),
                            &HSTRING::from(url),
                            None,
                            None,
                            SW_SHOWNORMAL,
                        );
                    }
                }
            }
            UiCommand::Toast { text } => {
                if let Some(view) = self.top_view() {
                    self.set_message(&view, &text, false);
                }
            }
            UiCommand::Quit { code } => self.finish(code),
            UiCommand::Log { channel, text } => crate::diagnostics::write(&channel, &text),
        }
    }

    fn complete_popup(self: &Rc<Self>, child: u32, pane: &Rc<Pane>, ready: Result<()>) {
        let request = self.pending_popups.borrow_mut().remove(&child);
        let Some(mut request) = request else {
            let _ = pane.close();
            return;
        };
        let valid_parent = self
            .view_by_key(request.parent_view)
            .is_some_and(|parent| !parent.state.borrow().closing);
        let result = if valid_parent {
            ready.and_then(|()| request.bind(pane))
        } else {
            Err(Error::from(E_FAIL))
        };
        if result.is_ok() {
            self.application_event(fp_app::api::Event::ViewReady { view: child });
        } else {
            let _ = pane.close();
            self.application_event(fp_app::api::Event::ViewFailed {
                view: child,
                reason: "the popup could not attach to its owner".into(),
            });
        }
        drop(request);
    }

    pub fn ask(self: &Rc<Self>, f: impl FnOnce(&mut dyn Brain) -> Vec<ShellCommand>) {
        let commands = {
            let mut brain = self.brain.borrow_mut();
            f(&mut **brain)
        };
        self.execute(commands);
        let commands = self.brain.borrow_mut().take_application_commands();
        for command in commands {
            self.application_command(command);
        }
    }

    pub fn execute(self: &Rc<Self>, commands: Vec<ShellCommand>) {
        for command in commands {
            self.run_command(command);
        }
    }

    fn run_command(self: &Rc<Self>, command: ShellCommand) {
        match command {
            ShellCommand::Site(effect) => self.site_effect(effect),
            ShellCommand::RefreshStart => self.refresh_start(),
            ShellCommand::OpenView(spec) => self.open_view(spec),
            ShellCommand::View(id, command) => {
                if let Some(view) = self.view_by_brain(id) {
                    self.view_command(&view, command);
                }
            }
            ShellCommand::Notice {
                title,
                message,
                danger,
            } => crate::dialogs::open_notice(self, &title, &message, danger),
            ShellCommand::Sheet { token, sheet } => {
                let choice = crate::native_dialog::show(self.hwnd, &sheet)
                    .unwrap_or_else(|_| sheet.safe_choice());
                self.ask(|b| b.sheet_answered(token, choice));
            }
            ShellCommand::ExitCode(model) => crate::dialogs::open_exit(self, model),
            ShellCommand::CloseExitCode => crate::dialogs::close_exit(self),
            ShellCommand::ExitCodeResult(outcome) => crate::dialogs::exit_result(self, &outcome),
            ShellCommand::Quit(code) => self.finish(code),
        }
    }

    fn refresh_start(&self) {
        if let Some(view) = self.view_of_kind(ViewKind::Start)
            && let Some(pane) = view.main_pane()
        {
            let script = self.brain.borrow().start_script();
            pane.execute_script(&script);
        }
    }

    pub fn open_start(self: &Rc<Self>) -> Result<()> {
        let view = self.create_view(ViewKind::Start, 0, Rules::site(), ui::APP_TITLE)?;
        self.add_pane(&view, TabKind::Main, None);
        self.show_view(&view);
        Ok(())
    }

    fn site_view(&self) -> Option<Rc<View>> {
        self.view_of_kind(ViewKind::Site)
    }

    fn site_effect(self: &Rc<Self>, effect: SiteEffect) {
        match effect {
            SiteEffect::Open(url) => self.open_site(url.as_str()),
            SiteEffect::SetConnected(connected) => {
                if let Some(view) = self.site_view() {
                    view.state.borrow_mut().connected = connected == Some(true);
                    self.layout();
                }
            }
            SiteEffect::ShowMessage { text, error } => {
                if let Some(view) = self.site_view() {
                    self.set_message(&view, &text, error);
                }
            }
            SiteEffect::HideMessage => {
                if let Some(view) = self.site_view() {
                    self.clear_message(&view);
                }
            }
            SiteEffect::ParkAndShowFirstScreen => self.park_site(),
            SiteEffect::DiscardBrowser => self.discard_site(),
            SiteEffect::CloseAndResetFirstScreen(_) => {
                self.discard_site();
                self.show_start();
            }
            SiteEffect::RefreshTopSites(_) => self.refresh_start(),
            SiteEffect::ShowWindow => self.bring_to_front(),
            SiteEffect::BeginExamLock { challenge, page } => {
                self.ask(|b| b.begin_exam(&challenge, &page));
            }
            SiteEffect::FetchSiteStatus { .. } => {}
        }
    }

    fn show_start(&self) {
        if let Some(start) = self.view_of_kind(ViewKind::Start) {
            if let Some(site) = self.site_view() {
                self.hide_view_logically(&site);
            }
            self.show_view(&start);
            self.refresh_start();
        }
    }

    pub fn bring_to_front(&self) {
        unsafe {
            if IsIconic(self.hwnd).as_bool() {
                let _ = ShowWindow(self.hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(self.hwnd, SW_SHOW);
            }
            let _ = SetForegroundWindow(self.hwnd);
        }
    }

    fn open_site(self: &Rc<Self>, url: &str) {
        if let Some(start) = self.view_of_kind(ViewKind::Start) {
            self.hide_view_logically(&start);
        }
        if let Some(view) = self.site_view() {
            {
                let mut st = view.state.borrow_mut();
                st.parked = false;
                st.exam_in_flight = false;
            }
            match view.main_pane() {
                Some(pane) => {
                    let _ = pane.unpark();
                    let _ = pane.navigate(url);
                }
                None => view.state.borrow_mut().pending_url = Some(url.to_owned()),
            }
            self.show_view(&view);
            return;
        }
        match self.create_view(ViewKind::Site, 0, Rules::site(), ui::APP_TITLE) {
            Ok(view) => {
                self.join_connect_profile(&view);
                view.state.borrow_mut().pending_url = Some(url.to_owned());
                self.add_pane(&view, TabKind::Main, None);
                self.show_view(&view);
            }
            Err(error) => self.fail(error),
        }
    }

    fn park_site(self: &Rc<Self>) {
        if let Some(view) = self.site_view() {
            if let Some(pane) = view.main_pane() {
                let _ = pane.park();
            }
            {
                let mut st = view.state.borrow_mut();
                st.parked = true;
                st.message = None;
                st.connected = false;
                st.full_address.clear();
                st.bar.reset();
                st.bar_hide = None;
                st.pending_url = None;
            }
        }
        self.show_start();
    }

    fn discard_site(self: &Rc<Self>) {
        if let Some(view) = self.site_view() {
            let was_top = self.top_view().is_some_and(|t| t.key == view.key);
            self.remove_view(&view, true);
            if was_top {
                self.show_start();
            }
        }
    }

    fn set_message(&self, view: &Rc<View>, text: &str, error: bool) {
        view.state.borrow_mut().message = Some((text.to_owned(), error));
        self.layout();
    }

    fn clear_message(&self, view: &Rc<View>) {
        view.state.borrow_mut().message = None;
        self.layout();
    }

    // ---------------------------------------------------------------- exam views

    fn open_view(self: &Rc<Self>, spec: ViewSpec) {
        self.open_view_with_visibility(spec, true);
    }

    fn open_view_with_visibility(self: &Rc<Self>, spec: ViewSpec, show: bool) {
        let borrowed_owner = if let fp_app::api::ProfileKind::SharedPrivate { owner } = spec.profile
        {
            let owner = self.view_by_brain(owner).filter(|owner| {
                let state = owner.state.borrow();
                owner.kind == ViewKind::ConnectExam
                    && spec.kind == ViewKind::ConnectExam
                    && !state.closing
                    && !state.shared_profile
                    && state.borrowed_private_owner.is_none()
            });
            let Some(owner) = owner else {
                self.application_event(fp_app::api::Event::ViewFailed {
                    view: spec.id,
                    reason: "private browser owner is unavailable".into(),
                });
                return;
            };
            Some(owner.key)
        } else {
            None
        };
        match self.create_view(spec.kind, spec.id, spec.rules.clone(), &spec.title) {
            Ok(view) => {
                {
                    let mut st = view.state.borrow_mut();
                    st.borrowed_private_owner = borrowed_owner;
                    st.shared_profile = matches!(
                        spec.profile,
                        fp_app::api::ProfileKind::Shared | fp_app::api::ProfileKind::University
                    );
                    st.university_profile = spec.profile == fp_app::api::ProfileKind::University;
                    // (the connect profile is joined below, once the borrow is released)
                    st.title = if spec.site_name.is_empty() {
                        spec.title.clone()
                    } else {
                        spec.site_name.clone()
                    };
                }
                if spec.profile == fp_app::api::ProfileKind::Connect {
                    self.join_connect_profile(&view);
                }
                if let Some(owner) = borrowed_owner {
                    self.popup_parents.borrow_mut().insert(view.brain_id, owner);
                }
                self.add_pane(&view, TabKind::Main, spec.first_url);
                if show {
                    self.show_view(&view);
                }
                self.update_history_buttons(&view);
            }
            Err(error) => self.fail(error),
        }
    }

    fn refresh_tabs(self: &Rc<Self>, view: &Rc<View>) {
        if !view.spec.tabs {
            return;
        }
        let count = view.panes.borrow().len();
        let current = view.tabs.borrow().len();
        for i in current..count {
            if let Ok(b) = child(
                self.hwnd,
                self.instance,
                w!("BUTTON"),
                "",
                WINDOW_STYLE(BS_PUSHBUTTON as u32) | WS_TABSTOP,
                WINDOW_EX_STYLE::default(),
                TAB_BASE + i as u16,
                self.gdi.borrow().font,
            ) {
                view.tabs.borrow_mut().push(b);
            }
        }
        let titles = view.state.borrow().tab_titles.clone();
        for (i, hwnd) in view.tabs.borrow().iter().enumerate() {
            let title = titles.get(i).cloned().filter(|t| !t.is_empty());
            let text = title.unwrap_or_else(|| {
                if i == 0 {
                    "DKU OJ".to_owned()
                } else {
                    "Allowed website".to_owned()
                }
            });
            set_text(*hwnd, &text);
        }
    }

    fn view_command(self: &Rc<Self>, view: &Rc<View>, command: ViewCommand) {
        match command {
            ViewCommand::Navigate(url) => {
                if let Some(host) = crate::panel_policy::host_label(view.kind, &url) {
                    view.state.borrow_mut().title = host;
                    self.layout();
                }
                if view.spec.loading_bar {
                    let mut state = view.state.borrow_mut();
                    state.bar.start();
                    state.bar_hide = None;
                    drop(state);
                    self.layout();
                }
                if let Some(pane) = view.active_pane() {
                    if pane.navigate(&url).is_err() {
                        self.application_event(fp_app::api::Event::ViewFailed {
                            view: view.brain_id,
                            reason: "browser navigation failed".into(),
                        });
                    }
                } else {
                    view.state.borrow_mut().pending_url = Some(url);
                }
            }
            ViewCommand::Reload => {
                if let Some(pane) = view.active_pane() {
                    pane.reload();
                }
            }
            ViewCommand::GoBack => {
                if let Some(pane) = view.active_pane() {
                    pane.go_back();
                }
            }
            ViewCommand::GoForward => {
                if let Some(pane) = view.active_pane() {
                    pane.go_forward();
                }
            }
            ViewCommand::SetTitle(t) => {
                view.state.borrow_mut().title = t;
                self.layout();
            }
            ViewCommand::SetNotice(t) => {
                view.state.borrow_mut().notice = t;
                self.layout();
            }
            ViewCommand::SetClock(t) => {
                view.state.borrow_mut().clock = t;
                self.layout();
            }
            ViewCommand::SetAddress(t) => {
                view.state.borrow_mut().full_address = t;
                self.layout();
            }
            ViewCommand::ButtonEnabled(tool, on) => {
                view.state.borrow_mut().enabled.insert(tool, on);
                if let Some(b) = view.button(tool) {
                    unsafe {
                        let _ = EnableWindow(b, on);
                    }
                }
            }
            ViewCommand::ButtonVisible(tool, on) => {
                {
                    let mut st = view.state.borrow_mut();
                    if on {
                        st.hidden.remove(&tool);
                    } else {
                        st.hidden.insert(tool);
                    }
                }
                self.layout();
            }
            ViewCommand::ButtonLabel(tool, label) => {
                view.state.borrow_mut().labels.insert(tool, label);
                self.layout();
            }
            ViewCommand::Overlay(overlay) => self.set_overlay(view, overlay),
            ViewCommand::Cover(text) => {
                view.state.borrow_mut().cover = text;
                self.layout();
            }
            ViewCommand::OpenTab { url, box_tab } => {
                let kind = if box_tab {
                    TabKind::Box
                } else {
                    TabKind::Reference
                };
                self.add_pane(view, kind, Some(url));
            }
            ViewCommand::CloseTab(index) => self.close_tab(view, index),
            ViewCommand::Script(script) => {
                if let Some(pane) = view.main_pane() {
                    pane.execute_script(&script);
                }
            }
            ViewCommand::Focus => {
                if let Some(pane) = view.active_pane() {
                    pane.focus();
                }
            }
            ViewCommand::Close { wipe } => {
                let id = view.brain_id;
                self.remove_view(view, wipe);
                if let Some(top) = self.top_view() {
                    self.show_view(&top);
                } else {
                    self.show_start();
                }
                self.ask(|b| b.view_event(id, ViewEvent::Closed));
            }
        }
    }

    fn close_tab(self: &Rc<Self>, view: &Rc<View>, index: usize) {
        if index == 0 || index >= view.panes.borrow().len() {
            return;
        }
        let pane = view.panes.borrow_mut().remove(index);
        let _ = pane.close();
        view.tab_count.set(view.tab_count.get().saturating_sub(1));
        if let Some(hwnd) = {
            let mut tabs = view.tabs.borrow_mut();
            (index < tabs.len()).then(|| tabs.remove(index))
        } {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
        {
            let mut st = view.state.borrow_mut();
            if index < st.tab_titles.len() {
                st.tab_titles.remove(index);
            }
        }
        if view.active.get() >= view.panes.borrow().len() {
            view.active.set(view.panes.borrow().len().saturating_sub(1));
        }
        for (i, hwnd) in view.tabs.borrow().iter().enumerate() {
            unsafe {
                SetWindowLongPtrW(*hwnd, GWLP_ID, (TAB_BASE as usize + i) as isize);
            }
        }
        self.refresh_tabs(view);
        self.layout();
    }

    fn set_overlay(&self, view: &Rc<View>, overlay: Option<Overlay>) {
        for (_, hwnd) in view.overlay_controls.borrow_mut().drain(..) {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
        if let Some(o) = &overlay {
            let gdi = self.gdi.borrow();
            let mut controls = Vec::new();
            for (text, font) in [(&o.title, gdi.bold), (&o.body, gdi.font)] {
                if let Ok(hwnd) = child(
                    self.hwnd,
                    self.instance,
                    w!("STATIC"),
                    text,
                    WINDOW_STYLE(SS_CENTER.0 | SS_NOPREFIX.0),
                    WINDOW_EX_STYLE::default(),
                    0,
                    font,
                ) {
                    controls.push((None, hwnd));
                }
            }
            for (tool, label, default) in &o.buttons {
                if let Ok(hwnd) = child(
                    self.hwnd,
                    self.instance,
                    w!("BUTTON"),
                    label,
                    WINDOW_STYLE(if *default {
                        BS_DEFPUSHBUTTON as u32
                    } else {
                        BS_PUSHBUTTON as u32
                    }) | WS_TABSTOP,
                    WINDOW_EX_STYLE::default(),
                    tool.id(),
                    gdi.font,
                ) {
                    controls.push((Some(*tool), hwnd));
                }
            }
            *view.overlay_controls.borrow_mut() = controls;
        }
        view.state.borrow_mut().overlay = overlay;
        self.layout();
        if let Some((_, hwnd)) = view
            .overlay_controls
            .borrow()
            .iter()
            .find(|(t, _)| t.is_some())
        {
            unsafe {
                let _ = SetFocus(Some(*hwnd));
            }
        }
    }

    fn update_history_buttons(&self, view: &Rc<View>) {
        let Some(pane) = view.active_pane() else {
            return;
        };
        for (tool, ok) in [
            (Tool::Back, pane.can_go_back()),
            (Tool::Forward, pane.can_go_forward()),
        ] {
            if let Some(b) = view.button(tool)
                && matches!(
                    view.kind,
                    ViewKind::Site | ViewKind::ConnectExam | ViewKind::University
                )
            {
                unsafe {
                    let _ = EnableWindow(b, ok);
                }
            }
        }
    }

    // ---------------------------------------------------------------- tools and typed addresses

    fn on_tool(self: &Rc<Self>, view: &Rc<View>, tool: Tool) {
        if self.brain.borrow().application().is_some() {
            self.application_event(fp_app::api::Event::Toolbar(
                crate::application::toolbar_action(tool),
            ));
            return;
        }
        let local_history = matches!(
            view.kind,
            ViewKind::Site | ViewKind::ConnectExam | ViewKind::University
        );
        match tool {
            Tool::Home if view.kind == ViewKind::Site => self.ask(|b| b.site_home()),
            Tool::Back if local_history => {
                if let Some(p) = view.active_pane() {
                    p.go_back();
                }
            }
            Tool::Forward if local_history => {
                if let Some(p) = view.active_pane() {
                    p.go_forward();
                }
            }
            Tool::Reload if local_history => {
                let page = view.active_pane().is_some_and(|p| p.has_page());
                if page || view.kind != ViewKind::ConnectExam {
                    if let Some(p) = view.active_pane() {
                        p.reload();
                    }
                } else {
                    let id = view.brain_id;
                    self.ask(|b| b.view_event(id, ViewEvent::Tool(Tool::Reload)));
                }
            }
            Tool::CloseTab if view.kind == ViewKind::University => {
                let active = view.active.get();
                self.close_tab(view, active);
                let id = view.brain_id;
                self.ask(|b| b.view_event(id, ViewEvent::Tool(Tool::CloseTab)));
            }
            other => {
                let id = view.brain_id;
                self.ask(|b| b.view_event(id, ViewEvent::Tool(other)));
            }
        }
    }

    fn on_address(self: &Rc<Self>) {
        let Some(view) = self.site_view() else { return };
        let Some(edit) = view.address else { return };
        let typed = get_text(edit).trim().to_owned();
        if typed.is_empty() {
            return;
        }
        if let Some(pane) = view.active_pane() {
            pane.focus();
        }
        self.ask(|b| b.site_address(&typed));
    }

    fn on_address_focus(&self, gained: bool) {
        let Some(view) = self.site_view() else { return };
        let Some(edit) = view.address else { return };
        view.state.borrow_mut().editing = gained;
        if gained {
            let full = view.state.borrow().full_address.clone();
            set_text(edit, &full);
            unsafe {
                SendMessageW(edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
            }
        } else {
            self.layout();
        }
    }

    // ---------------------------------------------------------------- pane events

    fn handle_pane(self: &Rc<Self>, pane: &Rc<Pane>, event: PaneEvent) {
        if pane.view >= DIALOG_BASE {
            crate::dialogs::pane_event(self, pane, event);
            return;
        }
        let Some(view) = self.view_by_key(pane.view) else {
            return;
        };
        if view.state.borrow().closing {
            return;
        }
        let is_active = view
            .active_pane()
            .is_some_and(|active| Rc::ptr_eq(&active, pane));
        match event {
            PaneEvent::ApplicationPopup {
                view: child,
                request,
            } => {
                self.popup_parents.borrow_mut().insert(child, view.key);
                let previous = self.pending_popups.borrow_mut().insert(child, request);
                drop(previous);
                self.ask(|_| Vec::new());
            }
            PaneEvent::ApplicationPopupFailed { view: child } => {
                self.cancelled_popups.borrow_mut().insert(child);
                self.application_event(fp_app::api::Event::ViewFailed {
                    view: child,
                    reason: "the popup request could not be deferred".into(),
                });
            }
            PaneEvent::CloseRequested => {
                self.application_event(fp_app::api::Event::ViewCloseRequested {
                    view: view.brain_id,
                });
            }
            PaneEvent::NavigationStarted { url } => {
                if view.kind == ViewKind::Site && is_active {
                    view.state.borrow_mut().full_address = url;
                }
                if is_active && view.spec.loading_bar {
                    {
                        let mut st = view.state.borrow_mut();
                        st.bar.start();
                        st.bar_hide = None;
                        st.exam_in_flight = false;
                    }
                    self.layout();
                }
            }
            PaneEvent::Verdict(verdict) => self.pane_verdict(&view, verdict),
            PaneEvent::Popup(verdict) => match verdict {
                PopupVerdict::ApplicationChild { .. } => {}
                PopupVerdict::SameView(url) => {
                    let _ = pane.navigate(&url);
                }
                PopupVerdict::NewTab { url, box_tab } => {
                    self.view_command(&view, ViewCommand::OpenTab { url, box_tab });
                }
                PopupVerdict::Refuse { notice } => {
                    if let Some(n) = notice {
                        self.show_notice(&view, &n);
                    }
                }
            },
            PaneEvent::Committed { url } => {
                if is_active && view.spec.loading_bar {
                    view.state
                        .borrow_mut()
                        .bar
                        .advance(fp_session::site_browser::BAR_CONTENT_LOADING);
                    self.layout();
                }
                match view.kind {
                    ViewKind::Site => {
                        if let Ok(u) = Url::parse(&url)
                            && matches!(u.scheme(), "http" | "https")
                        {
                            self.ask(|b| b.site_committed(&u));
                        }
                    }
                    ViewKind::Start => {}
                    _ => {
                        let id = view.brain_id;
                        self.ask(|b| b.view_event(id, ViewEvent::Committed(url)));
                    }
                }
            }
            PaneEvent::DomLoaded => {
                if is_active && view.spec.loading_bar {
                    view.state
                        .borrow_mut()
                        .bar
                        .advance(fp_session::site_browser::BAR_DOM);
                    self.layout();
                }
            }
            PaneEvent::Completed {
                url,
                title,
                success,
            } => {
                self.pane_completed(&view, pane, url, title, success, is_active);
            }
            PaneEvent::SourceChanged(url) => {
                self.application_event(fp_app::api::Event::SourceChanged {
                    view: view.brain_id,
                    url: url.clone(),
                });
                if let Some(host) = crate::panel_policy::host_label(view.kind, &url) {
                    view.state.borrow_mut().title = host;
                    self.layout();
                } else if view.kind == ViewKind::Site && is_http(&url) {
                    view.state.borrow_mut().full_address = url;
                    self.layout();
                }
            }
            PaneEvent::TitleChanged(title) => {
                self.application_event(fp_app::api::Event::TitleChanged {
                    view: view.brain_id,
                    title: title.clone(),
                });
                if view.spec.tabs {
                    let index = view.panes.borrow().iter().position(|p| Rc::ptr_eq(p, pane));
                    if let Some(i) = index {
                        let mut st = view.state.borrow_mut();
                        while st.tab_titles.len() <= i {
                            st.tab_titles.push(String::new());
                        }
                        st.tab_titles[i] = title;
                        drop(st);
                        self.refresh_tabs(&view);
                    }
                }
            }
            PaneEvent::Response { header, url } => {
                if self.brain.borrow().application().is_some() {
                    self.application_event(fp_app::api::Event::MainFrameResponse {
                        view: view.brain_id,
                        challenge_header: Some(header),
                        http: is_http(&url),
                        url,
                    });
                    return;
                }
                if view.kind == ViewKind::Site
                    && let Ok(u) = Url::parse(&url)
                {
                    let http = matches!(u.scheme(), "http" | "https");
                    view.state.borrow_mut().exam_in_flight = true;
                    self.ask(|b| b.site_response(Some(&header), &u, http));
                }
            }
            PaneEvent::Message { source, json } => self.pane_message(&view, source, json),
            PaneEvent::ProcessExited
                if self.brain.borrow().application().is_some() && view.kind != ViewKind::Start =>
            {
                self.application_event(fp_app::api::Event::ProcessFailed {
                    view: view.brain_id,
                    kind: fp_app::api::ProcessFailure::Crashed,
                });
            }
            PaneEvent::Failed
                if self.brain.borrow().application().is_some() && view.kind != ViewKind::Start =>
            {
                self.application_event(fp_app::api::Event::ViewFailed {
                    view: view.brain_id,
                    reason: "browser initialization or navigation failed".into(),
                });
            }
            PaneEvent::Failed | PaneEvent::ProcessExited => match view.kind {
                ViewKind::Start => self.fail(Error::from(E_FAIL)),
                ViewKind::Site => self.set_message(&view, ui::SITE_FAILED, true),
                _ => {
                    let id = view.brain_id;
                    self.ask(|b| b.view_event(id, ViewEvent::PageFailed));
                }
            },
            PaneEvent::Asset { kind, detail } => {
                self.application_event(fp_app::api::Event::GuardEvent { kind, detail });
            }
            PaneEvent::Policy(event) => {
                let id = view.brain_id;
                self.ask(|b| b.view_event(id, ViewEvent::Policy(event)));
            }
            PaneEvent::Download { allowed } => {
                if !allowed {
                    self.show_notice(&view, "Downloads are not available in this browser.");
                }
            }
        }
    }

    fn show_notice(&self, view: &Rc<View>, text: &str) {
        match view.kind {
            ViewKind::University => view.state.borrow_mut().status = text.to_owned(),
            _ => view.state.borrow_mut().notice = text.to_owned(),
        }
        self.layout();
    }

    fn pane_verdict(self: &Rc<Self>, view: &Rc<View>, verdict: NavVerdict) {
        match verdict {
            NavVerdict::Allow => {}
            NavVerdict::Cancel { notice } => {
                if let Some(n) = notice {
                    self.show_notice(view, &n);
                    let id = view.brain_id;
                    self.ask(|b| b.view_event(id, ViewEvent::Blocked { notice: n }));
                }
            }
            NavVerdict::OpenTab {
                url,
                box_tab,
                notice,
            } => {
                if let Some(n) = notice {
                    self.show_notice(view, &n);
                }
                self.view_command(view, ViewCommand::OpenTab { url, box_tab });
            }
            NavVerdict::FairPlayLink(target) => self.ask(|b| b.fairplay_link(&target)),
        }
    }

    fn pane_completed(
        self: &Rc<Self>,
        view: &Rc<View>,
        pane: &Rc<Pane>,
        url: String,
        title: String,
        success: bool,
        is_active: bool,
    ) {
        if is_active && view.spec.loading_bar {
            let generation = {
                let mut st = view.state.borrow_mut();
                let g = st.bar.complete();
                if g >= 0 {
                    st.bar_hide = Some((Instant::now() + Duration::from_millis(250), g));
                }
                g
            };
            let _ = generation;
            self.layout();
        }
        self.update_history_buttons(view);
        match view.kind {
            ViewKind::Start => {
                let healthy = self
                    .start_health
                    .borrow_mut()
                    .navigation_completed(success, &url, &title);
                if healthy {
                    self.application_event(fp_app::api::Event::StartPageReady);
                }
                if self.mode != RunMode::Normal && self.smoke.get() == Smoke::Start {
                    // waits for the page's own ready message
                }
            }
            ViewKind::Site => {
                if success && is_http(&url) {
                    let exam = view.state.borrow().exam_in_flight;
                    if !exam && let Ok(u) = Url::parse(&url) {
                        let t = (!title.is_empty()).then_some(title.clone());
                        self.ask(|b| b.site_finished(&u, t.as_deref()));
                    }
                }
                self.smoke_site_completed(view, pane, &url, &title, success);
            }
            _ => {
                let id = view.brain_id;
                let t = (!title.is_empty()).then_some(title);
                self.ask(|b| {
                    b.view_event(
                        id,
                        ViewEvent::Finished {
                            url,
                            title: t,
                            ok: success,
                        },
                    )
                });
            }
        }
    }

    fn pane_message(self: &Rc<Self>, view: &Rc<View>, source: String, json: String) {
        match view.kind {
            ViewKind::Start => {
                if source != "about:blank" {
                    return;
                }
                let Some(message) = pages::parse_start_message(&json) else {
                    return;
                };
                match message {
                    pages::StartMsg::Ready => {
                        let healthy = self.start_health.borrow_mut().script_ready(&source);
                        if healthy {
                            self.application_event(fp_app::api::Event::StartPageReady);
                        }
                        self.refresh_start();
                        self.smoke_start_ready(view);
                    }
                    pages::StartMsg::Search(text) => self.ask(|b| b.start_search(&text)),
                    pages::StartMsg::Card(i) => self.ask(|b| b.start_card(i)),
                    pages::StartMsg::Link(link) => self.ask(|b| b.start_link(link)),
                }
            }
            _ => {
                let id = view.brain_id;
                self.ask(|b| b.view_event(id, ViewEvent::Message { json, source }));
            }
        }
    }

    // ---------------------------------------------------------------- smoke

    fn smoke_start_ready(self: &Rc<Self>, view: &Rc<View>) {
        let RunMode::Smoke { site } = self.mode.clone() else {
            return;
        };
        if self.smoke.get() != Smoke::Start {
            return;
        }
        let Some(pane) = view.main_pane() else { return };
        let weak = Rc::downgrade(self);
        pane.eval(
            "JSON.stringify({inputs:document.querySelectorAll('input').length,links:[].map.call(document.querySelectorAll('.quiet'),function(b){return b.textContent.trim()}),test:document.getElementById('test').textContent.trim(),cont:document.getElementById('continue').textContent.trim(),placeholder:document.getElementById('q').placeholder,honesty:document.getElementById('honesty').textContent})",
            Box::new(move |result| {
                let Some(shell) = weak.upgrade() else { return };
                let inner: String = serde_json::from_str(&result).unwrap_or_default();
                let value: serde_json::Value = serde_json::from_str(&inner).unwrap_or_default();
                let links: Vec<String> = value["links"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                let ok = value["inputs"] == 1
                    && links
                        == [
                            "Open my FairPlay exams",
                            "Check this PC",
                            "What this app does",
                        ]
                    && value["test"] == "Test my device"
                    && value["cont"] == "Continue with DKU OJ"
                    && value["placeholder"] == "Search or enter website";
                if !ok {
                    eprintln!("Smoke: the start page is not as specified: {inner}");
                    shell.result.set(1);
                    shell.finish(1);
                    return;
                }
                println!("FAIRPLAY_SMOKE start page loaded");
                shell.smoke.set(Smoke::Site);
                shell.ask(|b| b.start_search(&site));
            }),
        );
    }

    fn smoke_site_completed(
        self: &Rc<Self>,
        view: &Rc<View>,
        pane: &Rc<Pane>,
        url: &str,
        title: &str,
        success: bool,
    ) {
        let RunMode::Smoke { site } = self.mode.clone() else {
            return;
        };
        match self.smoke.get() {
            Smoke::Site => {
                if !success
                    || title != "FairPlay smoke page"
                    || !url.starts_with(&site[..site.len().min(16)])
                {
                    eprintln!(
                        "Smoke: the site browser did not show the local page ({url}, {title:?}, {success})."
                    );
                    self.result.set(1);
                    self.finish(1);
                    return;
                }
                #[cfg(test)]
                if !pane.security_settings_match().unwrap_or(false) {
                    eprintln!("Smoke: browser settings do not match the required policy.");
                    self.finish(1);
                    return;
                }
                println!("FAIRPLAY_SMOKE site browser opened the local page");
                self.smoke.set(Smoke::Reuse);
                SMOKE_PANE.with(|c| c.set(pane.id));
                self.ask(|b| b.site_home());
                let parked = view.state.borrow().parked
                    && self.top_view().is_some_and(|t| t.kind == ViewKind::Start);
                if !parked {
                    eprintln!("Smoke: Home did not park the browser and show the start screen.");
                    self.result.set(1);
                    self.finish(1);
                    return;
                }
                println!("FAIRPLAY_SMOKE home parked the browser");
                self.ask(|b| b.start_search(&site));
            }
            Smoke::Reuse => {
                let same = SMOKE_PANE.with(|c| c.get()) == pane.id;
                if !success || title != "FairPlay smoke page" || !same {
                    eprintln!(
                        "Smoke: the parked browser was not reused ({url}, {title:?}, same={same})."
                    );
                    self.result.set(1);
                    self.finish(1);
                    return;
                }
                println!("FAIRPLAY_SMOKE parked browser reused");
                self.result.set(0);
                self.finish(0);
            }
            Smoke::Start => {}
        }
    }

    // ---------------------------------------------------------------- shutdown

    /// Ends the app: every pane closes (private data goes with it), then the window.
    pub fn finish(&self, code: i32) {
        if self.stopping.replace(true) {
            return;
        }
        self.result.set(code);
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TICK);
            let _ = KillTimer(Some(self.hwnd), INIT);
            let _ = ShowWindow(self.hwnd, SW_HIDE);
            crate::desktop::release_screen_if_unlocked();
            if PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)).is_err() {
                self.close_everything();
                PostQuitMessage(self.result.get());
            }
        }
    }

    pub fn close_everything(&self) {
        self.watch_browser_process();
        crate::diagnostics::write(
            "shell",
            &format!(
                "closing everything: views={} connect_clears={} active_wipes={} deletions={}",
                self.views.borrow().len(),
                self.pending_connect_clears.borrow().len(),
                self.active_profile_wipes.borrow().len(),
                self.profile_deletions.borrow().len(),
            ),
        );
        self.stopping.set(true);
        if let Some(context) = self.native_context.borrow().as_ref() {
            context.stop();
        }
        if let Some(browser) = self.native_browser.borrow_mut().take() {
            browser.cancel();
        }
        if let Some(gateway) = self.native_gateway.borrow_mut().take() {
            gateway.cancel();
        }
        self.profile_sweep.borrow_mut().clear();
        // A personal-data clear that is still running keeps its panes: closing them cuts the clear off
        // and leaves the browser to finish it while it shuts down (measured: the private profile wipe then
        // took 14 to 19 s, and one never answered within its 30 s budget). The shutdown wait ends them when
        // the clear answers or its own deadline passes (`poll_profile_deletions`).
        let pending = std::mem::take(&mut *self.pending_popups.borrow_mut());
        drop(pending);
        let children = std::mem::take(&mut *self.popup_parents.borrow_mut());
        crate::app_dialog::close_all();
        let dialogs = std::mem::take(&mut *self.dialogs.borrow_mut());
        for dialog in dialogs {
            dialog.destroy();
        }
        let mut private = Vec::new();
        for view in self.views() {
            let panes: Vec<_> = view.panes.borrow_mut().drain(..).collect();
            for pane in panes {
                let _ = pane.close();
                if !view.state.borrow().shared_profile
                    && !view.state.borrow().connect_profile
                    && !children.contains_key(&view.brain_id)
                {
                    private.push(pane);
                }
            }
            view.destroy_controls();
        }
        self.views.borrow_mut().clear();
        for pane in private {
            self.wipe_pane(&pane);
        }
    }

    /// Keeps a handle of the browser process once the runtime lists it (see `lifecycle::BrowserProcess`).
    fn watch_browser_process(&self) {
        if self.browser_process.borrow().is_some() {
            return;
        }
        let environment = self.env.borrow().clone();
        if let Some(process) = environment
            .as_ref()
            .and_then(crate::lifecycle::BrowserProcess::open)
        {
            *self.browser_process.borrow_mut() = Some(process);
        }
    }

    fn on_tick(self: &Rc<Self>) {
        self.watch_browser_process();
        crate::surface::stage(1);
        crate::asset_server::poll();
        crate::surface::stage(2);
        self.poll_profile_deletions();
        if self.stopping.get() {
            crate::surface::stage(0);
            return;
        }
        crate::surface::stage(3);
        let queued: Vec<String> = {
            let mut q = self.links.lock().unwrap_or_else(|e| e.into_inner());
            q.drain(..).collect()
        };
        for raw in queued {
            if let Some(target) = crate::link_pipe::parse_message(raw.as_bytes()) {
                self.ask(|b| b.fairplay_link(&target));
            }
        }
        crate::surface::stage(4);
        if let Some(browser) = self.native_browser.borrow().as_ref() {
            for request in browser.take() {
                let host = self.brain.borrow().application();
                let pane = host
                    .as_ref()
                    .and_then(|host| host.native_browser_main())
                    .and_then(|view| self.view_by_brain(view))
                    .and_then(|view| view.main_pane());
                if let (Some(host), Some(pane)) = (host, pane) {
                    if let Some(view) = self.view_by_key(pane.view) {
                        pane.native_session(view.brain_id, request, host);
                    } else {
                        request.complete(Err(fp_app::ports::NetFailure::Cancelled));
                    }
                } else {
                    request.complete(Err(fp_app::ports::NetFailure::Cancelled));
                }
            }
        }
        crate::surface::stage(5);
        self.ask(|b| b.tick());
        crate::surface::stage(6);
        let expired: Vec<_> = self
            .pending_popups
            .borrow()
            .iter()
            .filter_map(|(child, request)| request.expired().then_some(*child))
            .collect();
        for child in expired {
            let request = self.pending_popups.borrow_mut().remove(&child);
            drop(request);
            self.application_event(fp_app::api::Event::ViewFailed {
                view: child,
                reason: "popup creation timed out".into(),
            });
        }
        crate::surface::stage(7);
        if self.brain.borrow().application().is_some() {
            let mut processes = std::collections::BTreeSet::new();
            let mut environments: Vec<_> = self.env.borrow().clone().into_iter().collect();
            if let Some(environment) = self
                .native_context
                .borrow()
                .as_ref()
                .and_then(|context| context.current())
            {
                environments.push(environment);
            }
            for environment in environments {
                let Ok(environment) = environment.cast::<ICoreWebView2Environment8>() else {
                    continue;
                };
                unsafe {
                    if let Ok(infos) = environment.GetProcessInfos() {
                        let mut count = 0;
                        if infos.Count(&mut count).is_ok() {
                            for index in 0..count.min(256) {
                                if let Ok(info) = infos.GetValueAtIndex(index) {
                                    let mut pid = 0;
                                    if info.ProcessId(&mut pid).is_ok() && pid > 0 {
                                        processes.insert(pid as u32);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            crate::surface::stage(8);
            for window in crate::browser_windows::observe(&processes) {
                self.application_event(fp_app::api::Event::BrowserWindow {
                    handle: window.handle,
                    class: window.class,
                    children: window.children,
                    owned_by_browser: true,
                });
            }
        }
        if let Some(surface) = self.application_surface.borrow().clone()
            && let Some(view) = self.top_view()
        {
            let blocking = surface.blocking();
            let next = blocking.map(|body| Overlay {
                title: "Check this PC".into(),
                body,
                buttons: Vec::new(),
            });
            if view.state.borrow().overlay != next {
                self.set_overlay(&view, next);
            }
        }
        crate::surface::stage(9);
        let now = Instant::now();
        let mut redraw = false;
        for view in self.views() {
            let mut st = view.state.borrow_mut();
            if let Some((at, g)) = st.bar_hide
                && now >= at
            {
                st.bar_hide = None;
                if st.bar.hide(g) {
                    redraw = true;
                }
            }
            if st.bar.visible() && !st.bar.completing() {
                let to = (st.bar.fraction()
                    + (fp_session::site_browser::BAR_ALMOST - st.bar.fraction()) * 0.12)
                    .min(fp_session::site_browser::BAR_ALMOST);
                if st.bar.advance(to) {
                    redraw = true;
                }
            }
        }
        if redraw {
            self.layout();
        }
        crate::surface::stage(0);
    }

    fn on_close_request(self: &Rc<Self>) {
        if self.stopping.get() {
            self.close_everything();
            // The window is the parent of the clearing pane: destroying it ends the browser's controller and
            // the clear with it (the answer never comes, and the browser then tears down mid-clear, which made
            // the private profile wipe take 14 to 19 s). The window is already hidden, so the clear gets to
            // finish (or reach its own deadline) first.
            self.close_expired_connect_clears();
            if !self.pending_connect_clears.borrow().is_empty() {
                unsafe {
                    SetTimer(Some(self.hwnd), CLOSE_RETRY, 100, None);
                }
                return;
            }
            unsafe {
                let _ = KillTimer(Some(self.hwnd), CLOSE_RETRY);
                let _ = DestroyWindow(self.hwnd);
            }
            return;
        }
        self.ask(|b| b.quit_requested());
    }

    // ---------------------------------------------------------------- window procedure

    fn handle(self: &Rc<Self>, message: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        match message {
            WM_ENDSESSION if wparam.0 != 0 => {
                if let Some(host) = self.brain.borrow().application() {
                    host.send(fp_app::api::Event::SessionEnding);
                }
                Some(LRESULT(0))
            }
            WM_DISPLAYCHANGE => {
                self.application_event(fp_app::api::Event::DisplayChanged);
                Some(LRESULT(0))
            }
            WM_SIZE => {
                self.layout();
                Some(LRESULT(0))
            }
            WM_DPICHANGED => {
                let new_dpi = (wparam.0 & 0xffff) as u32;
                *self.gdi.borrow_mut() = Gdi::new(new_dpi.max(96));
                unsafe {
                    let r = &*(lparam.0 as *const RECT);
                    let _ = SetWindowPos(
                        self.hwnd,
                        None,
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                Some(LRESULT(0))
            }
            WM_GETMINMAXINFO => unsafe {
                let info = &mut *(lparam.0 as *mut MINMAXINFO);
                info.ptMinTrackSize.x = 900;
                info.ptMinTrackSize.y = 600;
                Some(LRESULT(0))
            },
            WM_ERASEBKGND => {
                self.paint_background(HDC(wparam.0 as *mut _));
                Some(LRESULT(1))
            }
            WM_CTLCOLORSTATIC => {
                Some(self.control_colours(HDC(wparam.0 as *mut _), HWND(lparam.0 as *mut _)))
            }
            WM_COMMAND => {
                let id = loword(wparam.0);
                let code = hiword(wparam.0);
                if let Some(button) = id
                    .checked_sub(6000)
                    .and_then(|index| {
                        self.application_buttons
                            .borrow()
                            .get(index as usize)
                            .map(|(_, button)| button.clone())
                    })
                    .filter(|button| {
                        button.enabled
                            && !self
                                .top_view()
                                .is_some_and(|view| crate::panel_policy::owns_controls(view.kind))
                    })
                {
                    self.application_event(fp_app::api::Event::Toolbar(
                        fp_app::api::ToolbarAction::Button(button.id),
                    ));
                    return Some(LRESULT(0));
                }
                if id == ID_ADDRESS {
                    match code {
                        EN_SETFOCUS => self.on_address_focus(true),
                        EN_KILLFOCUS => self.on_address_focus(false),
                        _ => {}
                    }
                    return Some(LRESULT(0));
                }
                if let Some(view) = self.top_view() {
                    if let Some(tool) = Tool::from_id(id) {
                        self.on_tool(&view, tool);
                        return Some(LRESULT(0));
                    }
                    if (TAB_BASE..TAB_BASE + 32).contains(&id) {
                        let index = (id - TAB_BASE) as usize;
                        if index < view.panes.borrow().len() {
                            let from = view.active.replace(index);
                            self.layout();
                            let bid = view.brain_id;
                            self.ask(|b| {
                                b.view_event(bid, ViewEvent::TabSwitched { from, to: index })
                            });
                        }
                        return Some(LRESULT(0));
                    }
                }
                None
            }
            WM_ADDRESS => {
                self.on_address();
                Some(LRESULT(0))
            }
            crate::surface::WM_LOCK_SURFACE => {
                let surface = self.application_surface.borrow().clone();
                if let Some(surface) = surface {
                    surface.apply(wparam.0 != 0);
                }
                Some(LRESULT(0))
            }
            WM_ADDRESS_CANCEL => {
                if let Some(view) = self.site_view()
                    && let Some(p) = view.active_pane()
                {
                    p.focus();
                }
                Some(LRESULT(0))
            }
            WM_TIMER if wparam.0 == TICK => {
                self.on_tick();
                Some(LRESULT(0))
            }
            WM_TIMER if wparam.0 == CLOSE_RETRY => {
                self.on_close_request();
                Some(LRESULT(0))
            }
            WM_TIMER if wparam.0 == INIT => {
                if self.mode == RunMode::SelfTest
                    || self
                        .view_of_kind(ViewKind::Start)
                        .is_none_or(|v| v.panes.borrow().is_empty())
                {
                    eprintln!("FairPlay did not finish starting within 30 seconds.");
                    let code = crate::browser_events::SelfTestFailure::StartupTimeout
                        .exit_code(self.mode == RunMode::SelfTest);
                    self.result.set(code);
                    self.finish(code);
                }
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), INIT);
                }
                Some(LRESULT(0))
            }
            WM_CLOSE => {
                self.on_close_request();
                Some(LRESULT(0))
            }
            WM_DESTROY => {
                unsafe { PostQuitMessage(self.result.get()) };
                Some(LRESULT(0))
            }
            _ => None,
        }
    }
}

fn report_controller_failure(parent: HWND, phase: &str, error: &Error) {
    let mut process = 0;
    let thread = unsafe { GetWindowThreadProcessId(parent, Some(&mut process)) };
    let valid = unsafe { IsWindow(Some(parent)).as_bool() };
    crate::diagnostics::write(
        "webview",
        &format!(
            "Browser controller failed: phase={} HRESULT 0x{:08x} parent_valid={} parent_thread={} parent_process={} current_thread={} desktop={}",
            phase,
            error.code().0 as u32,
            valid,
            thread,
            process,
            unsafe { windows::Win32::System::Threading::GetCurrentThreadId() },
            fp_lockdown::win::exam_desktop::current_thread_desktop_name()
        ),
    );
}

thread_local! {
    static SMOKE_PANE: Cell<u32> = const { Cell::new(0) };
}

impl PaneSink for Shell {
    fn client_certificate(
        &self,
        pane: &Rc<Pane>,
        host: &str,
        port: i32,
        proxy: bool,
    ) -> Option<Vec<u8>> {
        if self.stopping.get()
            || !crate::native_browser_policy::certificate_target(host, port, proxy)
        {
            return None;
        }
        let application = self.brain.borrow().application()?;
        let view = self.view_by_key(pane.view)?;
        if !application.native_browser_authorized(view.brain_id) {
            return None;
        }
        let identity = self.native_gateway.borrow().as_ref()?.certificate()?;
        Some(identity.der().to_vec())
    }
    fn pane_event(&self, pane: &Rc<Pane>, event: PaneEvent) {
        let shell = self.rc();
        shell.handle_pane(pane, event);
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let shell = SHELL.with(|slot| slot.borrow().upgrade());
    if let Some(shell) = shell.filter(|s| s.hwnd == hwnd)
        && let Some(result) = shell.handle(message, wparam, lparam)
    {
        return result;
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

unsafe extern "system" fn edit_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        let parent = GetParent(hwnd).unwrap_or_default();
        match message {
            WM_KEYDOWN if wparam.0 == VK_RETURN.0 as usize => {
                let _ = PostMessageW(Some(parent), WM_ADDRESS, WPARAM(0), LPARAM(0));
                return LRESULT(0);
            }
            WM_KEYDOWN if wparam.0 == VK_ESCAPE.0 as usize => {
                let _ = PostMessageW(Some(parent), WM_ADDRESS_CANCEL, WPARAM(0), LPARAM(0));
                return LRESULT(0);
            }
            WM_CHAR if wparam.0 == 13 || wparam.0 == 27 => return LRESULT(0),
            _ => {}
        }
        let old = OLD_EDIT.with(|c| c.get());
        let old: WNDPROC = std::mem::transmute::<isize, WNDPROC>(old);
        CallWindowProcW(old, hwnd, message, wparam, lparam)
    }
}

/// The shell of this thread, for the dialog windows.
pub fn current() -> Option<Rc<Shell>> {
    SHELL.with(|slot| slot.borrow().upgrade())
}

#[cfg(test)]
#[path = "shell_popup_tests.rs"]
mod popup_tests;
