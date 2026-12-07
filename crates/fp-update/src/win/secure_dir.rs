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
    FILE_SHARE_WRITE, READ_CONTROL, WRITE_DAC,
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

fn directory_error(path: &Path, operation: &str, error: io::Error) -> io::Error {
    io::Error::new(
        error.kind(),
        format!("{operation} [{}]: {error}", path.display()),
    )
}

fn hold_plain(path: &Path, protect: bool) -> io::Result<File> {
    let handle = OpenOptions::new()
        .read(true)
        .access_mode(
            FILE_LIST_DIRECTORY
                | FILE_READ_ATTRIBUTES
                | if protect { READ_CONTROL | WRITE_DAC } else { 0 },
        )
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|error| directory_error(path, "open directory guard", error))?;
    let metadata = handle
        .metadata()
        .map_err(|error| directory_error(path, "inspect directory guard", error))?;
    if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(directory_error(
            path,
            "validate directory guard",
            io::Error::other("update directory is not a plain directory"),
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
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                std::fs::create_dir(parent)
                    .map_err(|error| directory_error(parent, "create guard ancestor", error))?;
            }
            Err(error) => return Err(directory_error(parent, "inspect guard ancestor", error)),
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
        let sid = user_sid_string()
            .map_err(|error| directory_error(path, "query protected directory owner", error))?;
        let sddl: Vec<u16> = sddl_for(&sid).encode_utf16().chain(Some(0)).collect();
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
            return Err(directory_error(
                path,
                "convert protected directory descriptor",
                io::Error::last_os_error(),
            ));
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
                return Err(directory_error(
                    path,
                    "create protected directory",
                    io::Error::last_os_error(),
                ));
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
                return Err(directory_error(
                    path,
                    "set protected directory DACL",
                    io::Error::from_raw_os_error(code as i32),
                ));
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

    struct LocalAllocation(*mut c_void);

    impl Drop for LocalAllocation {
        fn drop(&mut self) {
            unsafe { LocalFree(self.0) };
        }
    }

    fn assert_private_acl(path: &Path, protected: bool, expected_flags: u32) {
        use windows_sys::Win32::Security::Authorization::GetSecurityInfo;
        use windows_sys::Win32::Security::{
            ACCESS_ALLOWED_ACE, ACE_HEADER, GetAce, GetSecurityDescriptorControl, IsValidSid,
            SE_DACL_PROTECTED,
        };
        use windows_sys::Win32::Storage::FileSystem::{FILE_ALL_ACCESS, READ_CONTROL};

        let file = OpenOptions::new()
            .read(true)
            .access_mode(READ_CONTROL | FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .expect("open ACL readback handle");
        let mut descriptor = null_mut();
        let mut dacl = null_mut();
        let status = unsafe {
            GetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                &mut dacl,
                null_mut(),
                &mut descriptor,
            )
        };
        assert_eq!(status, 0, "read native DACL: {}", path.display());
        let _descriptor = LocalAllocation(descriptor);
        assert!(!descriptor.is_null() && !dacl.is_null());
        let (mut control, mut revision) = (0, 0);
        assert_ne!(
            unsafe { GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) },
            0
        );
        assert_eq!(control & SE_DACL_PROTECTED != 0, protected);
        assert_eq!(unsafe { (*dacl).AceCount }, 2);
        let mut actual_sids = Vec::new();
        for index in 0..2 {
            let mut ace = null_mut();
            assert_ne!(unsafe { GetAce(dacl, index, &mut ace) }, 0);
            let header = unsafe { &*ace.cast::<ACE_HEADER>() };
            assert_eq!(header.AceType, 0);
            assert!(usize::from(header.AceSize) >= size_of::<ACCESS_ALLOWED_ACE>());
            let allowed = unsafe { &*ace.cast::<ACCESS_ALLOWED_ACE>() };
            assert_eq!(allowed.Mask, FILE_ALL_ACCESS);
            assert_eq!(u32::from(header.AceFlags), expected_flags);
            let sid = std::ptr::addr_of!(allowed.SidStart).cast_mut().cast();
            assert_ne!(unsafe { IsValidSid(sid) }, 0);
            let mut text = null_mut();
            assert_ne!(unsafe { ConvertSidToStringSidW(sid, &mut text) }, 0);
            let _text = LocalAllocation(text.cast());
            let mut length = 0;
            while unsafe { *text.add(length) } != 0 {
                length += 1;
            }
            actual_sids.push(
                String::from_utf16(unsafe { std::slice::from_raw_parts(text, length) }).unwrap(),
            );
        }
        actual_sids.sort();
        let mut expected_sids = vec![user_sid_string().unwrap(), "S-1-5-18".to_owned()];
        expected_sids.sort();
        assert_eq!(actual_sids, expected_sids);
    }

    #[test]
    fn protection_handle_can_read_existing_directory_security() {
        use windows_sys::Win32::Security::Authorization::GetSecurityInfo;

        let base = crate::testutil::TempDir::new("directory-protection-access");
        let root = base.path().join("install");
        fs::create_dir(&root).unwrap();
        let handle = hold_plain(&root, true).unwrap();
        let mut descriptor = null_mut();
        let mut dacl = null_mut();
        assert_eq!(
            unsafe {
                GetSecurityInfo(
                    handle.as_raw_handle(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION,
                    null_mut(),
                    null_mut(),
                    &mut dacl,
                    null_mut(),
                    &mut descriptor,
                )
            },
            0,
            "protection handle must read the existing descriptor"
        );
        let _descriptor = LocalAllocation(descriptor);
        assert!(!descriptor.is_null() && !dacl.is_null());
        assert!(fs::rename(&root, base.path().join("moved")).is_err());
        drop(handle);
        ProtectedDirs.create_private(&root).unwrap();
        assert_private_acl(
            &root,
            true,
            windows_sys::Win32::Security::CONTAINER_INHERIT_ACE
                | windows_sys::Win32::Security::OBJECT_INHERIT_ACE,
        );
    }

    #[test]
    fn native_directory_dacl_is_private_and_children_inherit_only_user_and_system() {
        use windows_sys::Win32::Security::{
            CONTAINER_INHERIT_ACE, INHERITED_ACE, OBJECT_INHERIT_ACE,
        };

        let base = crate::testutil::TempDir::new("private-directory-acl");
        let root = base.path().join("install");
        let guard = InstallRootGuard::acquire(&root).expect("protect fresh installation root");
        let inherited_flags = CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE;
        assert_private_acl(&root, true, inherited_flags);
        let directory = root.join("child");
        fs::create_dir(&directory).unwrap();
        let file = directory.join("payload");
        fs::write(&file, b"payload").unwrap();
        assert_private_acl(&directory, false, inherited_flags | INHERITED_ACE);
        assert_private_acl(&file, false, INHERITED_ACE);
        ProtectedDirs
            .create_private(&root)
            .expect("reprotect populated installation root");
        assert_private_acl(&root, true, inherited_flags);
        assert_private_acl(&directory, false, inherited_flags | INHERITED_ACE);
        assert_private_acl(&file, false, INHERITED_ACE);
        drop(guard);
    }

    #[test]
    fn protecting_legacy_directory_replaces_inherited_broad_descendant_access() {
        use windows_sys::Win32::Security::{
            CONTAINER_INHERIT_ACE, INHERITED_ACE, OBJECT_INHERIT_ACE,
        };

        let base = crate::testutil::TempDir::new("legacy-directory-acl");
        let root = base.path().join("install");
        let broad: Vec<u16> = "D:P(A;OICI;FA;;;WD)"
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let mut descriptor = null_mut();
        assert_ne!(
            unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    broad.as_ptr(),
                    SDDL_REVISION_1,
                    &mut descriptor,
                    null_mut(),
                )
            },
            0
        );
        let _descriptor = LocalAllocation(descriptor);
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        assert_ne!(
            unsafe { CreateDirectoryW(wide(&root).unwrap().as_ptr(), &attributes) },
            0
        );
        let directory = root.join("existing");
        fs::create_dir(&directory).unwrap();
        let file = directory.join("payload");
        fs::write(&file, b"preserved legacy payload").unwrap();
        let guard = InstallRootGuard::acquire(&root).expect("protect legacy installation root");
        let inherited_flags = CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE;
        assert_private_acl(&root, true, inherited_flags);
        assert_private_acl(&directory, false, inherited_flags | INHERITED_ACE);
        assert_private_acl(&file, false, INHERITED_ACE);
        assert_eq!(fs::read(&file).unwrap(), b"preserved legacy payload");
        assert!(fs::rename(&root, base.path().join("moved")).is_err());
        drop(guard);
    }

    #[test]
    fn directory_failure_retains_kind_operation_path_and_native_error() {
        let path = Path::new(r"C:\FairPlay\staging");
        let error = directory_error(
            path,
            "set protected directory DACL",
            io::Error::from_raw_os_error(5),
        );
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        let detail = error.to_string();
        assert!(detail.contains("set protected directory DACL"));
        assert!(detail.contains(&path.display().to_string()));
        assert!(detail.contains("os error 5"));
        let base = crate::testutil::TempDir::new("missing-directory-guard");
        let missing = base.path().join("missing");
        let error = hold_plain(&missing, false).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(error.to_string().contains("open directory guard"));
        assert!(error.to_string().contains(&missing.display().to_string()));
        assert!(!missing.exists());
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
    fn install_guard_allows_directory_placement_and_nested_recovery_cleanup() {
        let base = crate::testutil::TempDir::new("guarded-install-lifecycle");
        let root = base.path().join("install");
        let guard = InstallRootGuard::acquire(&root).expect("protect fresh root");
        let staging = root.join("staging");
        ProtectedDirs
            .create_private(&staging)
            .expect("protect staging");
        let app = staging.join("1.0.0").join("app");
        fs::create_dir_all(&app).expect("create payload directory");
        fs::write(app.join("app.exe"), b"new payload").expect("write staged payload");
        ProtectedDirs
            .create_private(&root)
            .expect("reprotect populated root");
        let current = root.join("current");
        let previous = root.join("previous");
        fs::create_dir(&current).expect("create prior current");
        fs::write(current.join("app.exe"), b"old payload").expect("write prior payload");
        let journal = root.join("setup-transaction.json");
        crate::fsutil::write_atomic(&journal, b"pending").expect("write transaction");
        fs::rename(&current, &previous).expect("rename current to previous");
        fs::rename(&app, &current).expect("place staged directory");
        crate::fsutil::write_atomic(&journal, b"committed").expect("replace transaction");
        {
            let _recovery =
                InstallRootGuard::acquire(&root).expect("acquire nested recovery guard");
            assert_eq!(fs::read(current.join("app.exe")).unwrap(), b"new payload");
            fs::remove_dir_all(&previous).expect("remove previous directory");
            fs::remove_dir_all(&staging).expect("remove staging directory");
            fs::remove_file(&journal).expect("remove transaction");
        }
        assert!(fs::rename(&root, base.path().join("moved")).is_err());
        fs::remove_dir_all(&current).expect("remove current while root held");
        drop(guard);
        fs::remove_dir(&root).expect("remove released empty root");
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
