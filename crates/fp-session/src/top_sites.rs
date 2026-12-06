//! The start page's most visited sites and the recent-site list (TopSites.cs). Times are Unix
//! milliseconds passed by the caller. Only origin and path are kept (never a query, fragment or
//! ticket); exam pages are never recorded.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use url::Url;

pub const MAX_HOSTS: usize = 50;
pub const SAME_VISIT_WINDOW_MS: i64 = 30_000;
const MAX_TITLE: usize = 80;
const MAX_PATH: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TopSite {
    pub host: String,
    pub title: Option<String>,
    pub url: String,
    pub count: i32,
    pub last_visit_ms: i64,
}

impl TopSite {
    pub fn display_title(&self) -> &str {
        match self.title.as_deref() {
            Some(t) if !t.is_empty() => t,
            _ => &self.host,
        }
    }
}

pub trait TopSitesStore {
    fn load(&self) -> Option<String>;
    fn save(&mut self, json: &str);
    fn clear(&mut self);
}

#[derive(Debug, Default)]
pub struct MemoryTopSitesStore {
    pub value: Option<String>,
}

impl TopSitesStore for MemoryTopSitesStore {
    fn load(&self) -> Option<String> {
        self.value.clone()
    }
    fn save(&mut self, json: &str) {
        self.value = Some(json.to_owned());
    }
    fn clear(&mut self) {
        self.value = None;
    }
}

/// `top-sites.json` in a folder, written through a temp file and renamed. A failed write or read is
/// a missing history, never an error for the student.
#[derive(Debug)]
pub struct FileTopSitesStore {
    folder: PathBuf,
}

pub const TOP_SITES_FILE: &str = "top-sites.json";

impl FileTopSitesStore {
    pub fn new(folder: impl Into<PathBuf>) -> Self {
        Self {
            folder: folder.into(),
        }
    }
    pub fn path(&self) -> PathBuf {
        self.folder.join(TOP_SITES_FILE)
    }
}

impl TopSitesStore for FileTopSitesStore {
    fn load(&self) -> Option<String> {
        std::fs::read_to_string(self.path()).ok()
    }
    fn save(&mut self, json: &str) {
        let path = self.path();
        let tmp = path.with_extension("json.tmp");
        if std::fs::create_dir_all(&self.folder).is_ok() && std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
    fn clear(&mut self) {
        let _ = std::fs::remove_file(self.path());
    }
}

/// The stored row, with the field names the C# app writes.
#[derive(Serialize, Deserialize)]
struct Row {
    #[serde(rename = "Host")]
    host: Option<String>,
    #[serde(rename = "Title", default)]
    title: Option<String>,
    #[serde(rename = "Url")]
    url: Option<String>,
    #[serde(rename = "Count", default)]
    count: i32,
    #[serde(rename = "LastVisit", default)]
    last_visit: f64,
}

pub struct TopSites<S: TopSitesStore> {
    store: S,
    skip_local: bool,
    sites: Vec<TopSite>,
}

/// The host as the rules compare it: IDN as punycode, lower case, IPv6 without brackets.
pub fn host_of(url: &Url) -> Option<String> {
    let h = url.host_str()?.to_lowercase();
    let h = h
        .strip_prefix('[')
        .and_then(|x| x.strip_suffix(']'))
        .unwrap_or(&h)
        .to_owned();
    (!h.is_empty()).then_some(h)
}

impl<S: TopSitesStore> TopSites<S> {
    pub fn new(store: S, skip_local: bool) -> Self {
        let sites = store
            .load()
            .and_then(|json| serde_json::from_str::<Vec<Row>>(&json).ok())
            .map(|rows| {
                rows.into_iter()
                    .filter_map(|r| {
                        Some(TopSite {
                            host: r.host?,
                            title: r.title,
                            url: r.url?,
                            count: r.count,
                            last_visit_ms: (r.last_visit * 1000.0) as i64,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            store,
            skip_local,
            sites,
        }
    }

    pub fn store(&self) -> &S {
        &self.store
    }

    fn sorted(&self) -> Vec<TopSite> {
        let mut v = self.sites.clone();
        v.sort_by(|a, b| {
            b.count
                .cmp(&a.count)
                .then(b.last_visit_ms.cmp(&a.last_visit_ms))
                .then(a.host.cmp(&b.host))
        });
        v
    }

    /// The `n` best sites: most visits, then most recent, then host name.
    pub fn top(&self, n: i64) -> Vec<TopSite> {
        self.sorted().into_iter().take(n.max(0) as usize).collect()
    }

    pub fn all(&self) -> Vec<TopSite> {
        self.sorted()
    }

    /// Counts a visit. Sub-frames, exam-locked pages, other schemes, user info and (unless turned
    /// off) local addresses are never recorded. Repeats inside 30 s are one visit.
    pub fn record(
        &mut self,
        url: &Url,
        title: Option<&str>,
        is_main_frame: bool,
        exam_locked: bool,
        now_ms: i64,
    ) -> bool {
        if !is_main_frame || exam_locked {
            return false;
        }
        let (Some(clean), Some(host)) = (clean_url(url), key_for(url)) else {
            return false;
        };
        if self.skip_local && is_local(&host) {
            return false;
        }
        let t = clean_title(title);
        if let Some(i) = self.sites.iter().position(|s| s.host == host) {
            let s = &mut self.sites[i];
            if now_ms - s.last_visit_ms >= SAME_VISIT_WINDOW_MS || now_ms < s.last_visit_ms {
                s.count += 1;
            }
            if now_ms > s.last_visit_ms {
                s.last_visit_ms = now_ms;
            }
            s.url = clean;
            if t.is_some() {
                s.title = t;
            }
        } else {
            self.sites.push(TopSite {
                host,
                title: t,
                url: clean,
                count: 1,
                last_visit_ms: now_ms,
            });
            if self.sites.len() > MAX_HOSTS {
                let drop = self
                    .sites
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, s)| (s.count, s.last_visit_ms))
                    .map(|(i, _)| i)
                    .expect("not empty");
                self.sites.remove(drop);
            }
        }
        self.save();
        true
    }

    pub fn remove(&mut self, host: &str) {
        let h = host.to_lowercase();
        self.sites.retain(|s| s.host != h);
        self.save();
    }

    pub fn clear(&mut self) {
        self.sites.clear();
        self.store.clear();
    }

    fn save(&mut self) {
        let rows: Vec<Row> = self
            .sites
            .iter()
            .map(|s| Row {
                host: Some(s.host.clone()),
                title: s.title.clone(),
                url: Some(s.url.clone()),
                count: s.count,
                last_visit: s.last_visit_ms as f64 / 1000.0,
            })
            .collect();
        if let Ok(json) = serde_json::to_string(&rows) {
            self.store.save(&json);
        }
    }
}

/// The key of a site: host without a leading `www.`; None unless http or https.
pub fn key_for(url: &Url) -> Option<String> {
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let h = host_of(url)?;
    let h = h.strip_prefix("www.").unwrap_or(&h).to_owned();
    (!h.is_empty()).then_some(h)
}

/// Origin and path only; None for other schemes or an address with user info.
pub fn clean_url(url: &Url) -> Option<String> {
    let scheme = url.scheme();
    if !matches!(scheme, "http" | "https") || !url.username().is_empty() || url.password().is_some()
    {
        return None;
    }
    let host = host_of(url)?;
    let h = if host.contains(':') {
        format!("[{host}]")
    } else {
        host
    };
    let port = url.port().map(|p| format!(":{p}")).unwrap_or_default();
    let mut p = url.path().to_owned();
    if p.is_empty() || p.len() > MAX_PATH {
        p = "/".to_owned();
    }
    Some(format!("{scheme}://{h}{port}{p}"))
}

pub fn clean_title(t: Option<&str>) -> Option<String> {
    let one = t?.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.is_empty() {
        return None;
    }
    if one.chars().count() > MAX_TITLE {
        Some(format!(
            "{}\u{2026}",
            one.chars().take(MAX_TITLE).collect::<String>()
        ))
    } else {
        Some(one)
    }
}

pub fn is_local(host: &str) -> bool {
    if host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") {
        return true;
    }
    if host.contains(':') || !host.contains('.') {
        return true; // IPv6 literal, dot-less intranet name
    }
    host.split('.')
        .filter(|p| !p.is_empty())
        .all(|p| p.parse::<i64>().is_ok())
}

pub const RECENT_MAX: usize = 8;

/// The last few typed hosts (host names only), optionally kept in `recent-sites.json`.
#[derive(Debug)]
pub struct RecentSites {
    file: Option<PathBuf>,
    items: Vec<String>,
}

impl RecentSites {
    pub fn new(directory: Option<&Path>) -> Self {
        let file = directory.map(|d| d.join("recent-sites.json"));
        let items = file
            .as_ref()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .and_then(|t| serde_json::from_str::<Vec<String>>(&t).ok())
            .unwrap_or_default();
        Self { file, items }
    }

    pub fn items(&self) -> &[String] {
        &self.items
    }

    pub fn add(&mut self, host: &str) {
        let h = host.to_lowercase();
        if h.is_empty() || h.chars().count() >= 254 {
            return;
        }
        self.items.retain(|x| *x != h);
        self.items.insert(0, h);
        self.items.truncate(RECENT_MAX);
        let Some(file) = &self.file else { return };
        if let Some(dir) = file.parent()
            && std::fs::create_dir_all(dir).is_err()
        {
            return;
        }
        let tmp = file.with_extension("json.tmp");
        if let Ok(json) = serde_json::to_string(&self.items)
            && std::fs::write(&tmp, json).is_ok()
        {
            let _ = std::fs::rename(&tmp, file);
        }
    }
}
