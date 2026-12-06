//! Per-user install, uninstall and repair (no admin, nothing outside `%LocalAppData%`, `HKCU` and the user's own
//! Start-menu and Desktop folders). All Windows effects go through [`Registry`], [`Shortcuts`] and [`SecureDirs`].

use crate::apply::{self, ExamActivity};
use crate::download::Sleeper;
use crate::error::{Result, UpdateError};
use crate::extract::{Expected, Manifest, Source, extract, verify_tree};
use crate::fsutil::{read_limited, remove_dir_all_if_exists, remove_file_if_exists, write_atomic};
use crate::migration;
use crate::paths::{InstallKind, Layout, MAIN_EXE, PRODUCT_NAME, detect_install};
use crate::payload;
use crate::registry_plan::{self, Registry, UninstallInfo};
use crate::stage::SecureDirs;
use fp_core::update::is_newer;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Cursor;
use std::path::Path;

pub trait Shortcuts {
    /// Create or overwrite a `.lnk`.
    fn create(
        &self,
        lnk: &Path,
        target: &Path,
        arguments: &str,
        working_dir: &Path,
        description: &str,
    ) -> Result<()>;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallRecord {
    pub version: String,
    pub installed_unix: u64,
}

const RECORD_FILE: &str = "install.json";

pub fn read_installed_version(layout: &Layout) -> Option<String> {
    match apply::Journal::load(layout) {
        Ok(Some(journal)) => match journal.state {
            apply::State::Confirmed | apply::State::Swapped | apply::State::RollingBack => {
                return Some(journal.to);
            }
            apply::State::RolledBack => return Some(journal.from),
            apply::State::Staged | apply::State::Swapping => {}
        },
        Err(_) => return None,
        Ok(None) => {}
    }
    let bytes = read_limited(&layout.root().join(RECORD_FILE), 4096).ok()?;
    serde_json::from_slice::<InstallRecord>(&bytes)
        .ok()
        .map(|r| r.version)
        .filter(|version| crate::paths::valid_version_component(version))
}

pub(crate) fn record_updated_version(layout: &Layout, version: &str, now: u64) -> Result<()> {
    if !crate::paths::valid_version_component(version) {
        return Err(UpdateError::Install("installed version is invalid"));
    }
    let prior = read_limited(&layout.root().join(RECORD_FILE), 4096)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<InstallRecord>(&bytes).ok());
    let record = InstallRecord {
        version: version.to_owned(),
        installed_unix: prior.map_or(now, |record| record.installed_unix),
    };
    let bytes = serde_json::to_vec(&record).map_err(|_| UpdateError::Install("record"))?;
    write_atomic(&layout.root().join(RECORD_FILE), &bytes)?;
    Ok(())
}

fn refuse_pending_update(layout: &Layout) -> Result<()> {
    if apply::Journal::load(layout)?.is_some_and(|journal| {
        !matches!(
            journal.state,
            apply::State::Confirmed | apply::State::RolledBack
        )
    }) {
        return Err(UpdateError::Journal(
            "an update must finish recovery before setup can continue",
        ));
    }
    Ok(())
}

pub struct InstallRequest<'a> {
    /// The setup payload zip (see [`payload`]).
    pub payload: &'a [u8],
    /// The setup stub, written as `Uninstall.exe`.
    pub stub: &'a [u8],
    pub desktop_shortcut: bool,
    /// `YYYYMMDD`, for the uninstall entry.
    pub today: &'a str,
    pub now_unix: u64,
}

pub struct InstallServices<'a> {
    pub registry: &'a mut dyn Registry,
    pub shortcuts: &'a dyn Shortcuts,
    pub dirs: &'a dyn SecureDirs,
    pub activity: &'a dyn ExamActivity,
    pub sleeper: &'a dyn Sleeper,
}

fn refuse_saved_native_registry(registry: &dyn Registry) -> Result<()> {
    for key in [
        r"Software\FairPlay\NativeLock",
        r"Software\FairPlay-Dev\NativeLock",
    ] {
        if !matches!(registry.has_value(key, Some("state")), Ok(false)) {
            return Err(UpdateError::Refused(fp_core::update::Refusal::Locked));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub version: String,
    pub previous_kind: InstallKind,
    pub plan: migration::MigrationPlan,
    /// WebView2 bootstrapper bytes and the recorded hash, for the caller to check and run.
    pub bootstrapper: Option<Vec<u8>>,
    pub bootstrapper_sha256: Option<String>,
}

fn dir_size_kb(dir: &Path) -> u32 {
    fn walk(dir: &Path, depth: u32) -> u64 {
        if depth > 8 {
            return 0;
        }
        fs::read_dir(dir)
            .map(|rd| {
                rd.flatten()
                    .map(|e| match e.file_type() {
                        Ok(t) if t.is_dir() => walk(&e.path(), depth + 1),
                        Ok(t) if t.is_file() => e.metadata().map(|m| m.len()).unwrap_or(0),
                        _ => 0,
                    })
                    .sum()
            })
            .unwrap_or(0)
    }
    u32::try_from(walk(dir, 0) / 1024).unwrap_or(u32::MAX)
}

/// Install the payload for this user. Safe over nothing, over this app, over a Velopack (C# app) install, and over a
/// half-removed one. On any failure after the folders were swapped the old folder is put back.
#[derive(Serialize, Deserialize)]
pub(crate) struct RegistrationFiles(Vec<(std::path::PathBuf, Option<Vec<u8>>)>);

impl RegistrationFiles {
    pub(crate) fn capture(layout: &Layout) -> Result<Self> {
        let mut saved = Vec::new();
        for path in [
            layout.uninstaller(),
            layout.root().join(RECORD_FILE),
            layout.start_menu_shortcut(),
            layout.desktop_shortcut(),
            layout.data_dir().join(migration::MIGRATION_RECORD),
        ] {
            let value = match fs::symlink_metadata(&path) {
                Ok(metadata) => {
                    #[cfg(windows)]
                    {
                        use std::os::windows::fs::MetadataExt;
                        if metadata.file_attributes() & 0x400 != 0 {
                            return Err(UpdateError::Install(
                                "registration file is a reparse point",
                            ));
                        }
                    }
                    if !metadata.is_file() || metadata.file_type().is_symlink() {
                        return Err(UpdateError::Install(
                            "registration file is not a plain file",
                        ));
                    }
                    Some(read_limited(&path, 32 * 1024 * 1024)?)
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(error.into()),
            };
            saved.push((path, value));
        }
        Ok(Self(saved))
    }

    pub(crate) fn validates(&self, layout: &Layout) -> bool {
        let paths = [
            layout.uninstaller(),
            layout.root().join(RECORD_FILE),
            layout.start_menu_shortcut(),
            layout.desktop_shortcut(),
            layout.data_dir().join(migration::MIGRATION_RECORD),
        ];
        self.0.len() == paths.len()
            && self.0.iter().zip(paths).all(|((path, value), expected)| {
                *path == expected
                    && value
                        .as_ref()
                        .is_none_or(|bytes| bytes.len() <= 32 * 1024 * 1024)
            })
    }

    pub(crate) fn restore(&self) -> Result<()> {
        let mut error = None;
        for (path, bytes) in &self.0 {
            let result = match bytes {
                Some(bytes) => write_atomic(path, bytes),
                None => remove_file_if_exists(path),
            };
            if let Err(failure) = result {
                error.get_or_insert(failure);
            }
        }
        error.map_or(Ok(()), |error| Err(error.into()))
    }
}

pub fn install(
    layout: &Layout,
    request: &InstallRequest<'_>,
    services: &mut InstallServices<'_>,
) -> Result<Installed> {
    let mut phase = "preflight";
    install_inner(layout, request, services, &mut phase).map_err(|error| match error {
        UpdateError::Io(error) => UpdateError::Io(std::io::Error::new(
            error.kind(),
            format!("setup {phase}: {error}"),
        )),
        other => other,
    })
}

fn install_inner(
    layout: &Layout,
    request: &InstallRequest<'_>,
    services: &mut InstallServices<'_>,
    phase: &mut &'static str,
) -> Result<Installed> {
    refuse_pending_update(layout)?;
    refuse_saved_native_registry(services.registry)?;
    services
        .activity
        .context()
        .may_install()
        .map_err(UpdateError::Refused)?;
    *phase = "inspect installation root presence";
    let root_existed = apply::directory_present(&layout.root())?;
    *phase = "protect installation root";
    #[cfg(windows)]
    let _root = crate::win::secure_dir::InstallRootGuard::acquire(&layout.root())?;
    *phase = "recover prior setup";
    crate::setup_transaction::recover(layout, services.registry, services.sleeper)?;
    *phase = "inspect payload and prior installation";
    let info = payload::read_info(request.payload)?;
    let version = info.version.clone();
    if !crate::paths::valid_version_component(&version) || !is_newer(&version, "0.0.0") {
        return Err(UpdateError::Install("payload version is invalid"));
    }
    let previous_kind = if root_existed {
        detect_install(layout)
    } else {
        InstallKind::None
    };
    if let Some(installed) = read_installed_version(layout)
        && is_newer(&installed, &version)
    {
        return Err(UpdateError::NotNewer);
    }
    let data_before = migration::inventory(layout)?;
    let plan = migration::plan(previous_kind, false);
    let prior_files = RegistrationFiles::capture(layout)?;
    let registration = registry_plan::install_plan(
        layout,
        &UninstallInfo {
            version: &version,
            install_date: request.today,
            estimated_size_kb: 0,
        },
    )?;
    let prior_registry =
        registry_plan::RegistrySnapshot::capture(&registration, services.registry)?;

    // 1. Unpack into the private staging folder and hash-verify before anything is replaced.
    *phase = "create staging directory";
    services.dirs.create_private(&layout.staging())?;
    let version_dir = layout.staged(&version);
    remove_dir_all_if_exists(&version_dir)?;
    let app = version_dir.join("app");
    let had_current = layout.current().exists();
    let mut transaction = None;
    let mut prior_files = Some(prior_files);
    let mut prior_registry = Some(prior_registry);
    let placed = (|| -> Result<()> {
        *phase = "extract payload";
        let manifest: Manifest = extract(
            Cursor::new(request.payload),
            Source::Payload,
            &Expected {
                version: &version,
                main_exe: MAIN_EXE,
            },
            &app,
        )?;
        *phase = "verify extracted payload";
        verify_tree(&app, &manifest)?;
        refuse_saved_native_registry(services.registry)?;
        services
            .activity
            .context()
            .may_install()
            .map_err(UpdateError::Refused)?;
        // 2. Place it: current -> previous, staged -> current (or just staged -> current on a fresh install).
        *phase = "prepare placement";
        services.dirs.create_private(&layout.root())?;
        remove_dir_all_if_exists(&layout.previous())?;
        *phase = "record setup transaction";
        transaction = Some(crate::setup_transaction::Transaction::install(
            layout,
            manifest,
            had_current,
            previous_kind == InstallKind::Velopack,
            prior_files
                .take()
                .ok_or(UpdateError::Install("missing setup snapshot"))?,
            prior_registry
                .take()
                .ok_or(UpdateError::Install("missing registry snapshot"))?,
        )?);
        *phase = "place payload";
        if had_current {
            apply::swap(layout, &version, services.sleeper)
        } else {
            fs::rename(&app, layout.current()).map_err(Into::into)
        }
    })();
    if let Err(error) = placed {
        if transaction.is_some() {
            crate::setup_transaction::recover(layout, services.registry, services.sleeper)?;
        }
        let _ = remove_dir_all_if_exists(&layout.staging());
        if !had_current {
            let _ = fs::remove_dir(layout.root());
        }
        return Err(error);
    }

    // 3. Registration. A failure from here on restores the old folder (or removes the fresh one).
    let result = (|| -> Result<()> {
        *phase = "write uninstaller";
        write_atomic(&layout.uninstaller(), request.stub)?;
        let reg = registry_plan::install_plan(
            layout,
            &UninstallInfo {
                version: &version,
                install_date: request.today,
                estimated_size_kb: dir_size_kb(&layout.current()),
            },
        )?;
        *phase = "register installation";
        registry_plan::apply(&reg, services.registry)?;
        *phase = "create shortcuts";
        services.shortcuts.create(
            &layout.start_menu_shortcut(),
            &layout.main_exe(),
            "",
            &layout.current(),
            PRODUCT_NAME,
        )?;
        if request.desktop_shortcut {
            services.shortcuts.create(
                &layout.desktop_shortcut(),
                &layout.main_exe(),
                "",
                &layout.current(),
                PRODUCT_NAME,
            )?;
        }
        *phase = "write install record";
        let record = serde_json::to_vec(&InstallRecord {
            version: version.clone(),
            installed_unix: request.now_unix,
        })
        .map_err(|_| UpdateError::Install("record"))?;
        write_atomic(&layout.root().join(RECORD_FILE), &record)?;
        Ok(())
    })();
    if let Err(error) = result {
        crate::setup_transaction::recover(layout, services.registry, services.sleeper)?;
        return Err(error);
    }
    *phase = "finalize setup";
    let finalized = (|| -> Result<()> {
        if previous_kind == InstallKind::Velopack {
            migration::write_record(layout, &version, &data_before)?;
        }
        let data_after = migration::inventory(layout)?;
        if !migration::data_lost(&data_before, &data_after).is_empty() {
            return Err(UpdateError::Install(
                "per-user data changed during the install",
            ));
        }
        services.registry.flush()?;
        transaction
            .as_mut()
            .ok_or(UpdateError::Install("setup transaction missing"))?
            .commit(layout)
    })();
    if let Err(error) = finalized {
        crate::setup_transaction::recover(layout, services.registry, services.sleeper)?;
        return Err(error);
    }
    *phase = "clean committed setup";
    crate::setup_transaction::recover(layout, services.registry, services.sleeper)?;

    Ok(Installed {
        version,
        previous_kind,
        plan,
        bootstrapper: payload::read_bootstrapper(request.payload),
        bootstrapper_sha256: info.bootstrapper_sha256,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Uninstalled {
    /// `Uninstall.exe` is still in the root (it is running); the caller removes it after exit.
    pub self_left_behind: bool,
}

/// Remove the app for this user. Refused while an exam is locked/bound. Never removes the data folder or the
/// `HKCU\Software\FairPlay` keys (the lock state must survive a reinstall, or uninstalling would be a way around the lock).
pub fn uninstall(
    layout: &Layout,
    registry: &mut dyn Registry,
    activity: &dyn ExamActivity,
) -> Result<Uninstalled> {
    refuse_pending_update(layout)?;
    refuse_saved_native_registry(registry)?;
    activity
        .context()
        .may_install()
        .map_err(UpdateError::Refused)?;
    #[cfg(windows)]
    let root = crate::win::secure_dir::InstallRootGuard::acquire(&layout.root())?;
    crate::setup_transaction::recover(layout, registry, &crate::download::ThreadSleeper)?;
    let removal = registry_plan::removal_plan(registry, layout, true)?;
    let saved = registry_plan::RegistryTrees::capture(&removal, registry)?;
    let files = RegistrationFiles::capture(layout)?;
    let had_current = apply::directory_present(&layout.current())?;
    let trash = layout.root().join("removing");
    remove_dir_all_if_exists(&trash)?;
    let mut transaction =
        crate::setup_transaction::Transaction::uninstall(layout, had_current, files, saved)?;
    let result = (|| -> Result<()> {
        if had_current {
            fs::rename(layout.current(), &trash)?;
        }
        registry_plan::remove(&removal, registry)?;
        remove_file_if_exists(&layout.start_menu_shortcut())?;
        remove_file_if_exists(&layout.desktop_shortcut())?;
        registry.flush()?;
        transaction.commit(layout)?;
        Ok(())
    })();
    if let Err(error) = result {
        crate::setup_transaction::recover(layout, registry, &crate::download::ThreadSleeper)?;
        return Err(error);
    }
    crate::setup_transaction::recover(layout, registry, &crate::download::ThreadSleeper)?;
    #[cfg(windows)]
    drop(root);
    match fs::remove_dir(layout.root()) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(Uninstalled {
        self_left_behind: layout.uninstaller().exists(),
    })
}

/// Re-write the registration and shortcuts of the installed copy (what a Velopack hook or a repair run does).
pub fn repair_registration(
    layout: &Layout,
    version: &str,
    registry: &mut dyn Registry,
    shortcuts: &dyn Shortcuts,
    today: &str,
) -> Result<()> {
    if detect_install(layout) == InstallKind::None || !layout.main_exe().is_file() {
        return Err(UpdateError::Install("nothing is installed"));
    }
    let reg = registry_plan::install_plan(
        layout,
        &UninstallInfo {
            version,
            install_date: today,
            estimated_size_kb: dir_size_kb(&layout.current()),
        },
    )?;
    registry_plan::apply(&reg, registry)?;
    shortcuts.create(
        &layout.start_menu_shortcut(),
        &layout.main_exe(),
        "",
        &layout.current(),
        PRODUCT_NAME,
    )?;
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests_support {
    use super::*;
    use std::cell::RefCell;
    use std::path::PathBuf;

    #[derive(Default)]
    pub struct RecordingShortcuts {
        pub created: RefCell<Vec<(PathBuf, PathBuf)>>,
        pub fail: bool,
    }

    impl Shortcuts for RecordingShortcuts {
        fn create(
            &self,
            lnk: &Path,
            target: &Path,
            _args: &str,
            _wd: &Path,
            _d: &str,
        ) -> Result<()> {
            if self.fail {
                return Err(UpdateError::Install("shortcut failed"));
            }
            self.created
                .borrow_mut()
                .push((lnk.to_path_buf(), target.to_path_buf()));
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::tests_support::RecordingShortcuts;
    use super::*;
    use crate::apply::MarkerActivity;
    use crate::download::mock::NoSleep;
    use crate::paths::test_layout;
    use crate::registry_plan::{MemoryRegistry, Value};
    use crate::stage::PlainDirs;
    use crate::testutil::TempDir;
    use sha2::{Digest, Sha256};
    use std::io::Write;

    fn payload_zip(version: &str) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let o = zip::write::SimpleFileOptions::default();
        zip.start_file(payload::INFO_FILE, o).unwrap();
        let info = payload::Info {
            version: version.into(),
            bootstrapper_sha256: Some(hex::encode(Sha256::digest(b"BOOT"))),
        };
        zip.write_all(serde_json::to_string(&info).unwrap().as_bytes())
            .unwrap();
        for (name, data) in [
            (
                "app/FairPlay.Shell.exe",
                format!("rust shell {version}").into_bytes(),
            ),
            ("app/FairPlay.Watchdog.exe", b"rust dog".to_vec()),
            ("app/app-assets/manifest.json", b"{}".to_vec()),
        ] {
            zip.start_file(name, o).unwrap();
            zip.write_all(&data).unwrap();
        }
        zip.start_file(payload::BOOTSTRAPPER_ENTRY, o).unwrap();
        zip.write_all(b"BOOT").unwrap();
        zip.finish().unwrap().into_inner()
    }

    struct Fx {
        _t: TempDir,
        layout: Layout,
        reg: MemoryRegistry,
        sc: RecordingShortcuts,
    }

    fn fx() -> Fx {
        let t = TempDir::new("inst");
        let layout = test_layout(t.path());
        Fx {
            _t: t,
            layout,
            reg: MemoryRegistry::default(),
            sc: RecordingShortcuts::default(),
        }
    }

    fn run(f: &mut Fx, version: &str, desktop: bool) -> Result<Installed> {
        let payload = payload_zip(version);
        let activity = MarkerActivity {
            data_dir: f.layout.data_dir(),
        };
        let mut services = InstallServices {
            registry: &mut f.reg,
            shortcuts: &f.sc,
            dirs: &PlainDirs,
            activity: &activity,
            sleeper: &NoSleep,
        };
        install(
            &f.layout,
            &InstallRequest {
                payload: &payload,
                stub: b"MZ setup stub",
                desktop_shortcut: desktop,
                today: "20261206",
                now_unix: 5,
            },
            &mut services,
        )
    }

    #[test]
    fn exam_started_during_staging_preserves_existing_install() {
        struct LockDuringStaging(std::path::PathBuf);
        impl SecureDirs for LockDuringStaging {
            fn create_private(&self, path: &Path) -> std::io::Result<()> {
                fs::create_dir_all(&self.0)?;
                fs::write(self.0.join(crate::paths::ACTIVE_EXAM_MARKER), b"locked")?;
                fs::create_dir_all(path)
            }
        }

        let mut f = fx();
        run(&mut f, "0.9.0", true).unwrap();
        let payload = payload_zip("0.9.1");
        let activity = MarkerActivity {
            data_dir: f.layout.data_dir(),
        };
        let dirs = LockDuringStaging(f.layout.data_dir());
        let result = install(
            &f.layout,
            &InstallRequest {
                payload: &payload,
                stub: b"new installer",
                desktop_shortcut: true,
                today: "20261206",
                now_unix: 10,
            },
            &mut InstallServices {
                registry: &mut f.reg,
                shortcuts: &f.sc,
                dirs: &dirs,
                activity: &activity,
                sleeper: &NoSleep,
            },
        );
        assert!(matches!(result, Err(UpdateError::Refused(_))));
        assert_eq!(fs::read(f.layout.main_exe()).unwrap(), b"rust shell 0.9.0");
        assert_eq!(read_installed_version(&f.layout).as_deref(), Some("0.9.0"));
        assert_eq!(fs::read(f.layout.uninstaller()).unwrap(), b"MZ setup stub");
        assert!(
            f.layout
                .data_dir()
                .join(crate::paths::ACTIVE_EXAM_MARKER)
                .exists()
        );
        assert!(!f.layout.previous().exists());
    }

    #[test]
    fn fresh_install_lays_out_files_registry_and_shortcuts() {
        let mut f = fx();
        let done = run(&mut f, "0.9.0", true).unwrap();
        assert_eq!(done.previous_kind, InstallKind::None);
        assert_eq!(fs::read(f.layout.main_exe()).unwrap(), b"rust shell 0.9.0");
        assert!(
            f.layout
                .current()
                .join("app-assets/manifest.json")
                .is_file()
        );
        assert_eq!(fs::read(f.layout.uninstaller()).unwrap(), b"MZ setup stub");
        assert!(!f.layout.staging().exists() && !f.layout.previous().exists());
        assert_eq!(read_installed_version(&f.layout).as_deref(), Some("0.9.0"));
        assert!(registry_plan::protocol_is_ours(&f.reg, &f.layout.main_exe()).unwrap());
        assert_eq!(
            f.reg
                .get_string(registry_plan::UNINSTALL_KEY, Some("DisplayVersion"))
                .unwrap()
                .as_deref(),
            Some("0.9.0")
        );
        let created: Vec<_> =
            f.sc.created
                .borrow()
                .iter()
                .map(|(l, _)| l.clone())
                .collect();
        assert_eq!(
            created,
            [f.layout.start_menu_shortcut(), f.layout.desktop_shortcut()]
        );
        assert_eq!(done.bootstrapper.as_deref(), Some(&b"BOOT"[..]));
        // no admin-only places: everything is under the temp "user" folders
        assert!(
            f.layout
                .root()
                .starts_with(f.layout.folders().local_app_data.clone())
        );
    }

    #[test]
    fn saved_native_files_and_registry_refuse_update_repair_and_uninstall() {
        let mut f = fx();
        run(&mut f, "0.9.0", true).unwrap();
        fs::create_dir_all(f.layout.data_dir()).unwrap();
        fs::write(f.layout.data_dir().join("offline-answer.dat"), b"answer").unwrap();
        for name in ["native-lock.dat", "native-lock.dev.dat"] {
            let path = f.layout.data_dir().join(name);
            fs::write(&path, b"protected or corrupt saved lock").unwrap();
            assert!(matches!(
                run(&mut f, "0.9.1", true),
                Err(UpdateError::Refused(_))
            ));
            assert!(matches!(
                run(&mut f, "0.9.0", true),
                Err(UpdateError::Refused(_))
            ));
            let activity = MarkerActivity {
                data_dir: f.layout.data_dir(),
            };
            assert!(matches!(
                uninstall(&f.layout, &mut f.reg, &activity),
                Err(UpdateError::Refused(_))
            ));
            assert_eq!(fs::read(f.layout.main_exe()).unwrap(), b"rust shell 0.9.0");
            assert_eq!(fs::read(&path).unwrap(), b"protected or corrupt saved lock");
            fs::remove_file(path).unwrap();
        }
        for key in [
            r"Software\FairPlay\NativeLock",
            r"Software\FairPlay-Dev\NativeLock",
        ] {
            f.reg
                .set(
                    key,
                    Some("state"),
                    &Value::Str("corrupt saved state".into()),
                )
                .unwrap();
            assert!(matches!(
                run(&mut f, "0.9.1", true),
                Err(UpdateError::Refused(_))
            ));
            let activity = MarkerActivity {
                data_dir: f.layout.data_dir(),
            };
            assert!(matches!(
                uninstall(&f.layout, &mut f.reg, &activity),
                Err(UpdateError::Refused(_))
            ));
            assert_eq!(
                f.reg.get_string(key, Some("state")).unwrap().as_deref(),
                Some("corrupt saved state")
            );
            f.reg.set(key, Some("state"), &Value::Dword(0)).unwrap();
            assert!(matches!(
                run(&mut f, "0.9.1", true),
                Err(UpdateError::Refused(_))
            ));
            f.reg.delete_tree(key).unwrap();
        }
        run(&mut f, "0.9.1", true).unwrap();
        assert_eq!(
            fs::read(f.layout.data_dir().join("offline-answer.dat")).unwrap(),
            b"answer"
        );
    }

    #[test]
    fn desktop_shortcut_is_optional() {
        let mut f = fx();
        run(&mut f, "0.9.0", false).unwrap();
        assert_eq!(f.sc.created.borrow().len(), 1);
    }

    #[test]
    fn reinstall_over_this_app_replaces_files_and_keeps_data() {
        let mut f = fx();
        run(&mut f, "0.9.0", true).unwrap();
        fs::create_dir_all(f.layout.data_dir()).unwrap();
        fs::write(f.layout.data_dir().join("offline-answer.dat"), b"sealed").unwrap();
        fs::write(f.layout.current().join("stale.dll"), b"old").unwrap();
        run(&mut f, "0.9.1", true).unwrap();
        assert_eq!(fs::read(f.layout.main_exe()).unwrap(), b"rust shell 0.9.1");
        assert!(!f.layout.current().join("stale.dll").exists());
        assert_eq!(
            fs::read(f.layout.data_dir().join("offline-answer.dat")).unwrap(),
            b"sealed"
        );
    }

    #[test]
    fn setup_uses_the_committed_update_version_and_preserves_unfinished_transactions() {
        let mut f = fx();
        run(&mut f, "0.9.0", false).unwrap();
        let mut journal = apply::Journal {
            state: apply::State::Confirmed,
            from: "0.9.0".into(),
            to: "0.9.2".into(),
            starts: 1,
            updated: 1,
            reason: None,
        };
        journal.write(&f.layout).unwrap();
        fs::write(f.layout.main_exe(), b"rust shell 0.9.2").unwrap();
        assert!(matches!(
            run(&mut f, "0.9.1", false),
            Err(UpdateError::NotNewer)
        ));
        assert_eq!(fs::read(f.layout.main_exe()).unwrap(), b"rust shell 0.9.2");
        for state in [
            apply::State::Staged,
            apply::State::Swapping,
            apply::State::Swapped,
            apply::State::RollingBack,
        ] {
            journal.state = state;
            journal.write(&f.layout).unwrap();
            assert!(matches!(
                run(&mut f, "0.9.3", false),
                Err(UpdateError::Journal(_))
            ));
            let activity = MarkerActivity {
                data_dir: f.layout.data_dir(),
            };
            assert!(matches!(
                uninstall(&f.layout, &mut f.reg, &activity),
                Err(UpdateError::Journal(_))
            ));
            assert_eq!(apply::Journal::load(&f.layout).unwrap().unwrap(), journal);
        }
    }

    #[test]
    fn older_setup_does_not_downgrade() {
        let mut f = fx();
        run(&mut f, "0.9.1", true).unwrap();
        assert!(matches!(
            run(&mut f, "0.9.0", true),
            Err(UpdateError::NotNewer)
        ));
        assert_eq!(fs::read(f.layout.main_exe()).unwrap(), b"rust shell 0.9.1");
        // the same version again is a repair and is allowed
        run(&mut f, "0.9.1", true).unwrap();
    }

    #[test]
    fn install_over_a_csharp_velopack_install_migrates_without_data_loss() {
        let mut f = fx();
        let l = f.layout.clone();
        fs::create_dir_all(l.current()).unwrap();
        fs::write(l.main_exe(), b"csharp shell").unwrap();
        fs::write(l.current().join("FairPlay.Shell.dll"), b"dotnet").unwrap();
        fs::write(l.current().join("hostfxr.dll"), b"dotnet").unwrap();
        fs::write(l.velopack_update_exe(), b"velopack").unwrap();
        fs::create_dir_all(l.root().join("packages")).unwrap();
        fs::write(
            l.root()
                .join("packages")
                .join("FairPlay.Exam-0.8.7-full.nupkg"),
            b"nupkg",
        )
        .unwrap();
        fs::create_dir_all(l.data_dir().join("logs")).unwrap();
        for (n, c) in [
            ("offline-answer.dat", "sealed"),
            ("locked.marker", "{}"),
            ("accessibility-keys.json", "[]"),
            ("policy-journal.json", "{}"),
        ] {
            fs::write(l.data_dir().join(n), c).unwrap();
        }
        f.reg
            .set(
                r"Software\FairPlay\Preferences",
                Some("state"),
                &Value::Str("counters".into()),
            )
            .unwrap();
        f.reg
            .set(
                registry_plan::UNINSTALL_KEY,
                Some("UninstallString"),
                &Value::Str("\"x\\Update.exe\" --uninstall".into()),
            )
            .unwrap();
        let before = migration::inventory(&l).unwrap();
        // a lock marker is present, so the install is refused...
        assert!(matches!(
            run(&mut f, "0.9.0", true),
            Err(UpdateError::Refused(_))
        ));
        assert_eq!(fs::read(l.main_exe()).unwrap(), b"csharp shell");
        // ...and goes through once the lock is gone (the marker is data of the C# app: the test removes it first)
        fs::remove_file(l.data_dir().join("locked.marker")).unwrap();
        let before = {
            let mut b = before;
            b.0.remove("locked.marker");
            b
        };
        let done = run(&mut f, "0.9.0", true).unwrap();
        assert_eq!(done.previous_kind, InstallKind::Velopack);
        assert_eq!(fs::read(l.main_exe()).unwrap(), b"rust shell 0.9.0");
        assert!(
            !l.current().join("FairPlay.Shell.dll").exists(),
            "the .NET files must not remain"
        );
        assert!(!l.velopack_update_exe().exists() && !l.root().join("packages").exists());
        let after = migration::inventory(&l).unwrap();
        let after_without_record: migration::DataInventory = migration::DataInventory(
            after
                .0
                .iter()
                .filter(|(k, _)| k.as_str() != migration::MIGRATION_RECORD)
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        );
        assert!(migration::data_lost(&before, &after_without_record).is_empty());
        assert!(migration::migration_recorded(&l));
        assert_eq!(
            f.reg
                .get_string(r"Software\FairPlay\Preferences", Some("state"))
                .unwrap()
                .as_deref(),
            Some("counters")
        );
        // the Velopack Settings entry was taken over (same key), now pointing at our uninstaller
        let cmd = f
            .reg
            .get_string(registry_plan::UNINSTALL_KEY, Some("UninstallString"))
            .unwrap()
            .unwrap();
        assert!(cmd.contains("Uninstall.exe"));
    }

    #[test]
    fn a_failure_after_the_swap_restores_the_old_version() {
        let mut f = fx();
        run(&mut f, "0.9.0", true).unwrap();
        let registry = f.reg.values.clone();
        fs::write(f.layout.uninstaller(), b"original uninstaller").unwrap();
        fs::create_dir_all(f.layout.start_menu_shortcut().parent().unwrap()).unwrap();
        fs::write(f.layout.start_menu_shortcut(), b"original shortcut").unwrap();
        f.sc = RecordingShortcuts {
            fail: true,
            ..Default::default()
        };
        assert!(run(&mut f, "0.9.1", true).is_err());
        assert_eq!(fs::read(f.layout.main_exe()).unwrap(), b"rust shell 0.9.0");
        assert_eq!(f.reg.values, registry);
        assert_eq!(
            fs::read(f.layout.uninstaller()).unwrap(),
            b"original uninstaller"
        );
        assert_eq!(
            fs::read(f.layout.start_menu_shortcut()).unwrap(),
            b"original shortcut"
        );
        assert_eq!(read_installed_version(&f.layout).as_deref(), Some("0.9.0"));
        assert!(!f.layout.previous().exists() && !f.layout.staging().exists());
    }

    #[test]
    fn a_failed_fresh_install_leaves_no_current_folder() {
        let mut f = fx();
        f.sc = RecordingShortcuts {
            fail: true,
            ..Default::default()
        };
        assert!(run(&mut f, "0.9.0", true).is_err());
        assert!(!f.layout.current().exists());
        assert!(!f.layout.uninstaller().exists());
        assert!(!f.layout.start_menu_shortcut().exists());
        assert!(f.reg.values.is_empty());
    }

    struct FailingRemoval {
        inner: MemoryRegistry,
        failed: bool,
        fail_flush: std::cell::Cell<bool>,
    }

    impl Registry for FailingRemoval {
        fn set(&mut self, key: &str, name: Option<&str>, value: &Value) -> Result<()> {
            self.inner.set(key, name, value)
        }
        fn get_string(&self, key: &str, name: Option<&str>) -> Result<Option<String>> {
            self.inner.get_string(key, name)
        }
        fn get_value(&self, key: &str, name: Option<&str>) -> Result<Option<Value>> {
            self.inner.get_value(key, name)
        }
        fn delete_value(&mut self, key: &str, name: Option<&str>) -> Result<()> {
            self.inner.delete_value(key, name)
        }
        fn read_tree(&self, key: &str) -> Result<Vec<registry_plan::KeyWrite>> {
            self.inner.read_tree(key)
        }
        fn flush(&self) -> Result<()> {
            if self.fail_flush.replace(false) {
                return Err(UpdateError::Registry("injected flush failure".into()));
            }
            self.inner.flush()
        }
        fn delete_tree(&mut self, key: &str) -> Result<()> {
            self.inner.delete_tree(key)?;
            if !self.failed {
                self.failed = true;
                return Err(UpdateError::Registry("injected post-delete failure".into()));
            }
            Ok(())
        }
    }

    #[test]
    fn a_partial_uninstall_registry_failure_restores_the_original_installation() {
        let mut f = fx();
        run(&mut f, "0.9.0", true).unwrap();
        f.reg
            .set(
                &format!("{}\\Custom", registry_plan::UNINSTALL_KEY),
                Some("blob"),
                &Value::Raw {
                    kind: 3,
                    bytes: vec![0, 255, 1],
                },
            )
            .unwrap();
        let expected = f.reg.values.clone();
        let mut registry = FailingRemoval {
            inner: f.reg,
            failed: false,
            fail_flush: std::cell::Cell::new(false),
        };
        let activity = MarkerActivity {
            data_dir: f.layout.data_dir(),
        };
        assert!(uninstall(&f.layout, &mut registry, &activity).is_err());
        assert_eq!(registry.inner.values, expected);
        assert_eq!(fs::read(f.layout.main_exe()).unwrap(), b"rust shell 0.9.0");
        assert!(f.layout.uninstaller().is_file());
        assert!(!crate::setup_transaction::pending(&f.layout));
        uninstall(&f.layout, &mut registry, &activity).unwrap();
        assert!(!f.layout.root().exists());
    }

    #[test]
    fn failed_final_registration_flush_restores_the_prior_install() {
        let mut f = fx();
        run(&mut f, "0.9.0", true).unwrap();
        let expected = f.reg.values.clone();
        let mut registry = FailingRemoval {
            inner: f.reg,
            failed: true,
            fail_flush: std::cell::Cell::new(true),
        };
        let payload = payload_zip("0.9.1");
        let activity = MarkerActivity {
            data_dir: f.layout.data_dir(),
        };
        let result = install(
            &f.layout,
            &InstallRequest {
                payload: &payload,
                stub: b"new uninstaller",
                desktop_shortcut: false,
                today: "20261206",
                now_unix: 1,
            },
            &mut InstallServices {
                registry: &mut registry,
                shortcuts: &f.sc,
                dirs: &PlainDirs,
                activity: &activity,
                sleeper: &NoSleep,
            },
        );
        assert!(result.is_err());
        assert_eq!(fs::read(f.layout.main_exe()).unwrap(), b"rust shell 0.9.0");
        assert_eq!(registry.inner.values, expected);
        assert_eq!(read_installed_version(&f.layout).as_deref(), Some("0.9.0"));
        assert!(!crate::setup_transaction::pending(&f.layout));
        assert!(!f.layout.previous().exists());
    }

    struct InterruptedShortcut;
    impl Shortcuts for InterruptedShortcut {
        fn create(&self, _: &Path, _: &Path, _: &str, _: &Path, _: &str) -> Result<()> {
            panic!("simulated installer termination");
        }
    }

    #[test]
    fn a_later_setup_run_recovers_a_registration_interruption_from_disk() {
        let mut f = fx();
        run(&mut f, "0.9.0", true).unwrap();
        let expected = f.reg.values.clone();
        let payload = payload_zip("0.9.1");
        let activity = MarkerActivity {
            data_dir: f.layout.data_dir(),
        };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            install(
                &f.layout,
                &InstallRequest {
                    payload: &payload,
                    stub: b"new uninstaller",
                    desktop_shortcut: false,
                    today: "20261206",
                    now_unix: 1,
                },
                &mut InstallServices {
                    registry: &mut f.reg,
                    shortcuts: &InterruptedShortcut,
                    dirs: &PlainDirs,
                    activity: &activity,
                    sleeper: &NoSleep,
                },
            )
        }));
        assert!(result.is_err());
        assert!(crate::setup_transaction::pending(&f.layout));
        assert_eq!(fs::read(f.layout.main_exe()).unwrap(), b"rust shell 0.9.1");
        crate::setup_transaction::recover(&f.layout, &mut f.reg, &NoSleep).unwrap();
        assert_eq!(fs::read(f.layout.main_exe()).unwrap(), b"rust shell 0.9.0");
        assert_eq!(f.reg.values, expected);
        run(&mut f, "0.9.1", true).unwrap();
        assert_eq!(fs::read(f.layout.main_exe()).unwrap(), b"rust shell 0.9.1");
    }

    #[test]
    fn install_is_refused_during_a_lock() {
        let mut f = fx();
        fs::create_dir_all(f.layout.data_dir()).unwrap();
        fs::write(f.layout.data_dir().join("prelock.marker"), b"{}").unwrap();
        assert!(matches!(
            run(&mut f, "0.9.0", true),
            Err(UpdateError::Refused(_))
        ));
        assert!(!f.layout.root().exists());
    }

    #[test]
    fn a_failed_placement_leaves_no_staging_folder() {
        let mut f = fx();
        run(&mut f, "0.9.0", true).unwrap();
        // a file in the way of the swap makes the second rename impossible
        fs::create_dir_all(f.layout.previous()).unwrap();
        let payload = payload_zip("0.9.1");
        let activity = MarkerActivity {
            data_dir: f.layout.data_dir(),
        };
        // an unreadable payload fails before the swap; staging must not linger
        let mut services = InstallServices {
            registry: &mut f.reg,
            shortcuts: &f.sc,
            dirs: &PlainDirs,
            activity: &activity,
            sleeper: &NoSleep,
        };
        let mut broken = payload.clone();
        let n = broken.len();
        broken.truncate(n - 30);
        let r = install(
            &f.layout,
            &InstallRequest {
                payload: &broken,
                stub: b"x",
                desktop_shortcut: false,
                today: "20261206",
                now_unix: 1,
            },
            &mut services,
        );
        assert!(r.is_err());
        assert!(!f.layout.staging().exists());
        assert_eq!(fs::read(f.layout.main_exe()).unwrap(), b"rust shell 0.9.0");
    }

    #[test]
    fn a_corrupt_payload_changes_nothing() {
        let mut f = fx();
        run(&mut f, "0.9.0", true).unwrap();
        let activity = MarkerActivity {
            data_dir: f.layout.data_dir(),
        };
        let mut services = InstallServices {
            registry: &mut f.reg,
            shortcuts: &f.sc,
            dirs: &PlainDirs,
            activity: &activity,
            sleeper: &NoSleep,
        };
        let r = install(
            &f.layout,
            &InstallRequest {
                payload: b"not a zip",
                stub: b"x",
                desktop_shortcut: false,
                today: "20261206",
                now_unix: 1,
            },
            &mut services,
        );
        assert!(r.is_err());
        assert_eq!(fs::read(f.layout.main_exe()).unwrap(), b"rust shell 0.9.0");
    }

    #[test]
    fn uninstall_removes_the_app_but_preserves_unrelated_offline_data() {
        let mut f = fx();
        run(&mut f, "0.9.0", true).unwrap();
        fs::create_dir_all(f.layout.data_dir()).unwrap();
        fs::write(f.layout.data_dir().join("offline-answer.dat"), b"sealed").unwrap();
        f.reg
            .set(
                r"Software\FairPlay\Preferences",
                Some("state"),
                &Value::Str("counters".into()),
            )
            .unwrap();
        fs::create_dir_all(f.layout.folders().start_menu_programs.clone()).unwrap();
        fs::write(f.layout.start_menu_shortcut(), b"lnk").unwrap();
        let activity = MarkerActivity {
            data_dir: f.layout.data_dir(),
        };
        let r = uninstall(&f.layout, &mut f.reg, &activity).unwrap();
        assert!(!f.layout.current().exists());
        assert!(!f.layout.start_menu_shortcut().exists());
        assert!(
            f.reg
                .get_string(registry_plan::UNINSTALL_KEY, Some("DisplayName"))
                .unwrap()
                .is_none()
        );
        assert!(!registry_plan::protocol_is_ours(&f.reg, &f.layout.main_exe()).unwrap());
        assert_eq!(
            fs::read(f.layout.data_dir().join("offline-answer.dat")).unwrap(),
            b"sealed"
        );
        assert!(
            f.reg
                .get_string(r"Software\FairPlay\Preferences", Some("state"))
                .unwrap()
                .is_some()
        );
        // on this platform nothing locks the running file, so it was removed too
        assert!(!r.self_left_behind);
    }

    #[test]
    fn uninstall_is_refused_while_locked() {
        let mut f = fx();
        run(&mut f, "0.9.0", true).unwrap();
        fs::create_dir_all(f.layout.data_dir()).unwrap();
        fs::write(f.layout.data_dir().join("locked.marker"), b"{}").unwrap();
        let activity = MarkerActivity {
            data_dir: f.layout.data_dir(),
        };
        assert!(matches!(
            uninstall(&f.layout, &mut f.reg, &activity),
            Err(UpdateError::Refused(_))
        ));
        assert!(f.layout.main_exe().exists());
        assert!(registry_plan::protocol_is_ours(&f.reg, &f.layout.main_exe()).unwrap());
    }

    #[test]
    fn repair_rewrites_registration_only_when_installed() {
        let mut f = fx();
        assert!(repair_registration(&f.layout, "0.9.0", &mut f.reg, &f.sc, "20261206").is_err());
        run(&mut f, "0.9.0", false).unwrap();
        f.reg.delete_tree(registry_plan::PROTOCOL_KEY).unwrap();
        repair_registration(&f.layout, "0.9.0", &mut f.reg, &f.sc, "20261206").unwrap();
        assert!(registry_plan::protocol_is_ours(&f.reg, &f.layout.main_exe()).unwrap());
    }
}
