//! A folder that only the current user and SYSTEM may touch (protected DACL, no inheritance from the parent).
//! The staging folder of an update lives here, so another local user cannot swap a verified package in between the
//! hash check and the apply (and the staged tree is hash-checked again right before the swap anyway).

use crate::stage::SecureDirs;
use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, LocalFree,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    SE_FILE_OBJECT, SetSecurityInfo,
};
use windows_sys::Win32::Security::{
    ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, GetTokenInformation,
    PROTECTED_DACL_SECURITY_INFORMATION, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateDirectoryW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
    FILE_SHARE_WRITE, WRITE_DAC,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

pub struct ProtectedDirs;

pub(crate) struct InstallRootGuard {
    _handles: Vec<File>,
}

impl InstallRootGuard {
    pub(crate) fn hold_parents(path: &Path) -> io::Result<Self> {
        Ok(Self {
            _handles: hold_parents(path)?,
        })
    }

    pub(crate) fn acquire(path: &Path) -> io::Result<Self> {
        let mut handles = hold_parents(path)?;
        ProtectedDirs.create_private(path)?;
        handles.push(hold_plain(path, false)?);
        Ok(Self { _handles: handles })
    }
}

pub(crate) fn validate_single_file(path: &Path) -> io::Result<()> {
    let file = OpenOptions::new()
        .read(true)
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    validate_single_file_handle(&file)
}

pub(crate) fn validate_single_file_handle(file: &File) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut information = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut information) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if information.nNumberOfLinks != 1
        || information.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || !file.metadata()?.is_file()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file is linked or not regular",
        ));
    }
    Ok(())
}

fn hold_plain(path: &Path, protect: bool) -> io::Result<File> {
    let handle = OpenOptions::new()
        .read(true)
        .access_mode(
            FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | if protect { WRITE_DAC } else { 0 },
        )
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = handle.metadata()?;
    if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other(
            "update directory is not a plain directory",
        ));
    }
    Ok(handle)
}

fn hold_parents(path: &Path) -> io::Result<Vec<File>> {
    if !path.is_absolute()
        || path.components().any(|part| {
            matches!(
                part,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        })
    {
        return Err(io::Error::other("update directory must be absolute"));
    }
    let parents: Vec<_> = path.ancestors().skip(1).collect();
    let mut handles = Vec::with_capacity(parents.len());
    for parent in parents.into_iter().rev() {
        match std::fs::symlink_metadata(parent) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => std::fs::create_dir(parent)?,
            Err(error) => return Err(error),
        }
        handles.push(hold_plain(parent, false)?);
    }
    Ok(handles)
}

fn wide(path: &Path) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    let w: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    if w[..w.len() - 1].contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"));
    }
    Ok(w)
}

fn user_sid_string() -> io::Result<String> {
    let mut token: HANDLE = null_mut();
    // SAFETY: standard token query for the current process.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let result = (|| {
        let mut size = 0u32;
        unsafe { GetTokenInformation(token, TokenUser, null_mut(), 0, &mut size) };
        if size == 0 || size > 4096 {
            return Err(io::Error::other("token size"));
        }
        let mut buffer = vec![0u8; size as usize];
        if unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                size,
                &mut size,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the buffer holds a TOKEN_USER written by the call above.
        let user = unsafe { &*(buffer.as_ptr().cast::<TOKEN_USER>()) };
        let mut text: *mut u16 = null_mut();
        if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut text) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut len = 0;
        while unsafe { *text.add(len) } != 0 {
            len += 1;
        }
        let sid = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) });
        unsafe { LocalFree(text.cast()) };
        Ok(sid)
    })();
    unsafe { CloseHandle(token) };
    result
}

/// SDDL: protected DACL, full control for the current user and for SYSTEM, inherited by children.
pub fn sddl_for(user_sid: &str) -> String {
    format!("D:P(A;OICI;FA;;;{user_sid})(A;OICI;FA;;;SY)")
}

impl SecureDirs for ProtectedDirs {
    fn create_private(&self, path: &Path) -> io::Result<()> {
        let _parents = hold_parents(path)?;
        let sddl: Vec<u16> = sddl_for(&user_sid_string()?)
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let mut descriptor: *mut c_void = null_mut();
        // SAFETY: valid NUL-terminated SDDL; the descriptor is freed with LocalFree below.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let result = (|| {
            let name = wide(path)?;
            let attributes = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor,
                bInheritHandle: 0,
            };
            let created = unsafe { CreateDirectoryW(name.as_ptr(), &attributes) } != 0;
            if !created && unsafe { GetLastError() } != ERROR_ALREADY_EXISTS {
                return Err(io::Error::last_os_error());
            }
            let target = hold_plain(path, true)?;
            // The folder exists (an earlier run, possibly from before this was protected): protect it now.
            let (mut present, mut defaulted) = (0i32, 0i32);
            let mut dacl: *mut ACL = null_mut();
            if unsafe {
                GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted)
            } == 0
                || present == 0
                || dacl.is_null()
            {
                return Err(io::Error::other("no DACL in the descriptor"));
            }
            let code = unsafe {
                SetSecurityInfo(
                    target.as_raw_handle(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                    null_mut(),
                    null_mut(),
                    dacl,
                    null(),
                )
            };
            if code != 0 {
                return Err(io::Error::from_raw_os_error(code as i32));
            }
            Ok(())
        })();
        unsafe { LocalFree(descriptor) };
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn sddl_names_only_the_user_and_system_and_blocks_inheritance() {
        let s = sddl_for("S-1-5-21-1-2-3-1001");
        assert_eq!(s, "D:P(A;OICI;FA;;;S-1-5-21-1-2-3-1001)(A;OICI;FA;;;SY)");
    }

    #[test]
    fn install_guard_blocks_root_rename_but_allows_normal_contents() {
        let base = crate::testutil::TempDir::new("held-install-root");
        let root = base.path().join("install");
        let guard = InstallRootGuard::acquire(&root).unwrap();
        fs::write(root.join("first"), b"payload").unwrap();
        fs::rename(root.join("first"), root.join("second")).unwrap();
        assert!(fs::rename(&root, base.path().join("moved")).is_err());
        ProtectedDirs.create_private(&root).unwrap();
        assert_eq!(fs::read(root.join("second")).unwrap(), b"payload");
        drop(guard);
        fs::rename(&root, base.path().join("moved")).unwrap();
    }

    #[test]
    fn creates_and_re_protects_a_folder_the_owner_can_still_use() {
        let base = std::env::temp_dir().join(format!("fp-update-secure-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let dir = base.join("staging");
        ProtectedDirs.create_private(&dir).unwrap();
        fs::write(dir.join("a.txt"), b"x").unwrap();
        fs::create_dir(dir.join("sub")).unwrap();
        fs::write(dir.join("sub").join("b.txt"), b"y").unwrap();
        // already existing: protect again, still usable
        ProtectedDirs.create_private(&dir).unwrap();
        assert_eq!(fs::read(dir.join("a.txt")).unwrap(), b"x");
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn the_user_sid_looks_like_a_sid() {
        assert!(user_sid_string().unwrap().starts_with("S-1-5-"));
    }

    #[test]
    fn refuses_file_and_junction_targets_and_ancestors() {
        let base = std::env::temp_dir().join(format!("fp-update-link-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let file = base.join("ordinary-file");
        fs::write(&file, b"preserve").unwrap();
        assert!(ProtectedDirs.create_private(&file).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"preserve");
        let outside = base.join("outside");
        fs::create_dir(&outside).unwrap();
        let junction = base.join("junction");
        let status = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&junction)
            .arg(&outside)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        assert!(ProtectedDirs.create_private(&junction).is_err());
        assert!(
            ProtectedDirs
                .create_private(&junction.join("staging"))
                .is_err()
        );
        assert!(!outside.join("staging").exists());
        fs::remove_dir(&junction).unwrap();
        fs::remove_dir_all(&base).unwrap();
    }
}
