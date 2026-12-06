//! Page-load classification and small display helpers (LoadOutcome.cs).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavError {
    None,
    Canceled,
    Network,
    Tls,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadResult {
    Loaded,
    Ignore,
    NetworkFailure,
    TlsFailure,
}

/// A server that answered with any HTTP status is a loaded page whatever the status. A TLS failure
/// means the host answered at TCP level, so it is never a "connect the VPN" problem.
pub fn classify(is_success: bool, http_status: i32, error: NavError) -> LoadResult {
    if http_status > 0 || is_success {
        return LoadResult::Loaded;
    }
    match error {
        NavError::Network => LoadResult::NetworkFailure,
        NavError::Tls => LoadResult::TlsFailure,
        _ => LoadResult::Ignore,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnswerSource {
    MainFrameNavigation,
    MainFrameResponse,
    NativeApi,
    SubResource,
    SecondaryTab,
}

/// Only an answer of the main page ends a "cannot load" state.
pub fn clears(source: AnswerSource) -> bool {
    matches!(
        source,
        AnswerSource::MainFrameNavigation | AnswerSource::MainFrameResponse
    )
}

/// Every answer, from anywhere, proves the host reachable for the VPN prompt.
pub fn proves_reachable(_source: AnswerSource) -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterInfo {
    pub name: String,
    pub description: String,
    pub up: bool,
    pub has_address: bool,
}

impl AdapterInfo {
    pub fn new(name: &str, description: &str, up: bool, has_address: bool) -> Self {
        Self {
            name: name.to_owned(),
            description: description.to_owned(),
            up,
            has_address,
        }
    }
}

const BRAND: [&str; 3] = ["cisco", "anyconnect", "secure client"];
const VIRTUAL: [&str; 7] = [
    "virtual",
    "miniport",
    "vpn",
    "secure mobility",
    "tunnel",
    "anyconnect",
    "secure client",
];

fn has(text: &str, words: &[&str]) -> bool {
    let lower = text.to_lowercase();
    words.iter().any(|w| lower.contains(w))
}

/// The university VPN counts as connected when a Cisco virtual adapter is up and has an address.
pub fn vpn_connected(adapters: &[AdapterInfo]) -> bool {
    adapters.iter().any(|a| {
        let text = format!("{} {}", a.name, a.description);
        a.up && a.has_address && has(&text, &BRAND) && has(&text, &VIRTUAL)
    })
}

pub const TAB_TITLE_MAX: usize = 28;

pub fn tab_title(document_title: Option<&str>, host: Option<&str>, first: bool) -> String {
    let t = document_title.unwrap_or("").trim();
    if !t.is_empty() {
        return t.chars().take(TAB_TITLE_MAX).collect();
    }
    if let Some(h) = host.filter(|h| !h.is_empty()) {
        return h.to_owned();
    }
    if first { "University" } else { "New tab" }.to_owned()
}
