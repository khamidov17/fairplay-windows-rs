use crate::apply::{directory_present, swap_back};
use crate::download::Sleeper;
use crate::error::{Result, UpdateError};
use crate::fsutil::{read_limited, remove_dir_all_if_exists, remove_file_if_exists, write_atomic};
use crate::install::RegistrationFiles;
use crate::paths::Layout;
use crate::registry_plan::{
    Registry, RegistrySnapshot, RegistryTrees, UninstallInfo, install_plan,
};
use serde::{Deserialize, Serialize};
use std::fs;

const FILE: &str = "setup-transaction.json";
const MAX_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Operation {
    Install {
        manifest: crate::extract::Manifest,
        had_current: bool,
        velopack: bool,
    },
    Uninstall {
        had_current: bool,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum SavedRegistry {
    Values(RegistrySnapshot),
    Trees(RegistryTrees),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Transaction {
    format: u32,
    operation: Operation,
    committed: bool,
    files: RegistrationFiles,
    registry: SavedRegistry,
}

impl Transaction {
    pub(crate) fn install(
        layout: &Layout,
        manifest: crate::extract::Manifest,
        had_current: bool,
        velopack: bool,
        files: RegistrationFiles,
        registry: RegistrySnapshot,
    ) -> Result<Self> {
        let transaction = Self {
            format: 1,
            operation: Operation::Install {
                manifest,
                had_current,
                velopack,
            },
            committed: false,
            files,
            registry: SavedRegistry::Values(registry),
        };
        transaction.begin(layout)?;
        Ok(transaction)
    }

    pub(crate) fn uninstall(
        layout: &Layout,
        had_current: bool,
        files: RegistrationFiles,
        registry: RegistryTrees,
    ) -> Result<Self> {
        let transaction = Self {
            format: 1,
            operation: Operation::Uninstall { had_current },
            committed: false,
            files,
            registry: SavedRegistry::Trees(registry),
        };
        transaction.begin(layout)?;
        Ok(transaction)
    }

    fn valid(&self, layout: &Layout) -> bool {
        if self.format != 1 || !self.files.validates(layout) {
            return false;
        }
        match (&self.operation, &self.registry) {
            (Operation::Install { manifest, .. }, SavedRegistry::Values(values)) => {
                let version = &manifest.version;
                crate::paths::valid_version_component(version)
                    && !manifest.files.is_empty()
                    && manifest.files.len() <= crate::extract::MAX_ENTRIES
                    && manifest.files.iter().all(|entry| {
                        crate::extract::clean_relative_path(&entry.path).as_deref()
                            == Some(entry.path.as_str())
                            && entry.sha256.len() == 64
                            && entry.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
                            && entry.size <= crate::extract::MAX_FILE_BYTES
                    })
                    && install_plan(
                        layout,
                        &UninstallInfo {
                            version,
                            install_date: "",
                            estimated_size_kb: 0,
                        },
                    )
                    .is_ok_and(|plan| values.validates(&plan))
            }
            (Operation::Uninstall { .. }, SavedRegistry::Trees(trees)) => trees.validates(),
            _ => false,
        }
    }

    fn begin(&self, layout: &Layout) -> Result<()> {
        if load(layout)?.is_some() {
            return Err(UpdateError::Install("earlier setup needs recovery"));
        }
        self.write(layout)
    }

    fn write(&self, layout: &Layout) -> Result<()> {
        if !self.valid(layout) {
            return Err(UpdateError::Install("invalid setup transaction"));
        }
        let bytes = serde_json::to_vec(self)
            .map_err(|_| UpdateError::Install("setup transaction encoding"))?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(UpdateError::Install("setup transaction too large"));
        }
        let path = layout.root().join(FILE);
        write_atomic(&path, &bytes)?;
        if read_limited(&path, MAX_BYTES)? != bytes {
            return Err(UpdateError::Install("setup transaction readback failed"));
        }
        Ok(())
    }

    pub(crate) fn commit(&mut self, layout: &Layout) -> Result<()> {
        self.committed = true;
        self.write(layout)
    }
}

fn load(layout: &Layout) -> Result<Option<Transaction>> {
    let path = layout.root().join(FILE);
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(UpdateError::Install("setup journal is a reparse point"));
        }
    }
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err(UpdateError::Install("setup journal is not a regular file"));
    }
    let bytes = read_limited(&path, MAX_BYTES)?;
    let transaction: Transaction = serde_json::from_slice(&bytes)
        .map_err(|_| UpdateError::Install("corrupt setup transaction"))?;
    if !transaction.valid(layout) {
        return Err(UpdateError::Install("invalid setup transaction"));
    }
    Ok(Some(transaction))
}

pub(crate) fn pending(layout: &Layout) -> bool {
    !matches!(fs::symlink_metadata(layout.root().join(FILE)), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
}

pub(crate) fn recover(
    layout: &Layout,
    registry: &mut dyn Registry,
    sleeper: &dyn Sleeper,
) -> Result<bool> {
    if !pending(layout) {
        return Ok(false);
    }
    #[cfg(windows)]
    let root = crate::win::secure_dir::InstallRootGuard::acquire(&layout.root())?;
    let Some(transaction) = load(layout)? else {
        return Ok(false);
    };
    if transaction.committed {
        match transaction.operation {
            Operation::Install {
                ref manifest,
                velopack,
                ..
            } => {
                if !directory_present(&layout.current())? {
                    return Err(UpdateError::Install("committed installation is missing"));
                }
                crate::extract::verify_tree(&layout.current(), manifest)?;
                remove_dir_all_if_exists(&layout.previous())?;
                remove_dir_all_if_exists(&layout.staging())?;
                remove_dir_all_if_exists(&layout.helper_dir())?;
                remove_file_if_exists(&layout.journal())?;
                remove_file_if_exists(&layout.health_file())?;
                if velopack {
                    remove_file_if_exists(&layout.velopack_update_exe())?;
                    remove_dir_all_if_exists(&layout.root().join("packages"))?;
                }
            }
            Operation::Uninstall { .. } => {
                for entry in fs::read_dir(layout.root())? {
                    let entry = entry?;
                    if entry.file_name() == FILE {
                        continue;
                    }
                    if entry.file_type()?.is_dir() {
                        remove_dir_all_if_exists(&entry.path())?;
                    } else {
                        remove_file_if_exists(&entry.path())?;
                    }
                }
            }
        }
    } else {
        let current = directory_present(&layout.current())?;
        match transaction.operation {
            Operation::Install { had_current, .. } => {
                let previous = directory_present(&layout.previous())?;
                match (had_current, current, previous) {
                    (true, _, true) => swap_back(layout, sleeper)?,
                    (true, true, false) => {}
                    (false, _, false) => remove_dir_all_if_exists(&layout.current())?,
                    _ => return Err(UpdateError::Install("ambiguous setup recovery")),
                }
            }
            Operation::Uninstall { had_current } => {
                let removed = layout.root().join("removing");
                let removed_present = directory_present(&removed)?;
                match (had_current, current, removed_present) {
                    (true, false, true) => fs::rename(removed, layout.current())?,
                    (true, true, false) | (false, false, false) => {}
                    _ => return Err(UpdateError::Install("ambiguous uninstall recovery")),
                }
            }
        }
        match &transaction.registry {
            SavedRegistry::Values(values) => values.restore(registry)?,
            SavedRegistry::Trees(trees) => trees.restore(registry)?,
        }
        registry.flush()?;
        transaction.files.restore()?;
        remove_dir_all_if_exists(&layout.staging())?;
    }
    remove_file_if_exists(&layout.root().join(FILE))?;
    #[cfg(windows)]
    drop(root);
    if matches!(transaction.operation, Operation::Uninstall { .. }) && transaction.committed {
        let _ = fs::remove_dir(layout.root());
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::download::mock::NoSleep;
    use crate::paths::{MAIN_EXE, test_layout};
    use crate::registry_plan::{self, MemoryRegistry, Value};
    use crate::testutil::TempDir;

    fn installed(layout: &Layout) -> MemoryRegistry {
        fs::create_dir_all(layout.current()).unwrap();
        fs::write(layout.main_exe(), b"old app").unwrap();
        fs::write(layout.uninstaller(), b"old uninstaller").unwrap();
        fs::create_dir_all(layout.data_dir()).unwrap();
        fs::write(layout.data_dir().join("answers.dat"), b"keep answers").unwrap();
        let mut registry = MemoryRegistry::default();
        registry_plan::apply(&plan(layout), &mut registry).unwrap();
        registry
            .set(
                registry_plan::UNINSTALL_KEY,
                Some("custom"),
                &Value::Raw {
                    kind: 3,
                    bytes: vec![0, 255, 1],
                },
            )
            .unwrap();
        registry
    }

    fn plan(layout: &Layout) -> registry_plan::RegistryPlan {
        install_plan(
            layout,
            &UninstallInfo {
                version: "1.1.0",
                install_date: "20261206",
                estimated_size_kb: 3,
            },
        )
        .unwrap()
    }

    fn manifest() -> crate::extract::Manifest {
        use sha2::Digest;
        crate::extract::Manifest {
            version: "1.1.0".into(),
            files: vec![crate::extract::FileEntry {
                path: MAIN_EXE.into(),
                sha256: hex::encode(sha2::Sha256::digest(b"new app")),
                size: 7,
            }],
        }
    }

    fn begin_install(layout: &Layout, registry: &MemoryRegistry) -> Transaction {
        let files = RegistrationFiles::capture(layout).unwrap();
        let snapshot = RegistrySnapshot::capture(&plan(layout), registry).unwrap();
        Transaction::install(layout, manifest(), true, false, files, snapshot).unwrap()
    }

    #[test]
    fn durable_install_record_recovers_every_rename_and_partial_registration_point() {
        for point in 0..4 {
            let temp = TempDir::new("setup-crash");
            let layout = test_layout(temp.path());
            let mut registry = installed(&layout);
            let expected = registry.values.clone();
            let transaction = begin_install(&layout, &registry);
            if point >= 1 {
                fs::rename(layout.current(), layout.previous()).unwrap();
            }
            if point >= 2 {
                fs::create_dir(layout.current()).unwrap();
                fs::write(layout.main_exe(), b"new app").unwrap();
            }
            if point >= 3 {
                fs::write(layout.uninstaller(), b"new uninstaller").unwrap();
                registry
                    .set(
                        registry_plan::UNINSTALL_KEY,
                        Some("DisplayVersion"),
                        &Value::Str("new version".into()),
                    )
                    .unwrap();
            }
            drop(transaction);
            assert_eq!(
                crate::apply::startup_check(&layout, "1.1.0", 1),
                crate::apply::StartupAction::SetupRecoveryRequired
            );
            assert!(recover(&layout, &mut registry, &NoSleep).unwrap());
            assert_eq!(fs::read(layout.main_exe()).unwrap(), b"old app");
            assert_eq!(fs::read(layout.uninstaller()).unwrap(), b"old uninstaller");
            assert_eq!(registry.values, expected);
            assert!(!pending(&layout));
            assert!(!recover(&layout, &mut registry, &NoSleep).unwrap());
            assert_eq!(
                fs::read(layout.data_dir().join("answers.dat")).unwrap(),
                b"keep answers"
            );
        }
    }

    #[test]
    fn committed_install_cleanup_never_rolls_back_the_new_version() {
        let temp = TempDir::new("setup-committed");
        let layout = test_layout(temp.path());
        let mut registry = installed(&layout);
        let mut transaction = begin_install(&layout, &registry);
        fs::rename(layout.current(), layout.previous()).unwrap();
        fs::create_dir(layout.current()).unwrap();
        fs::write(layout.main_exe(), b"new app").unwrap();
        transaction.commit(&layout).unwrap();
        drop(transaction);
        recover(&layout, &mut registry, &NoSleep).unwrap();
        assert_eq!(fs::read(layout.main_exe()).unwrap(), b"new app");
        assert!(!layout.previous().exists());
    }

    #[test]
    fn committed_but_damaged_install_preserves_previous_and_recovery_evidence() {
        let temp = TempDir::new("setup-damaged-commit");
        let layout = test_layout(temp.path());
        let mut registry = installed(&layout);
        let mut transaction = begin_install(&layout, &registry);
        fs::rename(layout.current(), layout.previous()).unwrap();
        transaction.commit(&layout).unwrap();
        assert!(recover(&layout, &mut registry, &NoSleep).is_err());
        assert_eq!(
            fs::read(layout.previous().join(MAIN_EXE)).unwrap(),
            b"old app"
        );
        assert!(pending(&layout));
        fs::create_dir(layout.current()).unwrap();
        fs::write(layout.main_exe(), b"damaged app").unwrap();
        assert!(recover(&layout, &mut registry, &NoSleep).is_err());
        assert_eq!(
            fs::read(layout.previous().join(MAIN_EXE)).unwrap(),
            b"old app"
        );
        assert!(pending(&layout));
    }

    #[cfg(windows)]
    #[test]
    fn junction_install_root_or_ancestor_never_replays_an_external_setup_journal() {
        for ancestor in [false, true] {
            let temp = TempDir::new("setup-junction");
            let layout = test_layout(temp.path());
            let mut registry = installed(&layout);
            let transaction = begin_install(&layout, &registry);
            drop(transaction);
            let source = if ancestor {
                layout.folders().local_app_data.clone()
            } else {
                layout.root()
            };
            let external = temp.path().join("external");
            fs::rename(&source, &external).unwrap();
            let status = std::process::Command::new("cmd.exe")
                .args(["/d", "/c", "mklink", "/J"])
                .arg(&source)
                .arg(&external)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(status.success());
            let target_root = if ancestor {
                external.join(crate::paths::PACK_ID)
            } else {
                external.clone()
            };
            let before = fs::read(target_root.join(FILE)).unwrap();
            assert!(recover(&layout, &mut registry, &NoSleep).is_err());
            assert_eq!(
                fs::read(target_root.join("current").join(MAIN_EXE)).unwrap(),
                b"old app"
            );
            assert_eq!(fs::read(target_root.join(FILE)).unwrap(), before);
            fs::remove_dir(source).unwrap();
        }
    }

    #[test]
    fn uninstall_recovery_restores_original_files_and_custom_registry_values() {
        for committed in [false, true] {
            let temp = TempDir::new("uninstall-crash");
            let layout = test_layout(temp.path());
            let mut registry = installed(&layout);
            let expected = registry.values.clone();
            let removal = registry_plan::removal_plan(&registry, &layout, true).unwrap();
            let mut transaction = Transaction::uninstall(
                &layout,
                true,
                RegistrationFiles::capture(&layout).unwrap(),
                RegistryTrees::capture(&removal, &registry).unwrap(),
            )
            .unwrap();
            fs::rename(layout.current(), layout.root().join("removing")).unwrap();
            registry_plan::remove(&removal, &mut registry).unwrap();
            if committed {
                transaction.commit(&layout).unwrap();
            }
            drop(transaction);
            recover(&layout, &mut registry, &NoSleep).unwrap();
            if committed {
                assert!(!layout.root().exists());
                assert!(registry.values.is_empty());
            } else {
                assert_eq!(fs::read(layout.main_exe()).unwrap(), b"old app");
                assert_eq!(registry.values, expected);
            }
            assert_eq!(
                fs::read(layout.data_dir().join("answers.dat")).unwrap(),
                b"keep answers"
            );
        }
    }

    #[test]
    fn corrupted_or_redirected_setup_snapshot_is_retained_without_effects() {
        let temp = TempDir::new("setup-corrupt");
        let layout = test_layout(temp.path());
        let mut registry = installed(&layout);
        let transaction = begin_install(&layout, &registry);
        let mut value = serde_json::to_value(transaction).unwrap();
        value["files"][0][0] = serde_json::json!(temp.path().join("outside"));
        fs::write(
            layout.root().join(FILE),
            serde_json::to_vec(&value).unwrap(),
        )
        .unwrap();
        assert!(recover(&layout, &mut registry, &NoSleep).is_err());
        assert!(pending(&layout));
        assert_eq!(fs::read(layout.main_exe()).unwrap(), b"old app");
        assert!(!temp.path().join("outside").exists());
        fs::write(layout.root().join(FILE), b"broken json").unwrap();
        assert!(recover(&layout, &mut registry, &NoSleep).is_err());
        assert_eq!(fs::read(layout.root().join(FILE)).unwrap(), b"broken json");
    }

    #[test]
    fn interrupted_fresh_install_removes_only_its_new_application_files() {
        let temp = TempDir::new("setup-fresh-crash");
        let layout = test_layout(temp.path());
        let mut registry = MemoryRegistry::default();
        let transaction = Transaction::install(
            &layout,
            manifest(),
            false,
            false,
            RegistrationFiles::capture(&layout).unwrap(),
            RegistrySnapshot::capture(&plan(&layout), &registry).unwrap(),
        )
        .unwrap();
        fs::create_dir_all(layout.current()).unwrap();
        fs::write(layout.current().join(MAIN_EXE), b"fresh app").unwrap();
        registry_plan::apply(&plan(&layout), &mut registry).unwrap();
        drop(transaction);
        recover(&layout, &mut registry, &NoSleep).unwrap();
        assert!(!layout.current().exists());
        assert!(registry.values.is_empty());
        assert!(!pending(&layout));
    }
}
