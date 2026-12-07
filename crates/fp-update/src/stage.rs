//! Download, verify and stage an update into the protected `staging\` folder.

use crate::check::Found;
use crate::download::{ByteSource, Options, download_verified};
use crate::error::{Result, UpdateError};
use crate::extract::{Expected, Manifest, Source, extract_file};
use crate::fsutil::{remove_dir_all_if_exists, write_atomic};
use crate::paths::{Layout, MAIN_EXE};
use fp_core::update::is_newer;
use std::fs;
use std::io;
use std::path::Path;

/// Creates directories that only this user (and SYSTEM) may touch. The Windows implementation sets a protected DACL;
/// [`PlainDirs`] is for tests and non-Windows builds.
pub trait SecureDirs {
    fn create_private(&self, path: &Path) -> io::Result<()>;
}

pub struct PlainDirs;

impl SecureDirs for PlainDirs {
    fn create_private(&self, path: &Path) -> io::Result<()> {
        fs::create_dir_all(path)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedUpdate {
    pub version: String,
    pub manifest: Manifest,
}

fn downloads_dir(layout: &Layout) -> std::path::PathBuf {
    layout.staging().join("downloads")
}

fn require_completed_recovery(layout: &Layout) -> Result<()> {
    if crate::setup_transaction::pending(layout) {
        return Err(UpdateError::Journal(
            "setup requires recovery before staging",
        ));
    }
    if crate::apply::Journal::load(layout)?.is_some_and(|journal| {
        !matches!(
            journal.state,
            crate::apply::State::Confirmed | crate::apply::State::RolledBack
        )
    }) {
        return Err(UpdateError::Journal(
            "update requires recovery before staging",
        ));
    }
    Ok(())
}

/// Download `found` (resuming an earlier partial download), verify size and SHA-256, unpack it into
/// `staging\<version>\app` and write `staging\<version>\manifest.json`. The package file is deleted afterwards.
/// `options.keep_going` must turn false as soon as an exam starts: the download is then cancelled and nothing is staged.
pub fn download_and_stage(
    layout: &Layout,
    found: &Found,
    current_version: &str,
    source: &dyn ByteSource,
    dirs: &dyn SecureDirs,
    options: &mut Options<'_>,
) -> Result<StagedUpdate> {
    if !crate::paths::valid_version_component(&found.version) {
        return Err(UpdateError::BadFeed("invalid version directory"));
    }
    if !is_newer(&found.version, current_version) {
        return Err(UpdateError::NotNewer);
    }
    if found.file_name != fp_core::update::full_package_name(&found.version) {
        return Err(UpdateError::BadFeed(
            "package name does not match the version",
        ));
    }
    require_completed_recovery(layout)?;
    let downloads = downloads_dir(layout);
    crate::apply::update_directory_present(layout, &downloads)?;
    dirs.create_private(&layout.staging())?;
    fs::create_dir_all(&downloads)?;
    crate::apply::update_directory_present(layout, &downloads)?;
    let staging_entries = fs::read_dir(layout.staging())?.collect::<io::Result<Vec<_>>>()?;
    let download_entries = fs::read_dir(&downloads)?.collect::<io::Result<Vec<_>>>()?;
    for entry in staging_entries.iter().chain(&download_entries) {
        let metadata = fs::symlink_metadata(entry.path())?;
        if metadata.file_type().is_symlink() {
            return Err(UpdateError::BadPackage("linked staging entry"));
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes()
                & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
                != 0
            {
                return Err(UpdateError::BadPackage("reparse staging entry"));
            }
        }
        if !metadata.is_file() && !metadata.is_dir() {
            return Err(UpdateError::BadPackage("invalid staging entry"));
        }
    }
    for entry in &download_entries {
        if !crate::fsutil::single_file_present(&entry.path())? {
            return Err(UpdateError::BadPackage("download entry disappeared"));
        }
    }
    // Other versions' leftovers go; this version's partial download stays so it can resume.
    for entry in staging_entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name != "downloads" {
            if entry.file_type()?.is_dir() {
                remove_dir_all_if_exists(&entry.path())?;
            } else {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    for entry in download_entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with(&found.file_name) {
            let _ = fs::remove_file(entry.path());
        }
    }
    let package = downloads.join(&found.file_name);
    download_verified(
        source,
        &found.package_url,
        &package,
        found.size,
        &found.sha256,
        options,
    )?;
    // A cancelled exam-start check between download and unpack: the gate is polled once more.
    if !(options.keep_going)() {
        return Err(UpdateError::Cancelled);
    }
    require_completed_recovery(layout)?;
    let version_dir = layout.staged(&found.version);
    remove_dir_all_if_exists(&version_dir)?;
    let app = version_dir.join("app");
    let manifest = match extract_file(
        &package,
        Source::Nupkg,
        &Expected {
            version: &found.version,
            main_exe: MAIN_EXE,
        },
        &app,
    ) {
        Ok(m) => m,
        Err(error) => {
            let _ = remove_dir_all_if_exists(&version_dir);
            let _ = fs::remove_file(&package);
            return Err(error);
        }
    };
    let bytes = serde_json::to_vec(&manifest).map_err(|_| UpdateError::BadPackage("manifest"))?;
    write_atomic(&version_dir.join("manifest.json"), &bytes)?;
    let _ = fs::remove_file(&package);
    Ok(StagedUpdate {
        version: found.version.clone(),
        manifest,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::download::mock::{Fault, MockSource, NoSleep};
    use crate::extract::fixtures::standard;
    use crate::paths::test_layout;
    use crate::testutil::TempDir;
    use sha2::{Digest, Sha256};
    use url::Url;

    fn found(bytes: &[u8], version: &str) -> Found {
        Found {
            version: version.to_owned(),
            file_name: format!("FairPlay.Exam-{version}-full.nupkg"),
            size: bytes.len() as u64,
            sha256: hex::encode(Sha256::digest(bytes)),
            package_url: Url::parse(&format!(
                "https://dku.speakupai.uz/app/windows/FairPlay.Exam-{version}-full.nupkg"
            ))
            .unwrap(),
            mandatory: false,
            satisfies_minimum: true,
        }
    }

    fn run(
        layout: &Layout,
        f: &Found,
        source: &MockSource,
        keep: &dyn Fn() -> bool,
    ) -> Result<StagedUpdate> {
        let mut p = |_: u64, _: u64| {};
        let mut o = Options {
            sleeper: &NoSleep,
            keep_going: keep,
            progress: &mut p,
        };
        download_and_stage(layout, f, "1.0.0", source, &PlainDirs, &mut o)
    }

    #[test]
    fn stages_verifies_and_removes_the_package() {
        let t = TempDir::new("stg1");
        let l = test_layout(t.path());
        let pkg = standard("1.1.0");
        let s = run(
            &l,
            &found(&pkg, "1.1.0"),
            &MockSource::new(pkg.clone()),
            &|| true,
        )
        .unwrap();
        assert_eq!(s.version, "1.1.0");
        assert!(
            l.staged("1.1.0")
                .join("app")
                .join("FairPlay.Shell.exe")
                .is_file()
        );
        assert!(l.staged("1.1.0").join("manifest.json").is_file());
        assert!(
            !l.staging()
                .join("downloads")
                .join("FairPlay.Exam-1.1.0-full.nupkg")
                .exists()
        );
        crate::extract::verify_tree(&l.staged("1.1.0").join("app"), &s.manifest).unwrap();
    }

    #[test]
    fn pending_or_unreadable_recovery_preserves_staging_before_any_download() {
        use crate::apply::{Journal, State};
        for state in [
            State::Staged,
            State::Swapping,
            State::Swapped,
            State::RollingBack,
        ] {
            let t = TempDir::new("staging-pending-update");
            let layout = test_layout(t.path());
            fs::create_dir_all(layout.staged("1.1.0")).unwrap();
            let evidence = layout.staged("1.1.0").join("manifest.json");
            fs::write(&evidence, b"recovery evidence").unwrap();
            Journal {
                state,
                from: "1.0.0".into(),
                to: "1.1.0".into(),
                starts: 1,
                updated: 1,
                reason: None,
            }
            .write(&layout)
            .unwrap();
            let journal = fs::read(layout.journal()).unwrap();
            let pkg = standard("1.2.0");
            let source = MockSource::new(pkg.clone());
            assert!(matches!(
                run(&layout, &found(&pkg, "1.2.0"), &source, &|| true),
                Err(UpdateError::Journal(_))
            ));
            assert!(source.requests.borrow().is_empty());
            assert_eq!(fs::read(&evidence).unwrap(), b"recovery evidence");
            assert_eq!(fs::read(layout.journal()).unwrap(), journal);
            fs::write(layout.journal(), b"corrupt").unwrap();
            assert!(run(&layout, &found(&pkg, "1.2.0"), &source, &|| true).is_err());
            assert_eq!(fs::read(&evidence).unwrap(), b"recovery evidence");
            assert!(source.requests.borrow().is_empty());
            fs::remove_file(layout.journal()).unwrap();
            fs::write(layout.root().join("setup-transaction.json"), b"pending").unwrap();
            assert!(matches!(
                run(&layout, &found(&pkg, "1.2.0"), &source, &|| true),
                Err(UpdateError::Journal(_))
            ));
            assert_eq!(fs::read(&evidence).unwrap(), b"recovery evidence");
            assert!(source.requests.borrow().is_empty());
        }
    }

    #[test]
    fn completed_update_journals_allow_staging_the_next_version() {
        use crate::apply::{Journal, State};
        for state in [State::Confirmed, State::RolledBack] {
            let t = TempDir::new("staging-completed-update");
            let layout = test_layout(t.path());
            Journal {
                state,
                from: "1.0.0".into(),
                to: "1.1.0".into(),
                starts: 1,
                updated: 1,
                reason: None,
            }
            .write(&layout)
            .unwrap();
            let journal = fs::read(layout.journal()).unwrap();
            let pkg = standard("1.2.0");
            let source = MockSource::new(pkg.clone());
            assert_eq!(
                run(&layout, &found(&pkg, "1.2.0"), &source, &|| true)
                    .unwrap()
                    .version,
                "1.2.0"
            );
            assert_eq!(fs::read(layout.journal()).unwrap(), journal);
        }
    }

    #[test]
    fn recovery_started_during_download_prevents_extraction() {
        let t = TempDir::new("staging-late-recovery");
        let layout = test_layout(t.path());
        let pkg = standard("1.1.0");
        let source = MockSource::new(pkg.clone());
        let evidence = layout.staged("1.1.0").join("manifest.json");
        let mut progress = |_: u64, _: u64| {
            fs::write(layout.root().join("setup-transaction.json"), b"pending").unwrap();
            fs::create_dir_all(evidence.parent().unwrap()).unwrap();
            fs::write(&evidence, b"recovery evidence").unwrap();
        };
        let mut options = Options {
            sleeper: &NoSleep,
            keep_going: &|| true,
            progress: &mut progress,
        };
        assert!(matches!(
            download_and_stage(
                &layout,
                &found(&pkg, "1.1.0"),
                "1.0.0",
                &source,
                &PlainDirs,
                &mut options,
            ),
            Err(UpdateError::Journal(_))
        ));
        assert!(!source.requests.borrow().is_empty());
        assert_eq!(fs::read(evidence).unwrap(), b"recovery evidence");
        assert!(!layout.staged("1.1.0").join("app").exists());
    }

    #[test]
    fn a_wrong_hash_stages_nothing() {
        let t = TempDir::new("stg2");
        let l = test_layout(t.path());
        let pkg = standard("1.1.0");
        let mut f = found(&pkg, "1.1.0");
        f.sha256 = "0".repeat(64);
        assert!(matches!(
            run(&l, &f, &MockSource::new(pkg), &|| true),
            Err(UpdateError::HashMismatch)
        ));
        assert!(!l.staged("1.1.0").exists());
    }

    #[test]
    fn a_package_for_another_version_is_refused_even_with_a_matching_hash() {
        let t = TempDir::new("stg3");
        let l = test_layout(t.path());
        let pkg = standard("1.0.5"); // the nuspec says 1.0.5
        let f = found(&pkg, "1.1.0");
        assert!(matches!(
            run(&l, &f, &MockSource::new(pkg), &|| true),
            Err(UpdateError::BadPackage(_))
        ));
        assert!(!l.staged("1.1.0").exists());
        assert!(
            !l.staging()
                .join("downloads")
                .join("FairPlay.Exam-1.1.0-full.nupkg")
                .exists()
        );
    }

    #[test]
    fn downgrades_and_odd_names_are_refused_before_any_network() {
        let t = TempDir::new("stg4");
        let l = test_layout(t.path());
        let pkg = standard("0.9.0");
        let source = MockSource::new(pkg.clone());
        assert!(matches!(
            run(&l, &found(&pkg, "0.9.0"), &source, &|| true),
            Err(UpdateError::NotNewer)
        ));
        let mut f = found(&standard("1.1.0"), "1.1.0");
        f.file_name = "evil.nupkg".into();
        assert!(matches!(
            run(&l, &f, &source, &|| true),
            Err(UpdateError::BadFeed(_))
        ));
        assert!(source.requests.borrow().is_empty());
    }

    #[test]
    fn an_exam_starting_cancels_the_download() {
        let t = TempDir::new("stg5");
        let l = test_layout(t.path());
        let pkg = standard("1.1.0");
        assert!(matches!(
            run(
                &l,
                &found(&pkg, "1.1.0"),
                &MockSource::new(pkg.clone()),
                &|| false
            ),
            Err(UpdateError::Cancelled)
        ));
        assert!(!l.staged("1.1.0").exists());
    }

    #[test]
    fn resume_survives_an_interrupted_attempt_and_old_versions_are_cleaned() {
        let t = TempDir::new("stg6");
        let l = test_layout(t.path());
        fs::create_dir_all(l.staged("0.9.9").join("app")).unwrap();
        let pkg = standard("1.1.0");
        let source = MockSource::new(pkg.clone()).with(&[Fault::CutAfter(100)]);
        run(&l, &found(&pkg, "1.1.0"), &source, &|| true).unwrap();
        assert!(!l.staged("0.9.9").exists());
        assert!(source.requests.borrow().len() >= 2);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn linked_staging_slots_are_refused_before_cleanup_or_download() {
        for slot in ["root", "staging", "downloads", "version"] {
            let t = TempDir::new("linked-staging");
            let l = test_layout(t.path());
            fs::create_dir_all(downloads_dir(&l)).unwrap();
            fs::create_dir_all(l.staged("0.9.9")).unwrap();
            fs::write(l.staged("0.9.9").join("keep"), b"old evidence").unwrap();
            fs::write(downloads_dir(&l).join("keep"), b"download evidence").unwrap();
            let path = match slot {
                "root" => l.root(),
                "staging" => l.staging(),
                "downloads" => downloads_dir(&l),
                _ => l.staged("0.9.9"),
            };
            let outside = t.path().join("outside");
            fs::rename(&path, &outside).unwrap();
            crate::testutil::directory_link(&outside, &path);
            let pkg = standard("1.1.0");
            let source = MockSource::new(pkg.clone());
            assert!(
                run(&l, &found(&pkg, "1.1.0"), &source, &|| true).is_err(),
                "{slot}"
            );
            assert!(source.requests.borrow().is_empty());
            assert_eq!(
                fs::read(l.staged("0.9.9").join("keep")).unwrap(),
                b"old evidence"
            );
            assert_eq!(
                fs::read(downloads_dir(&l).join("keep")).unwrap(),
                b"download evidence"
            );
            crate::testutil::remove_directory_link(&path);
        }
    }

    #[cfg(unix)]
    #[test]
    fn linked_partial_download_is_refused_without_truncating_target() {
        let t = TempDir::new("linked-part");
        let l = test_layout(t.path());
        fs::create_dir_all(downloads_dir(&l)).unwrap();
        let outside = t.path().join("outside");
        fs::write(&outside, b"keep").unwrap();
        let pkg = standard("1.1.0");
        let f = found(&pkg, "1.1.0");
        let partial = downloads_dir(&l).join(format!("{}.part", f.file_name));
        std::os::unix::fs::symlink(&outside, &partial).unwrap();
        let source = MockSource::new(pkg);
        assert!(run(&l, &f, &source, &|| true).is_err());
        assert!(source.requests.borrow().is_empty());
        assert_eq!(fs::read(&outside).unwrap(), b"keep");
        assert!(
            fs::symlink_metadata(partial)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }
    #[test]
    fn hardlinked_partial_download_is_refused_before_cleanup() {
        let t = TempDir::new("hardlinked-part");
        let l = test_layout(t.path());
        fs::create_dir_all(downloads_dir(&l)).unwrap();
        fs::create_dir_all(l.staged("0.9.9")).unwrap();
        fs::write(l.staged("0.9.9").join("keep"), b"old evidence").unwrap();
        let outside = t.path().join("outside");
        fs::write(&outside, b"keep").unwrap();
        let pkg = standard("1.1.0");
        let f = found(&pkg, "1.1.0");
        let partial = downloads_dir(&l).join(format!("{}.part", f.file_name));
        fs::hard_link(&outside, &partial).unwrap();
        let source = MockSource::new(pkg);
        assert!(run(&l, &f, &source, &|| true).is_err());
        assert!(source.requests.borrow().is_empty());
        assert_eq!(fs::read(&outside).unwrap(), b"keep");
        assert_eq!(fs::read(&partial).unwrap(), b"keep");
        assert_eq!(
            fs::read(l.staged("0.9.9").join("keep")).unwrap(),
            b"old evidence"
        );
    }
}
