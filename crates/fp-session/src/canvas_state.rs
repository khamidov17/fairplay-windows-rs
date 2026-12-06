//! Per-exam Canvas state: phase, history, recovery and the lock-in decision.
//! Port of `CanvasExamState.cs`.

use crate::canvas::*;
use crate::site_rule::SiteRule;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CanvasRecovery {
    pub blocked: bool,
    pub report_detail: Option<String>,
    pub load_url: Option<String>,
    pub recheck: bool,
}

#[derive(Debug)]
pub struct CanvasExamState {
    history: Vec<String>,
    recovery: CanvasRecoveryGate,
    block_log: CanvasRecoveryGate,
    blocked_reports: usize,
    recovery_tries: usize,
    final_load_done: bool,
    sign_in_seen: bool,
    first_commit_seen: bool,
    armed_changed: bool,
    restored_first_commit: bool,
    rules: Vec<SiteRule>,
    scope: CanvasScope,
    start_url: String,
    exam_host: String,
    phase: CanvasPhase,
    auto_opened: bool,
    armed: bool,
    finish_usable: bool,
}

impl CanvasExamState {
    pub const MAX_RECOVERIES: usize = 5;
    pub const MAX_BLOCK_REPORTS: usize = 100;
    pub const MAX_HISTORY: usize = 100;
    pub const MAX_DETAIL_PATH: usize = 120;
    pub const BLOCKED_NOTICE: &'static str = "This page is not available during the exam.";

    pub fn rules(&self) -> &[SiteRule] {
        &self.rules
    }
    pub fn scope(&self) -> &CanvasScope {
        &self.scope
    }
    pub fn start_url(&self) -> &str {
        &self.start_url
    }
    pub fn exam_host(&self) -> &str {
        &self.exam_host
    }
    pub fn phase(&self) -> CanvasPhase {
        self.phase
    }
    pub fn auto_opened(&self) -> bool {
        self.auto_opened
    }
    /// Finish pages count only while armed.
    pub fn armed(&self) -> bool {
        self.armed
    }
    pub fn finish_usable(&self) -> bool {
        self.finish_usable
    }
    /// No lock-in without a usable finish pattern: nothing could end the exam.
    pub fn locked_in(&self) -> bool {
        self.phase == CanvasPhase::Quiz && self.finish_usable
    }
    pub fn set_finish_usable(&mut self, usable: bool) {
        self.finish_usable = usable;
    }

    pub fn consume_armed_change(&mut self) -> bool {
        std::mem::take(&mut self.armed_changed)
    }

    fn set_armed(&mut self, value: bool) {
        if self.armed != value {
            self.armed = value;
            self.armed_changed = true;
        }
    }

    pub fn go_to_quiz(&mut self) {
        self.set_armed(false);
    }

    pub fn try_create(
        start_url: Option<&str>,
        allowed_domains: &[String],
        scope_given: bool,
        scope: Option<&CanvasScope>,
        quiz_restored: bool,
        armed_restored: bool,
    ) -> Option<Self> {
        let start =
            CanvasUrl::parse(start_url).filter(|s| s.scheme == "https" && !s.host.is_empty())?;
        let scope = scope.filter(|_| scope_given)?;
        if CanvasNavigation::decide_url(&start, &start.host, scope, CanvasPhase::Lobby, false)
            != CanvasDecision::Allow
        {
            return None;
        }
        let rules = Self::build_rules(allowed_domains, &start.host);
        if !CanvasPolicy::allows_url(&start, &rules) {
            return None;
        }
        let phase = if quiz_restored {
            CanvasPhase::Quiz
        } else {
            CanvasPhase::Lobby
        };
        let armed = phase == CanvasPhase::Quiz && armed_restored;
        Some(Self {
            history: Vec::new(),
            recovery: CanvasRecoveryGate::new(),
            block_log: CanvasRecoveryGate::new(),
            blocked_reports: 0,
            recovery_tries: 0,
            final_load_done: false,
            sign_in_seen: false,
            first_commit_seen: false,
            armed_changed: false,
            restored_first_commit: armed,
            rules,
            scope: scope.clone(),
            start_url: start_url?.to_owned(),
            exam_host: start.host,
            phase,
            auto_opened: false,
            armed,
            finish_usable: true,
        })
    }

    pub fn build_rules(allowed_domains: &[String], start_host: &str) -> Vec<SiteRule> {
        let mut rules: Vec<SiteRule> = allowed_domains
            .iter()
            .filter_map(|r| SiteRule::parse(r))
            .collect();
        let has_exact = rules
            .iter()
            .any(|r| !r.wildcard() && r.host() == start_host && r.path_prefix().is_empty());
        if !has_exact && let Some(own) = SiteRule::parse(start_host) {
            rules.push(own);
        }
        rules
    }

    pub fn allows(&self, url: Option<&str>) -> bool {
        CanvasPolicy::allows(url, &self.rules)
    }

    pub fn blocks_main_frame(&self, url: Option<&str>, in_popup: bool) -> bool {
        CanvasNavigation::decide(url, &self.exam_host, &self.scope, self.phase, in_popup)
            == CanvasDecision::Block
    }

    pub fn allows_main_frame(&self, url: Option<&str>, in_popup: bool) -> bool {
        self.allows(url) && !self.blocks_main_frame(url, in_popup)
    }

    pub fn child_allows(&self, url: Option<&str>, main_frame: bool) -> bool {
        CanvasPolicy::is_blank(url)
            || (self.allows(url) && (!main_frame || !self.blocks_main_frame(url, true)))
    }

    pub fn block_detail(url: Option<&str>) -> String {
        let path = CanvasUrl::parse(url)
            .map(|u| u.encoded_path)
            .unwrap_or_default();
        let path: String = path.chars().take(Self::MAX_DETAIL_PATH).collect();
        format!("canvas page {path}")
    }

    pub fn report_blocked(&mut self, url: Option<&str>) -> Option<String> {
        self.report_once(&Self::block_detail(url))
    }

    pub fn report_blocked_host(&mut self, url: Option<&str>) -> Option<String> {
        let host = CanvasUrl::parse(url).map(|u| u.host).unwrap_or_default();
        self.report_once(&if host.is_empty() {
            "(bad uri)".to_owned()
        } else {
            host
        })
    }

    pub fn report_once(&mut self, detail: &str) -> Option<String> {
        if self.blocked_reports >= Self::MAX_BLOCK_REPORTS || !self.block_log.first_time(detail) {
            return None;
        }
        self.blocked_reports += 1;
        Some(detail.to_owned())
    }

    pub fn back_allowed(&self, previous: Option<&str>) -> bool {
        if !self.allows_main_frame(previous, false) {
            return false;
        }
        if self.phase != CanvasPhase::Quiz {
            return true;
        }
        CanvasUrl::parse(previous).is_some_and(|u| {
            u.host.eq_ignore_ascii_case(&self.exam_host)
                && !CanvasNavigation::is_sign_in(previous, &self.exam_host)
                && CanvasNavigation::is_under_item_url(&u, &self.scope)
        })
    }

    /// A page committed. Returns true when this commit started the quiz phase.
    pub fn committed(&mut self, url: Option<&str>) -> bool {
        let Some(url) = url else {
            return false;
        };
        if CanvasUrl::parse(Some(url)).is_none_or(|u| u.scheme != "https") {
            return false;
        }
        let first_after_restore = std::mem::take(&mut self.restored_first_commit);
        let u = Some(url);
        if CanvasNavigation::is_sign_in(u, &self.exam_host) {
            self.sign_in_seen = true;
        }
        if !self.first_commit_seen {
            self.first_commit_seen = true;
            if url != self.start_url
                && CanvasNavigation::is_landing(u, &self.exam_host, &self.scope)
            {
                self.sign_in_seen = true;
            }
        }
        let mut started = false;
        let entering = CanvasNavigation::enters_quiz(u, &self.exam_host, &self.scope);
        if self.phase == CanvasPhase::Lobby && entering {
            self.phase = CanvasPhase::Quiz;
            started = true;
        }
        if self.phase == CanvasPhase::Quiz && self.allows_main_frame(u, false) {
            if self.scope.item_kind == "quizzes"
                && CanvasNavigation::is_item_landing(u, &self.exam_host, &self.scope)
            {
                if !first_after_restore {
                    self.set_armed(false);
                }
            } else if entering {
                self.set_armed(true);
            }
        }
        if self.allows_main_frame(u, false) {
            self.note_visited(url);
        }
        started
    }

    pub fn auto_open_due(&mut self, url: Option<&str>) -> bool {
        let Some(url) = url else {
            return false;
        };
        if self.auto_opened || !self.sign_in_seen || self.phase != CanvasPhase::Lobby {
            return false;
        }
        if !CanvasNavigation::is_landing(Some(url), &self.exam_host, &self.scope) {
            return false;
        }
        self.auto_opened = true;
        true
    }

    fn note_visited(&mut self, url: &str) {
        if self.history.last().is_some_and(|l| l == url) {
            return;
        }
        self.history.push(url.to_owned());
        if self.history.len() > Self::MAX_HISTORY {
            let drop = self.history.len() - Self::MAX_HISTORY;
            self.history.drain(..drop);
        }
    }

    fn previous_page(&self, current: Option<&str>) -> Option<String> {
        let mut i = self.history.len();
        while i > 0 && Some(self.history[i - 1].as_str()) == current {
            i -= 1;
        }
        (i > 0).then(|| self.history[i - 1].clone())
    }

    pub fn back_target(&self, current: Option<&str>) -> Option<String> {
        self.previous_page(current)
            .filter(|p| self.back_allowed(Some(p)))
    }

    pub fn go_back(&mut self, current: Option<&str>) {
        let Some(previous) = self.previous_page(current) else {
            return;
        };
        if let Some(i) = self.history.iter().rposition(|h| *h == previous) {
            self.history.truncate(i + 1);
        }
    }

    pub fn recover(&mut self, url: Option<&str>, now: Duration) -> CanvasRecovery {
        let Some(url) = url else {
            return CanvasRecovery::default();
        };
        if !self.allows(Some(url)) || !self.blocks_main_frame(Some(url), false) {
            self.recovery_tries = 0;
            self.final_load_done = false;
            return CanvasRecovery::default();
        }
        let detail = Self::block_detail(Some(url));
        let mut report = None;
        if self.recovery.first_time(&detail) && self.blocked_reports < Self::MAX_BLOCK_REPORTS {
            self.blocked_reports += 1;
            report = Some(format!("{detail} (in page)"));
        }
        if !self.recovery.should_recover(now) {
            return CanvasRecovery {
                blocked: true,
                report_detail: report,
                load_url: None,
                recheck: true,
            };
        }
        if self.recovery_tries >= Self::MAX_RECOVERIES {
            let mut last = None;
            if !self.final_load_done {
                self.final_load_done = true;
                last = Some(self.start_url.clone());
            }
            return CanvasRecovery {
                blocked: true,
                report_detail: report,
                load_url: last,
                recheck: false,
            };
        }
        self.recovery_tries += 1;
        let start_ok = self.allows_main_frame(Some(&self.start_url), false);
        let load = if self.phase == CanvasPhase::Quiz && start_ok {
            Some(self.start_url.clone())
        } else {
            match self.previous_page(Some(url)) {
                Some(p) if self.back_allowed(Some(&p)) => Some(p),
                _ if start_ok => Some(self.start_url.clone()),
                _ => None,
            }
        };
        CanvasRecovery {
            blocked: true,
            report_detail: report,
            load_url: load,
            recheck: true,
        }
    }

    pub fn popup_plan(&self, url: Option<&str>) -> CanvasPopupPlan {
        if CanvasPolicy::is_blank(url) {
            return CanvasPopupPlan::Child;
        }
        if self.blocks_main_frame(url, true) || !self.allows(url) {
            return CanvasPopupPlan::Block;
        }
        if CanvasUrl::parse(url).is_some_and(|u| u.host.eq_ignore_ascii_case(&self.exam_host)) {
            return CanvasPopupPlan::SameView;
        }
        CanvasPopupPlan::Child
    }

    pub fn is_cross_host(url: Option<&str>, opener_host: Option<&str>) -> bool {
        let host = CanvasUrl::parse(url).map(|u| u.host).unwrap_or_default();
        !host.is_empty() && !host.eq_ignore_ascii_case(opener_host.unwrap_or(""))
    }
}
