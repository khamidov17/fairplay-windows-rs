//! HKCU access behind [`crate::registry_plan::Registry`]. Tests redirect every key under an isolated prefix
//! (`Software\FairPlayUpdateTest-<pid>-<n>`), never the real `Software\Classes\fairplay`.

use crate::error::{Result, UpdateError};
use crate::registry_plan::{Registry, Value};
use crate::webview2::{Hive, HiveReader};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_SET_VALUE, REG_DWORD, REG_OPTION_NON_VOLATILE,
    REG_SZ, RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegGetValueW,
    RegSetValueExW,
};

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn error(what: &str, code: u32) -> UpdateError {
    UpdateError::Registry(format!("{what} failed: {code}"))
}

#[derive(Default)]
pub struct WinRegistry {
    prefix: Option<String>,
}

impl WinRegistry {
    pub fn new() -> Self {
        Self { prefix: None }
    }

    /// Every key is created under `HKCU\<prefix>\...`. For tests.
    pub fn with_prefix(prefix: &str) -> Self {
        Self {
            prefix: Some(prefix.trim_matches('\\').to_owned()),
        }
    }

    fn key(&self, subkey: &str) -> Result<Vec<u16>> {
        let subkey = subkey.trim_matches('\\');
        if subkey.is_empty() || subkey.contains(['\0', '/']) {
            return Err(UpdateError::Registry("bad key name".into()));
        }
        Ok(match &self.prefix {
            Some(p) => wide(&format!("{p}\\{subkey}")),
            None => wide(subkey),
        })
    }
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the handle came from RegCreateKeyExW.
        unsafe { RegCloseKey(self.0) };
    }
}

impl Registry for WinRegistry {
    fn set(&mut self, subkey: &str, name: Option<&str>, value: &Value) -> Result<()> {
        let key_name = self.key(subkey)?;
        let mut handle: HKEY = null_mut();
        // SAFETY: valid NUL-terminated key, out pointer to a local.
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                key_name.as_ptr(),
                0,
                null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                null(),
                &mut handle,
                null_mut(),
            )
        };
        if status != ERROR_SUCCESS {
            return Err(error("RegCreateKeyExW", status));
        }
        let key = Key(handle);
        let name_w = name.map(wide);
        let name_ptr = name_w.as_ref().map_or(null(), |n| n.as_ptr());
        let status = match value {
            Value::Str(text) => {
                let data = wide(text);
                // SAFETY: data outlives the call; the size is in bytes including the terminator.
                unsafe {
                    RegSetValueExW(
                        key.0,
                        name_ptr,
                        0,
                        REG_SZ,
                        data.as_ptr().cast(),
                        (data.len() * 2) as u32,
                    )
                }
            }
            Value::Dword(number) => {
                let bytes = number.to_le_bytes();
                unsafe { RegSetValueExW(key.0, name_ptr, 0, REG_DWORD, bytes.as_ptr(), 4) }
            }
        };
        if status != ERROR_SUCCESS {
            return Err(error("RegSetValueExW", status));
        }
        Ok(())
    }

    fn get_string(&self, subkey: &str, name: Option<&str>) -> Result<Option<String>> {
        read_string(HKEY_CURRENT_USER, &self.key(subkey)?, name)
    }

    fn has_value(&self, subkey: &str, name: Option<&str>) -> Result<bool> {
        let key = self.key(subkey)?;
        let name = name.map(wide);
        let mut size = 0;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ref().map_or(null(), |name| name.as_ptr()),
                windows_sys::Win32::System::Registry::RRF_RT_ANY,
                null_mut(),
                null_mut(),
                &mut size,
            )
        };
        match status {
            ERROR_SUCCESS | ERROR_MORE_DATA => Ok(true),
            ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(false),
            _ => Err(error("RegGetValueW presence", status)),
        }
    }

    fn delete_tree(&mut self, subkey: &str) -> Result<()> {
        // a bare top-level name would delete a whole hive branch: only multi-part keys, or anything under a prefix
        if self.prefix.is_none() && !subkey.contains('\\') {
            return Err(UpdateError::Registry(
                "refusing to delete a top-level key".into(),
            ));
        }
        let key_name = self.key(subkey)?;
        // SAFETY: valid NUL-terminated key.
        let status = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, key_name.as_ptr()) };
        match status {
            ERROR_SUCCESS | ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(()),
            other => Err(error("RegDeleteTreeW", other)),
        }
    }
}

impl WinRegistry {
    /// Remove the whole test prefix (tests only; refuses without a prefix).
    pub fn delete_prefix(&self) -> Result<()> {
        let Some(prefix) = &self.prefix else {
            return Err(UpdateError::Registry("no prefix".into()));
        };
        let name = wide(prefix);
        let status = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, name.as_ptr()) };
        match status {
            ERROR_SUCCESS | ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(()),
            other => Err(error("RegDeleteTreeW", other)),
        }
    }
}

fn read_string(root: HKEY, subkey: &[u16], name: Option<&str>) -> Result<Option<String>> {
    let name_w = name.map(wide);
    let name_ptr = name_w.as_ref().map_or(null(), |n| n.as_ptr());
    let mut size: u32 = 0;
    // SAFETY: first call only asks for the size.
    let mut status = unsafe {
        RegGetValueW(
            root,
            subkey.as_ptr(),
            name_ptr,
            RRF_RT_REG_SZ,
            null_mut(),
            null_mut(),
            &mut size,
        )
    };
    if matches!(status, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
        return Ok(None);
    }
    if status != ERROR_SUCCESS && status != ERROR_MORE_DATA {
        return Ok(None);
    }
    if size == 0 || size > 64 * 1024 {
        return Ok(Some(String::new()));
    }
    let mut buffer = vec![0u16; (size as usize).div_ceil(2) + 1];
    let mut capacity = (buffer.len() * 2) as u32;
    status = unsafe {
        RegGetValueW(
            root,
            subkey.as_ptr(),
            name_ptr,
            RRF_RT_REG_SZ,
            null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut capacity,
        )
    };
    if status != ERROR_SUCCESS {
        return Ok(None);
    }
    let len = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    Ok(Some(String::from_utf16_lossy(&buffer[..len])))
}

pub struct WinHiveReader;

impl HiveReader for WinHiveReader {
    fn read_string(&self, hive: Hive, subkey: &str, name: &str) -> Option<String> {
        let root = match hive {
            Hive::LocalMachine => HKEY_LOCAL_MACHINE,
            Hive::CurrentUser => HKEY_CURRENT_USER,
        };
        read_string(root, &wide(subkey), Some(name)).ok().flatten()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::paths::{KnownFolders, Layout};
    use crate::registry_plan::{self, UninstallInfo};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    static N: AtomicU32 = AtomicU32::new(0);

    /// An isolated registry root removed on drop.
    pub struct TestRoot(pub WinRegistry);

    impl TestRoot {
        pub fn new() -> Self {
            let n = N.fetch_add(1, Ordering::Relaxed);
            let r = WinRegistry::with_prefix(&format!(
                "Software\\FairPlayUpdateTest-{}-{n}",
                std::process::id()
            ));
            r.delete_prefix().unwrap();
            Self(r)
        }
    }

    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = self.0.delete_prefix();
        }
    }

    fn layout() -> Layout {
        Layout::new(KnownFolders {
            local_app_data: PathBuf::from(r"C:\Users\Test\AppData\Local"),
            start_menu_programs: PathBuf::from(r"C:\Users\Test\Start Menu\Programs"),
            desktop: PathBuf::from(r"C:\Users\Test\Desktop"),
        })
    }

    #[test]
    fn values_round_trip_including_default_and_unicode() {
        let mut t = TestRoot::new();
        t.0.set(r"A\B", None, &Value::Str("default".into()))
            .unwrap();
        t.0.set(r"A\B", Some("URL Protocol"), &Value::Str(String::new()))
            .unwrap();
        t.0.set(
            r"A\B",
            Some("n"),
            &Value::Str("C:\\Users\\Анна\\app.exe 你好".into()),
        )
        .unwrap();
        t.0.set(r"A\B", Some("d"), &Value::Dword(7)).unwrap();
        assert_eq!(
            t.0.get_string(r"A\B", None).unwrap().as_deref(),
            Some("default")
        );
        assert_eq!(
            t.0.get_string(r"A\B", Some("URL Protocol"))
                .unwrap()
                .as_deref(),
            Some("")
        );
        assert_eq!(
            t.0.get_string(r"A\B", Some("n")).unwrap().as_deref(),
            Some("C:\\Users\\Анна\\app.exe 你好")
        );
        assert_eq!(t.0.get_string(r"A\B", Some("missing")).unwrap(), None);
        assert_eq!(t.0.get_string(r"A\Nope", None).unwrap(), None);
        // a DWORD is not a string
        assert_eq!(t.0.get_string(r"A\B", Some("d")).unwrap(), None);
    }

    #[test]
    fn delete_tree_removes_children_and_tolerates_missing_keys() {
        let mut t = TestRoot::new();
        t.0.set(r"A\B\C", Some("x"), &Value::Str("1".into()))
            .unwrap();
        t.0.set(r"A\Keep", Some("x"), &Value::Str("1".into()))
            .unwrap();
        t.0.delete_tree(r"A\B").unwrap();
        assert_eq!(t.0.get_string(r"A\B\C", Some("x")).unwrap(), None);
        assert!(t.0.get_string(r"A\Keep", Some("x")).unwrap().is_some());
        t.0.delete_tree(r"A\Missing").unwrap();
    }

    #[test]
    fn the_real_install_plan_writes_and_removes_cleanly_under_the_test_prefix() {
        let mut t = TestRoot::new();
        let l = layout();
        let plan = registry_plan::install_plan(
            &l,
            &UninstallInfo {
                version: "0.9.0",
                install_date: "20261206",
                estimated_size_kb: 1234,
            },
        )
        .unwrap();
        registry_plan::apply(&plan, &mut t.0).unwrap();
        assert!(registry_plan::protocol_is_ours(&t.0, &l.main_exe()).unwrap());
        assert_eq!(
            t.0.get_string(registry_plan::UNINSTALL_KEY, Some("DisplayName"))
                .unwrap()
                .as_deref(),
            Some("FairPlay")
        );
        // the app's own data keys under the same prefix survive the removal
        t.0.set(
            r"Software\FairPlay\NativeLock",
            Some("state"),
            &Value::Str("keep".into()),
        )
        .unwrap();
        let removal = registry_plan::removal_plan(&t.0, &l, true).unwrap();
        registry_plan::remove(&removal, &mut t.0).unwrap();
        assert!(!registry_plan::protocol_is_ours(&t.0, &l.main_exe()).unwrap());
        assert_eq!(
            t.0.get_string(registry_plan::UNINSTALL_KEY, Some("DisplayName"))
                .unwrap(),
            None
        );
        assert_eq!(
            t.0.get_string(r"Software\FairPlay\NativeLock", Some("state"))
                .unwrap()
                .as_deref(),
            Some("keep")
        );
    }

    #[test]
    fn unprefixed_top_level_deletes_and_bad_names_are_refused() {
        let mut real = WinRegistry::new();
        assert!(real.delete_tree("Software").is_err());
        assert!(real.delete_tree("").is_err());
        assert!(real.set("a/b", None, &Value::Dword(1)).is_err());
        assert!(WinRegistry::new().delete_prefix().is_err());
    }

    #[test]
    fn hive_reader_returns_none_for_missing_keys_and_reads_hklm_versions() {
        let r = WinHiveReader;
        assert_eq!(
            r.read_string(
                Hive::CurrentUser,
                r"Software\FairPlayDefinitelyMissing",
                "pv"
            ),
            None
        );
        // HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProductName exists on every Windows
        let name = r.read_string(
            Hive::LocalMachine,
            r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
            "ProductName",
        );
        assert!(name.is_some_and(|n| n.contains("Windows")));
    }
}
