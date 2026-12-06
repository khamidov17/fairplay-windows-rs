//! The DKU-only homework sign-in window, its panel decisions and "remember me".
//! Port of `HomeworkLogin.cs`, `HomeworkPanel.cs` and `HomeworkRemember.cs`.

use crate::bridge::{actions, types};
use crate::canvas::{CanvasScope, unescape_data_string};
use fp_core::crypto::signing::constant_time_equals;
use serde_json::{Map, Value, json};
use url::{Host, Url};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HomeworkNavKind {
    Allow,
    Block,
    Finish,
    IgnoreFinish,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HomeworkNav {
    pub kind: HomeworkNavKind,
    pub ticket: Option<String>,
}

impl HomeworkNav {
    fn of(kind: HomeworkNavKind) -> Self {
        Self { kind, ticket: None }
    }
}

/// Which pages the sign-in window may show, when the sign-in is finished and when to load the
/// start page again. No lock is involved.
#[derive(Debug)]
pub struct HomeworkLogin {
    state: String,
    start: Url,
    hosts: Vec<String>,
    finish: Url,
    resume_paths: Vec<String>,
    resumes: u32,
    finished: bool,
}

pub const NOT_PART_OF_SIGN_IN: &str = "This page isn't part of sign-in";
pub const NOT_DURING_EXAM: &str = "Not available during an exam";
pub const FAILED_MESSAGE: &str = "The sign-in window could not be opened";
pub const PAGE_FAILED_MESSAGE: &str = "The sign-in page stopped working";

impl HomeworkLogin {
    pub const MAX_RESUMES: u32 = 3;
    pub const MAX_HOSTS: usize = 20;
    pub const MIN_TOKEN_LENGTH: usize = 16;
    pub const MAX_TOKEN_LENGTH: usize = 128;

    pub fn state(&self) -> &str {
        &self.state
    }
    pub fn start_url(&self) -> &Url {
        &self.start
    }

    pub fn refuse_reason(
        exam_locked: bool,
        exam_bound: bool,
        pre_locked: bool,
        device_test_running: bool,
    ) -> Option<&'static str> {
        (exam_locked || exam_bound || pre_locked || device_test_running).then_some(NOT_DURING_EXAM)
    }

    pub fn try_create(
        state: Option<&str>,
        start_url: Option<&str>,
        allowed_hosts: Option<&[String]>,
        finish_url: Option<&str>,
        resume_paths: Option<&[String]>,
    ) -> Option<Self> {
        let state = state.filter(|s| Self::is_token(Some(s)))?;
        let allowed_hosts =
            allowed_hosts.filter(|h| !h.is_empty() && h.len() <= Self::MAX_HOSTS)?;
        let mut hosts: Vec<String> = Vec::new();
        for raw in allowed_hosts {
            let p = raw.trim().to_lowercase();
            if !valid_pattern(&p) {
                return None;
            }
            if !hosts.contains(&p) {
                hosts.push(p);
            }
        }
        let finish = Url::parse(finish_url?).ok()?;
        if finish.scheme() != "https" || has_user_info(&finish) || !host_is_plain(&finish) {
            return None;
        }
        let default_paths = ["/".to_owned()];
        let wanted = match resume_paths {
            Some(p) if !p.is_empty() => p,
            _ => &default_paths[..],
        };
        let mut paths = Vec::new();
        for p in wanted {
            if !p.starts_with('/') || p.encode_utf16().count() > 200 {
                return None;
            }
            paths.push(p.clone());
        }
        let start = Url::parse(start_url?).ok()?;
        if !url_allowed(&hosts, &start) {
            return None;
        }
        Some(Self {
            state: state.to_owned(),
            start,
            hosts,
            finish,
            resume_paths: paths,
            resumes: 0,
            finished: false,
        })
    }

    pub fn is_token(s: Option<&str>) -> bool {
        s.is_some_and(|s| {
            (Self::MIN_TOKEN_LENGTH..=Self::MAX_TOKEN_LENGTH).contains(&s.chars().count())
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        })
    }

    pub fn is_allowed_url(&self, url: Option<&str>) -> bool {
        url.and_then(|u| Url::parse(u).ok())
            .is_some_and(|u| url_allowed(&self.hosts, &u))
    }

    /// The host of an https address, or empty.
    pub fn host_of(url: Option<&str>) -> String {
        url.and_then(|u| Url::parse(u).ok())
            .filter(|u| u.scheme() == "https")
            .and_then(|u| idn_host(&u))
            .unwrap_or_default()
    }

    fn under_finish(&self, u: &Url) -> bool {
        if u.scheme() != "https"
            || has_user_info(u)
            || u.port_or_known_default() != self.finish.port_or_known_default()
            || !idn_host(u)
                .unwrap_or_default()
                .eq_ignore_ascii_case(&idn_host(&self.finish).unwrap_or_default())
        {
            return false;
        }
        let want = self.finish.path();
        let got = u.path();
        if !got.starts_with(want) {
            return false;
        }
        if got.len() == want.len() || want.ends_with('/') {
            return true;
        }
        got.as_bytes()[want.len()] == b'/'
    }

    /// A navigation starts (top level or subframe). Finish is checked first: that URL is never loaded.
    pub fn on_navigation_starting(&mut self, url: Option<&str>, top_level: bool) -> HomeworkNav {
        let Some(u) = url.and_then(|u| Url::parse(u).ok()) else {
            return HomeworkNav::of(HomeworkNavKind::Block);
        };
        if top_level && !self.finished && self.under_finish(&u) {
            let frag = fragment_map(&u);
            if let (Some(ticket), Some(state)) = (frag.get("ticket"), frag.get("state"))
                && Self::is_token(Some(ticket))
                && Self::is_token(Some(state))
                && constant_time_equals(state.as_bytes(), self.state.as_bytes())
            {
                self.finished = true;
                return HomeworkNav {
                    kind: HomeworkNavKind::Finish,
                    ticket: Some(ticket.clone()),
                };
            }
            return HomeworkNav::of(HomeworkNavKind::IgnoreFinish);
        }
        HomeworkNav::of(if url_allowed(&self.hosts, &u) {
            HomeworkNavKind::Allow
        } else {
            HomeworkNavKind::Block
        })
    }

    /// A top-level navigation finished. True: load the start page again (at most 3 times).
    pub fn should_resume(&mut self, url: Option<&str>) -> bool {
        if self.finished || self.resumes >= Self::MAX_RESUMES {
            return false;
        }
        let Some(u) = url
            .and_then(|u| Url::parse(u).ok())
            .filter(|u| url_allowed(&self.hosts, u))
        else {
            return false;
        };
        if !idn_host(&u)
            .unwrap_or_default()
            .eq_ignore_ascii_case(&idn_host(&self.start).unwrap_or_default())
        {
            return false;
        }
        if !self.resume_paths.iter().any(|p| p == u.path()) {
            return false;
        }
        self.resumes += 1;
        true
    }

    pub fn result_ticket(state: &str, ticket: &str) -> Value {
        json!({ "type": types::HOMEWORK_LOGIN_RESULT, "state": state, "ticket": ticket })
    }
    pub fn result_cancelled(state: &str) -> Value {
        json!({ "type": types::HOMEWORK_LOGIN_RESULT, "state": state, "cancelled": true })
    }
    pub fn result_error(state: &str, error: &str) -> Value {
        json!({ "type": types::HOMEWORK_LOGIN_RESULT, "state": state, "error": error })
    }
}

fn has_user_info(u: &Url) -> bool {
    !u.username().is_empty() || u.password().is_some()
}

/// The host as ASCII (punycode for an internationalised name), `None` for an IPv6 literal.
fn idn_host(u: &Url) -> Option<String> {
    match u.host()? {
        Host::Domain(d) => Some(d.to_owned()),
        Host::Ipv4(a) => Some(a.to_string()),
        Host::Ipv6(_) => None,
    }
}

fn host_is_plain(u: &Url) -> bool {
    let Some(h) = idn_host(u)
        .map(|h| h.to_lowercase())
        .filter(|h| !h.is_empty())
    else {
        return false;
    };
    h.bytes()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-' || c == b'.')
        && !h.split('.').any(|l| l.is_empty() || l.starts_with("xn--"))
}

fn url_allowed(hosts: &[String], u: &Url) -> bool {
    u.scheme() == "https"
        && !has_user_info(u)
        && u.port_or_known_default() == Some(443)
        && host_is_plain(u)
        && CanvasScope::host_listed(hosts, &idn_host(u).unwrap_or_default())
}

fn valid_pattern(p: &str) -> bool {
    let wild = p.starts_with("*.");
    let name = if wild { &p[2..] } else { p };
    if name.is_empty()
        || name.len() > 253
        || name.starts_with('.')
        || name.ends_with('.')
        || name.contains("..")
    {
        return false;
    }
    if wild && !name.contains('.') {
        return false;
    }
    if !name
        .bytes()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-' || c == b'.')
    {
        return false;
    }
    !name.split('.').any(|l| l.starts_with("xn--"))
}

/// The fragment as a map; a duplicated `ticket` or `state` key is dropped entirely.
fn fragment_map(u: &Url) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    let mut dup = std::collections::HashSet::new();
    let frag = u.fragment().unwrap_or("").trim_start_matches('#');
    for pair in frag.split('&').filter(|p| !p.is_empty()) {
        let Some(eq) = pair.find('=').filter(|&i| i > 0) else {
            continue;
        };
        let key = unescape_data_string(&pair[..eq]);
        let value = unescape_data_string(&pair[eq + 1..].replace('+', " "));
        match map.entry(key) {
            std::collections::hash_map::Entry::Occupied(e) => {
                dup.insert(e.key().clone());
            }
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(value);
            }
        }
    }
    for key in dup {
        if key == "ticket" || key == "state" {
            map.remove(&key);
        }
    }
    map
}

// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HomeworkOpenDecision {
    Open,
    Refused,
    AlreadyOpen,
    BadParameters,
    NoHost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageFocus {
    None,
    Homework,
    Box,
    Main,
}

/// Open, hold and close decisions of the in-window homework sign-in panel. Exactly one of the
/// panel and the main web view may be visible at a time.
pub struct HomeworkPanel;

impl HomeworkPanel {
    pub fn decide_open(
        refuse_reason: Option<&str>,
        already_open: bool,
        policy_valid: bool,
        host_available: bool,
    ) -> HomeworkOpenDecision {
        if refuse_reason.is_some() {
            HomeworkOpenDecision::Refused
        } else if already_open {
            HomeworkOpenDecision::AlreadyOpen
        } else if !policy_valid {
            HomeworkOpenDecision::BadParameters
        } else if !host_available {
            HomeworkOpenDecision::NoHost
        } else {
            HomeworkOpenDecision::Open
        }
    }

    pub fn panel_visible(open: bool, blocking_shown: bool) -> bool {
        open && !blocking_shown
    }

    pub fn main_web_visible(open: bool, blocking_shown: bool) -> bool {
        !open && !blocking_shown
    }

    /// Actions that close an open homework panel before they are handled.
    pub fn closes_on(action: Option<&str>) -> bool {
        matches!(
            action,
            Some(
                actions::LOCK
                    | actions::PRE_LOCK
                    | actions::SESSION
                    | actions::OPEN_EXTERNAL
                    | actions::DEVICE_TEST_START
            )
        )
    }

    /// Which web view takes the keyboard. A panel that is open owns it; the collapsed main web
    /// view is never handed focus under an open panel.
    pub fn focus_target(homework_open: bool, box_open: bool, blocking_shown: bool) -> PageFocus {
        if blocking_shown {
            PageFocus::None
        } else if homework_open {
            PageFocus::Homework
        } else if box_open {
            PageFocus::Box
        } else {
            PageFocus::Main
        }
    }
}

// ---------------------------------------------------------------------------------------------

/// The store could not read or write the token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreError;

/// Where the remember token is kept (protected for the Windows user).
pub trait RememberStore {
    fn is_working(&self) -> bool;
    fn save(&mut self, token: &str, name: &str) -> Result<(), StoreError>;
    fn load(&self) -> Result<Option<String>, StoreError>;
    fn forget(&mut self);
    fn name(&self) -> Option<String>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RememberGateResult {
    Passed,
    Cancelled,
    Failed,
}

pub const REMEMBER_UNAVAILABLE: &str = "Remember me is not available on this device";
pub const REMEMBER_NOTHING_STORED: &str = "Nothing is remembered on this device";
pub const REMEMBER_STORE_FAILED: &str = "The secure store could not be read";
pub const REMEMBER_PROMPT_REASON: &str = "Sign in to your homework";

/// Homework "remember me": the token stays in a store protected for the Windows user and is given
/// back only after Windows Hello or the Windows sign-in prompt. The token and name are never
/// logged and the token is never in the state.
pub struct HomeworkRemember<S> {
    store: S,
    can_gate: Box<dyn Fn() -> bool + Send>,
    unlocking: bool,
}

impl<S: RememberStore> HomeworkRemember<S> {
    pub const MAX_TOKEN_LENGTH: usize = 4096;
    pub const MAX_NAME_LENGTH: usize = 200;

    pub fn new(store: S, can_gate: impl Fn() -> bool + Send + 'static) -> Self {
        Self {
            store,
            can_gate: Box::new(can_gate),
            unlocking: false,
        }
    }

    pub fn store(&self) -> &S {
        &self.store
    }

    pub fn is_available(&self) -> bool {
        (self.can_gate)() && self.store.is_working()
    }

    /// The `homeworkRemember` value of the state message. The token is never part of it.
    pub fn state_value(&self) -> Value {
        let available = self.is_available();
        json!({ "available": available, "name": if available { self.store.name() } else { None } })
    }

    pub fn is_action(action: Option<&str>) -> bool {
        matches!(
            action,
            Some(actions::REMEMBER_SAVE | actions::REMEMBER_UNLOCK | actions::REMEMBER_FORGET)
        )
    }

    /// Every exchange on the server replaces the remember token, so a save that is skipped or
    /// fails must drop the old item: a stale token that is used again makes the server revoke the
    /// whole device family.
    pub fn save(&mut self, token: Option<&str>, name: Option<&str>) -> bool {
        let (Some(token), Some(name)) = (
            token.filter(|t| !t.is_empty() && t.encode_utf16().count() <= Self::MAX_TOKEN_LENGTH),
            name,
        ) else {
            self.forget();
            return false;
        };
        if !self.is_available() {
            self.forget();
            return false;
        }
        let shown = String::from_utf16_lossy(
            &name
                .trim()
                .encode_utf16()
                .take(Self::MAX_NAME_LENGTH)
                .collect::<Vec<_>>(),
        );
        if self.store.save(token, &shown).is_err() {
            self.forget();
            return false;
        }
        true
    }

    pub fn save_result(saved: bool) -> Value {
        json!({ "type": types::REMEMBER_RESULT, "saved": saved })
    }

    pub fn forget(&mut self) {
        self.store.forget();
    }

    fn error(error: &str) -> Value {
        json!({ "type": types::REMEMBER_RESULT, "error": error })
    }

    /// First half of `rememberUnlock`: `Err(reply)` answers at once, `Ok(reason)` asks the shell to
    /// show the Windows Hello / sign-in prompt with that reason and then call [`Self::finish_unlock`].
    pub fn begin_unlock(&mut self, busy: bool) -> Result<&'static str, Value> {
        if busy {
            return Err(Self::error(NOT_DURING_EXAM));
        }
        if !self.is_available() {
            return Err(Self::error(REMEMBER_UNAVAILABLE));
        }
        if self.store.name().is_none() {
            return Err(Self::error(REMEMBER_NOTHING_STORED));
        }
        if self.unlocking {
            return Err(Self::error(REMEMBER_UNAVAILABLE));
        }
        self.unlocking = true;
        Ok(REMEMBER_PROMPT_REASON)
    }

    /// Second half. `busy` is asked again after the prompt: a lock or exam that started meanwhile
    /// gets no token.
    pub fn finish_unlock(&mut self, outcome: RememberGateResult, busy: bool) -> Value {
        self.unlocking = false;
        if busy {
            return Self::error(NOT_DURING_EXAM);
        }
        if outcome != RememberGateResult::Passed {
            return json!({ "type": types::REMEMBER_RESULT, "cancelled": true });
        }
        match self.store.load() {
            Ok(Some(token)) => {
                let mut m = Map::new();
                m.insert("type".into(), json!(types::REMEMBER_RESULT));
                m.insert("token".into(), json!(token));
                Value::Object(m)
            }
            Ok(None) => Self::error(REMEMBER_NOTHING_STORED),
            Err(StoreError) => Self::error(REMEMBER_STORE_FAILED),
        }
    }

    /// Both halves in one call, for a shell that runs the prompt on a worker thread.
    pub fn unlock(
        &mut self,
        is_busy: &dyn Fn() -> bool,
        gate: &mut dyn FnMut(&str) -> RememberGateResult,
    ) -> Value {
        match self.begin_unlock(is_busy()) {
            Err(reply) => reply,
            Ok(reason) => {
                let outcome = gate(reason);
                self.finish_unlock(outcome, is_busy())
            }
        }
    }
}

/// An in-memory store for tests and for a shell that has no protected store yet.
pub struct MemoryRememberStore {
    pub working: bool,
    pub fail_load: bool,
    pub token: Option<String>,
    pub name: Option<String>,
}

impl std::fmt::Debug for MemoryRememberStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryRememberStore")
            .field("working", &self.working)
            .field("saved", &self.token.is_some())
            .finish_non_exhaustive()
    }
}

impl Default for MemoryRememberStore {
    fn default() -> Self {
        Self {
            working: true,
            fail_load: false,
            token: None,
            name: None,
        }
    }
}

impl RememberStore for MemoryRememberStore {
    fn is_working(&self) -> bool {
        self.working
    }
    fn save(&mut self, token: &str, name: &str) -> Result<(), StoreError> {
        self.token = Some(token.to_owned());
        self.name = Some(name.to_owned());
        Ok(())
    }
    fn load(&self) -> Result<Option<String>, StoreError> {
        if self.fail_load {
            Err(StoreError)
        } else {
            Ok(self.token.clone())
        }
    }
    fn forget(&mut self) {
        self.token = None;
        self.name = None;
    }
    fn name(&self) -> Option<String> {
        self.token.as_ref().and_then(|_| self.name.clone())
    }
}

pub use NOT_DURING_EXAM as REMEMBER_NOT_DURING_EXAM;
