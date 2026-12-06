//! Canvas website-exam navigation rules. Port of `CanvasMode.cs`.
//!
//! Everything here works on the text of an address (`CanvasUrl`) and never on a parsed
//! `url::Url`, so a path such as `/a/%2e%2e/b` is refused instead of being normalised away.

use crate::site_rule::SiteRule;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CanvasPhase {
    Lobby,
    Quiz,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CanvasDecision {
    Allow,
    Block,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CanvasPopupPlan {
    Child,
    SameView,
    Block,
}

/// Which course item the exam is about, and which extra hosts the quiz page may reach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanvasScope {
    pub course_id: String,
    pub item_kind: String,
    pub item_id: String,
    pub open_book: bool,
    pub sign_in_hosts: Vec<String>,
    pub quiz_lti_hosts: Vec<String>,
}

impl CanvasScope {
    pub const MAX_ID_LENGTH: usize = 20;
    pub const MAX_HOSTS: usize = 50;

    pub fn new(course_id: &str, item_kind: &str, item_id: &str, open_book: bool) -> Self {
        Self {
            course_id: course_id.into(),
            item_kind: item_kind.into(),
            item_id: item_id.into(),
            open_book,
            sign_in_hosts: Vec::new(),
            quiz_lti_hosts: Vec::new(),
        }
    }

    pub fn host_listed(patterns: &[String], host: &str) -> bool {
        let h = host.to_lowercase();
        patterns.iter().any(|p| match p.strip_prefix("*.") {
            Some(suffix) => h.len() > suffix.len() + 1 && h.ends_with(&format!(".{suffix}")),
            None => h == *p,
        })
    }

    pub fn is_sign_in_host(&self, host: &str) -> bool {
        Self::host_listed(&self.sign_in_hosts, host)
    }

    pub fn is_quiz_lti_host(&self, host: &str) -> bool {
        Self::host_listed(&self.quiz_lti_hosts, host)
    }

    pub fn item_path(&self) -> String {
        format!(
            "/courses/{}/{}/{}",
            self.course_id, self.item_kind, self.item_id
        )
    }

    pub fn is_id(text: Option<&str>) -> bool {
        matches!(text, Some(t) if !t.is_empty() && t.len() <= Self::MAX_ID_LENGTH && t.bytes().all(|b| b.is_ascii_digit()))
    }

    fn valid_pattern(p: &str) -> bool {
        let name = p.strip_prefix("*.").unwrap_or(p);
        if name.is_empty()
            || name.len() > 253
            || name.starts_with('.')
            || name.ends_with('.')
            || name.contains("..")
        {
            return false;
        }
        name.bytes().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'.' | b'_')
        })
    }

    fn read_hosts(e: &Value, name: &str) -> Option<Vec<String>> {
        let mut hosts = Vec::new();
        let v = match e.get(name) {
            None | Some(Value::Null) => return Some(hosts),
            Some(v) => v,
        };
        let items = v.as_array()?;
        if items.len() > Self::MAX_HOSTS {
            return None;
        }
        for item in items {
            let p = item.as_str()?.trim().to_lowercase();
            if !Self::valid_pattern(&p) {
                return None;
            }
            if !hosts.contains(&p) {
                hosts.push(p);
            }
        }
        Some(hosts)
    }

    pub fn from_json(e: &Value) -> Option<Self> {
        let obj = e.as_object()?;
        let text = |name: &str| -> Option<String> {
            match obj.get(name)? {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => n.as_i64().map(|n| n.to_string()),
                _ => None,
            }
        };
        let course = text("course_id");
        let item = text("item_id");
        if !Self::is_id(course.as_deref()) || !Self::is_id(item.as_deref()) {
            return None;
        }
        let kind = obj.get("item_kind")?.as_str()?;
        if kind != "quizzes" && kind != "assignments" {
            return None;
        }
        let open = obj.get("open_book") == Some(&Value::Bool(true));
        let sign_in_hosts = Self::read_hosts(e, "sign_in_hosts")?;
        let quiz_lti_hosts = Self::read_hosts(e, "quiz_lti_hosts")?;
        Some(Self {
            course_id: course?,
            item_kind: kind.to_owned(),
            item_id: item?,
            open_book: open,
            sign_in_hosts,
            quiz_lti_hosts,
        })
    }
}

/// `Uri.UnescapeDataString`: `%XX` runs become bytes; anything malformed stays as written.
pub fn unescape_data_string(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (hex_val(b[i + 1]), hex_val(b[i + 2]))
        {
            out.push(h * 16 + l);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(c: u8) -> Option<u8> {
    (c as char).to_digit(16).map(|d| d as u8)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanvasUrl {
    pub scheme: String,
    pub host: String,
    pub port: Option<u16>,
    pub has_user_info: bool,
    pub encoded_path: String,
    pub query: Option<String>,
}

impl CanvasUrl {
    pub fn parse(text: Option<&str>) -> Option<Self> {
        let text = text?;
        if text.is_empty() || text.chars().any(|c| c <= ' ' || c == '\u{7f}') {
            return None;
        }
        let mut s = text;
        if let Some(i) = s.find('#') {
            s = &s[..i];
        }
        let mut query = None;
        if let Some(i) = s.find('?') {
            query = Some(s[i + 1..].to_owned());
            s = &s[..i];
        }
        let colon = s.find(':')?;
        if colon == 0 {
            return None;
        }
        let scheme = s[..colon].to_lowercase();
        if !scheme.as_bytes()[0].is_ascii_alphabetic()
            || !scheme
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.'))
        {
            return None;
        }
        let rest = &s[colon + 1..];
        let Some(rest) = rest.strip_prefix("//") else {
            return Some(Self {
                scheme,
                host: String::new(),
                port: None,
                has_user_info: false,
                encoded_path: rest.to_owned(),
                query,
            });
        };
        let (authority, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, ""),
        };
        if authority.contains('\\') {
            return None;
        }
        let (has_user, host_port) = match authority.rfind('@') {
            Some(i) => (true, &authority[i + 1..]),
            None => (false, authority),
        };
        let host;
        let mut port = None;
        if host_port.starts_with('[') {
            let close = host_port.find(']')?;
            host = &host_port[..=close];
            let after = &host_port[close + 1..];
            if !after.is_empty() {
                let p = after.strip_prefix(':')?;
                port = try_port(p)?;
            }
        } else if let Some(pc) = host_port.rfind(':') {
            host = &host_port[..pc];
            port = try_port(&host_port[pc + 1..])?;
        } else {
            host = host_port;
        }
        Some(Self {
            scheme,
            host: host.to_lowercase(),
            port,
            has_user_info: has_user,
            encoded_path: path.to_owned(),
            query,
        })
    }

    pub fn decoded_path(&self) -> String {
        unescape_data_string(&self.encoded_path)
    }

    pub fn is_blank(&self) -> bool {
        self.scheme == "about" && self.encoded_path.eq_ignore_ascii_case("blank")
    }
}

/// `Some(None)` = no port written, `Some(Some(n))` = port, `None` = invalid.
fn try_port(text: &str) -> Option<Option<u16>> {
    if text.is_empty() {
        return Some(None);
    }
    if text.len() > 5 || !text.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let n: u32 = text.parse().ok()?;
    if n > 65535 {
        return None;
    }
    Some(Some(n as u16))
}

pub struct CanvasPolicy;

impl CanvasPolicy {
    pub fn allows(url: Option<&str>, rules: &[SiteRule]) -> bool {
        match CanvasUrl::parse(url) {
            Some(u) => Self::allows_url(&u, rules),
            None => false,
        }
    }

    pub fn allows_url(u: &CanvasUrl, rules: &[SiteRule]) -> bool {
        if u.scheme != "https" || u.has_user_info || u.host.is_empty() {
            return false;
        }
        if u.port.is_some_and(|p| p != 443) {
            return false;
        }
        let path = u.decoded_path();
        rules.iter().any(|r| r.matches(&u.host, &path))
    }

    pub fn is_blank(url: Option<&str>) -> bool {
        match url {
            None => true,
            Some(u) => u.is_empty() || u.eq_ignore_ascii_case("about:blank"),
        }
    }
}

pub struct CanvasNavigation;

const ALWAYS_BLOCKED: [&str; 8] = [
    "conversations",
    "inbox",
    "profile",
    "groups",
    "calendar",
    "accounts",
    "api",
    "users",
];
const OPEN_BOOK_ROOTS: [&str; 4] = ["pages", "modules", "files", "wiki"];
const DOWNLOAD_QUERY_NAMES: [&str; 2] = ["download", "download_frd"];

impl CanvasNavigation {
    pub fn segments_of(url: &CanvasUrl) -> Option<Vec<String>> {
        Self::segments(&url.encoded_path)
    }

    /// The path split into segments, or `None` for any shape that could hide a traversal.
    pub fn segments(encoded_path: &str) -> Option<Vec<String>> {
        if encoded_path.is_empty() {
            return Some(Vec::new());
        }
        if !encoded_path.starts_with('/') {
            return None;
        }
        let lower = encoded_path.to_lowercase();
        if ["%2f", "%5c", "%2e", "%00", "\\"]
            .iter()
            .any(|bad| lower.contains(bad))
        {
            return None;
        }
        let mut parts: Vec<&str> = encoded_path[1..].split('/').collect();
        if parts.last().is_some_and(|p| p.is_empty()) {
            parts.pop();
        }
        if parts
            .iter()
            .any(|p| p.is_empty() || *p == "." || *p == "..")
        {
            return None;
        }
        Some(parts.into_iter().map(str::to_owned).collect())
    }

    fn on_host(url: &CanvasUrl, exam_host: &str) -> bool {
        url.host.eq_ignore_ascii_case(exam_host)
    }

    fn in_course(segs: &[String], scope: &CanvasScope) -> bool {
        segs.len() >= 2 && segs[0] == "courses" && segs[1] == scope.course_id
    }

    pub fn is_under_item_segs(segs: &[String], scope: &CanvasScope) -> bool {
        Self::in_course(segs, scope)
            && segs.len() >= 4
            && segs[2] == scope.item_kind
            && segs[3] == scope.item_id
    }

    pub fn is_under_item_url(url: &CanvasUrl, scope: &CanvasScope) -> bool {
        Self::segments_of(url).is_some_and(|s| Self::is_under_item_segs(&s, scope))
    }

    pub fn is_under_item(url: Option<&str>, scope: &CanvasScope) -> bool {
        CanvasUrl::parse(url).is_some_and(|u| Self::is_under_item_url(&u, scope))
    }

    pub fn decide(
        url: Option<&str>,
        exam_host: &str,
        scope: &CanvasScope,
        phase: CanvasPhase,
        in_popup: bool,
    ) -> CanvasDecision {
        match CanvasUrl::parse(url) {
            Some(u) => Self::decide_url(&u, exam_host, scope, phase, in_popup),
            None => CanvasDecision::Block,
        }
    }

    pub fn decide_url(
        url: &CanvasUrl,
        exam_host: &str,
        scope: &CanvasScope,
        phase: CanvasPhase,
        _in_popup: bool,
    ) -> CanvasDecision {
        if !Self::on_host(url, exam_host) {
            if phase != CanvasPhase::Quiz {
                return CanvasDecision::Allow;
            }
            if url.host.is_empty()
                || url.scheme != "https"
                || url.has_user_info
                || url.port.is_some_and(|p| p != 443)
            {
                return CanvasDecision::Block;
            }
            return if scope.is_sign_in_host(&url.host) || scope.is_quiz_lti_host(&url.host) {
                CanvasDecision::Allow
            } else {
                CanvasDecision::Block
            };
        }
        let Some(segs) = Self::segments_of(url) else {
            return CanvasDecision::Block;
        };
        if Self::has_download_query(url) {
            return CanvasDecision::Block;
        }
        Self::decide_segments(&segs, scope, phase)
    }

    pub fn has_download_query(url: &CanvasUrl) -> bool {
        let Some(query) = url.query.as_deref().filter(|q| !q.is_empty()) else {
            return false;
        };
        query.split('&').any(|pair| {
            if pair.is_empty() {
                return false;
            }
            let name = pair.split('=').next().unwrap_or("");
            DOWNLOAD_QUERY_NAMES.contains(&unescape_data_string(name).to_lowercase().as_str())
        })
    }

    pub fn decide_segments(
        segs: &[String],
        scope: &CanvasScope,
        phase: CanvasPhase,
    ) -> CanvasDecision {
        use CanvasDecision::{Allow, Block};
        if segs
            .first()
            .is_some_and(|s| ALWAYS_BLOCKED.contains(&s.to_lowercase().as_str()))
        {
            return Block;
        }
        if segs.len() >= 2 && segs[0].to_lowercase() == "courses" && segs[1] != scope.course_id {
            return Block;
        }
        if Self::is_under_item_segs(segs, scope) {
            return Allow;
        }
        match phase {
            CanvasPhase::Lobby => {
                if segs.is_empty() || segs[0] == "login" {
                    return Allow;
                }
                if Self::in_course(segs, scope) {
                    if segs.len() == 2 {
                        return Allow;
                    }
                    if segs.len() == 3 && (segs[2] == "quizzes" || segs[2] == "assignments") {
                        return Allow;
                    }
                }
                Block
            }
            CanvasPhase::Quiz => {
                if segs.first().is_some_and(|s| s == "login") {
                    return Allow;
                }
                if !scope.open_book {
                    return Block;
                }
                if Self::in_course(segs, scope)
                    && segs.len() >= 3
                    && OPEN_BOOK_ROOTS.contains(&segs[2].as_str())
                {
                    return if segs.iter().any(|s| s.eq_ignore_ascii_case("download")) {
                        Block
                    } else {
                        Allow
                    };
                }
                Block
            }
        }
    }

    pub fn enters_quiz(url: Option<&str>, exam_host: &str, scope: &CanvasScope) -> bool {
        let Some(u) = CanvasUrl::parse(url).filter(|u| Self::on_host(u, exam_host)) else {
            return false;
        };
        let Some(segs) = Self::segments_of(&u).filter(|s| Self::is_under_item_segs(s, scope))
        else {
            return false;
        };
        if scope.item_kind == "assignments" {
            return true;
        }
        segs.len() >= 5 && segs[4] == "take"
    }

    pub fn is_item_landing(url: Option<&str>, exam_host: &str, scope: &CanvasScope) -> bool {
        let Some(u) = CanvasUrl::parse(url).filter(|u| Self::on_host(u, exam_host)) else {
            return false;
        };
        Self::segments_of(&u).is_some_and(|s| s.len() == 4 && Self::is_under_item_segs(&s, scope))
    }

    pub fn is_landing(url: Option<&str>, exam_host: &str, scope: &CanvasScope) -> bool {
        let Some(u) = CanvasUrl::parse(url).filter(|u| Self::on_host(u, exam_host)) else {
            return false;
        };
        match Self::segments_of(&u) {
            None => false,
            Some(s) => {
                s.is_empty() || (s.len() == 2 && s[0] == "courses" && s[1] == scope.course_id)
            }
        }
    }

    pub fn is_sign_in(url: Option<&str>, exam_host: &str) -> bool {
        let Some(u) = CanvasUrl::parse(url) else {
            return false;
        };
        if !Self::on_host(&u, exam_host) {
            return true;
        }
        Self::segments_of(&u).is_some_and(|s| s.first().is_some_and(|f| f == "login"))
    }
}

/// At most one recovery load per second, and each blocked page reported once.
#[derive(Debug, Default, Clone)]
pub struct CanvasRecoveryGate {
    last: Option<Duration>,
    seen: HashSet<String>,
}

impl CanvasRecoveryGate {
    pub const MIN_INTERVAL: Duration = Duration::from_secs(1);
    pub const MAX_REMEMBERED: usize = 200;

    pub fn new() -> Self {
        Self::default()
    }

    /// `now` is any monotonic clock reading.
    pub fn should_recover(&mut self, now: Duration) -> bool {
        if let Some(last) = self.last {
            match now.checked_sub(last) {
                Some(d) if d >= Self::MIN_INTERVAL => {}
                _ => return false,
            }
        }
        self.last = Some(now);
        true
    }

    pub fn first_time(&mut self, key: &str) -> bool {
        if self.seen.len() >= Self::MAX_REMEMBERED {
            self.seen.clear();
        }
        self.seen.insert(key.to_owned())
    }
}

/// The per-attempt marker file that says the quiz phase began, so a relaunch comes back locked in.
pub struct CanvasQuizMarker;

impl CanvasQuizMarker {
    const PREFIX: &'static str = "canvas-quiz-";
    const SUFFIX: &'static str = ".marker";
    const ARMED_TEXT: &'static str = "armed";
    const MAX_AGE: Duration = Duration::from_secs(7 * 24 * 3600);

    pub fn path_for(folder: &Path, attempt_id: &str) -> PathBuf {
        let hash = Sha256::digest(attempt_id.as_bytes());
        let name = &hex::encode(hash)[..32];
        folder.join(format!("{}{}{}", Self::PREFIX, name, Self::SUFFIX))
    }

    pub fn is_set(folder: &Path, attempt_id: &str) -> bool {
        Self::path_for(folder, attempt_id).is_file()
    }

    pub fn is_armed(folder: &Path, attempt_id: &str) -> bool {
        std::fs::read_to_string(Self::path_for(folder, attempt_id))
            .is_ok_and(|t| t.starts_with(Self::ARMED_TEXT))
    }

    /// Best effort, like the C# original: a marker that cannot be written only loses the restore.
    pub fn set(folder: &Path, attempt_id: &str, armed: bool, now: SystemTime) {
        let _ = std::fs::create_dir_all(folder);
        let stamp = time::OffsetDateTime::from(now)
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default();
        let text = format!(
            "{} {}",
            if armed { Self::ARMED_TEXT } else { "quiz" },
            stamp
        );
        if std::fs::write(Self::path_for(folder, attempt_id), text).is_ok() {
            Self::prune(folder, now);
        }
    }

    pub fn clear(folder: &Path, attempt_id: &str) {
        let _ = std::fs::remove_file(Self::path_for(folder, attempt_id));
    }

    fn prune(folder: &Path, now: SystemTime) {
        let Ok(entries) = std::fs::read_dir(folder) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !(name.starts_with(Self::PREFIX) && name.ends_with(Self::SUFFIX)) {
                continue;
            }
            let old = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|m| now.duration_since(m).ok())
                .is_some_and(|age| age > Self::MAX_AGE);
            if old {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}
