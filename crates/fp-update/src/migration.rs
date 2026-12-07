//! Moving an existing C# (Velopack) install into this app with no data loss.
//!
//! Two ways in, both ending in the same state:
//! 1. **Server update.** The server's `feed_url` folder serves a Velopack `releases.win.json` and a
//!    `FairPlay.Exam-<v>-full.nupkg` whose `lib/app` holds the Rust app. The C# app's own updater downloads it, checks
//!    the hashes, and Velopack's `Update.exe` swaps `%LocalAppData%\FairPlay.Exam\current` and starts the new
//!    `FairPlay.Shell.exe --veloapp-updated <v>`; [`crate::hooks`] + [`run_hook`] register the URL protocol and write the
//!    migration record. Velopack's `Update.exe`, its Settings entry and its shortcuts keep working.
//! 2. **Run the new Setup** over the old install ([`crate::install::install`]): `current\` is replaced, Velopack's
//!    leftovers are removed and the uninstall entry (same key) is taken over.
//!
//! What must be kept (never in a folder that is replaced, never touched by this crate), from the C# source
//! (`LockMarker.DefaultFolder`, `NativeLockStores`, `PrivateProfile`):
//! * `%LocalAppData%\FairPlay\` entire folder: `native-lock.dat` / `native-lock.dev.dat` (DPAPI copy of the lock state,
//!   with the verifier), `locked.marker`, `prelock.marker`, `taskbar-hidden.flag`, `policy-journal.json`,
//!   `machine-policy-journal.json`, `hidden-windows.json`, `accessibility-keys.json`, `update-answer.json`, the
//!   homework remember store, `logs\`, `crash.log`;
//! * `HKCU\Software\FairPlay\NativeLock` and `HKCU\Software\FairPlay-Dev\NativeLock` (the registry copy of the lock
//!   state: deleting only one copy costs the student a penalty, so both stay);
//! * the CNG device key (a per-user key container, outside the install folder);
//! * WebView2 profiles are temporary (`%TEMP%\FairPlayWeb-*`) and nothing there is migrated.

use crate::error::Result;
use crate::fsutil::{read_limited, remove_file_if_exists, write_atomic};
use crate::hooks::HookWork;
use crate::install::Shortcuts;
use crate::paths::{InstallKind, Layout, PRODUCT_NAME};
use crate::registry_plan::{self, Registry};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

/// Files the C# app keeps in the data folder (for the inventory and the report; the whole folder is kept regardless).
pub const KNOWN_DATA_FILES: &[&str] = &[
    "native-lock.dat",
    "native-lock.dev.dat",
    "locked.marker",
    "prelock.marker",
    "taskbar-hidden.flag",
    "policy-journal.json",
    "machine-policy-journal.json",
    "hidden-windows.json",
    "accessibility-keys.json",
    "update-answer.json",
    "crash.log",
];

pub const MIGRATION_RECORD: &str = "migrated-to-rust.json";

/// File name -> SHA-256 of every regular file under the data folder (relative, `/`-separated).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DataInventory(pub BTreeMap<String, String>);

fn walk(dir: &Path, base: &Path, out: &mut BTreeMap<String, String>, depth: u32) -> io::Result<()> {
    if depth > 8 || out.len() > 20_000 {
        return Ok(());
    }
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() {
            walk(&path, base, out, depth + 1)?;
        } else if kind.is_file() {
            let relative = path
                .strip_prefix(base)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if relative.eq_ignore_ascii_case("exam-update.gate") {
                continue;
            }
            let mut file = fs::File::open(&path)?;
            let mut hasher = Sha256::new();
            io::copy(&mut file, &mut hasher)?;
            out.insert(relative, hex::encode(hasher.finalize()));
        }
    }
    Ok(())
}

pub fn inventory(layout: &Layout) -> io::Result<DataInventory> {
    let mut map = BTreeMap::new();
    walk(&layout.data_dir(), &layout.data_dir(), &mut map, 0)?;
    Ok(DataInventory(map))
}

/// Every file in `before` must still exist unchanged in `after`, except those the app itself is expected to rewrite
/// during a run (`update-answer.json`, logs): a migration test or a post-migration self-check uses this.
pub fn data_lost(before: &DataInventory, after: &DataInventory) -> Vec<String> {
    before
        .0
        .iter()
        .filter(|(name, hash)| {
            let volatile = name.starts_with("logs/")
                || name.as_str() == "update-answer.json"
                || name.as_str() == "crash.log"
                || name.as_str() == MIGRATION_RECORD;
            !volatile && after.0.get(*name) != Some(*hash)
        })
        .map(|(name, _)| name.clone())
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    ReplaceCurrentFolder,
    RemoveVelopackLeftovers,
    TakeOverUninstallEntry,
    RegisterProtocol,
    EnsureStartMenuShortcut,
    WriteMigrationRecord,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationPlan {
    pub from: InstallKind,
    pub steps: Vec<Step>,
    /// Always the same: nothing in these places is touched.
    pub keep: Vec<&'static str>,
}

pub fn keep_list() -> Vec<&'static str> {
    let mut keep = vec![r"%LocalAppData%\FairPlay\ (whole folder)"];
    keep.extend(registry_plan::PRESERVED_KEYS.iter().copied());
    keep.push("CNG device key container");
    keep
}

/// What an install/update does depending on what is installed now.
pub fn plan(kind: InstallKind, via_velopack_hook: bool) -> MigrationPlan {
    use Step::*;
    let steps = match (kind, via_velopack_hook) {
        (InstallKind::Velopack, true) => vec![
            RegisterProtocol,
            EnsureStartMenuShortcut,
            WriteMigrationRecord,
        ],
        (InstallKind::Velopack, false) => vec![
            ReplaceCurrentFolder,
            RemoveVelopackLeftovers,
            TakeOverUninstallEntry,
            RegisterProtocol,
            EnsureStartMenuShortcut,
            WriteMigrationRecord,
        ],
        (InstallKind::Native | InstallKind::Broken, _) => {
            vec![
                ReplaceCurrentFolder,
                TakeOverUninstallEntry,
                RegisterProtocol,
                EnsureStartMenuShortcut,
            ]
        }
        (InstallKind::None, _) => vec![
            ReplaceCurrentFolder,
            TakeOverUninstallEntry,
            RegisterProtocol,
            EnsureStartMenuShortcut,
        ],
    };
    MigrationPlan {
        from: kind,
        steps,
        keep: keep_list(),
    }
}

#[derive(Serialize)]
struct Record<'a> {
    from: &'a str,
    version: &'a str,
    files_kept: usize,
}

pub fn write_record(layout: &Layout, version: &str, kept: &DataInventory) -> Result<()> {
    let text = serde_json::to_vec(&Record {
        from: "csharp-velopack",
        version,
        files_kept: kept.0.len(),
    })
    .map_err(|_| crate::error::UpdateError::Install("record"))?;
    write_atomic(&layout.data_dir().join(MIGRATION_RECORD), &text)?;
    Ok(())
}

pub fn migration_recorded(layout: &Layout) -> bool {
    read_limited(&layout.data_dir().join(MIGRATION_RECORD), 4096).is_ok()
}

/// What the app does when Velopack starts it with a hook (see [`crate::hooks`]). Quick: Velopack allows ~30 s.
pub fn run_hook(
    layout: &Layout,
    work: HookWork,
    version: &str,
    registry: &mut dyn Registry,
    shortcuts: &dyn Shortcuts,
) -> Result<()> {
    match work {
        HookWork::Nothing => Ok(()),
        HookWork::Register => {
            let kept = inventory(layout)?;
            registry_plan::apply(&registry_plan::protocol_only_plan(layout)?, registry)?;
            if !layout.start_menu_shortcut().exists() {
                shortcuts.create(
                    &layout.start_menu_shortcut(),
                    &layout.main_exe(),
                    "",
                    &layout.current(),
                    PRODUCT_NAME,
                )?;
            }
            if layout.velopack_update_exe().exists() {
                write_record(layout, version, &kept)?;
            }
            Ok(())
        }
        HookWork::Unregister => {
            // Velopack removes its own Settings entry and folders; only the protocol key is ours to clean.
            let removal = registry_plan::removal_plan(registry, layout, false)?;
            registry_plan::remove(&removal, registry)?;
            remove_file_if_exists(&layout.desktop_shortcut()).ok();
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install::tests_support::RecordingShortcuts;
    use crate::paths::test_layout;
    use crate::registry_plan::{MemoryRegistry, Value};
    use crate::testutil::TempDir;

    fn velopack_install(layout: &Layout) {
        fs::create_dir_all(layout.current()).unwrap();
        fs::write(layout.main_exe(), b"csharp shell").unwrap();
        fs::write(layout.current().join("FairPlay.Shell.dll"), b"dotnet").unwrap();
        fs::write(layout.velopack_update_exe(), b"velopack").unwrap();
        fs::create_dir_all(layout.root().join("packages")).unwrap();
        fs::create_dir_all(layout.data_dir().join("logs")).unwrap();
        fs::write(layout.data_dir().join("native-lock.dat"), b"dpapi sealed").unwrap();
        fs::write(layout.data_dir().join("locked.marker"), b"{}").unwrap();
        fs::write(
            layout.data_dir().join("logs").join("fairplay-diag.log"),
            b"log",
        )
        .unwrap();
    }

    #[test]
    fn plans_cover_each_starting_point() {
        let hook = plan(InstallKind::Velopack, true);
        assert!(!hook.steps.contains(&Step::ReplaceCurrentFolder)); // Velopack already replaced it
        assert!(hook.steps.contains(&Step::RegisterProtocol));
        let setup = plan(InstallKind::Velopack, false);
        assert!(
            setup.steps.contains(&Step::RemoveVelopackLeftovers)
                && setup.steps.contains(&Step::ReplaceCurrentFolder)
        );
        assert!(
            plan(InstallKind::None, false)
                .steps
                .contains(&Step::TakeOverUninstallEntry)
        );
        assert!(
            !plan(InstallKind::Native, false)
                .steps
                .contains(&Step::RemoveVelopackLeftovers)
        );
        assert!(
            hook.keep.iter().any(|k| k.contains("FairPlay\\"))
                && hook.keep.contains(&r"Software\FairPlay")
        );
    }

    #[test]
    fn the_hook_registers_the_protocol_and_records_the_migration_without_touching_data() {
        let t = TempDir::new("mig1");
        let l = test_layout(t.path());
        velopack_install(&l);
        let before = inventory(&l).unwrap();
        let mut reg = MemoryRegistry::default();
        reg.set(
            r"Software\FairPlay\NativeLock",
            Some("state"),
            &Value::Str("counters".into()),
        )
        .unwrap();
        let sc = RecordingShortcuts::default();
        run_hook(&l, HookWork::Register, "0.9.0", &mut reg, &sc).unwrap();
        assert!(registry_plan::protocol_is_ours(&reg, &l.main_exe()).unwrap());
        assert_eq!(sc.created.borrow().len(), 1);
        assert!(migration_recorded(&l));
        let after = inventory(&l).unwrap();
        assert!(data_lost(&before, &after).is_empty());
        assert_eq!(
            reg.get_string(r"Software\FairPlay\NativeLock", Some("state"))
                .unwrap()
                .as_deref(),
            Some("counters")
        );
        // Velopack's own files are untouched in this path
        assert!(l.velopack_update_exe().exists());
        // idempotent
        run_hook(&l, HookWork::Register, "0.9.0", &mut reg, &sc).unwrap();
    }

    #[test]
    fn the_uninstall_hook_removes_only_our_protocol_key() {
        let t = TempDir::new("mig2");
        let l = test_layout(t.path());
        velopack_install(&l);
        let mut reg = MemoryRegistry::default();
        let sc = RecordingShortcuts::default();
        run_hook(&l, HookWork::Register, "0.9.0", &mut reg, &sc).unwrap();
        reg.set(
            r"Software\FairPlay\NativeLock",
            Some("state"),
            &Value::Str("x".into()),
        )
        .unwrap();
        run_hook(&l, HookWork::Unregister, "0.9.0", &mut reg, &sc).unwrap();
        assert!(!registry_plan::protocol_is_ours(&reg, &l.main_exe()).unwrap());
        assert!(
            reg.get_string(r"Software\FairPlay\NativeLock", Some("state"))
                .unwrap()
                .is_some()
        );
        // an obsolete hook does nothing at all
        let mut empty = MemoryRegistry::default();
        run_hook(&l, HookWork::Nothing, "0.8.7", &mut empty, &sc).unwrap();
        assert!(empty.values.is_empty());
    }

    #[test]
    fn data_loss_detection_ignores_only_volatile_files() {
        let mut before = DataInventory::default();
        before.0.insert("native-lock.dat".into(), "a".into());
        before.0.insert("logs/fairplay-diag.log".into(), "b".into());
        let mut after = DataInventory::default();
        after.0.insert("logs/fairplay-diag.log".into(), "c".into());
        assert_eq!(data_lost(&before, &after), ["native-lock.dat"]);
        after.0.insert("native-lock.dat".into(), "changed".into());
        assert_eq!(data_lost(&before, &after), ["native-lock.dat"]);
        after.0.insert("native-lock.dat".into(), "a".into());
        assert!(data_lost(&before, &after).is_empty());
    }

    #[test]
    fn inventory_excludes_only_the_root_operation_gate() {
        let t = TempDir::new("migration-operation-gate");
        let layout = test_layout(t.path());
        fs::create_dir_all(layout.data_dir().join("nested")).unwrap();
        fs::write(layout.data_dir().join("EXAM-UPDATE.GATE"), b"gate").unwrap();
        fs::write(layout.data_dir().join("exam-active.marker"), b"marker").unwrap();
        fs::write(layout.data_dir().join("exam-update.lock"), b"legacy data").unwrap();
        fs::write(layout.data_dir().join("nested/exam-update.gate"), b"data").unwrap();
        let recorded = inventory(&layout).unwrap();
        assert_eq!(recorded.0.len(), 3);
        assert!(recorded.0.contains_key("exam-active.marker"));
        assert!(recorded.0.contains_key("exam-update.lock"));
        assert!(recorded.0.contains_key("nested/exam-update.gate"));
        assert_eq!(
            read_limited(&layout.data_dir().join("EXAM-UPDATE.GATE"), 16).unwrap(),
            b"gate"
        );
    }

    #[cfg(windows)]
    #[test]
    fn inventory_preserves_the_held_native_operation_gate() {
        let t = TempDir::new("migration-held-operation-gate");
        let layout = test_layout(t.path());
        fs::create_dir_all(layout.data_dir()).unwrap();
        fs::write(layout.data_dir().join("offline-answers"), b"saved answers").unwrap();
        let gate = fp_windows::lock_marker::OperationGuard::acquire(&layout.data_dir()).unwrap();
        let recorded = inventory(&layout).expect("inventory while setup owns the operation gate");
        assert_eq!(recorded.0.len(), 1);
        assert!(recorded.0.contains_key("offline-answers"));
        assert!(fp_windows::lock_marker::OperationGuard::acquire(&layout.data_dir()).is_err());
        assert!(layout.data_dir().join("exam-update.gate").is_file());
        assert!(!layout.data_dir().join("exam-update.lock").exists());
        drop(gate);
        assert!(fp_windows::lock_marker::OperationGuard::acquire(&layout.data_dir()).is_ok());
        assert_eq!(inventory(&layout).unwrap(), recorded);
    }

    #[test]
    fn known_files_include_the_lock_state() {
        for f in ["native-lock.dat", "locked.marker", "prelock.marker"] {
            assert!(KNOWN_DATA_FILES.contains(&f));
        }
    }
}
