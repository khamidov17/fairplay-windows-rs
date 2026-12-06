//! The WebView2 Evergreen runtime: detection and the bootstrapper plan. The Evergreen bootstrapper
//! (`MicrosoftEdgeWebview2Setup.exe`, about 1.7 MB, Microsoft-signed) ships inside the setup payload; it is checked
//! against the SHA-256 recorded when the package was built, then run silently (it installs per user without admin).

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// Evergreen runtime client id (Microsoft's documented detection location).
pub const CLIENT_GUID: &str = "{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";
pub const BOOTSTRAPPER_FILE: &str = "MicrosoftEdgeWebview2Setup.exe";
pub const BOOTSTRAPPER_ARGS: &[&str] = &["/silent", "/install"];
/// Documented stable link for the Evergreen bootstrapper (used by the packaging script, never at run time).
pub const BOOTSTRAPPER_LINK: &str = "https://go.microsoft.com/fwlink/p/?LinkId=2124703";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hive {
    LocalMachine,
    CurrentUser,
}

/// The registry places where the runtime records its version `pv`.
pub fn detection_keys() -> [(Hive, String); 3] {
    [
        (
            Hive::LocalMachine,
            format!(r"SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{CLIENT_GUID}"),
        ),
        (
            Hive::LocalMachine,
            format!(r"SOFTWARE\Microsoft\EdgeUpdate\Clients\{CLIENT_GUID}"),
        ),
        (
            Hive::CurrentUser,
            format!(r"Software\Microsoft\EdgeUpdate\Clients\{CLIENT_GUID}"),
        ),
    ]
}

pub trait HiveReader {
    fn read_string(&self, hive: Hive, subkey: &str, name: &str) -> Option<String>;
}

/// A usable version: dotted numbers, not all zero (Microsoft: `pv` missing or `0.0.0.0` = not installed).
pub fn valid_version(pv: &str) -> bool {
    let parts: Vec<&str> = pv.trim().split('.').collect();
    parts.len() >= 2
        && parts.len() <= 5
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 9 && p.bytes().all(|b| b.is_ascii_digit()))
        && parts.iter().any(|p| p.bytes().any(|b| b != b'0'))
}

pub fn runtime_version(reader: &dyn HiveReader) -> Option<String> {
    detection_keys()
        .iter()
        .filter_map(|(hive, key)| reader.read_string(*hive, key, "pv"))
        .map(|v| v.trim().to_owned())
        .find(|v| valid_version(v))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// Already installed.
    Present { version: String },
    /// Missing: run this bootstrapper with these arguments.
    Install { bootstrapper: PathBuf },
    /// Missing and no bootstrapper is available (the zip copy): tell the student where to get it.
    Missing,
    /// The bootstrapper's hash differs from the one recorded at build time: refuse to run it.
    Refused,
}

pub fn plan(
    reader: &dyn HiveReader,
    bootstrapper: Option<(&Path, &[u8])>,
    recorded_sha256: Option<&str>,
) -> Plan {
    if let Some(version) = runtime_version(reader) {
        return Plan::Present { version };
    }
    match (bootstrapper, recorded_sha256) {
        (Some((path, bytes)), Some(want)) => {
            if hex::encode(Sha256::digest(bytes)) == want.to_ascii_lowercase() {
                Plan::Install {
                    bootstrapper: path.to_path_buf(),
                }
            } else {
                Plan::Refused
            }
        }
        _ => Plan::Missing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct Fake(HashMap<(bool, String), String>);

    impl Fake {
        fn with(entries: &[(Hive, &str, &str)]) -> Self {
            Fake(
                entries
                    .iter()
                    .map(|(h, k, v)| ((*h == Hive::CurrentUser, k.to_string()), v.to_string()))
                    .collect(),
            )
        }
    }

    impl HiveReader for Fake {
        fn read_string(&self, hive: Hive, subkey: &str, name: &str) -> Option<String> {
            assert_eq!(name, "pv");
            self.0
                .get(&(hive == Hive::CurrentUser, subkey.to_owned()))
                .cloned()
        }
    }

    #[test]
    fn version_validation_follows_microsofts_rule() {
        assert!(valid_version("131.0.2903.112"));
        assert!(!valid_version("0.0.0.0"));
        assert!(!valid_version(""));
        assert!(!valid_version("abc"));
        assert!(!valid_version("1..2"));
        assert!(!valid_version("1"));
    }

    #[test]
    fn finds_a_machine_wide_or_per_user_runtime() {
        let keys = detection_keys();
        let machine = Fake::with(&[(Hive::LocalMachine, keys[0].1.as_str(), "131.0.2903.112")]);
        assert_eq!(runtime_version(&machine).as_deref(), Some("131.0.2903.112"));
        let user = Fake::with(&[(Hive::CurrentUser, keys[2].1.as_str(), "130.0.1.1")]);
        assert_eq!(runtime_version(&user).as_deref(), Some("130.0.1.1"));
        let zero = Fake::with(&[
            (Hive::LocalMachine, keys[0].1.as_str(), "0.0.0.0"),
            (Hive::CurrentUser, keys[2].1.as_str(), "129.0.0.1"),
        ]);
        assert_eq!(runtime_version(&zero).as_deref(), Some("129.0.0.1"));
        assert_eq!(runtime_version(&Fake::with(&[])), None);
    }

    #[test]
    fn plan_installs_only_a_verified_bootstrapper() {
        let none = Fake::with(&[]);
        let bytes = b"bootstrapper bytes";
        let good = hex::encode(Sha256::digest(bytes));
        let p = Path::new("x/MicrosoftEdgeWebview2Setup.exe");
        assert_eq!(
            plan(&none, Some((p, bytes)), Some(&good)),
            Plan::Install {
                bootstrapper: p.to_path_buf()
            }
        );
        assert_eq!(
            plan(&none, Some((p, b"tampered")), Some(&good)),
            Plan::Refused
        );
        assert_eq!(plan(&none, Some((p, bytes)), None), Plan::Missing);
        assert_eq!(plan(&none, None, None), Plan::Missing);
        let present = Fake::with(&[(
            Hive::LocalMachine,
            detection_keys()[1].1.as_str(),
            "120.0.0.1",
        )]);
        assert_eq!(
            plan(&present, Some((p, b"x")), Some("00")),
            Plan::Present {
                version: "120.0.0.1".into()
            }
        );
    }
}
