//! Process identity instead of process names (hardening of 2026-12-11, `docs/hardening-1211.md`).
//!
//! A file name proves nothing: any program can be called `svchost.exe`. A process counts as a system,
//! WebView2 or FairPlay process only through evidence the operating system layer collected about its
//! image (where the file really is, whether it carries a Microsoft Authenticode signature) and through
//! its place in the process tree (parent pid AND creation time, so a reused pid never inherits trust).
//! Everything here is pure: the Windows side only fills in [`Evidence`].
//!
//! Unknown or unverifiable is [`Trust::Unverified`]. That never means "kill": the policy treats such a
//! process like any other application (polite close, hide).

use std::collections::BTreeMap;

/// Where a process image lives, decided from its path alone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImageClass {
    /// Anywhere else, or a path that could not be read or trusted.
    #[default]
    Other,
    /// Under `%SystemRoot%\System32`, `SysWOW64`, `SystemApps`, `WinSxS`, directly in `%SystemRoot%`
    /// (explorer.exe) or the Microsoft shared `ink` folder (the touch keyboard).
    System,
    /// Inside a WebView2 runtime folder.
    WebView2Runtime,
    /// Exactly one of FairPlay's own executables.
    FairPlayInstall,
}

/// What the Windows layer found out about one process image.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Evidence {
    pub class: ImageClass,
    /// The file passed Authenticode (embedded or catalog) with a Microsoft signer. Only ever looked at
    /// for [`ImageClass::System`] and [`ImageClass::WebView2Runtime`].
    pub microsoft_signed: bool,
}

/// The identity a policy decision may rely on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Trust {
    #[default]
    Unverified,
    /// Microsoft-signed image in a system folder (any file name).
    MicrosoftSystem,
    /// FairPlay itself, or a FairPlay executable at its exact install path started by us.
    FairPlay,
    /// A WebView2 runtime process whose parent chain leads to FairPlay.
    WebView2,
    /// Any other descendant of FairPlay (creation-time checked).
    FairPlayChild,
}

impl Trust {
    pub fn is_verified(self) -> bool {
        self != Self::Unverified
    }

    /// Part of FairPlay's own process tree (its windows are never hidden).
    pub fn is_ours(self) -> bool {
        matches!(self, Self::FairPlay | Self::WebView2 | Self::FairPlayChild)
    }
}

/// What a process decision knows about the process beyond its names.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Identity {
    pub trust: Trust,
    /// A windowless process of the user's session that was not running when the lock began.
    pub newcomer: bool,
}

/// One process as the tree resolution sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TreeNode {
    pub pid: u32,
    pub parent_pid: u32,
    /// UTC ticks of the creation time; 0 when unreadable (such a process is never trusted through the tree).
    pub start_ticks: u64,
    pub evidence: Evidence,
}

/// Trust of every process. `me` is FairPlay's own pid.
pub fn resolve(nodes: &[TreeNode], me: u32) -> BTreeMap<u32, Trust> {
    let mut trust: BTreeMap<u32, Trust> = BTreeMap::new();
    for node in nodes {
        if node.evidence.class == ImageClass::System && node.evidence.microsoft_signed {
            trust.insert(node.pid, Trust::MicrosoftSystem);
        }
    }
    if let Some(node) = nodes.iter().find(|node| node.pid == me) {
        trust.insert(node.pid, Trust::FairPlay);
    }
    let by_pid: BTreeMap<u32, &TreeNode> = nodes.iter().map(|node| (node.pid, node)).collect();
    // Children can be listed before their parents: repeat until nothing changes (bounded by the depth).
    for _ in 0..nodes.len().min(64) {
        let mut grew = false;
        for node in nodes {
            if node.pid == me || node.parent_pid == node.pid {
                continue;
            }
            let Some(parent) = by_pid.get(&node.parent_pid) else {
                continue;
            };
            // The parent pid must belong to the process that really created this one: a reused pid
            // starts later than its supposed child.
            if parent.start_ticks == 0
                || node.start_ticks == 0
                || parent.start_ticks > node.start_ticks
            {
                continue;
            }
            let parent_trust = trust.get(&parent.pid).copied().unwrap_or_default();
            let class = node.evidence.class;
            let signed = node.evidence.microsoft_signed;
            let earned = match parent_trust {
                Trust::FairPlay | Trust::FairPlayChild | Trust::WebView2
                    if class == ImageClass::WebView2Runtime
                        && signed
                        && matches!(parent_trust, Trust::FairPlay | Trust::WebView2) =>
                {
                    Some(Trust::WebView2)
                }
                Trust::FairPlay | Trust::FairPlayChild if class == ImageClass::FairPlayInstall => {
                    Some(Trust::FairPlay)
                }
                Trust::FairPlay | Trust::FairPlayChild => Some(Trust::FairPlayChild),
                _ => None,
            };
            let Some(earned) = earned else { continue };
            let current = trust.get(&node.pid).copied().unwrap_or_default();
            if rank(earned) > rank(current) {
                trust.insert(node.pid, earned);
                grew = true;
            }
        }
        if !grew {
            break;
        }
    }
    trust
}

fn rank(trust: Trust) -> u8 {
    match trust {
        Trust::Unverified => 0,
        Trust::FairPlayChild => 1,
        Trust::MicrosoftSystem => 2,
        Trust::WebView2 => 3,
        Trust::FairPlay => 4,
    }
}

/// The trusted locations on this PC, resolved by the Windows layer (real Windows directory, known
/// folders; never environment variables).
#[derive(Clone, Debug, Default)]
pub struct Roots {
    windir: String,
    system_extra: Vec<String>,
    webview2: Vec<String>,
    own_files: Vec<String>,
}

impl Roots {
    /// `windir` is `C:\Windows`; `system_extra` further admin-only folders whose Microsoft-signed files
    /// count as system files; `webview2` the runtime folders; `own_files` the exact FairPlay executables.
    pub fn new(
        windir: &str,
        system_extra: &[String],
        webview2: &[String],
        own_files: &[String],
    ) -> Option<Self> {
        let windir = normalize_path(windir)?;
        let keep = |paths: &[String]| paths.iter().filter_map(|p| normalize_path(p)).collect();
        Some(Self {
            windir,
            system_extra: keep(system_extra),
            webview2: keep(webview2),
            own_files: keep(own_files),
        })
    }

    pub fn classify(&self, image_path: &str) -> ImageClass {
        let Some(path) = normalize_path(image_path) else {
            return ImageClass::Other;
        };
        if self.own_files.contains(&path) {
            return ImageClass::FairPlayInstall;
        }
        if self.webview2.iter().any(|root| under(root, &path)) {
            return ImageClass::WebView2Runtime;
        }
        for folder in ["system32", "syswow64", "systemapps", "winsxs"] {
            if under(&format!("{}\\{folder}", self.windir), &path) {
                return ImageClass::System;
            }
        }
        // Files directly in the Windows folder (explorer.exe), never its sub-folders (Temp ...).
        if path
            .strip_prefix(&self.windir)
            .and_then(|rest| rest.strip_prefix('\\'))
            .is_some_and(|name| name.ends_with(".exe") && !name.contains('\\'))
        {
            return ImageClass::System;
        }
        if self.system_extra.iter().any(|root| under(root, &path)) {
            return ImageClass::System;
        }
        ImageClass::Other
    }
}

fn under(root: &str, path: &str) -> bool {
    path.strip_prefix(root)
        .and_then(|rest| rest.strip_prefix('\\'))
        .is_some_and(|rest| !rest.is_empty())
}

/// A plain `X:\dir\file` path in lower case, or `None` for anything that could be a trick: UNC,
/// `\\?\` and device paths, forward slashes, `.` and `..`, empty components, trailing dots or spaces,
/// stream names, wildcards and 8.3 short names (`PROGRA~1`).
pub fn normalize_path(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    if bytes.len() < 4
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || bytes[2] != b'\\'
        || path
            .chars()
            .any(|c| c.is_control() || "/*?\"<>|".contains(c))
    {
        return None;
    }
    let rest = &path[3..];
    for part in rest.split('\\') {
        if part.is_empty()
            || part == "."
            || part == ".."
            || part.ends_with('.')
            || part.ends_with(' ')
            || part.contains(':')
            || has_short_name_marker(part)
        {
            return None;
        }
    }
    Some(path.to_lowercase())
}

fn has_short_name_marker(part: &str) -> bool {
    let bytes = part.as_bytes();
    bytes
        .windows(2)
        .any(|pair| pair[0] == b'~' && pair[1].is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roots() -> Roots {
        Roots::new(
            "C:\\Windows",
            &["C:\\Program Files\\Common Files\\Microsoft Shared\\ink".into()],
            &["C:\\Program Files (x86)\\Microsoft\\EdgeWebView\\Application".into()],
            &["C:\\Users\\s\\AppData\\Local\\FairPlay.Exam\\current\\FairPlay.Shell.exe".into()],
        )
        .unwrap()
    }

    #[test]
    fn system_folders_count_case_insensitively_and_only_exactly() {
        let roots = roots();
        for path in [
            "C:\\Windows\\System32\\svchost.exe",
            "c:\\WINDOWS\\system32\\SVCHOST.EXE",
            "C:\\Windows\\SysWOW64\\ctfmon.exe",
            "C:\\Windows\\SystemApps\\Microsoft.Windows.Search_cw5n1h2txyewy\\SearchApp.exe",
            "C:\\Windows\\WinSxS\\amd64_x\\TiWorker.exe",
            "C:\\Windows\\explorer.exe",
            "C:\\Program Files\\Common Files\\Microsoft Shared\\ink\\TabTip.exe",
        ] {
            assert_eq!(roots.classify(path), ImageClass::System, "{path}");
        }
        for path in [
            "C:\\Windows\\System32",
            "C:\\Windows\\System32\\",
            "C:\\Windows\\System32x\\svchost.exe",
            "C:\\Windows\\Temp\\svchost.exe",
            "C:\\Windows\\Tasks\\x\\svchost.exe",
            "C:\\Users\\s\\Windows\\System32\\svchost.exe",
            "C:\\Windows\\System32\\..\\Temp\\svchost.exe",
            "C:\\Windows\\System32\\.\\svchost.exe",
            "C:\\Windows\\\\System32\\svchost.exe",
            "C:\\Windows\\System32\\svchost.exe.",
            "C:\\Windows\\System32 \\svchost.exe",
            "C:\\Windows\\System32\\svchost.exe:stream",
            "C:/Windows/System32/svchost.exe",
            "\\\\?\\C:\\Windows\\System32\\svchost.exe",
            "\\\\server\\share\\Windows\\System32\\svchost.exe",
            "\\\\.\\C:\\Windows\\System32\\svchost.exe",
            "\\Device\\HarddiskVolume3\\Windows\\System32\\svchost.exe",
            "C:\\WINDOW~1\\System32\\svchost.exe",
            "C:\\Windows\\SYSTEM~1\\svchost.exe",
            "C:\\Windows\\System32\\svch*st.exe",
            "svchost.exe",
            "",
        ] {
            assert_eq!(roots.classify(path), ImageClass::Other, "{path}");
        }
    }

    #[test]
    fn webview2_and_own_files_need_their_exact_places() {
        let roots = roots();
        assert_eq!(
            roots.classify(
                "C:\\Program Files (x86)\\Microsoft\\EdgeWebView\\Application\\130.0\\msedgewebview2.exe"
            ),
            ImageClass::WebView2Runtime
        );
        assert_eq!(
            roots.classify("C:\\Users\\s\\Downloads\\EdgeWebView\\Application\\msedgewebview2.exe"),
            ImageClass::Other
        );
        assert_eq!(
            roots.classify(
                "c:\\users\\s\\appdata\\local\\fairplay.exam\\current\\fairplay.shell.exe"
            ),
            ImageClass::FairPlayInstall
        );
        assert_eq!(
            roots.classify("C:\\Users\\s\\AppData\\Local\\FairPlay.Exam\\current\\Other.exe"),
            ImageClass::Other
        );
        assert_eq!(
            roots.classify("C:\\Users\\s\\Desktop\\FairPlay.Shell.exe"),
            ImageClass::Other
        );
        assert!(Roots::new("not a path", &[], &[], &[]).is_none());
    }

    fn node(pid: u32, parent: u32, start: u64, class: ImageClass, signed: bool) -> TreeNode {
        TreeNode {
            pid,
            parent_pid: parent,
            start_ticks: start,
            evidence: Evidence {
                class,
                microsoft_signed: signed,
            },
        }
    }

    #[test]
    fn microsoft_trust_needs_a_system_path_and_a_microsoft_signature() {
        let nodes = [
            node(10, 1, 100, ImageClass::System, true),
            node(11, 1, 100, ImageClass::System, false),
            node(12, 1, 100, ImageClass::Other, true),
            node(13, 1, 100, ImageClass::WebView2Runtime, true),
        ];
        let trust = resolve(&nodes, 999);
        assert_eq!(trust.get(&10), Some(&Trust::MicrosoftSystem));
        assert_eq!(trust.get(&11), None);
        assert_eq!(trust.get(&12), None);
        // A runtime image whose parent is not FairPlay is not trusted.
        assert_eq!(trust.get(&13), None);
    }

    #[test]
    fn tree_trust_follows_parent_pid_and_creation_time() {
        let nodes = [
            node(50, 4, 1_000, ImageClass::Other, false), // me
            node(51, 50, 2_000, ImageClass::WebView2Runtime, true),
            node(52, 51, 3_000, ImageClass::WebView2Runtime, true),
            node(53, 52, 4_000, ImageClass::Other, false), // started by a webview2 process: not trusted
            node(54, 50, 2_500, ImageClass::FairPlayInstall, false),
            node(55, 50, 2_600, ImageClass::Other, false),
            node(56, 55, 2_700, ImageClass::FairPlayInstall, false),
            // reused parent pid: the "parent" 60 started AFTER its child 61
            node(60, 4, 9_000, ImageClass::Other, false),
            node(61, 60, 5_000, ImageClass::Other, false),
            // child listed before its parent, and a child with an unreadable creation time
            node(71, 70, 7_000, ImageClass::WebView2Runtime, true),
            node(70, 50, 6_000, ImageClass::WebView2Runtime, true),
            node(72, 50, 0, ImageClass::Other, false),
            // an unsigned look-alike runtime image
            node(73, 50, 8_000, ImageClass::WebView2Runtime, false),
        ];
        let trust = resolve(&nodes, 50);
        assert_eq!(trust[&50], Trust::FairPlay);
        assert_eq!(trust[&51], Trust::WebView2);
        assert_eq!(trust[&52], Trust::WebView2);
        assert_eq!(trust.get(&53), None);
        assert_eq!(trust[&54], Trust::FairPlay);
        assert_eq!(trust[&55], Trust::FairPlayChild);
        assert_eq!(trust[&56], Trust::FairPlay);
        assert_eq!(trust.get(&60), None);
        assert_eq!(trust.get(&61), None);
        assert_eq!(trust[&70], Trust::WebView2);
        assert_eq!(trust[&71], Trust::WebView2);
        assert_eq!(trust.get(&72), None);
        assert_eq!(trust[&73], Trust::FairPlayChild);
    }

    #[test]
    fn an_own_looking_file_that_nobody_of_ours_started_is_not_trusted() {
        let nodes = [
            node(50, 4, 1_000, ImageClass::Other, false),
            node(80, 4, 2_000, ImageClass::FairPlayInstall, false),
        ];
        assert_eq!(resolve(&nodes, 50).get(&80), None);
        assert!(Trust::MicrosoftSystem.is_verified() && !Trust::MicrosoftSystem.is_ours());
        assert!(Trust::WebView2.is_ours() && !Trust::Unverified.is_verified());
    }
}
