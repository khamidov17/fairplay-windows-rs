//! The vocabulary between the shell and the app: what the shell reports ([`Event`]), what the app
//! answers with ([`UiCommand`]) and the synchronous policy questions ([`NavDecision`] and friends).
//! See `docs/team-app.md` for the contract and the order guarantees.

use serde_json::Value;

/// A browser surface the shell owns. The app creates and names every view; the shell never invents one.
pub type ViewId = u32;

/// A dialog the app asked for. The shell answers with [`Event::DialogResult`] carrying the same id.
pub type DialogId = u64;

/// What a view is for. It decides the profile the shell gives it and the toolbar it shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ViewKind {
    /// The FairPlay exam-server pages (student home, pre-exam lock, managed exam, DKU entry).
    ServerPage,
    /// The DKU OJ native exam browser (tabs, Box overlay, signed context).
    OjNative,
    /// The unlocked Connect site browser (private profile, wiped by the app).
    Site,
    /// The locked Connect exam page (private profile, deleted after the exam).
    ConnectExam,
    /// A Canvas exam site.
    Canvas,
    /// A generic external website exam.
    External,
    /// The Box overlay of the OJ exam.
    Box,
    /// The homework login panel.
    Homework,
}

/// How the profile of a view is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfileKind {
    University,
    /// The shared FairPlay profile.
    Shared,
    /// A new private profile that is deleted with the view (cookies, storage and cache).
    Private,
    SharedPrivate {
        owner: ViewId,
    },
    /// The one profile of the connected-website views (owner decision 2026-12-07): the unlocked
    /// site browser, the exam lock and its tabs use the same normal (not InPrivate) persistent
    /// profile, so the site's sign-in carries into the lock and the HTTP disk cache survives
    /// between runs. Personal data is cleared when the last view of it closes and before the
    /// first page of a run; closing one view (`wipe` or not) never clears it while another lives.
    Connect,
}

/// Everything the shell reports. Delivered in order, never from two threads at once.
#[derive(Clone, Debug)]
pub enum Event {
    OtherCookiesCleared {
        view: ViewId,
        request: u64,
        ok: bool,
    },
    ScriptResult {
        view: ViewId,
        request: u64,
        source: String,
        result: Result<String, String>,
    },
    StartPageReady,
    RememberAvailabilityChanged,
    NavigationFailure {
        view: ViewId,
        nav_id: u64,
        url: String,
        connection: bool,
        cancelled: bool,
        tls: bool,
    },
    SiteDataCleared {
        view: ViewId,
        ok: bool,
    },
    ViewCloseRequested {
        view: ViewId,
    },
    /// About 4 times a second (the `Host` sends it). The only source of time for timers.
    Tick,
    /// The shell finished creating the view the app asked for in [`UiCommand::OpenView`].
    ViewReady {
        view: ViewId,
    },
    /// Creating the view failed (no WebView2, profile locked). The app decides what the student sees.
    ViewFailed {
        view: ViewId,
        reason: String,
    },
    /// `NavigationCompleted`. `nav_id` is the id from [`NavInfo::nav_id`] of the matching start.
    NavigationCompleted {
        view: ViewId,
        nav_id: u64,
        ok: bool,
        url: String,
        http_status: Option<u16>,
    },
    /// `SourceChanged` (also single-page navigations).
    SourceChanged {
        view: ViewId,
        url: String,
    },
    /// `ContentLoading`: the new document started to load.
    ContentLoading {
        view: ViewId,
    },
    /// `DocumentTitleChanged`.
    TitleChanged {
        view: ViewId,
        title: String,
    },
    /// `WebMessageReceived`: the raw JSON text and the `Source` of the sender.
    PageMessage {
        view: ViewId,
        json: String,
        source: String,
    },
    /// The first main-frame response of a navigation: the `X-FairPlay-Challenge` header value (if any),
    /// the final url and whether the transport was plain HTTP. Feeds the Connect start of an exam.
    MainFrameResponse {
        view: ViewId,
        challenge_header: Option<String>,
        url: String,
        http: bool,
    },
    /// The page's renderer died or hung.
    ProcessFailed {
        view: ViewId,
        kind: ProcessFailure,
    },
    /// A download the app allowed finished or failed.
    DownloadFinished {
        view: ViewId,
        id: u64,
        ok: bool,
    },
    /// A top-level window of the browser process that is not a view (file picker, print preview,
    /// a native dialog). See [`Event::BrowserWindow`] answers in [`UiCommand::CloseWindow`].
    BrowserWindow {
        class: String,
        owned_by_browser: bool,
        children: Vec<String>,
        handle: isize,
    },
    /// The student answered (or dismissed) a dialog.
    DialogResult {
        id: DialogId,
        result: DialogResult,
    },
    /// A toolbar button or the address box.
    Toolbar(ToolbarAction),
    /// A `fairplay://` link, from the command line or a second launch.
    OpenLink {
        url: String,
    },
    /// The network came or went.
    NetworkChanged {
        available: bool,
    },
    /// The display layout changed (refit the locked window).
    DisplayChanged,
    /// The window asked to close (the X button, Alt+F4, Quit menu). The app answers with
    /// [`UiCommand::Quit`] when closing is allowed, otherwise with a dialog or nothing.
    CloseRequested,
    /// Windows is ending the session (`WM_ENDSESSION`).
    SessionEnding,
    /// The student pressed the Home button of an unlocked site, the Back arrow of a server page, etc.
    /// is an [`ToolbarAction`]; this one is the clipboard/foreground reports the lockdown crate raises.
    /// The shell never sends it; the lockdown callbacks do. Kept here so tests can inject guard events.
    GuardEvent {
        kind: String,
        detail: String,
    },
    NativeGuardEvent {
        generation: u64,
        kind: String,
        detail: String,
    },
    /// The invigilator's emergency exit shortcut (Ctrl+Alt+E), raised by the lock's keyboard hook.
    EmergencyExit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessFailure {
    Crashed,
    Hung,
    GpuLost,
}

/// A toolbar or address-bar interaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolbarAction {
    Back,
    Forward,
    Reload,
    Home,
    Stop,
    /// A typed address or search (the app applies `UrlNormalizer` and the site policy).
    Address(String),
    /// A button the app put into [`ToolbarState::buttons`], by its id.
    Button(String),
    /// A start page card or link, by the id the app gave.
    StartCard(String),
}

/// What the student chose in a dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialogResult {
    /// The id of the button pressed (`None`: closed with Esc or the window X).
    pub button: Option<String>,
    /// The text of the input field, when the dialog had one.
    pub text: Option<String>,
    /// The ids of the ticked check boxes, when the dialog had them.
    pub checked: Vec<String>,
}

/// An exact, closed description of a dialog. The shell draws it natively; it never interprets the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialogSpec {
    pub kind: DialogKind,
    pub title: String,
    pub body: String,
    pub buttons: Vec<DialogButton>,
    /// The id of the default (Enter) button.
    pub default_button: Option<String>,
    pub input: Option<DialogInput>,
    pub checks: Vec<DialogCheck>,
    /// The app closes the dialog by itself at this second (a countdown the shell draws); `None`: stays.
    pub countdown_seconds: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogKind {
    Notice,
    DeviceCheck,
    Question,
    /// The pre-exam question with the list of apps in the way.
    PreLock,
    /// The Quit sheet of a generic website exam.
    QuitSheet,
    /// The exit screen of a Connect exam (refusal, countdown or offline leave).
    ExamExit,
    /// The exit-code entry (online invigilator code or offline code).
    ExitCode,
    /// The native exam's leave dialog.
    NativeLeave,
    UpdateRequired,
    UpdateDownload,
    Blocking,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialogButton {
    pub id: String,
    pub label: String,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialogInput {
    pub label: String,
    pub secret: bool,
    pub max_len: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialogCheck {
    pub id: String,
    pub label: String,
    pub checked: bool,
}

/// What the toolbar and the strip above or below the page show. The shell redraws on every command.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolbarState {
    pub mode: ToolbarMode,
    /// The address shown in the address box (the short, safe form).
    pub address: Option<String>,
    pub address_editable: bool,
    pub can_back: bool,
    pub can_forward: bool,
    /// 0.0..=1.0 loading bar, `None` when idle.
    pub loading: Option<f32>,
    /// One line status: the connected/unreachable mark, a notice, the exam time left.
    pub status: Option<String>,
    pub status_is_error: bool,
    /// The label of the clock (`mm:ss`, the deadline) when an exam runs.
    pub time_text: Option<String>,
    pub buttons: Vec<ToolbarButton>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToolbarMode {
    /// No toolbar (start page, exam server page without strip).
    #[default]
    Hidden,
    /// The unlocked site browser (address, back, reload, Home).
    Site,
    /// The locked Connect exam bar (clock, Reload, Exit).
    ConnectExam,
    /// The external-site strip of a website exam (title, countdown, Finish, Quit).
    External,
    /// The Canvas strip.
    Canvas,
    /// The OJ native browser (tabs, Box, Leave).
    OjNative,
    /// A server page opened from the start page, with a way back.
    ServerStrip,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolbarButton {
    pub id: String,
    pub label: String,
    pub enabled: bool,
}

/// The shell reports a navigation before it happens and needs the answer at once.
#[derive(Clone, Debug)]
pub struct NavInfo {
    pub kind: fp_core::connect::scope::NavigationKind,
    pub view: ViewId,
    pub nav_id: u64,
    pub url: String,
    /// The `Source` of the view when the navigation began (`""` or `about:blank` possible).
    pub source: String,
    pub user_initiated: bool,
    pub redirected: bool,
    /// `GET` or `POST` (`NavMethod` of the C# app).
    pub method: String,
    pub open_tabs: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NavDecision {
    Allow,
    /// Cancel and show this text as a notice (empty: silent).
    Block {
        notice: String,
    },
    /// Cancel here and open the address in a new tab of the same kind.
    OpenInNewTab {
        box_tab: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NewWindowDecision {
    Refuse,
    OpenChild { view: ViewId },
    OpenTab { box_tab: bool },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DownloadDecision {
    Refuse,
    /// Save to this folder under this unique name (the app checked junctions, names, size).
    Save {
        folder: std::path::PathBuf,
        name: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResourceKind {
    Document,
    Subresource,
    Frame,
}

/// Commands the app returns. They are in the order the app wants them performed; the shell must
/// perform them in order on its UI thread.
#[derive(Clone, Debug)]
pub enum UiCommand {
    ClearOtherCookies {
        view: ViewId,
        request: u64,
        keep_host: String,
    },
    ReadScript {
        view: ViewId,
        request: u64,
        script: String,
    },
    /// Create a view (WebView2 controller). The shell answers [`Event::ViewReady`].
    OpenView {
        view: ViewId,
        kind: ViewKind,
        profile: ProfileKind,
    },
    /// Destroy a view. `wipe` deletes its profile folder (cookies, storage, cache).
    CloseView {
        view: ViewId,
        wipe: bool,
    },
    /// Put this view on the screen (all others of the same layer are hidden).
    ShowView {
        view: ViewId,
    },
    /// Keep the view alive but blank and hidden (the parked unlocked browser).
    ParkView {
        view: ViewId,
        /// Show the page it had again when the view is shown (parked for an exam lock).
        resume: bool,
    },
    CoverView {
        view: ViewId,
        text: Option<String>,
    },
    Navigate {
        view: ViewId,
        url: String,
    },
    Reload {
        view: ViewId,
    },
    GoBack {
        view: ViewId,
    },
    GoForward {
        view: ViewId,
    },
    StopLoading {
        view: ViewId,
    },
    /// Run this script in the page (`bridge::dispatch_script` output for a bridge message).
    RunScript {
        view: ViewId,
        script: String,
    },
    /// Delete cookies/storage of every site except the given hosts (the 15-minute wipe).
    ClearSiteData {
        view: ViewId,
        keep_hosts: Vec<String>,
    },
    ShowMenu {
        id: DialogId,
        title: String,
        items: Vec<DialogButton>,
    },
    ShowDialog {
        id: DialogId,
        spec: DialogSpec,
    },
    /// Close a dialog the app no longer wants answered (a remote release won).
    CloseDialog {
        id: DialogId,
    },
    UpdateDownloadProgress {
        id: DialogId,
        downloaded: u64,
        total: u64,
    },
    SetToolbar(ToolbarState),
    /// A one-line notice under the toolbar (empty text clears it).
    Notice {
        text: String,
        error: bool,
    },
    /// The start page: the shell shows its own home page and fills it from this model.
    ShowStart {
        notice: Option<String>,
        top_sites: Vec<StartCard>,
    },
    /// The title/strip of a website or Canvas exam (`ShowExternalStrip`).
    SetExternalStrip {
        title: String,
        deadline_text: Option<String>,
        can_finish: bool,
    },
    /// The window changes between its normal and its locked shape. The lockdown crate drives
    /// `LockSurface::enter_locked_mode` itself; this is for the shell's own chrome.
    WindowMode {
        locked: bool,
        preview: bool,
    },
    /// Bring the window to the front (a link arrived, an exam wants attention).
    BringToFront,
    /// Close a stray browser-process window ([`Event::BrowserWindow`]).
    CloseWindow {
        handle: isize,
    },
    /// Open an address with the system's default handler (never used while locked).
    OpenSystemUrl {
        url: String,
    },
    /// Show the Windows toast/balloon (update ready, offline leave saved).
    Toast {
        text: String,
    },
    /// Leave the process now with this exit code. The shell must not run any other cleanup that
    /// restores the machine; the app already did what its rules allow before sending this.
    /// Exit code `76` means "apply the staged update" (see `fp_update::apply::APPLY_ON_HOST_EXIT_CODE`).
    Quit {
        code: i32,
    },
    /// A diagnostic line (the shell appends it to its log).
    Log {
        channel: String,
        text: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartCard {
    pub id: String,
    pub title: String,
    pub address: String,
}

/// What the shell must do after an input, collected by the app. Two parts: UI commands for the UI
/// thread and background jobs for `Host` (the shell never sees the jobs).
#[derive(Debug, Default)]
pub struct Output {
    pub commands: Vec<UiCommand>,
}

/// A JSON message for the exam page, already in the bridge's shape.
pub type PageMessage = Value;

/// A synchronous question from a WebView2 callback. Answered at once by [`crate::app::App::query`].
#[derive(Clone, Debug)]
pub enum Query {
    Navigation(NavInfo),
    FrameNavigation {
        url: String,
        source: String,
    },
    Resource {
        method: Option<String>,
        url: String,
        kind: ResourceKind,
        source: String,
    },
    NewWindow {
        url: String,
        user_initiated: bool,
        source: String,
    },
    Download {
        url: String,
        suggested_name: String,
        total_bytes: i64,
    },
    Permission {
        origin: String,
        kind: String,
    },
    ExternalScheme {
        url: String,
    },
    /// A TLS error page of a view. `chain` are the SHA-256 digests of the server's certificate chain.
    Certificate {
        host: String,
        chain: Vec<[u8; 32]>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CertificateAction {
    Cancel,
    Default,
    Allow,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Nav(NavDecision),
    Allow(bool),
    NewWindow(NewWindowDecision),
    Download(DownloadDecision),
}

impl Answer {
    /// The answer that refuses everything (the default when no flow owns the view).
    pub fn deny(query: &Query) -> Self {
        match query {
            Query::Navigation(_) => Answer::Nav(NavDecision::Block {
                notice: String::new(),
            }),
            Query::NewWindow { .. } => Answer::NewWindow(NewWindowDecision::Refuse),
            Query::Download { .. } => Answer::Download(DownloadDecision::Refuse),
            _ => Answer::Allow(false),
        }
    }
}
