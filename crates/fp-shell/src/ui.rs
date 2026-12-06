//! What every FairPlay window looks like: the toolbar of each view, taken one to one from the C# XAML
//! (MainWindow.xaml, Connect/SiteBrowserView.xaml, Connect/ExamLockView.xaml, BoxView.xaml,
//! HomeworkLoginView.xaml, UniversityBrowserView.cs). Pure data: the Win32 host draws it, the tests pin the wording.

pub const APP_TITLE: &str = "FairPlay";
pub const BADGE_TEXT: &str = "Connected to FairPlay";
pub const ADDRESS_NAME: &str = "Search or enter website";
pub const LOCKED_TEXT: &str = "Locked";
pub const DONE_TEXT: &str = "The exam is finished and this computer is unlocked.";
pub const SERVER_BACK_TEXT: &str = "Back to FairPlay start";
pub const POPUP_CLOSE_TEXT: &str = "Close sign-in window";
pub const EXAM_PAGE_FAILED: &str =
    "The exam page could not be opened. Press Reload to try again, or Exit.";
pub const SITE_FAILED: &str = "FairPlay could not open the web view on this PC.";
pub const STARTING_EXAM: &str = "Starting the exam...";
pub const NOT_PART_OF_EXAM: &str = "is not part of this exam, so it was not opened.";
pub const BOX_BLOCKED: &str = "Not part of this exam page";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ViewKind {
    /// The first screen (search bar, top sites, links).
    Start,
    /// The unlocked site browser.
    Site,
    /// "Open my FairPlay exams": the exam server's student page with a way back.
    ServerPage,
    /// The Connect v2 exam lock view.
    ConnectExam,
    /// The DKU OJ university browser with its tabs.
    University,
    /// The Duke Box overlay.
    Box,
    /// The homework sign-in window.
    Homework,
    /// A Canvas exam.
    Canvas,
    /// A generic (Connect v1) website exam.
    GenericExam,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tool {
    Home,
    Back,
    Forward,
    Reload,
    Exit,
    CloseBox,
    CloseHomework,
    Quit,
    Finish,
    KeepWorking,
    GoToQuiz,
    CloseTab,
    RetryNow,
    OpenVpn,
    BackToStart,
    ClosePopup,
    ReturnToWindows,
    Leave,
}

impl Tool {
    /// The id of the native button; stable so the host can map a click back.
    pub fn id(self) -> u16 {
        200 + self as u16
    }

    pub fn from_id(id: u16) -> Option<Self> {
        ALL_TOOLS.iter().copied().find(|t| t.id() == id)
    }
}

pub const ALL_TOOLS: [Tool; 18] = [
    Tool::Home,
    Tool::Back,
    Tool::Forward,
    Tool::Reload,
    Tool::Exit,
    Tool::CloseBox,
    Tool::CloseHomework,
    Tool::Quit,
    Tool::Finish,
    Tool::KeepWorking,
    Tool::GoToQuiz,
    Tool::CloseTab,
    Tool::RetryNow,
    Tool::OpenVpn,
    Tool::BackToStart,
    Tool::ClosePopup,
    Tool::ReturnToWindows,
    Tool::Leave,
];

/// Words on a button. `Finish` reads "Quit" in a generic exam, as `MainWindow.Generic.cs` sets it.
pub fn tool_label(tool: Tool, kind: ViewKind) -> &'static str {
    match tool {
        Tool::Home => "Home",
        Tool::Back => "Back",
        Tool::Forward => "Forward",
        Tool::Reload => "Reload",
        Tool::Exit => "Exit",
        Tool::CloseBox => "Close Box",
        Tool::CloseHomework => "Close",
        Tool::Quit => "Quit",
        Tool::Finish if kind == ViewKind::GenericExam => "Quit",
        Tool::Finish => "Finish exam",
        Tool::KeepWorking => "Keep working",
        Tool::GoToQuiz => "Go to my quiz",
        Tool::CloseTab => "Close tab",
        Tool::RetryNow => "Retry now",
        Tool::OpenVpn => "Open VPN",
        Tool::BackToStart => SERVER_BACK_TEXT,
        Tool::ClosePopup => POPUP_CLOSE_TEXT,
        Tool::ReturnToWindows => "Return to Windows",
        Tool::Leave => "Leave exam",
    }
}

/// The words a screen reader gets for a button (`AutomationProperties.Name`).
pub fn tool_accessible(tool: Tool, kind: ViewKind) -> &'static str {
    match tool {
        Tool::BackToStart => "Back to the FairPlay start screen",
        _ => tool_label(tool, kind),
    }
}

/// The labels a toolbar can carry besides buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    /// The address bar (site browser).
    Address,
    /// "Connected to FairPlay".
    Badge,
    /// The site or exam name.
    Title,
    /// A notice line.
    Notice,
    /// The elapsed time or countdown.
    Clock,
    /// "Locked".
    LockedTag,
    /// The status line of the university browser.
    Status,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolbarSpec {
    pub height: i32,
    /// Buttons on the left, in order.
    pub left: &'static [Tool],
    /// Labels, in order, after the left buttons (the stretching one is `stretch`).
    pub slots: &'static [Slot],
    /// Buttons on the right, in order.
    pub right: &'static [Tool],
    /// Whether the view shows a thin loading bar under the toolbar.
    pub loading_bar: bool,
    /// Whether the view owns a message bar under the toolbar.
    pub message_bar: bool,
    /// Whether the view shows tabs.
    pub tabs: bool,
}

pub fn toolbar_spec(kind: ViewKind) -> ToolbarSpec {
    match kind {
        ViewKind::Start => ToolbarSpec {
            height: 0,
            left: &[],
            slots: &[],
            right: &[],
            loading_bar: false,
            message_bar: false,
            tabs: false,
        },
        ViewKind::Site => ToolbarSpec {
            height: 52,
            left: &[Tool::Home, Tool::Back, Tool::Forward, Tool::Reload],
            slots: &[Slot::Address, Slot::Badge],
            right: &[],
            loading_bar: true,
            message_bar: true,
            tabs: false,
        },
        ViewKind::ServerPage => ToolbarSpec {
            height: 44,
            left: &[Tool::BackToStart],
            slots: &[],
            right: &[],
            loading_bar: false,
            message_bar: false,
            tabs: false,
        },
        ViewKind::ConnectExam => ToolbarSpec {
            height: 52,
            left: &[Tool::Back, Tool::Forward, Tool::Reload],
            slots: &[Slot::Title, Slot::Notice, Slot::Clock],
            right: &[Tool::Exit],
            loading_bar: false,
            message_bar: false,
            tabs: false,
        },
        ViewKind::University => ToolbarSpec {
            height: 52,
            left: &[Tool::Back, Tool::Reload, Tool::CloseTab],
            slots: &[Slot::Status],
            right: &[Tool::RetryNow, Tool::OpenVpn],
            loading_bar: false,
            message_bar: false,
            tabs: true,
        },
        ViewKind::Box => ToolbarSpec {
            height: 44,
            left: &[],
            slots: &[Slot::Title],
            right: &[Tool::CloseBox],
            loading_bar: false,
            message_bar: false,
            tabs: false,
        },
        ViewKind::Homework => ToolbarSpec {
            height: 44,
            left: &[],
            slots: &[Slot::Title],
            right: &[Tool::CloseHomework],
            loading_bar: false,
            message_bar: false,
            tabs: false,
        },
        ViewKind::Canvas => ToolbarSpec {
            height: 52,
            left: &[],
            slots: &[Slot::LockedTag, Slot::Title, Slot::Notice, Slot::Clock],
            right: &[Tool::KeepWorking, Tool::Back, Tool::GoToQuiz, Tool::Finish],
            loading_bar: false,
            message_bar: false,
            tabs: false,
        },
        ViewKind::GenericExam => ToolbarSpec {
            height: 52,
            left: &[],
            slots: &[Slot::LockedTag, Slot::Title, Slot::Notice, Slot::Clock],
            right: &[Tool::KeepWorking, Tool::Back, Tool::Finish],
            loading_bar: false,
            message_bar: false,
            tabs: false,
        },
    }
}

/// What the address bar shows: the placeholder while empty and not being edited, the full address
/// while editing, the short host otherwise.
pub fn address_text(editing: bool, full: &str) -> (String, bool) {
    if editing {
        return (full.to_owned(), false);
    }
    if full.is_empty() || full == "about:blank" {
        return (ADDRESS_NAME.to_owned(), true);
    }
    (fp_session::site_browser::short_address(full), false)
}

/// The nine colours the toolbar uses (RGB), from `Toolbar.cs` and the XAML.
pub mod colour {
    pub const WINDOW: (u8, u8, u8) = (0xF3, 0xF5, 0xF7);
    pub const BAR: (u8, u8, u8) = (0xFF, 0xFF, 0xFF);
    pub const BAR_LINE: (u8, u8, u8) = (0xE2, 0xE6, 0xEC);
    pub const INK: (u8, u8, u8) = (0x1B, 0x25, 0x33);
    pub const BADGE: (u8, u8, u8) = (0x16, 0x79, 0x4C);
    pub const NOTICE: (u8, u8, u8) = (0xB5, 0x57, 0x0A);
    pub const MESSAGE: (u8, u8, u8) = (0xFF, 0xF4, 0xE5);
    pub const BLUE: (u8, u8, u8) = (0x2F, 0x4B, 0xD8);
    pub const DONE: (u8, u8, u8) = (0xE8, 0xF5, 0xEE);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn site_browser_toolbar_is_home_back_forward_reload_address_and_badge() {
        let s = toolbar_spec(ViewKind::Site);
        let words: Vec<_> = s
            .left
            .iter()
            .map(|t| tool_label(*t, ViewKind::Site))
            .collect();
        assert_eq!(words, ["Home", "Back", "Forward", "Reload"]);
        assert_eq!(s.slots, [Slot::Address, Slot::Badge]);
        assert!(s.loading_bar && s.message_bar);
        assert_eq!(BADGE_TEXT, "Connected to FairPlay");
    }

    #[test]
    fn exam_lock_toolbar_has_time_and_exit_and_no_home() {
        let s = toolbar_spec(ViewKind::ConnectExam);
        assert_eq!(s.left, [Tool::Back, Tool::Forward, Tool::Reload]);
        assert_eq!(s.slots, [Slot::Title, Slot::Notice, Slot::Clock]);
        assert_eq!(s.right, [Tool::Exit]);
        assert!(!s.left.contains(&Tool::Home));
    }

    #[test]
    fn box_and_homework_close_buttons_use_the_c_sharp_words() {
        assert_eq!(
            tool_label(toolbar_spec(ViewKind::Box).right[0], ViewKind::Box),
            "Close Box"
        );
        assert_eq!(
            tool_label(
                toolbar_spec(ViewKind::Homework).right[0],
                ViewKind::Homework
            ),
            "Close"
        );
    }

    #[test]
    fn finish_reads_quit_in_a_generic_exam_only() {
        assert_eq!(tool_label(Tool::Finish, ViewKind::GenericExam), "Quit");
        assert_eq!(tool_label(Tool::Finish, ViewKind::Canvas), "Finish exam");
    }

    #[test]
    fn every_tool_id_round_trips_and_is_unique() {
        let mut seen = std::collections::HashSet::new();
        for tool in ALL_TOOLS {
            assert!(seen.insert(tool.id()));
            assert_eq!(Tool::from_id(tool.id()), Some(tool));
        }
        assert_eq!(Tool::from_id(1), None);
    }

    #[test]
    fn every_view_kind_has_a_toolbar_and_only_the_university_view_has_tabs() {
        for kind in [
            ViewKind::Start,
            ViewKind::Site,
            ViewKind::ServerPage,
            ViewKind::ConnectExam,
            ViewKind::University,
            ViewKind::Box,
            ViewKind::Homework,
            ViewKind::Canvas,
            ViewKind::GenericExam,
        ] {
            let spec = toolbar_spec(kind);
            assert_eq!(spec.tabs, kind == ViewKind::University);
        }
    }

    #[test]
    fn address_bar_shows_placeholder_short_host_or_full_address_while_editing() {
        assert_eq!(address_text(false, ""), (ADDRESS_NAME.to_owned(), true));
        assert_eq!(
            address_text(false, "https://www.example.com/a?b=1"),
            ("example.com".to_owned(), false)
        );
        assert_eq!(
            address_text(true, "https://www.example.com/a"),
            ("https://www.example.com/a".to_owned(), false)
        );
    }
}
