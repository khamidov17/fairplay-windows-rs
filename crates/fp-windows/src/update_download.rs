use crate::protected_file;
use fp_core::{update::UpdateContext, update_feed::FullRelease};
use rand_core::{OsRng, RngCore};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Seek, Write},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};
use windows_sys::Win32::{
    Foundation::{GENERIC_READ, GENERIC_WRITE},
    Storage::FileSystem::{
        DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_DELETE_ON_CLOSE, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
        WRITE_DAC,
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageError {
    Gate,
    Io,
    InvalidPackage,
}

pub struct StagedPackage {
    file: File,
    release: FullRelease,
    _directories: Vec<File>,
}

impl StagedPackage {
    pub fn release(&self) -> &FullRelease {
        &self.release
    }

    pub fn revalidate(
        &mut self,
        mut context: impl FnMut() -> UpdateContext,
    ) -> Result<(), StageError> {
        gate(&mut context)?;
        self.release
            .verify(&mut self.file)
            .map_err(|_| StageError::InvalidPackage)?;
        gate(&mut context)
    }
}

pub fn stage_local(
    source: &mut File,
    directory: &Path,
    release: &FullRelease,
    mut context: impl FnMut() -> UpdateContext,
) -> Result<StagedPackage, StageError> {
    gate(&mut context)?;
    let metadata = source.metadata().map_err(|_| StageError::Io)?;
    if !metadata.is_file()
        || metadata.len() != release.size()
        || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    {
        return Err(StageError::InvalidPackage);
    }
    let directories = hold_directories(directory)?;
    let mut random = [0u8; 16];
    OsRng
        .try_fill_bytes(&mut random)
        .map_err(|_| StageError::Io)?;
    let name: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    let path = directory.join(format!(".fairplay-stage-{name}.nupkg"));
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .share_mode(0)
        .access_mode(GENERIC_READ | GENERIC_WRITE | DELETE | WRITE_DAC)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_DELETE_ON_CLOSE)
        .open(&path)
        .map_err(|_| StageError::Io)?;
    protected_file::private_acl(&file).map_err(|_| StageError::Io)?;
    if file
        .metadata()
        .map_err(|_| StageError::Io)?
        .file_attributes()
        & FILE_ATTRIBUTE_REPARSE_POINT
        != 0
    {
        return Err(StageError::Io);
    }
    source.rewind().map_err(|_| StageError::Io)?;
    let mut count = 0u64;
    let mut buffer = [0u8; 65_536];
    loop {
        gate(&mut context)?;
        let size = source.read(&mut buffer).map_err(|_| StageError::Io)?;
        if size == 0 {
            break;
        }
        count = count
            .checked_add(size as u64)
            .ok_or(StageError::InvalidPackage)?;
        if count > release.size() {
            return Err(StageError::InvalidPackage);
        }
        file.write_all(&buffer[..size])
            .map_err(|_| StageError::Io)?;
    }
    if count != release.size() {
        return Err(StageError::InvalidPackage);
    }
    file.sync_all().map_err(|_| StageError::Io)?;
    let mut staged = StagedPackage {
        file,
        release: release.clone(),
        _directories: directories,
    };
    staged.revalidate(context)?;
    Ok(staged)
}

fn hold_directories(path: &Path) -> Result<Vec<File>, StageError> {
    if !path.is_absolute()
        || path.components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        })
    {
        return Err(StageError::Io);
    }
    let ancestors: Vec<_> = path.ancestors().collect();
    let mut handles = Vec::with_capacity(ancestors.len());
    for ancestor in ancestors.into_iter().rev() {
        let handle = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(ancestor)
            .map_err(|_| StageError::Io)?;
        let metadata = handle.metadata().map_err(|_| StageError::Io)?;
        if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(StageError::Io);
        }
        handles.push(handle);
    }
    Ok(handles)
}

fn gate(context: &mut impl FnMut() -> UpdateContext) -> Result<(), StageError> {
    context().may_install().map_err(|_| StageError::Gate)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fp_core::update_feed::select_full_release;
    use serde_json::json;
    use sha2::{Digest, Sha256};
    use std::path::PathBuf;

    const BYTES: &[u8] = include_bytes!("../../../fixtures/update/development-test.nupkg");

    struct Sandbox(PathBuf);
    impl Sandbox {
        fn new() -> Self {
            let path = std::env::current_dir().unwrap().join(format!(
                "test-update-stage-{}-{}",
                std::process::id(),
                OsRng.next_u64()
            ));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn source(&self) -> File {
            let path = self.0.join("source.nupkg");
            std::fs::write(&path, BYTES).unwrap();
            File::open(path).unwrap()
        }
        fn staged_files(&self) -> Vec<PathBuf> {
            std::fs::read_dir(&self.0)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|path| {
                    path.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with(".fairplay-stage-")
                })
                .collect()
        }
    }
    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn ready() -> UpdateContext {
        UpdateContext {
            installed: true,
            ..Default::default()
        }
    }
    fn release() -> FullRelease {
        let hash: String = Sha256::digest(BYTES)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        select_full_release(&serde_json::to_vec(&json!({"Assets":[{"PackageId":"FairPlay.Exam","Version":"0.9.1","Type":"Full","FileName":"FairPlay.Exam-0.9.1-full.nupkg","Size":BYTES.len(),"SHA256":hash}]})).unwrap(), "FairPlay.Exam", "0.9.0", None).unwrap().unwrap()
    }
    #[test]
    fn same_handle_staging_prevents_reopen_mutation_and_deletes_on_drop() {
        let sandbox = Sandbox::new();
        let mut source = sandbox.source();
        let mut staged = stage_local(&mut source, &sandbox.0, &release(), ready).unwrap();
        assert_eq!(staged.release().version(), "0.9.1");
        let paths = sandbox.staged_files();
        assert_eq!(paths.len(), 1);
        assert!(OpenOptions::new().write(true).open(&paths[0]).is_err());
        assert!(std::fs::remove_file(&paths[0]).is_err());
        assert!(std::fs::rename(&sandbox.0, sandbox.0.with_extension("moved")).is_err());
        staged.revalidate(ready).unwrap();
        drop(staged);
        assert!(sandbox.staged_files().is_empty());
    }
    #[test]
    fn each_exam_gate_prevents_staging_and_mid_copy_releases_temporary_file() {
        let sandbox = Sandbox::new();
        let mut source = sandbox.source();
        for context in [
            UpdateContext::default(),
            UpdateContext {
                locked: true,
                ..ready()
            },
            UpdateContext {
                exam_bound: true,
                ..ready()
            },
            UpdateContext {
                device_preview: true,
                ..ready()
            },
        ] {
            assert!(matches!(
                stage_local(&mut source, &sandbox.0, &release(), || context),
                Err(StageError::Gate)
            ));
            assert!(sandbox.staged_files().is_empty());
        }
        let mut calls = 0;
        assert!(matches!(
            stage_local(&mut source, &sandbox.0, &release(), || {
                calls += 1;
                if calls < 3 {
                    ready()
                } else {
                    UpdateContext {
                        exam_bound: true,
                        ..ready()
                    }
                }
            }),
            Err(StageError::Gate)
        ));
        assert!(sandbox.staged_files().is_empty());
        let mut calls = 0;
        assert!(matches!(
            stage_local(&mut source, &sandbox.0, &release(), || {
                calls += 1;
                if calls < 5 {
                    ready()
                } else {
                    UpdateContext {
                        device_preview: true,
                        ..ready()
                    }
                }
            }),
            Err(StageError::Gate)
        ));
        assert_eq!(calls, 5);
        assert!(sandbox.staged_files().is_empty());
    }
    #[test]
    fn corrupted_input_and_late_gate_never_yield_a_usable_stage() {
        let sandbox = Sandbox::new();
        let mut source = sandbox.source();
        let mut staged = stage_local(&mut source, &sandbox.0, &release(), ready).unwrap();
        assert_eq!(
            staged.revalidate(|| UpdateContext {
                locked: true,
                ..ready()
            }),
            Err(StageError::Gate)
        );
        drop(staged);
        drop(source);
        let mut bytes = BYTES.to_vec();
        bytes[20] ^= 1;
        std::fs::write(sandbox.0.join("source.nupkg"), bytes).unwrap();
        source = File::open(sandbox.0.join("source.nupkg")).unwrap();
        assert!(matches!(
            stage_local(&mut source, &sandbox.0, &release(), ready),
            Err(StageError::InvalidPackage)
        ));
        assert!(sandbox.staged_files().is_empty());
    }
}
