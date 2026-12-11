use crate::process_consent::AppAction;
use crate::process_trust::{Identity, Trust};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_ALLOWED_NAMES: usize = 50;
pub const MAX_NAME_LENGTH: usize = 64;
pub const POLITE_CLOSE_GRACE_MS: u64 = 3_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    None,
    RemoteControl,
    ScreenCapture,
    Ai,
    Launcher,
    Messaging,
    Vm,
    Ime,
}

pub fn normalize(value: &str) -> String {
    let value = value.trim().to_lowercase();
    value.strip_suffix(".exe").unwrap_or(&value).into()
}

pub fn matches_any(name: &str, entries: &[&str]) -> bool {
    entries.contains(&normalize(name).as_str())
}

pub fn is_third_party_ime(name: &str) -> bool {
    let name = normalize(name);
    THIRD_PARTY_IME.contains(&name.as_str())
        || IME_PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

/// Is this name on a keep list at all? The name is only a candidate: for system, WebView2 and FairPlay
/// names [`is_kept_as`] additionally asks for the matching verified identity.
pub fn is_kept(name: &str, extra_keep: &[&str]) -> bool {
    let name = normalize(name);
    [SYSTEM_KEEP, ACCESSIBILITY_KEEP, VPN_KEEP, extra_keep]
        .iter()
        .any(|entries| entries.contains(&name.as_str()))
}

/// The identity a keep-listed name has to prove before it is kept. `None`: the name alone is enough
/// (VPN clients, third-party accessibility tools, the explicit extra list).
pub fn required_trust(name: &str) -> Option<Trust> {
    let name = normalize(name);
    if FAIRPLAY_NAMES.contains(&name.as_str()) {
        Some(Trust::FairPlay)
    } else if name == WEBVIEW2_NAME {
        Some(Trust::WebView2)
    } else if SYSTEM_KEEP.contains(&name.as_str())
        || MICROSOFT_ACCESSIBILITY.contains(&name.as_str())
    {
        Some(Trust::MicrosoftSystem)
    } else {
        None
    }
}

/// [`is_kept`] with identity: a system-name keep is granted only to a Microsoft-signed image in a system
/// folder, `msedgewebview2` only to the WebView2 runtime started by us, FairPlay's names only to FairPlay
/// itself. Anything unverified is not kept by name (it is treated like any other application).
pub fn is_kept_as(name: &str, extra_keep: &[&str], trust: Trust) -> bool {
    if !is_kept(name, extra_keep) {
        return false;
    }
    let name = normalize(name);
    if extra_keep.contains(&name.as_str()) {
        return true;
    }
    match required_trust(&name) {
        None => true,
        Some(Trust::MicrosoftSystem) => trust == Trust::MicrosoftSystem,
        Some(required) => trust == required,
    }
}

pub fn match_kind(name: &str) -> Kind {
    let name = normalize(name);
    for (entries, kind) in [
        (REMOTE_CONTROL, Kind::RemoteControl),
        (SCREEN_CAPTURE, Kind::ScreenCapture),
        (MEETING_SHARE, Kind::ScreenCapture),
        (AI_ASSISTANTS, Kind::Ai),
        (LAUNCHERS, Kind::Launcher),
        (MESSAGING, Kind::Messaging),
        (VIRTUAL_MACHINES, Kind::Vm),
    ] {
        if entries.contains(&name.as_str()) {
            return kind;
        }
    }
    if is_third_party_ime(&name) {
        Kind::Ime
    } else {
        Kind::None
    }
}

pub fn is_denied(name: &str) -> bool {
    !is_kept(name, &[]) && !matches!(match_kind(name), Kind::None | Kind::Ime)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AllowedApps(BTreeSet<String>);

impl AllowedApps {
    pub fn parse(json: &str) -> Self {
        if json.len() > 65_536 {
            return Self::default();
        }
        serde_json::from_str::<Value>(json)
            .map(|value| Self::from_value(&value))
            .unwrap_or_default()
    }

    pub fn from_value(value: &Value) -> Self {
        let mut names = BTreeSet::new();
        if let Some(items) = value.as_array() {
            for item in items.iter().take(200) {
                let Some(raw) = item.as_str() else {
                    continue;
                };
                if raw.encode_utf16().count() > MAX_NAME_LENGTH + 8 {
                    continue;
                }
                let name = normalize(raw);
                if name.is_empty()
                    || name.len() > MAX_NAME_LENGTH
                    || name.trim() != name
                    || !name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b' '))
                    || is_denied(&name)
                    || NEVER_ALLOWED.contains(&name.as_str())
                {
                    continue;
                }
                names.insert(name);
                if names.len() == MAX_ALLOWED_NAMES {
                    break;
                }
            }
        }
        Self(names)
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(String::as_str)
    }

    pub fn contains(&self, normalized_name: &str) -> bool {
        self.0.contains(normalized_name)
    }
}

pub fn is_teacher_allowed(name: &str, original: Option<&str>, teacher: &AllowedApps) -> bool {
    let name = normalize(name);
    let original = original.map(normalize);
    if is_denied(&name)
        || NEVER_ALLOWED.contains(&name.as_str())
        || original
            .as_deref()
            .is_some_and(|original| is_denied(original) || NEVER_ALLOWED.contains(&original))
    {
        return false;
    }
    teacher.contains(&name)
        || original
            .as_deref()
            .is_some_and(|original| teacher.contains(original))
}

#[derive(Clone, Debug, Default)]
pub struct DevelopmentKeeps(BTreeSet<String>);

impl DevelopmentKeeps {
    pub fn from_explicit_extra(extra: &str) -> Self {
        let mut names: BTreeSet<String> = DEV_KEEP.iter().map(|name| (*name).into()).collect();
        for name in extra
            .split(',')
            .filter(|raw| !raw.trim().is_empty())
            .map(normalize)
            .filter(|name| !name.is_empty() && name.encode_utf16().count() <= 64)
            .take(20)
        {
            names.insert(name);
        }
        Self(names)
    }
}

pub fn decide(
    name: &str,
    original: Option<&str>,
    has_window: bool,
    teacher: &AllowedApps,
    extra_keep: &[&str],
    development: Option<&DevelopmentKeeps>,
    identity: Identity,
) -> AppAction {
    let name = normalize(name);
    let original = original
        .filter(|name| !name.trim().is_empty())
        .map(normalize);
    if name.is_empty() {
        return AppAction::Keep;
    }
    let denied_original = original
        .as_ref()
        .is_some_and(|original| original != &name && is_denied(original));
    if !denied_original
        && (is_kept_as(&name, extra_keep, identity.trust)
            || development.is_some_and(|dev| dev.0.contains(&name)))
    {
        return AppAction::Keep;
    }
    if denied_original || is_denied(&name) {
        return AppAction::Kill;
    }
    if is_teacher_allowed(&name, original.as_deref(), teacher) {
        return AppAction::Keep;
    }
    if !has_window {
        // A background process that appeared after the lock began and is neither a verified system or
        // FairPlay process nor an explicitly kept helper is an app in the way (never killed: the
        // polite policy only asks).
        if identity.newcomer && !identity.trust.is_verified() {
            return AppAction::Close;
        }
        return AppAction::Keep;
    }
    AppAction::Close
}

#[derive(Debug, Default)]
pub struct TeacherAllowedApps {
    current: AllowedApps,
}

impl TeacherAllowedApps {
    pub fn current(&self) -> &AllowedApps {
        &self.current
    }

    pub fn update(&mut self, names: AllowedApps, locked: bool) -> bool {
        if locked && !self.current.0.is_empty() {
            return false;
        }
        self.current = names;
        true
    }

    pub fn clear(&mut self) {
        self.current = AllowedApps::default();
    }
}

pub fn friendly_name(process: &str, description: Option<&str>, product: Option<&str>) -> String {
    for text in [description, product].into_iter().flatten() {
        let text = text.trim();
        if !text.is_empty() {
            let mut units = 0;
            return text
                .chars()
                .take_while(|ch| {
                    units += ch.len_utf16();
                    units <= 80
                })
                .collect();
        }
    }
    process.trim().into()
}

pub fn apps_to_close<'a>(apps: impl IntoIterator<Item = (&'a str, AppAction)>) -> Vec<String> {
    let mut names = BTreeMap::new();
    for (name, action) in apps {
        let name = name.trim();
        if action == AppAction::Close && !name.is_empty() {
            names
                .entry(name.to_lowercase())
                .or_insert_with(|| name.to_owned());
        }
    }
    names.into_values().collect()
}

pub const FRAME_CLASS: &str = "ApplicationFrameWindow";
pub const CORE_WINDOW_CLASS: &str = "Windows.UI.Core.CoreWindow";

pub fn window_owner_pids(
    top_pid: u32,
    top_class: &str,
    children: &[(u32, String)],
) -> BTreeSet<u32> {
    let mut pids = BTreeSet::new();
    if top_pid != 0 {
        pids.insert(top_pid);
    }
    if top_class == FRAME_CLASS {
        pids.extend(
            children
                .iter()
                .filter(|(pid, class)| *pid != 0 && class == CORE_WINDOW_CLASS)
                .map(|(pid, _)| *pid),
        );
    }
    pids
}

pub const REMOTE_CONTROL: &[&str] = &[
    "teamviewer",
    "anydesk",
    "rustdesk",
    "parsec",
    "todesk",
    "sunlogin",
    "sunloginclient",
    "oray",
    "aweray",
    "awedesktop",
    "tigervnc",
    "ultravnc",
    "realvnc",
    "vncviewer",
    "winvnc",
    "tvnserver",
    "mstsc",
    "splashtop",
    "nomachine",
    "quickassist",
    "dwservice",
    "gotomypc",
    "logmein",
    "remoting_host",
];

pub const SCREEN_CAPTURE: &[&str] = &[
    "obs64",
    "obs32",
    "obs",
    "bdcam",
    "camtasia",
    "snagit",
    "snagiteditor",
    "sharex",
    "flashback",
    "fraps",
    "xsplit",
    "screenrec",
    "apowersoft",
    "snippingtool",
    "screenclippinghost",
    "screensketch",
];

pub const MEETING_SHARE: &[&str] = &["zoom", "teams", "ms-teams", "wemeetapp"];

pub const AI_ASSISTANTS: &[&str] = &[
    "chatgpt",
    "claude",
    "copilot",
    "cluely",
    "perplexity",
    "gemini",
    "doubao",
    "kimi",
    "deepseek",
    "tongyi",
    "yuanbao",
    "quark",
    "wenxiaobai",
    "monica",
    "glarity",
];

pub const LAUNCHERS: &[&str] = &[
    "raycast",
    "alfred",
    "flowlauncher",
    "powertoys",
    "listary",
    "wox",
    "utools",
];

pub const MESSAGING: &[&str] = &[
    "wechat",
    "weixin",
    "qq",
    "dingtalk",
    "feishu",
    "telegram",
    "whatsapp",
    "slack",
    "discord",
    "kakaotalk",
];

pub const VIRTUAL_MACHINES: &[&str] = &[
    "vmware",
    "vmtoolsd",
    "vmwaretray",
    "virtualbox",
    "vboxservice",
    "vboxtray",
    "prl_cc",
    "prl_tools",
    "bluestacks",
    "hd-player",
    "ldplayer",
    "noxvmhandle",
    "noxplayer",
];

pub const VPN_KEEP: &[&str] = &[
    "vpnui",
    "vpnagent",
    "csc_ui",
    "anyconnect",
    "pangps",
    "pangpa",
    "globalprotect",
    "openvpn",
    "openvpnconnect",
    "wireguard",
    "forticlient",
    "fortitray",
];

pub const ACCESSIBILITY_KEEP: &[&str] = &[
    "osk",
    "magnify",
    "narrator",
    "jfw",
    "jaws",
    "zoomtext",
    "fusion",
    "natspeak",
    "dragonbar",
    "livecaptions",
    "voiceaccess",
    "tabtip",
    "tiptsf",
    "nvda",
];

pub const THIRD_PARTY_IME: &[&str] = &[
    "sogou",
    "sgtool",
    "sogouimebroker",
    "sogoucloud",
    "pinyinup",
    "baidu",
    "baiduime",
    "bdime",
    "qqpinyin",
    "qqpy",
    "iflytek",
    "xunfei",
    "ifly",
    "googlepinyin",
    "wubi",
];

pub const IME_PREFIXES: &[&str] = &["sogou", "baidu", "qqpinyin", "iflytek"];

/// Names a FairPlay executable at its exact install path may carry.
pub const FAIRPLAY_NAMES: &[&str] = &[
    "fairplay.shell",
    "fairplay.watchdog",
    "fairplay-shell-development",
    "fairplay-watchdog-development",
];

pub const WEBVIEW2_NAME: &str = "msedgewebview2";

/// The Microsoft tools of [`ACCESSIBILITY_KEEP`] (the rest are third-party screen readers).
pub const MICROSOFT_ACCESSIBILITY: &[&str] = &[
    "osk",
    "magnify",
    "narrator",
    "livecaptions",
    "voiceaccess",
    "tabtip",
    "tiptsf",
];

pub const SYSTEM_KEEP: &[&str] = &[
    "explorer",
    "dwm",
    "csrss",
    "winlogon",
    "services",
    "lsass",
    "svchost",
    "wininit",
    "fontdrvhost",
    "sihost",
    "taskhostw",
    "ctfmon",
    "smss",
    "system",
    "registry",
    "searchhost",
    "startmenuexperiencehost",
    "shellexperiencehost",
    "textinputhost",
    "runtimebroker",
    "applicationframehost",
    "dllhost",
    "conhost",
    "securityhealthservice",
    "securityhealthsystray",
    "vmmem",
    "vmmemwsl",
    "vmcompute",
    "searchapp",
    "searchui",
    "lockapp",
    "fairplay.shell",
    "fairplay.watchdog",
    "msedgewebview2",
    "fairplay-shell-development",
    "fairplay-watchdog-development",
];

pub const DEV_KEEP: &[&str] = &[
    "windowsterminal",
    "openconsole",
    "wt",
    "powershell",
    "pwsh",
    "cmd",
    "code",
    "chrome",
    "msedge",
    "firefox",
];

pub const NEVER_ALLOWED: &[&str] = &[
    "cmd",
    "powershell",
    "pwsh",
    "windowsterminal",
    "openconsole",
    "wt",
    "bash",
    "wsl",
    "mintty",
    "chrome",
    "msedge",
    "firefox",
    "brave",
    "opera",
    "vivaldi",
    "iexplore",
    "arc",
    "chromium",
    "taskmgr",
    "regedit",
    "mmc",
    "procexp",
    "procexp64",
];
