use crate::brain::{Brain, ShellCommand, ViewEvent};
use crate::dialog::Choice;
use crate::policy::{NavInfo, NavVerdict, PanePolicy, PopupVerdict, Rules};
use crate::ui::Tool;
use fp_app::api::{self, Event, ToolbarAction, UiCommand};
use fp_app::host::Host;
use fp_session::site_browser::{StartLink, StartPageModel};
use fp_session::top_sites::TopSite;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use url::Url;

pub type CommandQueue = Arc<Mutex<VecDeque<UiCommand>>>;

pub fn command_sink(queue: CommandQueue) -> fp_app::host::Sink {
    Arc::new(move |commands| {
        queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend(commands);
    })
}

pub struct ApplicationBrain {
    host: Arc<Host>,
    queue: CommandQueue,
    start: StartPageModel,
    cards: Vec<api::StartCard>,
    server_origin: String,
}

impl ApplicationBrain {
    pub fn new(host: Arc<Host>, queue: CommandQueue, server_origin: String) -> Self {
        Self {
            host,
            queue,
            start: StartPageModel::new(None),
            cards: Vec::new(),
            server_origin,
        }
    }

    fn send(&self, event: Event) -> Vec<ShellCommand> {
        self.host.send(event);
        Vec::new()
    }
}

pub fn toolbar_action(tool: Tool) -> ToolbarAction {
    match tool {
        Tool::Home | Tool::BackToStart => ToolbarAction::Home,
        Tool::Back => ToolbarAction::Back,
        Tool::Forward => ToolbarAction::Forward,
        Tool::Reload => ToolbarAction::Reload,
        other => ToolbarAction::Button(
            match other {
                Tool::Exit => "exit",
                Tool::CloseBox => "close_box",
                Tool::CloseHomework => "close_homework",
                Tool::Quit => "quit",
                Tool::Finish => "finish",
                Tool::KeepWorking => "keep_working",
                Tool::GoToQuiz => "go_to_quiz",
                Tool::CloseTab => "close_tab",
                Tool::RetryNow => "retry",
                Tool::OpenVpn => "vpn",
                Tool::ClosePopup => "close_popup",
                Tool::ReturnToWindows => "return_to_windows",
                Tool::Leave => "leave",
                _ => unreachable!(),
            }
            .into(),
        ),
    }
}

impl Brain for ApplicationBrain {
    fn application_rules(&self, view: u32, server_page: bool) -> Option<Rules> {
        Some(rules(
            self.host.clone(),
            view,
            self.server_origin.clone(),
            server_page,
        ))
    }
    fn application(&self) -> Option<Arc<Host>> {
        Some(self.host.clone())
    }

    fn take_application_commands(&mut self) -> Vec<UiCommand> {
        let commands: Vec<_> = self
            .queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect();
        for command in &commands {
            if let UiCommand::ShowStart { notice, top_sites } = command {
                self.start = StartPageModel::new(None);
                if let Some(notice) = notice {
                    self.start.apply_notice(notice);
                }
                self.cards = top_sites.clone();
            }
        }
        commands
    }

    fn start_search(&mut self, typed: &str) -> Vec<ShellCommand> {
        self.send(Event::Toolbar(ToolbarAction::Address(typed.into())))
    }

    fn start_card(&mut self, index: usize) -> Vec<ShellCommand> {
        self.cards.get(index).map_or_else(Vec::new, |card| {
            self.send(Event::Toolbar(ToolbarAction::StartCard(card.id.clone())))
        })
    }

    fn start_link(&mut self, link: StartLink) -> Vec<ShellCommand> {
        let id = match link {
            StartLink::About => "about",
            StartLink::CheckPc => "check",
            StartLink::OpenExams => "exams",
            StartLink::ContinueDkuOj => "oj",
            StartLink::TestDevice => "device_test",
        };
        self.send(Event::Toolbar(ToolbarAction::StartCard(id.into())))
    }

    fn start_script(&self) -> String {
        let cards: Vec<_> = self
            .cards
            .iter()
            .filter_map(|card| {
                let url = Url::parse(&card.address).ok()?;
                Some(TopSite {
                    host: url.host_str()?.into(),
                    title: Some(card.title.clone()),
                    url: card.address.clone(),
                    count: 1,
                    last_visit_ms: 0,
                })
            })
            .collect();
        crate::pages::start_render_script(&crate::pages::StartView {
            model: &self.start,
            cards: &cards,
            status: crate::pages::START_STATUS,
        })
    }

    fn site_home(&mut self) -> Vec<ShellCommand> {
        self.send(Event::Toolbar(ToolbarAction::Home))
    }
    fn site_address(&mut self, typed: &str) -> Vec<ShellCommand> {
        self.start_search(typed)
    }
    fn site_committed(&mut self, _url: &Url) -> Vec<ShellCommand> {
        Vec::new()
    }
    fn site_finished(&mut self, _url: &Url, _title: Option<&str>) -> Vec<ShellCommand> {
        Vec::new()
    }
    fn site_response(
        &mut self,
        _header: Option<&str>,
        _url: &Url,
        _is_http: bool,
    ) -> Vec<ShellCommand> {
        Vec::new()
    }
    fn fairplay_link(&mut self, target: &Url) -> Vec<ShellCommand> {
        let mut link = Url::parse("fairplay://open").expect("constant URL");
        link.query_pairs_mut().append_pair("url", target.as_str());
        self.send(Event::OpenLink { url: link.into() })
    }
    fn begin_exam(&mut self, _challenge: &str, _page: &Url) -> Vec<ShellCommand> {
        Vec::new()
    }
    fn view_event(&mut self, view: u32, event: ViewEvent) -> Vec<ShellCommand> {
        match event {
            ViewEvent::Tool(tool) => self.send(Event::Toolbar(toolbar_action(tool))),
            ViewEvent::Message { json, source } => {
                self.send(Event::PageMessage { view, json, source })
            }
            ViewEvent::PageFailed => self.send(Event::ProcessFailed {
                view,
                kind: api::ProcessFailure::Crashed,
            }),
            ViewEvent::Typed(text) => self.send(Event::Toolbar(ToolbarAction::Address(text))),
            _ => Vec::new(),
        }
    }
    fn sheet_answered(&mut self, _token: u32, _choice: Choice) -> Vec<ShellCommand> {
        Vec::new()
    }
    fn exit_code_submitted(&mut self, _code: &str) -> Vec<ShellCommand> {
        Vec::new()
    }
    fn exit_code_cancelled(&mut self) -> Vec<ShellCommand> {
        Vec::new()
    }
    fn exit_code_offline(&mut self) -> Vec<ShellCommand> {
        Vec::new()
    }
    fn tick(&mut self) -> Vec<ShellCommand> {
        Vec::new()
    }
    fn quit_requested(&mut self) -> Vec<ShellCommand> {
        self.send(Event::CloseRequested)
    }
}

pub fn rules(host: Arc<Host>, view: u32, server_origin: String, server_page: bool) -> Rules {
    Rules::new(move |_, open_tabs| {
        Box::new(ApplicationPolicy {
            host: host.clone(),
            view,
            open_tabs,
            source: String::new(),
            server_origin: server_origin.clone(),
            server_page,
            main_target: None,
        })
    })
}

struct ApplicationPolicy {
    host: Arc<Host>,
    view: u32,
    open_tabs: std::rc::Rc<std::cell::Cell<usize>>,
    source: String,
    server_origin: String,
    server_page: bool,
    main_target: Option<String>,
}

#[cfg(any(windows, test))]
pub(crate) fn pane_document_scripts(policy: &dyn PanePolicy, connect_exam: bool) -> Vec<String> {
    if connect_exam {
        vec![
            include_str!("connect_page.js").to_owned(),
            include_str!("connect_clipboard.js").to_owned(),
        ]
    } else {
        policy.document_scripts()
    }
}

impl PanePolicy for ApplicationPolicy {
    fn download(&mut self, url: &str, name: &str, total: i64) -> api::DownloadDecision {
        self.host.download_starting(self.view, url, name, total)
    }
    fn download_finished(&mut self, id: u64, ok: bool) {
        self.host.send(Event::DownloadFinished {
            view: self.view,
            id,
            ok,
        });
    }

    fn asset_origin(&self) -> Option<&str> {
        self.server_page.then_some(self.server_origin.as_str())
    }

    fn document_scripts(&self) -> Vec<String> {
        let mut scripts = vec![fp_modes::file_access::guard_script(
            &self.server_origin,
            "window.chrome.webview.postMessage",
        )];
        if self.server_page {
            scripts.push(fp_modes::file_access::site_frame_script(
                &self.server_origin,
            ));
        }
        scripts
    }
    fn committed_script(&mut self, url: &str) -> Option<String> {
        let origin = Url::parse(url)
            .map(|url| url.origin().ascii_serialization())
            .unwrap_or_default();
        Some(fp_modes::file_access::set_script(
            self.host
                .permission_requested(self.view, &origin, "file-picker"),
        ))
    }

    fn navigation(&mut self, n: &NavInfo) -> NavVerdict {
        self.source = n.source.clone().unwrap_or_default();
        match self.host.navigation_starting(&api::NavInfo {
            view: self.view,
            nav_id: n.id,
            url: n.url.clone(),
            source: self.source.clone(),
            user_initiated: n.user_initiated,
            redirected: n.redirected,
            method: n.method.clone().unwrap_or_else(|| "GET".into()),
            kind: crate::policy::ExamNavigator::kind_of(n, false),
            open_tabs: self.open_tabs.get(),
        }) {
            api::NavDecision::Allow => {
                self.main_target = Some(n.url.clone());
                NavVerdict::Allow
            }
            api::NavDecision::Block { notice } => NavVerdict::Cancel {
                notice: (!notice.is_empty()).then_some(notice),
            },
            api::NavDecision::OpenInNewTab { .. } => NavVerdict::cancel(),
        }
    }
    fn frame_navigation(&mut self, n: &NavInfo) -> bool {
        self.host.frame_navigation_starting(
            self.view,
            &n.url,
            n.source.as_deref().unwrap_or_default(),
        )
    }
    fn resource(&mut self, url: &str, document: bool, method: Option<&str>) -> bool {
        self.host.resource_requested(
            self.view,
            url,
            method,
            crate::browser_events::resource_kind(url, document, self.main_target.as_deref()),
            &self.source,
        )
    }
    fn new_window(&mut self, url: &str, user: bool, source: Option<&str>) -> PopupVerdict {
        match self
            .host
            .new_window_requested(self.view, url, user, source.unwrap_or_default())
        {
            api::NewWindowDecision::OpenChild { view } => PopupVerdict::ApplicationChild { view },
            api::NewWindowDecision::OpenTab { box_tab } => PopupVerdict::NewTab {
                url: url.into(),
                box_tab,
            },
            api::NewWindowDecision::Refuse => PopupVerdict::Refuse { notice: None },
        }
    }

    fn committed(&mut self, url: &str, _id: u64) {
        self.source = url.into();
        self.main_target = Some(url.into());
        self.host.send(Event::ContentLoading { view: self.view });
    }
    #[cfg(windows)]
    fn certificate_error(
        &mut self,
        url: &str,
        leaf: &[u8],
        issuers: &[Vec<u8>],
        name_mismatch: bool,
    ) -> api::CertificateAction {
        self.host
            .page_certificate_error(self.view, url, leaf, issuers, name_mismatch)
    }
    fn navigation_failure(
        &mut self,
        url: &str,
        id: u64,
        connection: bool,
        cancelled: bool,
        tls: bool,
    ) {
        self.host.send(Event::NavigationFailure {
            view: self.view,
            nav_id: id,
            url: url.into(),
            connection,
            cancelled,
            tls,
        });
    }
    fn navigation_result(&mut self, url: &str, id: u64, success: bool, http_status: Option<u16>) {
        self.host.send(Event::NavigationCompleted {
            view: self.view,
            nav_id: id,
            ok: success,
            url: url.into(),
            http_status,
        });
    }
}

#[cfg(test)]
mod script_tests {
    use super::*;

    struct ManagedFiles(std::cell::Cell<bool>);
    impl PanePolicy for ManagedFiles {
        fn navigation(&mut self, _: &NavInfo) -> NavVerdict {
            NavVerdict::cancel()
        }
        fn frame_navigation(&mut self, _: &NavInfo) -> bool {
            false
        }
        fn new_window(&mut self, _: &str, _: bool, _: Option<&str>) -> PopupVerdict {
            PopupVerdict::Refuse { notice: None }
        }
        fn document_scripts(&self) -> Vec<String> {
            self.0.set(true);
            vec![fp_modes::file_access::guard_script(
                "https://server.example",
                "post",
            )]
        }
    }

    #[test]
    fn connect_keeps_upload_inputs_and_refuses_printing_and_filesystem_apis() {
        let policy = ManagedFiles(std::cell::Cell::new(false));
        let scripts = pane_document_scripts(&policy, true);
        assert!(!policy.0.get());
        assert_eq!(scripts[0], include_str!("connect_page.js"));
        assert_eq!(scripts[1], include_str!("connect_clipboard.js"));
        assert!(
            scripts
                .iter()
                .all(|script| !script.contains("HTMLInputElement.prototype"))
        );
        assert_eq!(
            pane_document_scripts(&policy, false),
            policy.document_scripts()
        );
        assert!(policy.0.get());
    }
}
