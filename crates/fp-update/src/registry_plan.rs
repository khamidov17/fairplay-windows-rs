//! The registry keys the install writes and removes, decided as data. Everything is under HKCU (no admin).
//!
//! * `Software\Classes\fairplay` - the `fairplay://` URL protocol (keys documented in `ConnectSupport.cs`),
//! * `Software\Microsoft\Windows\CurrentVersion\Uninstall\FairPlay.Exam` - the Settings > Apps entry (the same key
//!   name Velopack uses, so an install over a C# install takes the entry over instead of adding a second one).
//!
//! `HKCU\Software\FairPlay\NativeLock` (the second copy of the lock state) is NEVER written or removed here.

use crate::error::{Result, UpdateError};
use crate::paths::{Layout, PRODUCT_NAME, PUBLISHER};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

pub const PROTOCOL_KEY: &str = r"Software\Classes\fairplay";
pub const UNINSTALL_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\FairPlay.Exam";
/// Keys that belong to the app's data and must survive install, update and uninstall.
pub const PRESERVED_KEYS: &[&str] = &[r"Software\FairPlay", r"Software\FairPlay-Dev"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Value {
    Str(String),
    Dword(u32),
    Raw { kind: u32, bytes: Vec<u8> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyWrite {
    pub subkey: String,
    /// `None` = the key's (Default) value.
    pub values: Vec<(Option<String>, Value)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RegistryPlan {
    pub writes: Vec<KeyWrite>,
}

/// HKCU access. The Windows implementation can redirect everything under a test prefix.
pub trait Registry {
    fn set(&mut self, subkey: &str, name: Option<&str>, value: &Value) -> Result<()>;
    fn get_string(&self, subkey: &str, name: Option<&str>) -> Result<Option<String>>;
    fn get_value(&self, subkey: &str, name: Option<&str>) -> Result<Option<Value>>;
    fn delete_value(&mut self, subkey: &str, name: Option<&str>) -> Result<()>;
    fn read_tree(&self, subkey: &str) -> Result<Vec<KeyWrite>>;
    fn flush(&self) -> Result<()>;
    fn has_value(&self, subkey: &str, name: Option<&str>) -> Result<bool> {
        self.get_string(subkey, name).map(|value| value.is_some())
    }
    /// Delete the key and everything below it; a missing key is fine.
    fn delete_tree(&mut self, subkey: &str) -> Result<()>;
}

fn quoted(path: &Path) -> Result<String> {
    let text = path
        .to_str()
        .ok_or(UpdateError::Install("path is not valid Unicode"))?;
    if text.contains('"') || text.chars().any(char::is_control) {
        return Err(UpdateError::Install(
            "path contains a quote or control character",
        ));
    }
    Ok(format!("\"{text}\""))
}

pub fn protocol_command(main_exe: &Path) -> Result<String> {
    Ok(format!("{} \"%1\"", quoted(main_exe)?))
}

/// `"<root>\Uninstall.exe" --uninstall` (and the quiet form).
pub fn uninstall_command(uninstaller: &Path, quiet: bool) -> Result<String> {
    Ok(format!(
        "{} --uninstall{}",
        quoted(uninstaller)?,
        if quiet { " --quiet" } else { "" }
    ))
}

pub fn protocol_writes(main_exe: &Path) -> Result<Vec<KeyWrite>> {
    let exe = quoted(main_exe)?;
    Ok(vec![
        KeyWrite {
            subkey: PROTOCOL_KEY.into(),
            values: vec![
                (None, Value::Str(format!("URL:{PRODUCT_NAME}"))),
                (Some("URL Protocol".into()), Value::Str(String::new())),
            ],
        },
        KeyWrite {
            subkey: format!(r"{PROTOCOL_KEY}\DefaultIcon"),
            values: vec![(None, Value::Str(format!("{exe},0")))],
        },
        KeyWrite {
            subkey: format!(r"{PROTOCOL_KEY}\shell\open\command"),
            values: vec![(None, Value::Str(protocol_command(main_exe)?))],
        },
    ])
}

pub struct UninstallInfo<'a> {
    pub version: &'a str,
    pub install_date: &'a str, // YYYYMMDD
    pub estimated_size_kb: u32,
}

pub fn uninstall_writes(layout: &Layout, info: &UninstallInfo<'_>) -> Result<KeyWrite> {
    if info.version.is_empty()
        || info.version.len() > 64
        || info.version.chars().any(char::is_control)
    {
        return Err(UpdateError::Install("bad version for the uninstall entry"));
    }
    let root = layout.root();
    let root_text = root
        .to_str()
        .ok_or(UpdateError::Install("path is not valid Unicode"))?;
    Ok(KeyWrite {
        subkey: UNINSTALL_KEY.into(),
        values: vec![
            (Some("DisplayName".into()), Value::Str(PRODUCT_NAME.into())),
            (
                Some("DisplayVersion".into()),
                Value::Str(info.version.into()),
            ),
            (Some("Publisher".into()), Value::Str(PUBLISHER.into())),
            (Some("InstallLocation".into()), Value::Str(root_text.into())),
            (
                Some("DisplayIcon".into()),
                Value::Str(quoted(&layout.main_exe())?),
            ),
            (
                Some("UninstallString".into()),
                Value::Str(uninstall_command(&layout.uninstaller(), false)?),
            ),
            (
                Some("QuietUninstallString".into()),
                Value::Str(uninstall_command(&layout.uninstaller(), true)?),
            ),
            (
                Some("InstallDate".into()),
                Value::Str(info.install_date.into()),
            ),
            (
                Some("EstimatedSize".into()),
                Value::Dword(info.estimated_size_kb),
            ),
            (Some("NoModify".into()), Value::Dword(1)),
            (Some("NoRepair".into()), Value::Dword(1)),
        ],
    })
}

/// Full registration of a fresh install or a migration.
pub fn install_plan(layout: &Layout, info: &UninstallInfo<'_>) -> Result<RegistryPlan> {
    let mut writes = protocol_writes(&layout.main_exe())?;
    writes.push(uninstall_writes(layout, info)?);
    Ok(RegistryPlan { writes })
}

/// Only the URL protocol (a Velopack hook: the uninstall entry is Velopack's own).
pub fn protocol_only_plan(layout: &Layout) -> Result<RegistryPlan> {
    Ok(RegistryPlan {
        writes: protocol_writes(&layout.main_exe())?,
    })
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistrySnapshot {
    values: Vec<(String, Option<String>, Option<Value>)>,
}

impl RegistrySnapshot {
    pub fn capture(plan: &RegistryPlan, registry: &dyn Registry) -> Result<Self> {
        let mut values = Vec::new();
        for write in &plan.writes {
            for (name, _) in &write.values {
                values.push((
                    write.subkey.clone(),
                    name.clone(),
                    registry.get_value(&write.subkey, name.as_deref())?,
                ));
            }
        }
        Ok(Self { values })
    }

    pub fn validates(&self, plan: &RegistryPlan) -> bool {
        let expected: Vec<_> = plan
            .writes
            .iter()
            .flat_map(|write| {
                write
                    .values
                    .iter()
                    .map(move |(name, _)| (&write.subkey, name))
            })
            .collect();
        self.values.len() == expected.len()
            && self.values.iter().zip(expected).all(
                |((key, name, value), (expected_key, expected_name))| {
                    key == expected_key
                        && name == expected_name
                        && value.as_ref().is_none_or(Value::bounded)
                },
            )
    }

    pub fn restore(&self, registry: &mut dyn Registry) -> Result<()> {
        let mut error = None;
        for (key, name, value) in self.values.iter().rev() {
            let result = match value {
                Some(value) => registry.set(key, name.as_deref(), value),
                None => registry.delete_value(key, name.as_deref()),
            };
            if let Err(failure) = result {
                error.get_or_insert(failure);
            }
        }
        error.map_or(Ok(()), Err)
    }
}

pub fn apply(plan: &RegistryPlan, registry: &mut dyn Registry) -> Result<()> {
    for write in &plan.writes {
        for (name, value) in &write.values {
            registry.set(&write.subkey, name.as_deref(), value)?;
        }
    }
    Ok(())
}

/// Does the registered `fairplay://` command point at this install? (Another install's registration is never removed.)
pub fn protocol_is_ours(registry: &dyn Registry, main_exe: &Path) -> Result<bool> {
    let key = format!(r"{PROTOCOL_KEY}\shell\open\command");
    let Some(command) = registry.get_string(&key, None)? else {
        return Ok(false);
    };
    let ours = quoted(main_exe)?.to_lowercase();
    Ok(command.to_lowercase().starts_with(&ours))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovePlan {
    pub delete_trees: Vec<String>,
}

/// Keys to remove on uninstall (or a Velopack uninstall hook). The protocol key only when it is ours; never a
/// preserved data key.
pub fn removal_plan(
    registry: &dyn Registry,
    layout: &Layout,
    remove_uninstall_entry: bool,
) -> Result<RemovePlan> {
    let mut trees = Vec::new();
    if protocol_is_ours(registry, &layout.main_exe())? {
        trees.push(PROTOCOL_KEY.to_owned());
    }
    if remove_uninstall_entry {
        trees.push(UNINSTALL_KEY.to_owned());
    }
    debug_assert!(trees.iter().all(|t| !PRESERVED_KEYS.contains(&t.as_str())));
    Ok(RemovePlan {
        delete_trees: trees,
    })
}

pub fn remove(plan: &RemovePlan, registry: &mut dyn Registry) -> Result<()> {
    for tree in &plan.delete_trees {
        if PRESERVED_KEYS.iter().any(|k| {
            tree.eq_ignore_ascii_case(k)
                || tree
                    .to_lowercase()
                    .starts_with(&format!("{}\\", k.to_lowercase()))
        }) {
            return Err(UpdateError::Registry(
                "refusing to remove a preserved key".into(),
            ));
        }
        registry.delete_tree(tree)?;
    }
    Ok(())
}

impl Value {
    fn bounded(&self) -> bool {
        match self {
            Self::Str(value) => value.len() <= 1024 * 1024,
            Self::Dword(_) => true,
            Self::Raw { bytes, .. } => bytes.len() <= 1024 * 1024,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryTrees {
    roots: Vec<String>,
    writes: Vec<KeyWrite>,
}

impl RegistryTrees {
    pub fn capture(plan: &RemovePlan, registry: &dyn Registry) -> Result<Self> {
        let mut writes = Vec::new();
        for root in &plan.delete_trees {
            writes.extend(registry.read_tree(root)?);
        }
        let snapshot = Self {
            roots: plan.delete_trees.clone(),
            writes,
        };
        if !snapshot.validates() {
            return Err(UpdateError::Registry("invalid uninstall snapshot".into()));
        }
        Ok(snapshot)
    }

    pub fn validates(&self) -> bool {
        self.roots.len() <= 2
            && self
                .roots
                .iter()
                .all(|key| [PROTOCOL_KEY, UNINSTALL_KEY].contains(&key.as_str()))
            && self.writes.len() <= 256
            && self.writes.iter().all(|write| {
                write.subkey.len() <= 1024
                    && self.roots.iter().any(|root| {
                        write.subkey == *root || write.subkey.starts_with(&format!("{root}\\"))
                    })
                    && !write.subkey.contains(['\0', '/'])
                    && write.values.len() <= 256
                    && write.values.iter().all(|(name, value)| {
                        name.as_ref()
                            .is_none_or(|name| name.len() <= 16_384 && !name.contains('\0'))
                            && value.bounded()
                    })
            })
    }

    pub fn restore(&self, registry: &mut dyn Registry) -> Result<()> {
        if !self.validates() {
            return Err(UpdateError::Registry("invalid uninstall snapshot".into()));
        }
        apply(
            &RegistryPlan {
                writes: self.writes.clone(),
            },
            registry,
        )
    }
}

/// In-memory registry for tests.
#[derive(Default, Debug)]
pub struct MemoryRegistry {
    pub values: BTreeMap<(String, String), Value>,
}

impl MemoryRegistry {
    fn norm(key: &str) -> String {
        key.to_lowercase()
    }
}

impl Registry for MemoryRegistry {
    fn set(&mut self, subkey: &str, name: Option<&str>, value: &Value) -> Result<()> {
        self.values.insert(
            (Self::norm(subkey), name.unwrap_or("").to_lowercase()),
            value.clone(),
        );
        Ok(())
    }

    fn get_string(&self, subkey: &str, name: Option<&str>) -> Result<Option<String>> {
        Ok(
            match self
                .values
                .get(&(Self::norm(subkey), name.unwrap_or("").to_lowercase()))
            {
                Some(Value::Str(s)) => Some(s.clone()),
                _ => None,
            },
        )
    }

    fn get_value(&self, subkey: &str, name: Option<&str>) -> Result<Option<Value>> {
        Ok(self
            .values
            .get(&(Self::norm(subkey), name.unwrap_or("").to_lowercase()))
            .cloned())
    }

    fn delete_value(&mut self, subkey: &str, name: Option<&str>) -> Result<()> {
        self.values
            .remove(&(Self::norm(subkey), name.unwrap_or("").to_lowercase()));
        Ok(())
    }

    fn has_value(&self, subkey: &str, name: Option<&str>) -> Result<bool> {
        Ok(self
            .values
            .contains_key(&(Self::norm(subkey), name.unwrap_or("").to_lowercase())))
    }

    fn read_tree(&self, subkey: &str) -> Result<Vec<KeyWrite>> {
        let key = Self::norm(subkey);
        let below = format!("{key}\\");
        let mut writes = BTreeMap::<String, Vec<(Option<String>, Value)>>::new();
        for ((name, value_name), value) in &self.values {
            if *name == key || name.starts_with(&below) {
                let original = format!("{subkey}{}", &name[key.len()..]);
                writes.entry(original).or_default().push((
                    (!value_name.is_empty()).then(|| value_name.clone()),
                    value.clone(),
                ));
            }
        }
        Ok(writes
            .into_iter()
            .map(|(subkey, values)| KeyWrite { subkey, values })
            .collect())
    }

    fn flush(&self) -> Result<()> {
        Ok(())
    }

    fn delete_tree(&mut self, subkey: &str) -> Result<()> {
        let key = Self::norm(subkey);
        let below = format!("{key}\\");
        self.values
            .retain(|(k, _), _| *k != key && !k.starts_with(&below));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::test_layout;

    fn layout() -> Layout {
        test_layout(Path::new("/tmp/u"))
    }

    fn info() -> UninstallInfo<'static> {
        UninstallInfo {
            version: "0.9.0",
            install_date: "20261206",
            estimated_size_kb: 30_000,
        }
    }

    #[test]
    fn protocol_keys_match_the_csharp_documentation() {
        let l = layout();
        let writes = protocol_writes(&l.main_exe()).unwrap();
        let exe = l.main_exe().to_string_lossy().into_owned();
        assert_eq!(writes[0].subkey, r"Software\Classes\fairplay");
        assert_eq!(
            writes[0].values[0],
            (None, Value::Str("URL:FairPlay".into()))
        );
        assert_eq!(
            writes[0].values[1],
            (Some("URL Protocol".into()), Value::Str(String::new()))
        );
        assert_eq!(
            writes[2].subkey,
            r"Software\Classes\fairplay\shell\open\command"
        );
        assert_eq!(
            writes[2].values[0].1,
            Value::Str(format!("\"{exe}\" \"%1\""))
        );
        assert_eq!(writes[1].values[0].1, Value::Str(format!("\"{exe}\",0")));
    }

    #[test]
    fn uninstall_entry_is_complete_and_per_user() {
        let l = layout();
        let w = uninstall_writes(&l, &info()).unwrap();
        assert_eq!(
            w.subkey,
            r"Software\Microsoft\Windows\CurrentVersion\Uninstall\FairPlay.Exam"
        );
        let get = |n: &str| {
            w.values
                .iter()
                .find(|(k, _)| k.as_deref() == Some(n))
                .unwrap()
                .1
                .clone()
        };
        assert_eq!(get("DisplayName"), Value::Str("FairPlay".into()));
        assert_eq!(get("DisplayVersion"), Value::Str("0.9.0".into()));
        assert_eq!(
            get("InstallLocation"),
            Value::Str(l.root().to_string_lossy().into_owned())
        );
        let Value::Str(cmd) = get("UninstallString") else {
            panic!()
        };
        assert!(cmd.ends_with("Uninstall.exe\" --uninstall"));
        let Value::Str(quiet) = get("QuietUninstallString") else {
            panic!()
        };
        assert!(quiet.ends_with("--uninstall --quiet"));
        assert_eq!(get("NoModify"), Value::Dword(1));
    }

    #[test]
    fn no_plan_ever_touches_the_native_lock_keys() {
        let l = layout();
        let plan = install_plan(&l, &info()).unwrap();
        for w in &plan.writes {
            for preserved in PRESERVED_KEYS {
                assert!(
                    !w.subkey
                        .to_lowercase()
                        .starts_with(&preserved.to_lowercase()),
                    "{}",
                    w.subkey
                );
            }
        }
        let mut reg = MemoryRegistry::default();
        reg.set(
            r"Software\FairPlay\NativeLock",
            Some("state"),
            &Value::Str("keep".into()),
        )
        .unwrap();
        apply(&plan, &mut reg).unwrap();
        let removal = removal_plan(&reg, &l, true).unwrap();
        remove(&removal, &mut reg).unwrap();
        assert_eq!(
            reg.get_string(r"Software\FairPlay\NativeLock", Some("state"))
                .unwrap()
                .as_deref(),
            Some("keep")
        );
        assert!(
            remove(
                &RemovePlan {
                    delete_trees: vec![r"Software\FairPlay\NativeLock".into()]
                },
                &mut reg
            )
            .is_err()
        );
        assert!(
            remove(
                &RemovePlan {
                    delete_trees: vec![r"software\fairplay".into()]
                },
                &mut reg
            )
            .is_err()
        );
    }

    #[test]
    fn apply_then_remove_leaves_nothing_of_ours() {
        let l = layout();
        let mut reg = MemoryRegistry::default();
        apply(&install_plan(&l, &info()).unwrap(), &mut reg).unwrap();
        assert!(protocol_is_ours(&reg, &l.main_exe()).unwrap());
        let r = removal_plan(&reg, &l, true).unwrap();
        assert_eq!(r.delete_trees, [PROTOCOL_KEY, UNINSTALL_KEY]);
        remove(&r, &mut reg).unwrap();
        assert!(reg.values.is_empty());
    }

    #[test]
    fn another_installs_protocol_registration_is_left_alone() {
        let l = layout();
        let mut reg = MemoryRegistry::default();
        reg.set(
            &format!(r"{PROTOCOL_KEY}\shell\open\command"),
            None,
            &Value::Str("\"D:\\Other\\FairPlay.Shell.exe\" \"%1\"".into()),
        )
        .unwrap();
        assert!(!protocol_is_ours(&reg, &l.main_exe()).unwrap());
        assert!(
            removal_plan(&reg, &l, false)
                .unwrap()
                .delete_trees
                .is_empty()
        );
        // no registration at all is not ours either
        assert!(!protocol_is_ours(&MemoryRegistry::default(), &l.main_exe()).unwrap());
    }

    #[test]
    fn paths_with_quotes_are_refused() {
        assert!(protocol_command(Path::new("C:/a\"b/FairPlay.Shell.exe")).is_err());
        assert!(
            uninstall_writes(
                &layout(),
                &UninstallInfo {
                    version: "",
                    install_date: "x",
                    estimated_size_kb: 1
                }
            )
            .is_err()
        );
    }

    #[test]
    fn registration_snapshot_restores_raw_values_and_absence_without_removing_other_values() {
        let mut registry = MemoryRegistry::default();
        let plan = install_plan(&layout(), &info()).unwrap();
        registry
            .set(
                UNINSTALL_KEY,
                Some("DisplayVersion"),
                &Value::Raw {
                    kind: 7,
                    bytes: vec![1, 0, 2, 0, 0, 0],
                },
            )
            .unwrap();
        registry
            .set(UNINSTALL_KEY, Some("custom"), &Value::Dword(42))
            .unwrap();
        let before = registry.values.clone();
        let saved = RegistrySnapshot::capture(&plan, &registry).unwrap();
        apply(&plan, &mut registry).unwrap();
        saved.restore(&mut registry).unwrap();
        assert_eq!(registry.values, before);
    }

    #[test]
    fn registry_prefix_comparison_is_case_insensitive() {
        let mut reg = MemoryRegistry::default();
        reg.set(
            r"Software\Classes\FairPlay",
            Some("URL Protocol"),
            &Value::Str(String::new()),
        )
        .unwrap();
        reg.delete_tree(r"software\classes\fairplay").unwrap();
        assert!(reg.values.is_empty());
    }
}
