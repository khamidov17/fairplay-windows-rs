use crate::protected_file::{SharedFileGate, dpapi_draft};
use crate::state_files::StateFiles;
use fp_core::draft::{self, Draft, Store};
use std::io;
use std::path::PathBuf;
use zeroize::Zeroizing;

pub struct DraftStore {
    root: PathBuf,
}
fn invalid() -> io::Error {
    io::Error::other("local draft unavailable")
}

impl DraftStore {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }
    fn access<T>(
        &self,
        run: impl FnOnce(&StateFiles, &std::path::Path) -> io::Result<T>,
    ) -> io::Result<T> {
        let parent = StateFiles::new(self.root.clone());
        let _parents = parent.directories()?;
        let _gate =
            SharedFileGate::acquire(&parent.path("website-drafts.gate")?).map_err(|_| invalid())?;
        let folder = self.root.join("website-drafts");
        match std::fs::create_dir(&folder) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        let files = StateFiles::new(folder.clone());
        let _directories = files.directories()?;
        run(&files, &folder)
    }
}

impl Store for DraftStore {
    fn load(&mut self, scope: &str, now_ms: i64) -> io::Result<Option<Draft>> {
        self.access(|files, _| {
            let Some(cipher) = files.read_bounded(&draft::filename(scope), draft::MAX_CIPHER)?
            else {
                return Ok(None);
            };
            let plain =
                dpapi_draft(&cipher, &draft::entropy(scope), false).map_err(|_| invalid())?;
            if plain.len() > draft::MAX_PLAIN {
                return Err(invalid());
            }
            let draft: Draft = serde_json::from_slice(&plain).map_err(|_| invalid())?;
            Ok(draft.valid_at(scope, now_ms).then_some(draft))
        })
    }
    fn save(&mut self, draft: &Draft) -> io::Result<()> {
        draft.validate()?;
        let plain = Zeroizing::new(serde_json::to_vec(draft).map_err(|_| invalid())?);
        let scope = draft.scope();
        let cipher = dpapi_draft(&plain, &draft::entropy(&scope), true).map_err(|_| invalid())?;
        self.access(|files, folder| {
            files.write_bounded(&draft::filename(&scope), &cipher, draft::MAX_CIPHER)?;
            let mut entries = Vec::new();
            for (index, entry) in std::fs::read_dir(folder)?.take(10_001).enumerate() {
                let entry = entry?;
                if index >= 10_000 {
                    return Err(invalid());
                }
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                if name.len() != 68
                    || !name.ends_with(".bin")
                    || !name[..64].bytes().all(|b| b.is_ascii_hexdigit())
                {
                    continue;
                }
                let metadata = std::fs::symlink_metadata(entry.path())?;
                entries.push((metadata.modified()?, name));
            }
            entries.sort_by(|a, b| b.cmp(a));
            for (_, name) in entries.into_iter().skip(100) {
                files.remove(&name)?;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand_core::{OsRng, RngCore};
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let p = std::env::temp_dir().join(format!(
                "fairplay-drafts-{}-{}",
                std::process::id(),
                OsRng.next_u64()
            ));
            std::fs::create_dir(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn draft() -> Draft {
        Draft::capture(r#"{"origin":"https://exam.test","user":"alice","context":"1","problem":"2","fields":{"answer":"private answer"}}"#,"https://exam.test/question",0).unwrap().unwrap()
    }
    #[test]
    fn protected_roundtrip_age_and_tamper_limits() {
        let f = Fixture::new();
        let mut store = DraftStore::new(f.0.clone());
        let d = draft();
        store.save(&d).unwrap();
        assert_eq!(store.load(&d.scope(), 0).unwrap(), Some(d.clone()));
        assert_eq!(store.load(&d.scope(), 604_800_000).unwrap(), None);
        let p = f.0.join("website-drafts").join(draft::filename(&d.scope()));
        let bytes = std::fs::read(&p).unwrap();
        assert!(!bytes.windows(14).any(|b| b == b"private answer"));
        std::fs::write(&p, b"bad").unwrap();
        assert!(store.load(&d.scope(), 0).is_err());
        assert_eq!(std::fs::read(p).unwrap(), b"bad");
    }
    #[test]
    fn source_sized_draft_can_exceed_normal_state_limit_without_widening_it() {
        let f = Fixture::new();
        let mut store = DraftStore::new(f.0.clone());
        let mut d = draft();
        d.fields.insert("answer".into(), "x".repeat(1_100_000));
        store.save(&d).unwrap();
        assert_eq!(store.load(&d.scope(), 0).unwrap(), Some(d));
        assert!(
            StateFiles::new(f.0.clone())
                .write("normal.bin", &vec![0; 1_100_000])
                .is_err()
        );
    }
    #[test]
    fn linked_cipher_and_gate_are_refused_without_target_mutation() {
        let f = Fixture::new();
        let mut store = DraftStore::new(f.0.clone());
        let d = draft();
        store.save(&d).unwrap();
        let p = f.0.join("website-drafts").join(draft::filename(&d.scope()));
        let target = f.0.join("target");
        std::fs::rename(&p, &target).unwrap();
        std::fs::hard_link(&target, &p).unwrap();
        assert!(store.load(&d.scope(), 0).is_err());
        let before = std::fs::read(&target).unwrap();
        std::fs::remove_file(f.0.join("website-drafts.gate")).unwrap();
        std::fs::hard_link(&target, f.0.join("website-drafts.gate")).unwrap();
        assert!(store.save(&d).is_err());
        assert_eq!(std::fs::read(target).unwrap(), before);
    }
    #[test]
    fn dotnet_scope_and_current_user_ciphertexts_interoperate_bidirectionally() {
        let f = Fixture::new();
        let mut store = DraftStore::new(f.0.clone());
        let mut d = draft();
        d.user = "学生+<>&'`\"😀".into();
        store.save(&d).unwrap();
        std::fs::write(f.0.join("draft.json"), serde_json::to_vec(&d).unwrap()).unwrap();
        std::fs::write(f.0.join("scope.json"), d.scope()).unwrap();
        let script = f.0.join("interop.ps1");
        std::fs::write(&script,r#"param([string]$Root)
$ErrorActionPreference='Stop'
$d=Get-Content -LiteralPath (Join-Path $Root 'draft.json') -Raw -Encoding utf8 | ConvertFrom-Json
$parts=[string[]]@($d.Origin,$d.User,$d.Context,$d.Problem)
$scope=[System.Text.Json.JsonSerializer]::Serialize([object]$parts,[string[]],[System.Text.Json.JsonSerializerOptions]::new())
$expected=[IO.File]::ReadAllText((Join-Path $Root 'scope.json'))
if ($scope -cne $expected) { throw 'Source scope differs from Rust scope' }
$entropy=[Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($scope))
$name=[Convert]::ToHexString($entropy)+'.bin'
$path=Join-Path (Join-Path $Root 'website-drafts') $name
$plain=[Security.Cryptography.ProtectedData]::Unprotect([IO.File]::ReadAllBytes($path),$entropy,[Security.Cryptography.DataProtectionScope]::CurrentUser)
$record=[Text.Encoding]::UTF8.GetString($plain) | ConvertFrom-Json
if ($record.Fields.answer -cne 'private answer') { throw 'Rust draft decrypt failed' }
$record.Fields.answer='dotnet answer'
$json=$record | ConvertTo-Json -Depth 10 -Compress
$cipher=[Security.Cryptography.ProtectedData]::Protect([Text.Encoding]::UTF8.GetBytes($json),$entropy,[Security.Cryptography.DataProtectionScope]::CurrentUser)
[IO.File]::WriteAllBytes($path,$cipher)
"#).unwrap();
        let mut child = std::process::Command::new("pwsh.exe")
            .args(["-NoProfile", "-NonInteractive", "-File"])
            .arg(script)
            .arg("-Root")
            .arg(&f.0)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::inherit())
            .spawn()
            .unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success());
                break;
            }
            if std::time::Instant::now() >= until {
                let _ = child.kill();
                let _ = child.wait();
                panic!("draft interoperability timed out");
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(
            store.load(&d.scope(), 0).unwrap().unwrap().fields["answer"],
            "dotnet answer"
        );
    }
}
