use crate::protected_file::{SharedFileGate, dpapi};
use crate::state_files::StateFiles;
use fp_core::native_lock::StoreError;
use fp_core::remember_record::{self, ENTROPY_FILE, LEGACY_ENTROPY, RECORD_FILE};
use rand_core::{OsRng, RngCore};
use std::path::PathBuf;
use std::sync::Mutex;
use zeroize::Zeroizing;

pub struct RememberStore {
    files: StateFiles,
    operation: Mutex<()>,
}

impl RememberStore {
    pub fn new(directory: PathBuf) -> Self {
        Self {
            files: StateFiles::new(directory),
            operation: Mutex::new(()),
        }
    }

    fn access<T>(&self, run: impl FnOnce(&Self) -> Result<T, StoreError>) -> Result<T, StoreError> {
        let _operation = self.operation.lock().map_err(|_| StoreError)?;
        let _parents = self.files.directories().map_err(|_| StoreError)?;
        let _gate = SharedFileGate::acquire(
            &self
                .files
                .path("homework-remember.gate")
                .map_err(|_| StoreError)?,
        )?;
        run(self)
    }

    fn entropy(&self) -> Result<Zeroizing<Vec<u8>>, StoreError> {
        match self.files.read(ENTROPY_FILE).map_err(|_| StoreError)? {
            Some(bytes) if bytes.len() == 32 => Ok(Zeroizing::new(bytes)),
            Some(_) => Err(StoreError),
            None => {
                let mut bytes = Zeroizing::new(vec![0; 32]);
                OsRng.try_fill_bytes(&mut bytes).map_err(|_| StoreError)?;
                self.files
                    .write(ENTROPY_FILE, &bytes)
                    .map_err(|_| StoreError)?;
                Ok(bytes)
            }
        }
    }

    fn record(&self) -> Result<Option<remember_record::Record>, StoreError> {
        self.files
            .read(RECORD_FILE)
            .map_err(|_| StoreError)?
            .map(|bytes| remember_record::decode(&bytes).map_err(|_| StoreError))
            .transpose()
    }

    fn save_inner(&self, token: &str, name: &str) -> Result<(), StoreError> {
        if !remember_record::valid_token(token) {
            return Err(StoreError);
        }
        let entropy = self.entropy()?;
        let cipher = dpapi(token.as_bytes(), &entropy, true)?;
        let bytes = remember_record::encode(name, &cipher).map_err(|_| StoreError)?;
        self.files
            .write(RECORD_FILE, &bytes)
            .map_err(|_| StoreError)
    }

    pub fn is_working(&self) -> bool {
        self.access(|store| {
            let entropy = store.entropy()?;
            let cipher = dpapi(&[1], &entropy, true)?;
            Ok(dpapi(&cipher, &entropy, false)?.as_slice() == [1])
        })
        .unwrap_or(false)
    }

    pub fn save(&self, token: &str, name: &str) -> Result<(), StoreError> {
        self.access(|store| store.save_inner(token, name))
    }

    pub fn load(&self) -> Result<Option<Zeroizing<String>>, StoreError> {
        self.access(|store| {
            let Some(record) = store.record()? else {
                return Ok(None);
            };
            let entropy = if record.version >= 2 {
                store.entropy()?
            } else {
                Zeroizing::new(LEGACY_ENTROPY.to_vec())
            };
            let plain = dpapi(&record.cipher, &entropy, false)?;
            let token = Zeroizing::new(
                std::str::from_utf8(&plain)
                    .map_err(|_| StoreError)?
                    .to_owned(),
            );
            if !remember_record::valid_token(&token) {
                return Err(StoreError);
            }
            if record.version < 2 {
                let _ = store.save_inner(&token, &record.name);
            }
            Ok(Some(token))
        })
    }

    pub fn name(&self) -> Option<String> {
        self.access(|store| Ok(store.record()?.map(|record| record.name)))
            .ok()
            .flatten()
    }

    pub fn forget(&self) -> Result<(), StoreError> {
        self.access(|store| {
            let mut failed = false;
            for name in [RECORD_FILE, "homework-remember.json.tmp", ENTROPY_FILE] {
                failed |= store.files.remove(name).is_err();
            }
            if failed { Err(StoreError) } else { Ok(()) }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "fairplay-remember-{}-{}",
                std::process::id(),
                OsRng.next_u64()
            ));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn store(&self) -> RememberStore {
            RememberStore::new(self.0.clone())
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn dpapi_current_user_roundtrip_legacy_migration_and_forget() {
        let fixture = Fixture::new();
        let store = fixture.store();
        assert!(store.is_working());
        store.save("secret-token-学生", "Student").unwrap();
        assert_eq!(
            store.load().unwrap().as_deref().map(String::as_str),
            Some("secret-token-学生")
        );
        let record = store.record().unwrap().unwrap();
        assert_eq!(record.version, 2);
        let entropy = std::fs::read(fixture.0.join(ENTROPY_FILE)).unwrap();
        assert_eq!(entropy.len(), 32);
        assert!(dpapi(&record.cipher, LEGACY_ENTROPY, false).is_err());
        assert!(
            !std::fs::read(fixture.0.join(RECORD_FILE))
                .unwrap()
                .windows(12)
                .any(|part| part == b"secret-token")
        );
        let cipher = dpapi(b"legacy-token", LEGACY_ENTROPY, true).unwrap();
        let mut wire: serde_json::Value =
            serde_json::from_slice(&remember_record::encode("Old student", &cipher).unwrap())
                .unwrap();
        wire.as_object_mut().unwrap().remove("V");
        store
            .files
            .write(RECORD_FILE, &serde_json::to_vec(&wire).unwrap())
            .unwrap();
        assert_eq!(
            store.load().unwrap().as_deref().map(String::as_str),
            Some("legacy-token")
        );
        assert_eq!(store.record().unwrap().unwrap().version, 2);
        assert_eq!(store.name().as_deref(), Some("Old student"));
        store.forget().unwrap();
        assert!(store.load().unwrap().is_none());
        assert!(!fixture.0.join(ENTROPY_FILE).exists());
    }

    #[test]
    fn dotnet_reads_rust_ciphertext_and_rust_migrates_dotnet_legacy_ciphertext() {
        let fixture = Fixture::new();
        let store = fixture.store();
        store.save("rust-token-学生", "Student").unwrap();
        let script = fixture.0.join("interop.ps1");
        std::fs::write(&script, r#"param([string]$Root)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Security
$record = Get-Content -LiteralPath (Join-Path $Root 'homework-remember.json') -Raw | ConvertFrom-Json
$key = [IO.File]::ReadAllBytes((Join-Path $Root 'homework-remember.key'))
$cipher = [Convert]::FromBase64String($record.Data)
$plain = [Security.Cryptography.ProtectedData]::Unprotect($cipher, $key, [Security.Cryptography.DataProtectionScope]::CurrentUser)
$expected = 'rust-token-' + [char]0x5b66 + [char]0x751f
if ([Text.Encoding]::UTF8.GetString($plain) -cne $expected) { throw 'DPAPI interoperability failed' }
$legacy = [Text.Encoding]::UTF8.GetBytes('FairPlay.homeworkRemember.v1')
$next = [Security.Cryptography.ProtectedData]::Protect([Text.Encoding]::UTF8.GetBytes('dotnet-legacy-token'), $legacy, [Security.Cryptography.DataProtectionScope]::CurrentUser)
$json = @{ Name = 'Legacy student'; Data = [Convert]::ToBase64String($next) } | ConvertTo-Json -Compress
[IO.File]::WriteAllText((Join-Path $Root 'homework-remember.json'), $json, [Text.UTF8Encoding]::new($false))
"#).unwrap();
        let mut child = std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
            ])
            .arg(script)
            .arg("-Root")
            .arg(&fixture.0)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::inherit())
            .spawn()
            .unwrap();
        // Measured on GitHub windows-latest while the whole workspace test suite runs in parallel: a bare
        // `powershell.exe -NoProfile -Command exit` takes 0.6 s, `Add-Type -AssemblyName System.Security` alone 7.4 s
        // cold, and this script 13.1 s (a 20 s limit failed three runs). 90 s is 7 times the slowest cold run and
        // still ends a genuinely stuck subprocess; the interoperability assertions are unchanged.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(90);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success());
                break;
            }
            if std::time::Instant::now() >= until {
                let _ = child.kill();
                let _ = child.wait();
                panic!("DPAPI interoperability subprocess timed out");
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(
            store.load().unwrap().as_deref().map(String::as_str),
            Some("dotnet-legacy-token")
        );
        assert_eq!(store.record().unwrap().unwrap().version, 2);
        assert_eq!(store.name().as_deref(), Some("Legacy student"));
    }

    #[test]
    fn corrupt_entropy_or_cipher_never_yields_a_token_or_replaces_evidence() {
        let fixture = Fixture::new();
        let store = fixture.store();
        store.save("secret", "Student").unwrap();
        let before = std::fs::read(fixture.0.join(RECORD_FILE)).unwrap();
        std::fs::write(fixture.0.join(ENTROPY_FILE), b"bad").unwrap();
        assert!(!store.is_working());
        assert!(store.load().is_err());
        assert_eq!(std::fs::read(fixture.0.join(RECORD_FILE)).unwrap(), before);
        store.forget().unwrap();
        store.save("secret", "Student").unwrap();
        store
            .files
            .write(RECORD_FILE, br#"{"Name":"Student","Data":"AQI=","V":2}"#)
            .unwrap();
        assert!(store.load().is_err());
    }

    #[test]
    fn redirected_gate_does_not_mutate_the_link_target() {
        let fixture = Fixture::new();
        let target = fixture.0.join("outside");
        std::fs::write(&target, b"keep this").unwrap();
        std::fs::hard_link(&target, fixture.0.join("homework-remember.gate")).unwrap();
        let store = fixture.store();
        assert!(!store.is_working());
        assert!(store.save("secret", "Student").is_err());
        assert!(!fixture.0.join(ENTROPY_FILE).exists());
        assert_eq!(std::fs::read(target).unwrap(), b"keep this");
    }

    #[test]
    fn redirected_record_and_entropy_reads_are_refused() {
        let fixture = Fixture::new();
        let store = fixture.store();
        store.save("secret", "Student").unwrap();
        let original = fixture.0.join("original-key");
        std::fs::rename(fixture.0.join(ENTROPY_FILE), &original).unwrap();
        std::fs::hard_link(&original, fixture.0.join(ENTROPY_FILE)).unwrap();
        assert!(!store.is_working());
        assert!(store.load().is_err());
        assert_eq!(std::fs::read(&original).unwrap().len(), 32);
    }
}
