//! Downloads are allowed only from the OJ's own origins, into one fixed folder, by a sanitized name. Uploads
//! are not affected (port of `DownloadPolicy.cs`).

use crate::university::UniversityPolicy;
use crate::util::{truncate_utf16, utf16_len};
use rand_core::{OsRng, RngCore};

pub const MAX_BYTES: i64 = 1024 * 1024 * 1024;
pub const MAX_NAME_LENGTH: usize = 120;
pub const FOLDER_NAME: &str = "FairPlay Exam Files";

const RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];
const RISKY_EXTENSIONS: &[&str] = &[
    "exe", "msi", "bat", "cmd", "ps1", "vbs", "js", "jar", "scr", "lnk", "dll", "com", "reg",
    "hta", "cpl", "msix", "appx", "iso",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadVerdict {
    Allow,
    WrongOrigin,
    RiskyType,
    TooLarge,
    UnsafeFolder,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadDecision {
    pub verdict: DownloadVerdict,
    pub file_name: String,
}

impl DownloadDecision {
    pub fn allowed(&self) -> bool {
        self.verdict == DownloadVerdict::Allow
    }
}

fn is_reserved(part: &str) -> bool {
    RESERVED_NAMES.iter().any(|r| r.eq_ignore_ascii_case(part))
}

/// `total_bytes`: the announced size, or a negative number when the server did not announce one (then it is
/// enforced while receiving).
pub fn decide(
    policy: &UniversityPolicy,
    url: Option<&str>,
    suggested_name: Option<&str>,
    total_bytes: i64,
) -> DownloadDecision {
    let name = sanitize_name(suggested_name);
    if !url.is_some_and(|u| policy.allows_download_origin(u)) {
        return DownloadDecision {
            verdict: DownloadVerdict::WrongOrigin,
            file_name: name,
        };
    }
    if total_bytes > MAX_BYTES {
        return DownloadDecision {
            verdict: DownloadVerdict::TooLarge,
            file_name: name,
        };
    }
    DownloadDecision {
        verdict: DownloadVerdict::Allow,
        file_name: name,
    }
}

/// Every dot-separated part after the first counts, so "a.exe.txt" is fine but "a.txt.exe" and "a.exe." are not.
pub fn is_risky(file_name: &str) -> bool {
    let trimmed = file_name.trim_end_matches(['.', ' ']);
    match trimmed.rfind('.') {
        None => false,
        Some(dot) => {
            let ext = &trimmed[dot + 1..];
            RISKY_EXTENSIONS.iter().any(|r| r.eq_ignore_ascii_case(ext))
        }
    }
}

pub fn sanitize_name(raw: Option<&str>) -> String {
    let mut s = raw.unwrap_or("");
    if let Some(cut) = s.rfind(['/', '\\']) {
        s = &s[cut + 1..];
    }
    let replaced: String = s
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let s = replaced
        .trim()
        .trim_end_matches(['.', ' '])
        .trim_start_matches('.')
        .to_owned();
    if s.is_empty() {
        return "download".to_owned();
    }
    let (mut stem, mut ext) = (s.clone(), String::new());
    if let Some(dot) = s.rfind('.')
        && dot > 0
    {
        stem = s[..dot].to_owned();
        ext = s[dot..].to_owned();
    }
    if utf16_len(&ext) > 16 {
        ext = truncate_utf16(&ext, 16);
    }
    let room = MAX_NAME_LENGTH.saturating_sub(utf16_len(&ext));
    if utf16_len(&stem) > room {
        stem = truncate_utf16(&stem, room);
    }
    let mut stem = stem.trim_end_matches(['.', ' ']).to_owned();
    let first_part = stem.split('.').next().unwrap_or("").trim_end_matches(' ');
    if is_reserved(first_part) {
        stem = format!("_{stem}");
    }
    if stem.is_empty() {
        stem = "download".to_owned();
    }
    format!("{stem}{ext}")
}

/// A final file name that is exactly what `sanitize_name` would give: no separator, no ':' (alternate data
/// stream), no reserved device name.
pub fn name_safe(file_name: Option<&str>) -> bool {
    let Some(f) = file_name else {
        return false;
    };
    if f.is_empty() || f.contains(['/', '\\', ':']) || f.chars().any(char::is_control) {
        return false;
    }
    if f != f.trim_end_matches(['.', ' ']) || f.starts_with('.') {
        return false;
    }
    !is_reserved(f.split('.').next().unwrap_or("").trim_end_matches(' '))
        && sanitize_name(Some(f)) == f
}

/// The save folder must be exactly `profile\Downloads\FairPlay Exam Files`, and neither it nor Downloads may
/// be a junction or symlink (`is_reparse_point` is asked only about these two paths). Anything else could
/// send a file to the Startup folder.
pub fn folder_safe(folder: &str, profile: &str, is_reparse_point: &dyn Fn(&str) -> bool) -> bool {
    if folder.trim().is_empty() || profile.trim().is_empty() {
        return false;
    }
    let root = profile.replace('/', "\\");
    let root = root.trim_end_matches('\\');
    let downloads = format!("{root}\\Downloads");
    let expected = format!("{downloads}\\{FOLDER_NAME}");
    if !folder
        .replace('/', "\\")
        .trim_end_matches('\\')
        .eq_ignore_ascii_case(&expected)
    {
        return false;
    }
    ![&downloads, &expected].iter().any(|d| is_reparse_point(d))
}

/// First name not taken: "a.pdf", "a (1).pdf", "a (2).pdf"... The caller still creates the file with
/// create-new, so nothing is overwritten.
pub fn unique_name(file_name: &str, exists: &dyn Fn(&str) -> bool) -> String {
    if !exists(file_name) {
        return file_name.to_owned();
    }
    let dot = file_name.rfind('.').filter(|d| *d > 0);
    let (stem, ext) = match dot {
        Some(d) => (&file_name[..d], &file_name[d..]),
        None => (file_name, ""),
    };
    for n in 1..10000 {
        let candidate = format!("{stem} ({n}){ext}");
        if !exists(&candidate) {
            return candidate;
        }
    }
    let mut random = [0u8; 16];
    OsRng.fill_bytes(&mut random);
    let tag: String = random.iter().map(|b| format!("{b:02x}")).collect();
    format!("{stem} ({tag}){ext}")
}

pub fn notice(verdict: DownloadVerdict) -> &'static str {
    match verdict {
        DownloadVerdict::WrongOrigin => "Downloads are only allowed from the exam site.",
        DownloadVerdict::RiskyType => "This file type is not allowed to download.",
        DownloadVerdict::TooLarge => "This file is too large to download (limit 1 GB).",
        DownloadVerdict::UnsafeFolder => {
            "Could not save the file: the exam files folder is not a plain folder."
        }
        DownloadVerdict::Allow => "",
    }
}
