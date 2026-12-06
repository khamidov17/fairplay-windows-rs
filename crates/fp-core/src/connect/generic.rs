use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

pub const AUTO_QUIT_WAIT: Duration = Duration::from_secs(10);
pub const PRACTICE_WAIT: Duration = Duration::from_secs(3);
pub const SITE_STATUS_TIMEOUT: Duration = Duration::from_secs(3);
pub const MAX_SETUP_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExamType {
    Practice,
    #[serde(rename = "home")]
    HomeGraded,
    Supervised,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SiteState {
    Connected,
    Registered,
    Unregistered,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Setup {
    #[serde(rename = "type")]
    exam_type: ExamType,
    site: SiteState,
    #[serde(rename = "selfStarted")]
    self_started: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedSetup {
    #[serde(rename = "type")]
    exam_type: ExamType,
    site: SiteState,
    #[serde(default, rename = "selfStarted")]
    self_started: bool,
}

impl Setup {
    pub const SELF_STARTED: Self = Self {
        exam_type: ExamType::Practice,
        site: SiteState::Unregistered,
        self_started: true,
    };

    pub const STRICT_RECOVERY: Self = Self {
        exam_type: ExamType::Supervised,
        site: SiteState::Connected,
        self_started: false,
    };

    pub const fn for_attempt(exam_type: ExamType, site: SiteState) -> Self {
        Self {
            exam_type,
            site,
            self_started: false,
        }
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > MAX_SETUP_BYTES {
            return None;
        }
        let saved: SavedSetup = serde_json::from_slice(bytes).ok()?;
        Some(if saved.self_started {
            Self::SELF_STARTED
        } else {
            Self::for_attempt(saved.exam_type, saved.site)
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("setup contains only enums and a bool")
    }

    pub fn exam_type(self) -> ExamType {
        self.exam_type
    }
    pub fn site(self) -> SiteState {
        self.site
    }
    pub fn self_started(self) -> bool {
        self.self_started
    }

    pub fn refuses_quit(self) -> bool {
        !self.self_started && matches!(self.site, SiteState::Connected | SiteState::Registered)
    }

    pub fn needs_teacher_way_out(self) -> bool {
        self.refuses_quit() || (!self.self_started && self.exam_type == ExamType::Supervised)
    }

    pub fn may_lock(self, server_reachable: bool, offline_verifier_stored: bool) -> bool {
        !self.needs_teacher_way_out() || server_reachable || offline_verifier_stored
    }

    pub fn crash_relocks(self) -> bool {
        !self.self_started
    }

    pub fn quit_action(self) -> Action {
        if self.refuses_quit() {
            return Action::AskTeacher;
        }
        match self.exam_type {
            ExamType::Practice => Action::LeaveAfterWait,
            ExamType::HomeGraded => Action::LeaveWithWarning,
            ExamType::Supervised => Action::AskTeacher,
        }
    }

    pub fn action(self, trigger: Trigger) -> Action {
        if trigger.is_proof() {
            return Action::LeaveProven;
        }
        match trigger {
            Trigger::QuitButton | Trigger::FinishPageSeen => self.quit_action(),
            _ => Action::Stay,
        }
    }

    pub fn auto_quit(self, trigger: Trigger) -> bool {
        trigger == Trigger::FinishPageSeen && self.action(trigger) != Action::Stay
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    QuitButton,
    FinishPageSeen,
    ConnectorSubmitted,
    BlockedNavigation,
    OtherAppForeground,
    LockLost,
    PageCrashed,
    PageClaimsDone,
    SignedHandIn,
    ExamClosed,
    TeacherRelease,
    ExitCode,
}

impl Trigger {
    pub const ALL: [Self; 12] = [
        Self::QuitButton,
        Self::FinishPageSeen,
        Self::ConnectorSubmitted,
        Self::BlockedNavigation,
        Self::OtherAppForeground,
        Self::LockLost,
        Self::PageCrashed,
        Self::PageClaimsDone,
        Self::SignedHandIn,
        Self::ExamClosed,
        Self::TeacherRelease,
        Self::ExitCode,
    ];

    pub fn is_detection(self) -> bool {
        matches!(
            self,
            Self::FinishPageSeen
                | Self::ConnectorSubmitted
                | Self::BlockedNavigation
                | Self::OtherAppForeground
                | Self::LockLost
                | Self::PageCrashed
                | Self::PageClaimsDone
        )
    }

    pub fn is_proof(self) -> bool {
        matches!(
            self,
            Self::SignedHandIn | Self::ExamClosed | Self::TeacherRelease | Self::ExitCode
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Stay,
    AskTeacher,
    LeaveAfterWait,
    LeaveWithWarning,
    LeaveProven,
}

impl Action {
    pub fn strength(self) -> u8 {
        match self {
            Self::Stay => 0,
            Self::AskTeacher => 1,
            Self::LeaveAfterWait | Self::LeaveWithWarning => 2,
            Self::LeaveProven => 3,
        }
    }

    pub fn ends_exam(self) -> bool {
        self == Self::LeaveProven
    }
    pub fn allows_leaving(self) -> bool {
        self.strength() >= 2
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SelfStartGate {
    pub locked: bool,
    pub pre_locked: bool,
    pub attempt_bound: bool,
    pub native_lock_saved: bool,
    pub external_active: bool,
    pub device_preview: bool,
}

impl SelfStartGate {
    pub fn may_start(self) -> bool {
        !(self.locked
            || self.pre_locked
            || self.attempt_bound
            || self.native_lock_saved
            || self.external_active
            || self.device_preview)
    }
}

pub fn needs_popup(state: SiteState) -> bool {
    state != SiteState::Connected
}

pub fn student_site_state(status: Option<u16>, body: Option<&Value>, signed_in: bool) -> SiteState {
    if !signed_in || status != Some(200) {
        return SiteState::Unregistered;
    }
    match body
        .and_then(|body| body.get("state"))
        .and_then(Value::as_str)
    {
        Some("connected") => SiteState::Connected,
        Some("registered") => SiteState::Registered,
        _ => SiteState::Unregistered,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    SelfStart,
    ExamPage(String),
    ExamList { site: String },
}

pub fn route(
    state: SiteState,
    body: Option<&Value>,
    signed_in: bool,
    typed_url: &str,
) -> Option<Route> {
    let url = super::urls::web_url(typed_url)?;
    let site = super::urls::origin(&url)?;
    if !signed_in || state == SiteState::Unregistered {
        return Some(Route::SelfStart);
    }
    if state == SiteState::Connected
        && let Some(id) = body
            .and_then(|body| body.get("exam_id"))
            .and_then(Value::as_str)
        && !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return Some(Route::ExamPage(id.to_owned()));
    }
    Some(Route::ExamList { site })
}
