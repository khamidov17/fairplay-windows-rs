use std::{
    ffi::OsStr,
    fs::{File, OpenOptions},
    io::{Read, Write},
    marker::PhantomData,
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    rc::Rc,
};

use fp_core::{native_lock::StoreError, native_lock_json::MAX_JSON};
use rand_core::{OsRng, RngCore};
use windows_sys::Win32::{
    Foundation::{GENERIC_READ, GENERIC_WRITE, LocalFree},
    Security::{
        Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW,
        Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_LOCAL_MACHINE, CRYPTPROTECT_UI_FORBIDDEN,
            CryptProtectData, CryptUnprotectData,
        },
        DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, SetKernelObjectSecurity,
    },
    Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        FILE_SHARE_WRITE, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx,
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW, UnlockFileEx, WRITE_DAC,
    },
    System::IO::OVERLAPPED,
};
use zeroize::{Zeroize, Zeroizing};

const MAX_BOUNDED_PLAIN: usize = 4 * 1024 * 1024;

struct LocalBuffer(*mut std::ffi::c_void);

impl Drop for LocalBuffer {
    fn drop(&mut self) {
        unsafe {
            LocalFree(self.0);
        }
    }
}

pub(crate) fn dpapi(
    input: &[u8],
    entropy: &[u8],
    protect: bool,
) -> Result<Zeroizing<Vec<u8>>, StoreError> {
    dpapi_bounded(input, entropy, protect, MAX_JSON)
}

fn dpapi_bounded(
    input: &[u8],
    entropy: &[u8],
    protect: bool,
    max_plain: usize,
) -> Result<Zeroizing<Vec<u8>>, StoreError> {
    dpapi_scoped(input, entropy, protect, max_plain, false)
}

pub(crate) fn dpapi_machine(
    input: &[u8],
    entropy: &[u8],
    protect: bool,
    max_plain: usize,
) -> Result<Zeroizing<Vec<u8>>, StoreError> {
    dpapi_scoped(input, entropy, protect, max_plain, true)
}

fn dpapi_scoped(
    input: &[u8],
    entropy: &[u8],
    protect: bool,
    max_plain: usize,
    machine_scope: bool,
) -> Result<Zeroizing<Vec<u8>>, StoreError> {
    if max_plain == 0 || max_plain > MAX_BOUNDED_PLAIN {
        return Err(StoreError);
    }
    dpapi_limits(
        input,
        entropy,
        protect,
        max_plain,
        max_plain + 16_384,
        machine_scope,
    )
}

pub(crate) fn dpapi_draft(
    input: &[u8],
    entropy: &[u8],
    protect: bool,
) -> Result<Zeroizing<Vec<u8>>, StoreError> {
    dpapi_limits(
        input,
        entropy,
        protect,
        fp_core::draft::MAX_PLAIN,
        fp_core::draft::MAX_CIPHER,
        false,
    )
}

fn dpapi_limits(
    input: &[u8],
    entropy: &[u8],
    protect: bool,
    max_plain: usize,
    max_cipher: usize,
    machine_scope: bool,
) -> Result<Zeroizing<Vec<u8>>, StoreError> {
    if input.is_empty()
        || input.len() > if protect { max_plain } else { max_cipher }
        || entropy.is_empty()
        || entropy.len() > 1024
    {
        return Err(StoreError);
    }
    let input = CRYPT_INTEGER_BLOB {
        cbData: input.len() as u32,
        pbData: input.as_ptr().cast_mut(),
    };
    let entropy = CRYPT_INTEGER_BLOB {
        cbData: entropy.len() as u32,
        pbData: entropy.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    let ok = unsafe {
        if protect {
            CryptProtectData(
                &input,
                null(),
                &entropy,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN
                    | if machine_scope {
                        CRYPTPROTECT_LOCAL_MACHINE
                    } else {
                        0
                    },
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                &entropy,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
    };
    let allocation = LocalBuffer(output.pbData.cast());
    if ok == 0 || output.pbData.is_null() {
        return Err(StoreError);
    }
    let output = unsafe { std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize) };
    if output.len() > if protect { max_cipher } else { max_plain } {
        output.zeroize();
        return Err(StoreError);
    }
    let result = Zeroizing::new(output.to_vec());
    output.zeroize();
    drop(allocation);
    Ok(result)
}

pub(crate) fn wide(value: &OsStr) -> Result<Vec<u16>, StoreError> {
    let mut value: Vec<u16> = value.encode_wide().collect();
    if value.contains(&0) || value.len() > MAX_JSON {
        return Err(StoreError);
    }
    value.push(0);
    Ok(value)
}

pub(crate) fn private_acl(file: &File) -> Result<(), StoreError> {
    let sddl = wide(OsStr::new("D:P(A;;FA;;;OW)(A;;FA;;;SY)"))?;
    let mut descriptor = null_mut();
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            1,
            &mut descriptor,
            null_mut(),
        )
    } == 0
    {
        return Err(StoreError);
    }
    let descriptor = LocalBuffer(descriptor);
    if unsafe {
        SetKernelObjectSecurity(
            file.as_raw_handle(),
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            descriptor.0,
        )
    } == 0
    {
        return Err(StoreError);
    }
    Ok(())
}

pub(crate) fn reject_reparse(path: &Path) -> Result<(), StoreError> {
    use std::os::windows::fs::MetadataExt;
    for ancestor in path.ancestors() {
        let metadata = std::fs::symlink_metadata(ancestor).map_err(|_| StoreError)?;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(StoreError);
        }
    }
    Ok(())
}

pub(crate) fn read(path: &Path, entropy: &[u8]) -> Result<Option<Zeroizing<Vec<u8>>>, StoreError> {
    read_bounded(path, entropy, MAX_JSON)
}

pub(crate) fn read_bounded(
    path: &Path,
    entropy: &[u8],
    max_plain: usize,
) -> Result<Option<Zeroizing<Vec<u8>>>, StoreError> {
    if max_plain == 0 || max_plain > MAX_BOUNDED_PLAIN {
        return Err(StoreError);
    }
    let max_cipher = max_plain + 16_384;
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path);
    let file = match file {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(StoreError),
    };
    reject_reparse(path)?;
    if file.metadata().map_err(|_| StoreError)?.len() > max_cipher as u64 {
        return Err(StoreError);
    }
    let mut cipher = Vec::new();
    file.take(max_cipher as u64 + 1)
        .read_to_end(&mut cipher)
        .map_err(|_| StoreError)?;
    if cipher.len() > max_cipher {
        return Err(StoreError);
    }
    let plain = if max_plain == MAX_JSON {
        dpapi(&cipher, entropy, false)?
    } else {
        dpapi_bounded(&cipher, entropy, false, max_plain)?
    };
    Ok(Some(plain))
}

pub(crate) fn write(path: &Path, entropy: &[u8], plain: &[u8]) -> Result<(), StoreError> {
    write_bounded(path, entropy, plain, MAX_JSON)
}

pub(crate) fn write_bounded(
    path: &Path,
    entropy: &[u8],
    plain: &[u8],
    max_plain: usize,
) -> Result<(), StoreError> {
    if max_plain == 0 || max_plain > MAX_BOUNDED_PLAIN || plain.len() > max_plain {
        return Err(StoreError);
    }
    let parent = path.parent().ok_or(StoreError)?;
    reject_reparse(parent)?;
    let bytes = if max_plain == MAX_JSON {
        dpapi(plain, entropy, true)?
    } else {
        dpapi_bounded(plain, entropy, true, max_plain)?
    };
    let mut nonce = [0; 16];
    OsRng.try_fill_bytes(&mut nonce).map_err(|_| StoreError)?;
    let name = nonce.iter().map(|v| format!("{v:02x}")).collect::<String>();
    let temporary = parent.join(format!(".fairplay-protected-{name}.tmp"));
    let outcome = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .access_mode(GENERIC_WRITE | WRITE_DAC)
            .create_new(true)
            .share_mode(0)
            .open(&temporary)
            .map_err(|_| StoreError)?;
        private_acl(&file)?;
        file.write_all(&bytes).map_err(|_| StoreError)?;
        file.sync_all().map_err(|_| StoreError)?;
        drop(file);
        let source = wide(temporary.as_os_str())?;
        let destination = wide(path.as_os_str())?;
        if unsafe {
            MoveFileExW(
                source.as_ptr(),
                destination.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        } == 0
        {
            return Err(StoreError);
        }
        if read_bounded(path, entropy, max_plain)?
            .as_deref()
            .map(Vec::as_slice)
            != Some(plain)
        {
            return Err(StoreError);
        }
        Ok(())
    })();
    let _ = std::fs::remove_file(temporary);
    outcome
}

pub(crate) fn prepare(path: &Path) -> Result<PathBuf, StoreError> {
    if !path.is_absolute() {
        return Err(StoreError);
    }
    let parent = path.parent().ok_or(StoreError)?;
    std::fs::create_dir_all(parent).map_err(|_| StoreError)?;
    reject_reparse(parent)?;
    Ok(path.with_extension("gate"))
}

pub(crate) struct FileGate {
    _gate: SharedFileGate,
    thread_bound: PhantomData<Rc<()>>,
}

impl FileGate {
    pub(crate) fn acquire(path: &Path) -> Result<Self, StoreError> {
        Ok(Self {
            _gate: SharedFileGate::acquire(path)?,
            thread_bound: PhantomData,
        })
    }
}

pub(crate) struct SharedFileGate {
    file: File,
}

impl SharedFileGate {
    pub(crate) fn acquire(path: &Path) -> Result<Self, StoreError> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .access_mode(GENERIC_READ | GENERIC_WRITE | WRITE_DAC)
            .create(true)
            .truncate(false)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .map_err(|_| StoreError)?;
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        let metadata = file.metadata().map_err(|_| StoreError)?;
        let mut information = BY_HANDLE_FILE_INFORMATION::default();
        if !metadata.is_file()
            || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut information) } == 0
            || information.nNumberOfLinks != 1
        {
            return Err(StoreError);
        }
        reject_reparse(path)?;
        private_acl(&file)?;
        let mut overlapped = OVERLAPPED::default();
        if unsafe {
            LockFileEx(
                file.as_raw_handle(),
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                0,
                1,
                0,
                &mut overlapped,
            )
        } == 0
        {
            return Err(StoreError);
        }
        Ok(Self { file })
    }
}

impl Drop for SharedFileGate {
    fn drop(&mut self) {
        let mut overlapped = OVERLAPPED::default();
        unsafe {
            UnlockFileEx(self.file.as_raw_handle(), 0, 1, 0, &mut overlapped);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::{
        Security::{
            ACCESS_ALLOWED_ACE, ACE_HEADER, ACL_SIZE_INFORMATION, AclSizeInformation, GetAce,
            GetAclInformation, GetKernelObjectSecurity, GetSecurityDescriptorControl,
            GetSecurityDescriptorDacl, IsWellKnownSid, SE_DACL_PROTECTED, WinCreatorOwnerRightsSid,
            WinLocalSystemSid,
        },
        Storage::FileSystem::FILE_ALL_ACCESS,
    };

    fn assert_private_acl(file: &File) {
        let mut storage = [0u32; 1024];
        let descriptor = storage.as_mut_ptr().cast();
        let mut needed = 0;
        assert_ne!(
            unsafe {
                GetKernelObjectSecurity(
                    file.as_raw_handle(),
                    DACL_SECURITY_INFORMATION,
                    descriptor,
                    std::mem::size_of_val(&storage) as u32,
                    &mut needed,
                )
            },
            0
        );
        let mut control = 0;
        let mut revision = 0;
        assert_ne!(
            unsafe { GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) },
            0
        );
        assert_ne!(control & SE_DACL_PROTECTED, 0);
        let mut present = 0;
        let mut defaulted = 0;
        let mut acl = null_mut();
        assert_ne!(
            unsafe {
                GetSecurityDescriptorDacl(descriptor, &mut present, &mut acl, &mut defaulted)
            },
            0
        );
        assert_ne!(present, 0);
        assert!(!acl.is_null());
        let mut information = ACL_SIZE_INFORMATION::default();
        assert_ne!(
            unsafe {
                GetAclInformation(
                    acl,
                    std::ptr::from_mut(&mut information).cast(),
                    std::mem::size_of_val(&information) as u32,
                    AclSizeInformation,
                )
            },
            0
        );
        assert_eq!(information.AceCount, 2);
        let mut owner = false;
        let mut system = false;
        assert!(needed as usize <= std::mem::size_of_val(&storage));
        let buffer_start = storage.as_ptr() as usize;
        let buffer_end = buffer_start + needed as usize;
        for index in 0..information.AceCount {
            let mut pointer = null_mut();
            assert_ne!(unsafe { GetAce(acl, index, &mut pointer) }, 0);
            assert!(!pointer.is_null());
            let address = pointer as usize;
            assert!(address >= buffer_start);
            assert!(
                address
                    .checked_add(std::mem::size_of::<ACE_HEADER>())
                    .is_some_and(|end| end <= buffer_end)
            );
            let header = unsafe { std::ptr::read_unaligned(pointer.cast::<ACE_HEADER>()) };
            assert_eq!(header.AceType, 0);
            assert!(header.AceSize as usize >= std::mem::size_of::<ACCESS_ALLOWED_ACE>());
            assert!(
                address
                    .checked_add(header.AceSize as usize)
                    .is_some_and(|end| end <= buffer_end)
            );
            let ace = unsafe { std::ptr::read_unaligned(pointer.cast::<ACCESS_ALLOWED_ACE>()) };
            assert_eq!(ace.Header.AceType, 0);
            assert_eq!(ace.Header.AceFlags, 0);
            assert_eq!(ace.Mask, FILE_ALL_ACCESS);
            let sid = unsafe {
                pointer
                    .cast::<u8>()
                    .add(std::mem::offset_of!(ACCESS_ALLOWED_ACE, SidStart))
                    .cast()
            };
            let is_owner = unsafe { IsWellKnownSid(sid, WinCreatorOwnerRightsSid) } != 0;
            let is_system = unsafe { IsWellKnownSid(sid, WinLocalSystemSid) } != 0;
            assert!(is_owner || is_system);
            owner |= is_owner;
            system |= is_system;
        }
        assert!(owner && system);
    }

    #[test]
    fn ciphertext_and_coordination_file_have_protected_owner_system_dacls() {
        let mut nonce = [0; 16];
        OsRng.try_fill_bytes(&mut nonce).unwrap();
        let name = nonce.iter().map(|v| format!("{v:02x}")).collect::<String>();
        let folder = std::env::temp_dir().join(format!("fairplay-private-acl-{name}"));
        let path = folder.join("state.dat");
        let gate_path = prepare(&path).unwrap();
        let result = std::panic::catch_unwind(|| {
            let gate = FileGate::acquire(&gate_path).unwrap();
            assert_private_acl(&gate._gate.file);
            write(&path, b"fairplay-acl-test|v1", b"test plaintext").unwrap();
            let file = File::open(&path).unwrap();
            assert_private_acl(&file);
        });
        std::fs::remove_dir_all(&folder).unwrap();
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }
}
