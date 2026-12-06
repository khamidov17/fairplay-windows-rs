//! Safe extraction of a Velopack `.nupkg` (a zip: `lib/app/...` plus a `.nuspec`) or of the setup payload.
//! Every entry name is validated before a byte is written; sizes are enforced on the bytes actually read, not on
//! what the zip header claims.

use crate::error::{Result, UpdateError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::path::{Component, Path, PathBuf};

pub const MAX_ENTRIES: usize = 4000;
pub const MAX_FILE_BYTES: u64 = 96 * 1024 * 1024;
pub const MAX_UNPACKED_BYTES: u64 = 192 * 1024 * 1024;
const MAX_NUSPEC_BYTES: u64 = 64 * 1024;

/// Where the application files sit inside the archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Velopack: `lib/app/` (newer) or `lib/net45/` (older), and a root `*.nuspec`.
    Nupkg,
    /// The setup payload: `app/`.
    Payload,
}

impl Source {
    fn prefixes(self) -> &'static [&'static str] {
        match self {
            Self::Nupkg => &["lib/app/", "lib/net45/"],
            Self::Payload => &["app/"],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub path: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub version: String,
    pub files: Vec<FileEntry>,
}

pub struct Expected<'a> {
    pub version: &'a str,
    pub main_exe: &'a str,
}

const RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Validate one relative path from an archive. Returns the normalised `/`-separated path.
pub fn clean_relative_path(name: &str) -> Option<String> {
    if name.is_empty()
        || name.len() > 400
        || name.contains(['\\', ':', '\0'])
        || name.starts_with('/')
    {
        return None;
    }
    if name
        .chars()
        .any(|c| c.is_control() || matches!(c, '<' | '>' | '"' | '|' | '?' | '*'))
    {
        return None;
    }
    let trimmed = name.strip_suffix('/').unwrap_or(name);
    let mut out = Vec::new();
    for part in trimmed.split('/') {
        if part.is_empty()
            || part == "."
            || part == ".."
            || part.ends_with('.')
            || part.ends_with(' ')
        {
            return None;
        }
        let stem = part.split('.').next().unwrap_or("").to_ascii_uppercase();
        if RESERVED.contains(&stem.as_str()) {
            return None;
        }
        out.push(part);
    }
    Some(out.join("/"))
}

fn nuspec_field(text: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let start = text.find(&open)? + open.len();
    let end = text[start..].find(&format!("</{tag}>"))? + start;
    Some(text[start..end].trim().to_owned())
}

fn is_symlink(mode: Option<u32>) -> bool {
    mode.is_some_and(|m| m & 0o170000 == 0o120000)
}

/// Extract the application files of `archive` into the empty directory `dest`.
/// Refuses: unsafe names, duplicates (case-insensitive), symlinks, encrypted entries, too many / too big entries,
/// a nuspec whose id/version is not the expected one, a missing main exe.
pub fn extract<R: Read + Seek>(
    archive: R,
    source: Source,
    expected: &Expected<'_>,
    dest: &Path,
) -> Result<Manifest> {
    let mut zip =
        zip::ZipArchive::new(archive).map_err(|_| UpdateError::BadPackage("not a zip"))?;
    if zip.len() > MAX_ENTRIES {
        return Err(UpdateError::BadPackage("too many entries"));
    }
    crate::apply::directory_present(dest)?;
    fs::create_dir_all(dest)?;
    crate::apply::directory_present(dest)?;
    if fs::read_dir(dest)?.next().is_some() {
        return Err(UpdateError::BadPackage("destination is not empty"));
    }
    let mut files = Vec::new();
    let mut seen = HashSet::new();
    let mut total: u64 = 0;
    let mut nuspec: Option<String> = None;
    let mut prefix_used: Option<&'static str> = None;
    for index in 0..zip.len() {
        let mut entry = zip
            .by_index(index)
            .map_err(|_| UpdateError::BadPackage("unreadable entry"))?;
        if entry.encrypted() || is_symlink(entry.unix_mode()) {
            return Err(UpdateError::BadPackage("encrypted or link entry"));
        }
        let raw = entry.name().to_owned();
        if source == Source::Nupkg
            && !raw.contains('/')
            && raw.ends_with(".nuspec")
            && !entry.is_dir()
        {
            let mut text = Vec::new();
            (&mut entry)
                .take(MAX_NUSPEC_BYTES + 1)
                .read_to_end(&mut text)?;
            if text.len() as u64 > MAX_NUSPEC_BYTES {
                return Err(UpdateError::BadPackage("nuspec too large"));
            }
            nuspec = Some(
                String::from_utf8(text)
                    .map_err(|_| UpdateError::BadPackage("nuspec is not UTF-8"))?,
            );
            continue;
        }
        let Some(prefix) = source
            .prefixes()
            .iter()
            .copied()
            .find(|p| raw.starts_with(p))
        else {
            continue;
        };
        // one layout per archive: a mix of lib/app and lib/net45 is refused
        if *prefix_used.get_or_insert(prefix) != prefix {
            return Err(UpdateError::BadPackage("mixed layouts"));
        }
        let rest = &raw[prefix.len()..];
        if rest.is_empty() {
            continue;
        }
        let Some(relative) = clean_relative_path(rest) else {
            return Err(UpdateError::BadPackage("unsafe path"));
        };
        if !seen.insert(relative.to_ascii_lowercase()) {
            return Err(UpdateError::BadPackage("duplicate path"));
        }
        let target = dest.join(&relative);
        if entry.is_dir() {
            fs::create_dir_all(&target)?;
            continue;
        }
        if files.len() >= MAX_ENTRIES || entry.size() > MAX_FILE_BYTES {
            return Err(UpdateError::BadPackage("entry too large"));
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)?;
        let mut hasher = Sha256::new();
        let mut size: u64 = 0;
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = entry
                .read(&mut buf)
                .map_err(|_| UpdateError::BadPackage("corrupt entry"))?;
            if n == 0 {
                break;
            }
            size += n as u64;
            total += n as u64;
            if size > MAX_FILE_BYTES || total > MAX_UNPACKED_BYTES {
                return Err(UpdateError::BadPackage("unpacked size over the limit"));
            }
            hasher.update(&buf[..n]);
            out.write_all(&buf[..n])?;
        }
        out.sync_all()?;
        files.push(FileEntry {
            path: relative,
            sha256: hex::encode(hasher.finalize()),
            size,
        });
    }
    if source == Source::Nupkg {
        let text = nuspec.ok_or(UpdateError::BadPackage("no nuspec"))?;
        if nuspec_field(&text, "id").as_deref() != Some(crate::paths::PACK_ID) {
            return Err(UpdateError::BadPackage("wrong package id"));
        }
        if nuspec_field(&text, "version").as_deref() != Some(expected.version) {
            return Err(UpdateError::BadPackage(
                "package version differs from the feed",
            ));
        }
    }
    if !files
        .iter()
        .any(|f| f.path.eq_ignore_ascii_case(expected.main_exe))
    {
        return Err(UpdateError::BadPackage("main exe missing"));
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(Manifest {
        version: expected.version.to_owned(),
        files,
    })
}

pub fn extract_file(
    path: &Path,
    source: Source,
    expected: &Expected<'_>,
    dest: &Path,
) -> Result<Manifest> {
    let file = fs::File::open(path)?;
    extract(io::BufReader::new(file), source, expected, dest)
}

fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    io::copy(&mut file, &mut hasher)?;
    Ok(hex::encode(hasher.finalize()))
}

fn list_files(dir: &Path, base: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    if !crate::apply::directory_present(dir).map_err(io::Error::other)? {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "missing staged directory",
        ));
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let metadata = fs::symlink_metadata(entry.path())?;
        let kind = metadata.file_type();
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes()
                & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
                != 0
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "reparse point inside the staged tree",
                ));
            }
        }
        if kind.is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "link inside the staged tree",
            ));
        }
        let path = entry.path();
        if kind.is_dir() {
            list_files(&path, base, out)?;
        } else if kind.is_file() {
            out.push(path.strip_prefix(base).unwrap_or(&path).to_path_buf());
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "special file inside the staged tree",
            ));
        }
    }
    Ok(())
}

/// Re-hash a directory against its manifest: same files, same sizes, same SHA-256, nothing extra, no links.
/// Called right before the swap so a file changed after staging is never applied.
pub fn verify_tree(dir: &Path, manifest: &Manifest) -> Result<()> {
    let mut present = Vec::new();
    list_files(dir, dir, &mut present)
        .map_err(|_| UpdateError::BadPackage("staged tree is not plain files"))?;
    let present: HashSet<String> = present
        .iter()
        .map(|p| {
            p.components()
                .filter_map(|c| match c {
                    Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("/")
        })
        .collect();
    if present.len() != manifest.files.len() {
        return Err(UpdateError::BadPackage(
            "staged files differ from the manifest",
        ));
    }
    for entry in &manifest.files {
        if !present.contains(&entry.path) {
            return Err(UpdateError::BadPackage("staged file missing"));
        }
        let path = dir.join(&entry.path);
        let meta = fs::symlink_metadata(&path)?;
        if meta.len() != entry.size || sha256_file(&path)? != entry.sha256 {
            return Err(UpdateError::BadPackage("staged file changed"));
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod fixtures {
    use std::io::{Cursor, Write};
    use zip::write::SimpleFileOptions;

    pub const NUSPEC: &str = "<?xml version=\"1.0\"?><package><metadata><id>FairPlay.Exam</id><version>{v}</version></metadata></package>";

    pub fn nupkg(version: &str, entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("FairPlay.Exam.nuspec", opts).unwrap();
        zip.write_all(NUSPEC.replace("{v}", version).as_bytes())
            .unwrap();
        zip.start_file("[Content_Types].xml", opts).unwrap();
        zip.write_all(b"<Types/>").unwrap();
        for (name, data) in entries {
            zip.start_file(*name, opts).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    pub fn standard(version: &str) -> Vec<u8> {
        nupkg(
            version,
            &[
                ("lib/app/FairPlay.Shell.exe", b"MZ shell"),
                ("lib/app/FairPlay.Watchdog.exe", b"MZ watchdog"),
                ("lib/app/app-assets/manifest.json", b"{}"),
            ],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;
    use crate::testutil::TempDir;
    use std::io::Cursor;

    fn run(bytes: Vec<u8>, version: &str, dest: &Path) -> Result<Manifest> {
        extract(
            Cursor::new(bytes),
            Source::Nupkg,
            &Expected {
                version,
                main_exe: "FairPlay.Shell.exe",
            },
            dest,
        )
    }

    #[test]
    fn extracts_the_app_folder_and_hashes_every_file() {
        let t = TempDir::new("ex1");
        let m = run(standard("1.2.3"), "1.2.3", &t.path().join("app")).unwrap();
        assert_eq!(m.version, "1.2.3");
        let names: Vec<_> = m.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            names,
            [
                "FairPlay.Shell.exe",
                "FairPlay.Watchdog.exe",
                "app-assets/manifest.json"
            ]
        );
        assert_eq!(
            fs::read(t.path().join("app/FairPlay.Shell.exe")).unwrap(),
            b"MZ shell"
        );
        verify_tree(&t.path().join("app"), &m).unwrap();
        // nothing outside lib/app is unpacked
        assert!(!t.path().join("app/[Content_Types].xml").exists());
    }

    #[test]
    fn net45_layout_is_accepted_but_mixing_is_not() {
        let t = TempDir::new("ex2");
        let old = nupkg("1.0.0", &[("lib/net45/FairPlay.Shell.exe", b"x")]);
        run(old, "1.0.0", &t.path().join("a")).unwrap();
        let mixed = nupkg(
            "1.0.0",
            &[
                ("lib/app/FairPlay.Shell.exe", b"x"),
                ("lib/net45/other.dll", b"y"),
            ],
        );
        assert!(matches!(
            run(mixed, "1.0.0", &t.path().join("b")),
            Err(UpdateError::BadPackage("mixed layouts"))
        ));
    }

    #[test]
    fn rejects_path_traversal_and_odd_names() {
        let t = TempDir::new("ex3");
        for (i, bad) in [
            "lib/app/../evil.exe",
            "lib/app/a/../../evil.exe",
            "lib/app//x.exe",
            "lib/app/C:evil.exe",
            "lib/app/dir\\x.exe",
            "lib/app/con.txt",
            "lib/app/NUL",
            "lib/app/a./b",
            "lib/app/x ",
            "lib/app/file:stream",
        ]
        .iter()
        .enumerate()
        {
            let pkg = nupkg(
                "1.0.0",
                &[("lib/app/FairPlay.Shell.exe", b"x"), (bad, b"y")],
            );
            let r = run(pkg, "1.0.0", &t.path().join(format!("d{i}")));
            assert!(matches!(r, Err(UpdateError::BadPackage(_))), "{bad}");
        }
        assert!(!t.path().join("evil.exe").exists());
    }

    #[test]
    fn rejects_duplicates_case_insensitively() {
        let t = TempDir::new("ex4");
        let pkg = nupkg(
            "1.0.0",
            &[
                ("lib/app/FairPlay.Shell.exe", b"x"),
                ("lib/app/Data.bin", b"1"),
                ("lib/app/data.BIN", b"2"),
            ],
        );
        assert!(matches!(
            run(pkg, "1.0.0", &t.path().join("a")),
            Err(UpdateError::BadPackage("duplicate path"))
        ));
    }

    #[test]
    fn version_id_and_main_exe_are_checked() {
        let t = TempDir::new("ex5");
        assert!(matches!(
            run(standard("1.2.3"), "1.2.4", &t.path().join("a")),
            Err(UpdateError::BadPackage(_))
        ));
        let no_exe = nupkg("1.0.0", &[("lib/app/other.dll", b"x")]);
        assert!(matches!(
            run(no_exe, "1.0.0", &t.path().join("b")),
            Err(UpdateError::BadPackage("main exe missing"))
        ));
        // wrong package id
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let o = zip::write::SimpleFileOptions::default();
        zip.start_file("Other.nuspec", o).unwrap();
        std::io::Write::write_all(&mut zip, b"<id>Other</id><version>1.0.0</version>").unwrap();
        zip.start_file("lib/app/FairPlay.Shell.exe", o).unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        assert!(matches!(
            run(bytes, "1.0.0", &t.path().join("c")),
            Err(UpdateError::BadPackage("wrong package id"))
        ));
        // not a zip at all
        assert!(run(b"MZ not a zip".to_vec(), "1.0.0", &t.path().join("d")).is_err());
    }

    #[test]
    fn symlink_entries_are_refused() {
        let t = TempDir::new("ex6");
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("x.nuspec", zip::write::SimpleFileOptions::default())
            .unwrap();
        std::io::Write::write_all(&mut zip, b"<id>FairPlay.Exam</id><version>1.0.0</version>")
            .unwrap();
        zip.add_symlink(
            "lib/app/FairPlay.Shell.exe",
            "/etc/passwd",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        assert!(matches!(
            run(bytes, "1.0.0", &t.path().join("a")),
            Err(UpdateError::BadPackage("encrypted or link entry"))
        ));
    }

    #[test]
    fn a_non_empty_destination_is_refused() {
        let t = TempDir::new("ex7");
        fs::create_dir_all(t.path().join("a")).unwrap();
        fs::write(t.path().join("a/old"), b"x").unwrap();
        assert!(run(standard("1.2.3"), "1.2.3", &t.path().join("a")).is_err());
    }

    #[test]
    fn oversized_unpack_is_stopped_on_the_real_bytes() {
        let t = TempDir::new("ex8");
        let big = vec![0u8; (MAX_FILE_BYTES + 1) as usize];
        let pkg = nupkg(
            "1.0.0",
            &[
                ("lib/app/FairPlay.Shell.exe", b"x"),
                ("lib/app/big.bin", &big),
            ],
        );
        assert!(matches!(
            run(pkg, "1.0.0", &t.path().join("a")),
            Err(UpdateError::BadPackage(_))
        ));
    }

    #[test]
    fn verify_tree_catches_changes_extras_and_removals() {
        let t = TempDir::new("ex9");
        let dir = t.path().join("app");
        let m = run(standard("1.2.3"), "1.2.3", &dir).unwrap();
        verify_tree(&dir, &m).unwrap();
        fs::write(dir.join("extra.dll"), b"x").unwrap();
        assert!(verify_tree(&dir, &m).is_err());
        fs::remove_file(dir.join("extra.dll")).unwrap();
        fs::write(dir.join("FairPlay.Watchdog.exe"), b"tampered").unwrap();
        assert!(verify_tree(&dir, &m).is_err());
        fs::write(dir.join("FairPlay.Watchdog.exe"), b"MZ watchdog").unwrap();
        verify_tree(&dir, &m).unwrap();
        fs::remove_file(dir.join("FairPlay.Watchdog.exe")).unwrap();
        assert!(verify_tree(&dir, &m).is_err());
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn extraction_refuses_linked_empty_destination_without_writing() {
        let t = TempDir::new("linked-extract");
        let outside = t.path().join("outside");
        fs::create_dir(&outside).unwrap();
        let dest = t.path().join("app");
        crate::testutil::directory_link(&outside, &dest);
        assert!(run(fixtures::standard("1.2.3"), "1.2.3", &dest).is_err());
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
        crate::testutil::remove_directory_link(&dest);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn verify_tree_refuses_linked_root_and_nested_directory_with_matching_bytes() {
        for nested in [false, true] {
            let t = TempDir::new("linked-tree");
            let dir = t.path().join("app");
            let package = fixtures::nupkg(
                "1.2.3",
                &[
                    ("lib/app/FairPlay.Shell.exe", b"shell"),
                    ("lib/app/assets/content", b"asset"),
                ],
            );
            let manifest = run(package, "1.2.3", &dir).unwrap();
            let path = if nested {
                dir.join("assets")
            } else {
                dir.clone()
            };
            let outside = t.path().join("outside");
            fs::rename(&path, &outside).unwrap();
            crate::testutil::directory_link(&outside, &path);
            assert!(verify_tree(&dir, &manifest).is_err());
            assert_eq!(fs::read(dir.join("assets/content")).unwrap(), b"asset");
            crate::testutil::remove_directory_link(&path);
        }
    }

    #[test]
    fn name_cleaner_cases() {
        assert_eq!(
            clean_relative_path("a/b/c.dll").as_deref(),
            Some("a/b/c.dll")
        );
        assert_eq!(clean_relative_path("a/").as_deref(), Some("a"));
        for bad in [
            "", "/abs", "a//b", "..", "a/..", "a\\b", "c:x", "a/b.", "aux", "com1.txt", "a?b",
        ] {
            assert!(clean_relative_path(bad).is_none(), "{bad}");
        }
        // "console" is fine: only exact reserved stems are refused
        assert!(clean_relative_path("console.dll").is_some());
    }
}
