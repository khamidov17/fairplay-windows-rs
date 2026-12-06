//! The DKU OJ native exam: state, tabs, policy questions and shell events. The pieces:
//!
//! * `oj_setup` — start (checks, apps, escrow, helper, lock, views) and the crash relock;
//! * `oj_poll` — claim, recover, renew and the signed state poll, the release on a signed receipt, the
//!   deadline failsafe and the watchdog keeper;
//! * `oj_leave` — the leave dialog and the exit code;
//! * `oj_gateway` — the port to the OJ.
//!
//! # Native flow notes
//!
//! * **Order of a start.** Checks (one screen, console session) → the apps in the way and the "Before you
//!   begin" question → the apps are closed → escrow (the server makes the exit secret and signs the
//!   verifier; the app never learns the code) → the verifier is saved and read back → the trusted helper is
//!   started and must answer ready → the lock → the views. A failure at any step before the lock clears
//!   what was saved and tells the student the PC is unlocked. After the lock the only ways out are the
//!   release paths below.
//! * **Release paths** (each calls `release_lock` with its own reason, then clears the saved record):
//!   an exit code accepted by `NativeExitEngine` against the saved, signed verifier (no network, 5 wrong
//!   then a 5-minute wait, an hourly cap); an OJ-signed `completed` or `released` receipt whose request
//!   nonce, device, lock and session binding all match (`NativeSession::accept` +
//!   `fp_session::release::decide`); the signed exam deadline passing (after a renew probe); a start that
//!   failed before the lock. `App::shutdown`, a crash and a closing window never release.
//! * **Signed context.** Every claim, recover, renew and state answer is verified with
//!   `native_trust::verify_live` against the nonce this app generated, this browser's fingerprint and the
//!   binding, and is accepted only through `NativeSession`. An accepted context sets the site policy
//!   (`ModePolicy::apply_context`), is saved with the binding (so a crash relock reopens the same exam) and
//!   arms the deadline failsafe. Polling uses `PollPlan` and `RenewSchedule` (±20 % jitter, backoff on
//!   overload, `Retry-After` honoured); a `hold` context polls at the hold pace.
//! * **Crash relock.** `oj_resume_saved_lock` runs at startup before anything is shown. A saved record from
//!   the same boot locks again at once and reopens with the saved claim and binding; a record from an
//!   earlier boot (the PC was switched off) is cleared as the C# app does. An untrusted saved verifier is
//!   registered again with the server in the background.
//! * **Watchdog keeper.** Every 3 s: if the helper stopped while the native lock is active it is started
//!   again and `client_watchdog_missing` is raised.
//! * **Tabs.** Every tab is a `ViewKind::OjNative` view with its own `TabKind` (Main, Box, Reference). A
//!   navigation that the policy sends to a new tab, and an allowed popup, are opened by the app itself
//!   (the shell is answered with `Block`/`Refuse`, which means "handled"); at most `MAX_TABS` tabs. A tab
//!   whose page the approved list no longer allows is closed.
//! * **Downloads** go to `<Downloads>\FairPlay Exam Files` only: origin, size, name, risky type and the
//!   junction check of `fp_modes::download` decide; the shell creates the folder and the file (create-new).
//! * **Not here.** The hand-in "Checking your answers" banner and the Box overlay page bridge belong to the
//!   shell page glue and `boxv`; the exit code never touches the network.

use crate::api::*;
use crate::app::{App, TimerId};
use crate::lockctl::LockOwner;
use crate::oj_gateway::{OjGateway, OjIdentity};
use fp_core::deadline::DeadlineFailsafe;
use fp_core::native_lock::NativeLockState;
use fp_core::native_schedule::{PollPlan, RenewSchedule};
use fp_core::native_trust::NativeSession;
use fp_modes::download::{self, DownloadVerdict};
use fp_modes::mode::ResourceKind as ModeResource;
use fp_modes::{
    DialogAction, ModePolicy, NavigationVerdict, NewWindowVerdict, TabContext, TabKind, TabState,
};
use fp_session::release::ClaimRetry;
use std::collections::BTreeMap;
use std::sync::Arc;

use crate::config::AppConfig;
use crate::ports::Ports;

/// One open tab of the native browser.
pub(crate) struct Tab {
    pub kind: TabKind,
    /// The address the tab was asked to open (judges a tab that has not navigated yet).
    pub requested: Option<String>,
}

/// A running native exam (the lock is held).
pub(crate) struct Exam {
    pub(crate) references: crate::oj_tabs::References,
    pub(crate) held_view: bool,
    pub(crate) vpn: crate::vpn::VpnState,
    pub session: NativeSession,
    pub policy: ModePolicy,
    pub failsafe: DeadlineFailsafe,
    pub poll: PollPlan,
    pub renew: RenewSchedule,
    pub claims: ClaimRetry,
    pub lock_id: String,
    pub identity: Option<OjIdentity>,
    pub signing_key: Option<[u8; 32]>,
    /// The contest of the claim in progress or of the saved binding.
    pub contest: Option<String>,
    pub tabs: BTreeMap<ViewId, Tab>,
    pub main: ViewId,
    pub active: ViewId,
    pub in_flight: bool,
    pub poll_timer: Option<TimerId>,
    pub keeper_timer: Option<TimerId>,
    /// The last start was an unclean one (a crash relock): the next recover reports it.
    pub unclean: bool,
    pub release_failures: u32,
    pub status: Option<(String, bool)>,
    pub releasing: bool,
    pub leave_dialog: Option<DialogId>,
    pub clock_text: Option<String>,
    pub lock_conflict: bool,
}

pub(crate) struct OjState {
    pub gateway: Option<Arc<dyn OjGateway>>,
    pub exam: Option<Exam>,
    /// A start or a relock is in progress (before the exam exists).
    pub starting: bool,
    pub relock_requested: bool,
}

impl OjState {
    pub(crate) fn new(_cfg: &AppConfig, _ports: &Ports) -> Self {
        Self {
            gateway: None,
            exam: None,
            starting: false,
            relock_requested: false,
        }
    }
}

impl App {
    pub fn request_native_relock(&mut self) {
        if !self.started {
            self.oj.relock_requested = true;
        }
    }

    /// True from the moment a DKU OJ exam starts until it is released (the updater and the start page
    /// wait for it).
    pub(crate) fn oj_active(&self) -> bool {
        self.oj.exam.is_some() || self.oj.starting
    }

    pub(crate) fn oj_owns_lock(&self) -> bool {
        self.oj.exam.is_some() && self.lock_owner() == Some(LockOwner::Native)
    }

    pub(crate) fn oj_tick(&mut self) {
        self.oj_failsafe_tick();
        self.oj_clock_tick();
        self.draft_tick();
    }

    // ---- shell events ----

    pub(crate) fn oj_event(&mut self, event: &Event) {
        if self.oj.exam.is_none() {
            return;
        }
        self.oj_vpn_event(event);
        self.draft_event(event);
        self.oj_reference_event(event);
        match event {
            Event::NavigationCompleted { view, .. } => {
                if self.oj_tab_exists(*view) {
                    self.oj_close_forbidden_tabs();
                }
            }
            Event::SourceChanged { view, .. } => {
                if self.oj_tab_exists(*view) {
                    self.oj_close_forbidden_tabs();
                }
            }
            Event::ViewFailed { view, reason } => {
                if self.oj_tab_exists(*view) {
                    self.log("oj", format!("a view could not be created: {reason}"));
                    self.oj_view_lost(*view);
                }
            }
            Event::ProcessFailed { view, kind } => {
                if self.oj_tab_exists(*view) {
                    self.log("oj", format!("the page process failed: {kind:?}"));
                    self.oj_view_lost(*view);
                }
            }
            Event::DownloadFinished { view, ok, .. } => {
                if self.oj_tab_exists(*view) {
                    self.notice(
                        if *ok {
                            "The file was saved to Downloads\\FairPlay Exam Files."
                        } else {
                            "The download did not finish."
                        },
                        !*ok,
                    );
                }
            }
            Event::BrowserWindow {
                class,
                owned_by_browser,
                children,
                handle,
            } => {
                let kids: Vec<&str> = children.iter().map(String::as_str).collect();
                let close = self.oj.exam.as_ref().is_some_and(|e| {
                    e.policy.on_dialog(class, *owned_by_browser, &kids) == DialogAction::Close
                });
                if close {
                    self.emit(UiCommand::CloseWindow { handle: *handle });
                }
            }
            Event::Toolbar(action) => self.oj_toolbar_action(action),
            Event::EmergencyExit | Event::CloseRequested => self.oj_leave_dialog(None),
            Event::NetworkChanged { available: true } => self.oj_poll_soon(),
            _ => {}
        }
    }

    fn oj_tab_exists(&self, view: ViewId) -> bool {
        self.oj
            .exam
            .as_ref()
            .is_some_and(|e| e.tabs.contains_key(&view))
    }

    fn oj_toolbar_action(&mut self, action: &ToolbarAction) {
        if self
            .oj
            .exam
            .as_ref()
            .is_some_and(|exam| exam.session.on_hold() || exam.held_view)
            && !matches!(action, ToolbarAction::Button(id) if id == "leave")
        {
            return;
        }
        let Some(active) = self.oj.exam.as_ref().map(|e| e.active) else {
            return;
        };
        match action {
            ToolbarAction::Back => self.view_command(active, UiCommand::GoBack { view: active }),
            ToolbarAction::Forward => {
                self.view_command(active, UiCommand::GoForward { view: active })
            }
            ToolbarAction::Stop => {
                self.view_command(active, UiCommand::StopLoading { view: active })
            }
            ToolbarAction::Reload if !self.oj.exam.as_ref().is_some_and(|exam| exam.vpn.active) => {
                self.view_command(active, UiCommand::Reload { view: active })
            }
            ToolbarAction::Home => {
                let Some(exam) = self.oj.exam.as_ref() else {
                    return;
                };
                let (main, start) = (exam.main, exam.policy.university().start().to_string());
                self.oj_show_tab(main);
                self.view_command(
                    main,
                    UiCommand::Navigate {
                        view: main,
                        url: start,
                    },
                );
            }
            ToolbarAction::Button(id) if id == "references" => self.oj_reference_menu(),
            ToolbarAction::Button(id) if id == "close_reference" => self.oj_drop_tab(active),
            ToolbarAction::Button(id) if id == "recover_draft" => self.draft_recover(),
            ToolbarAction::Button(id) if id == "leave" => self.oj_leave_dialog(None),
            ToolbarAction::Button(id) if id == "vpn" => self.oj_vpn_open(),
            ToolbarAction::Button(id) if id == "vpn_return" => self.oj_vpn_end(true),
            ToolbarAction::Button(id) if id == "retry" => self.oj_retry_page(),
            ToolbarAction::Button(id) => {
                if let Some(view) = id
                    .strip_prefix("tab:")
                    .and_then(|v| v.parse::<ViewId>().ok())
                    && self.oj_tab_exists(view)
                {
                    self.oj_show_tab(view);
                }
            }
            _ => {}
        }
    }

    /// Bring a tab to the front. Leaving the exam tab for a reference tab clears the clipboard once.
    pub(crate) fn oj_show_tab(&mut self, view: ViewId) {
        let Some(exam) = self.oj.exam.as_mut() else {
            return;
        };
        let from = i32::from(exam.active != exam.main);
        let to = i32::from(view != exam.main);
        let clear = exam.policy.on_tab_switch(from, to);
        exam.active = view;
        if clear {
            self.p.lock.clear_clipboard();
        }
        self.view_command(view, UiCommand::ShowView { view });
        self.oj_toolbar();
    }

    /// A tab's view died or could not be made. The main tab is made again (the PC stays locked and
    /// the exam keeps polling); a reference tab is simply gone.
    fn oj_view_lost(&mut self, view: ViewId) {
        let Some(exam) = self.oj.exam.as_ref() else {
            return;
        };
        if exam.main != view {
            self.oj_drop_tab(view);
            self.oj_reference_deferred();
            return;
        }
        let start = exam.policy.university().start().to_string();
        self.close_view(view, false);
        let fresh = self.open_view(ViewKind::OjNative, ProfileKind::University);
        if let Some(exam) = self.oj.exam.as_mut() {
            exam.tabs.remove(&view);
            exam.tabs.insert(
                fresh,
                Tab {
                    kind: TabKind::Main,
                    requested: Some(start.clone()),
                },
            );
            exam.main = fresh;
            exam.active = fresh;
        }
        self.view_command(fresh, UiCommand::ShowView { view: fresh });
        if self
            .oj
            .exam
            .as_ref()
            .is_some_and(|exam| exam.session.on_hold() || exam.held_view)
        {
            if let Some(exam) = self.oj.exam.as_mut() {
                exam.held_view = true;
                exam.tabs.get_mut(&fresh).unwrap().requested = None;
            }
            self.view_command(
                fresh,
                UiCommand::CoverView {
                    view: fresh,
                    text: Some(crate::oj_hold::HOLD_TEXT.into()),
                },
            );
        } else {
            self.view_command(
                fresh,
                UiCommand::Navigate {
                    view: fresh,
                    url: start,
                },
            );
        }
        self.oj_toolbar();
    }

    pub(crate) fn oj_drop_tab(&mut self, view: ViewId) {
        let Some(exam) = self.oj.exam.as_mut() else {
            return;
        };
        if exam.main == view || exam.tabs.remove(&view).is_none() {
            return;
        }
        exam.references.pending.remove(&view);
        exam.references.automatic.remove(&view);
        exam.references.titles.remove(&view);
        let fallback = exam.main;
        if exam.active == view {
            exam.active = fallback;
            self.view_command(fallback, UiCommand::ShowView { view: fallback });
        }
        self.close_view(view, false);
        self.oj_toolbar();
    }

    /// Close the tabs whose page the approved list no longer allows (the list shrank or its approval
    /// ended). The main tab is never closed.
    pub(crate) fn oj_close_forbidden_tabs(&mut self) {
        let Some(exam) = self.oj.exam.as_ref() else {
            return;
        };
        let others: Vec<ViewId> = exam
            .tabs
            .keys()
            .copied()
            .filter(|v| *v != exam.main)
            .collect();
        let sources: Vec<String> = others
            .iter()
            .map(|v| {
                self.views
                    .get(v)
                    .map(|i| i.source.clone())
                    .unwrap_or_default()
            })
            .collect();
        let states: Vec<TabState<'_>> = others
            .iter()
            .zip(&sources)
            .map(|(view, source)| {
                let tab = &exam.tabs[view];
                TabState {
                    kind: tab.kind,
                    source: (!source.is_empty()).then_some(source.as_str()),
                    requested: tab.requested.as_deref(),
                }
            })
            .collect();
        let close: Vec<ViewId> = exam
            .policy
            .tabs_to_close(&states)
            .into_iter()
            .filter_map(|i| others.get(i).copied())
            .collect();
        for view in close {
            self.oj_drop_tab(view);
        }
    }

    /// Open a tab of its own (the shell was answered "handled").
    fn oj_open_tab(&mut self, url: &str, box_tab: bool) {
        self.oj_create_reference(url, box_tab, true, None);
    }

    // ---- toolbar and status ----

    pub(crate) fn oj_status(&mut self, text: String, error: bool) {
        if let Some(exam) = self.oj.exam.as_mut() {
            exam.status = Some((text, error));
        }
        self.oj_toolbar();
    }

    pub(crate) fn oj_toolbar(&mut self) {
        let Some(exam) = self.oj.exam.as_ref() else {
            return;
        };
        let mut buttons: Vec<ToolbarButton> = exam
            .tabs
            .iter()
            .filter(|(view, _)| **view == exam.main)
            .chain(exam.tabs.iter().filter(|(view, _)| **view != exam.main))
            .enumerate()
            .map(|(index, (view, tab))| ToolbarButton {
                id: format!("tab:{view}"),
                label: match tab.kind {
                    TabKind::Main => "Exam".to_owned(),
                    TabKind::Box => exam
                        .references
                        .titles
                        .get(view)
                        .cloned()
                        .unwrap_or_else(|| "Box".into()),
                    TabKind::Reference => exam
                        .references
                        .titles
                        .get(view)
                        .cloned()
                        .unwrap_or_else(|| format!("Page {index}")),
                },
                enabled: *view != exam.active,
            })
            .collect();
        if !exam.policy.open_book_menu().is_empty() && !exam.session.on_hold() {
            buttons.push(ToolbarButton {
                id: "references".into(),
                label: "Allowed websites".into(),
                enabled: true,
            });
        }
        if exam.active != exam.main {
            buttons.push(ToolbarButton {
                id: "close_reference".into(),
                label: "Close tab".into(),
                enabled: true,
            });
        }
        buttons.extend(exam.vpn.buttons());
        if self.draft_available() {
            buttons.push(ToolbarButton {
                id: "recover_draft".into(),
                label: "Recover draft".into(),
                enabled: true,
            });
        }
        buttons.push(ToolbarButton {
            id: "leave".into(),
            label: "Leave".into(),
            enabled: true,
        });
        let state = ToolbarState {
            mode: ToolbarMode::OjNative,
            address: None,
            address_editable: false,
            can_back: !exam.held_view,
            can_forward: !exam.held_view,
            loading: None,
            status: exam.status.as_ref().map(|(text, _)| text.clone()),
            status_is_error: exam.status.as_ref().is_some_and(|(_, error)| *error),
            time_text: exam.clock_text.clone(),
            buttons,
        };
        self.emit(UiCommand::SetToolbar(state));
    }

    /// The exam clock (time to the signed deadline) in the toolbar, refreshed when its text changes.
    fn oj_clock_tick(&mut self) {
        let now = self.now().as_millis() as u64;
        let Some(exam) = self.oj.exam.as_mut() else {
            return;
        };
        let text = exam
            .failsafe
            .remaining_millis(&exam.session, now)
            .ok()
            .flatten()
            .map(|left| {
                let seconds = (left.max(0) / 1000) as u64;
                if seconds >= 3600 {
                    format!(
                        "{}:{:02}:{:02}",
                        seconds / 3600,
                        seconds % 3600 / 60,
                        seconds % 60
                    )
                } else {
                    format!("{:02}:{:02}", seconds / 60, seconds % 60)
                }
            });
        if text != exam.clock_text {
            exam.clock_text = text;
            self.oj_toolbar();
        }
    }

    // ---- synchronous policy questions ----

    fn oj_tab_context(&self, view: ViewId) -> Option<(TabKind, usize)> {
        let exam = self.oj.exam.as_ref()?;
        Some((exam.tabs.get(&view)?.kind, exam.tabs.len()))
    }

    pub(crate) fn oj_query(&mut self, view: ViewId, query: &Query) -> Answer {
        let Some((kind, open_tabs)) = self.oj_tab_context(view) else {
            return Answer::deny(query);
        };
        let owns = self.oj_owns_lock();
        if self
            .oj
            .exam
            .as_ref()
            .is_some_and(|exam| exam.session.on_hold() || exam.held_view)
        {
            return Answer::deny(query);
        }
        let source_of = |source: &str| {
            (!source.is_empty() && source != "about:blank").then(|| source.to_owned())
        };
        match query {
            Query::Navigation(info) => {
                if let Some(contest) = self.oj_launch_contest(&info.url) {
                    self.oj_begin_claim(contest);
                    return Answer::Nav(NavDecision::Block {
                        notice: String::new(),
                    });
                }
                let source = source_of(&info.source);
                let verdict = {
                    let Some(exam) = self.oj.exam.as_ref() else {
                        return Answer::deny(query);
                    };
                    let tab = TabContext {
                        kind,
                        source: source.as_deref(),
                        open_tabs,
                    };
                    exam.policy.on_navigation(owns, &tab, &info.url)
                };
                match verdict {
                    NavigationVerdict::Allow => {
                        self.oj_vpn_navigation_started(view, info.nav_id);
                        Answer::Nav(NavDecision::Allow)
                    }
                    NavigationVerdict::OpenInNewTab { box_tab, notice } => {
                        self.oj_open_tab(&info.url, box_tab);
                        Answer::Nav(NavDecision::Block {
                            notice: notice.to_owned(),
                        })
                    }
                    NavigationVerdict::Block { notice } => Answer::Nav(NavDecision::Block {
                        notice: notice.to_owned(),
                    }),
                }
            }
            Query::FrameNavigation { url, source } => {
                let source = source_of(source);
                let tab = TabContext {
                    kind,
                    source: source.as_deref(),
                    open_tabs,
                };
                Answer::Allow(
                    self.oj
                        .exam
                        .as_ref()
                        .is_some_and(|e| e.policy.on_frame_navigation(owns, &tab, url)),
                )
            }
            Query::Resource {
                url,
                kind: resource,
                source,
                ..
            } => {
                let source = source_of(source);
                let tab = TabContext {
                    kind,
                    source: source.as_deref(),
                    open_tabs,
                };
                let resource = match resource {
                    ResourceKind::Subresource => ModeResource::Other,
                    ResourceKind::Document | ResourceKind::Frame => ModeResource::Document,
                };
                Answer::Allow(
                    self.oj
                        .exam
                        .as_ref()
                        .is_some_and(|e| e.policy.on_resource_request(owns, &tab, url, resource)),
                )
            }
            Query::NewWindow {
                url,
                user_initiated,
                source,
            } => {
                let source = source_of(source);
                let tab = TabContext {
                    kind,
                    source: source.as_deref(),
                    open_tabs,
                };
                let verdict = self.oj.exam.as_ref().map_or(NewWindowVerdict::Refuse, |e| {
                    e.policy.on_new_window(owns, &tab, url)
                });
                if let NewWindowVerdict::OpenTab { box_tab } = verdict
                    && *user_initiated
                {
                    self.oj_open_tab(url, box_tab);
                }
                // Handled either way: the app opened the tab itself or nothing opens.
                Answer::NewWindow(NewWindowDecision::Refuse)
            }
            Query::Download {
                url,
                suggested_name,
                total_bytes,
            } => self.oj_download(owns, url, suggested_name, *total_bytes),
            _ => Answer::deny(query),
        }
    }

    fn oj_download(&mut self, owns: bool, url: &str, name: &str, total: i64) -> Answer {
        let Some(exam) = self.oj.exam.as_ref() else {
            return Answer::Download(DownloadDecision::Refuse);
        };
        let decision = exam.policy.on_download(owns, Some(url), Some(name), total);
        let refuse = |app: &mut App, verdict: DownloadVerdict| {
            app.notice(download::notice(verdict), true);
            Answer::Download(DownloadDecision::Refuse)
        };
        if !decision.allowed() {
            return refuse(self, decision.verdict);
        }
        let file = decision.file_name;
        if download::is_risky(&file) {
            return refuse(self, DownloadVerdict::RiskyType);
        }
        if !download::name_safe(Some(&file)) {
            return refuse(self, DownloadVerdict::WrongOrigin);
        }
        let downloads = self.p.system.downloads_folder();
        let folder = downloads.join(download::FOLDER_NAME);
        let profile = downloads
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let system = self.p.system.clone();
        let reparse = move |path: &str| system.is_junction(std::path::Path::new(path));
        if !download::folder_safe(&folder.to_string_lossy(), &profile, &reparse) {
            return refuse(self, DownloadVerdict::UnsafeFolder);
        }
        let unique = download::unique_name(&file, &|candidate| folder.join(candidate).exists());
        Answer::Download(DownloadDecision::Save {
            folder,
            name: unique,
        })
    }

    /// The contest of a navigation to `/contest/<id>/fairplay-launch` on the institution's own host.
    fn oj_launch_contest(&self, url: &str) -> Option<String> {
        let exam = self.oj.exam.as_ref()?;
        if !exam.policy.university().allows_institution(url) {
            return None;
        }
        let target = url::Url::parse(url).ok()?;
        let parts: Vec<&str> = target.path().split('/').filter(|p| !p.is_empty()).collect();
        match parts.as_slice() {
            ["contest", contest, "fairplay-launch"] => Some((*contest).to_owned()),
            _ => None,
        }
    }

    pub(crate) fn oj_saved_state(&self) -> Option<NativeLockState> {
        self.p.stores.native_lock().ok()?.load().ok().flatten()
    }
}
