use crate::{
    protected_file,
    runtime::ProcessWatch,
    window_protection::{VpnTrustEvidence, VpnTrustVerifier, WindowError},
};
use fp_core::vpn;
use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    os::windows::{
        ffi::OsStringExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Security::{Cryptography::*, WinTrust::*},
    Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_SHARE_READ, FILE_SHARE_WRITE,
    },
    System::{Com::CoTaskMemFree, Threading::QueryFullProcessImageNameW},
    UI::Shell::{FOLDERID_ProgramFilesX86, SHGetKnownFolderPath},
};

const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;
const TRUST_FLAGS: u32 = WTD_CACHE_ONLY_URL_RETRIEVAL | WTD_REVOCATION_CHECK_NONE;
const CHAIN_FLAGS: u32 =
    CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL | CERT_CHAIN_DISABLE_AUTH_ROOT_AUTO_UPDATE;

pub struct TrustedCiscoClient {
    path: PathBuf,
    name: &'static str,
    _evidence: ImageEvidence,
}

impl TrustedCiscoClient {
    pub fn name(&self) -> &'static str {
        self.name
    }

    pub fn launch(&self) -> Result<u32, WindowError> {
        let child = std::process::Command::new(&self.path)
            .spawn()
            .map_err(|_| WindowError::UntrustedVpn)?;
        Ok(child.id())
    }
}

pub struct CiscoVerifier {
    root: PathBuf,
}
impl CiscoVerifier {
    pub fn system() -> Result<Self, WindowError> {
        let mut path = null_mut();
        let result =
            unsafe { SHGetKnownFolderPath(&FOLDERID_ProgramFilesX86, 0, null_mut(), &mut path) };
        let allocation = ComString(path);
        if result < 0 {
            return Err(WindowError::UntrustedVpn);
        }
        if allocation.0.is_null() {
            return Err(WindowError::UntrustedVpn);
        }
        let mut length = 0;
        while length < 32_768 && unsafe { *allocation.0.add(length) } != 0 {
            length += 1;
        }
        if length == 0 || length == 32_768 {
            return Err(WindowError::UntrustedVpn);
        }
        let path = PathBuf::from(OsString::from_wide(unsafe {
            std::slice::from_raw_parts(allocation.0, length)
        }));
        let _held = hold_directories(&path)?;
        let root = std::fs::canonicalize(path).map_err(|_| WindowError::UntrustedVpn)?;
        Ok(Self { root })
    }

    pub fn installed(&self) -> Result<Option<TrustedCiscoClient>, WindowError> {
        let root = self.root.to_str().ok_or(WindowError::UntrustedVpn)?;
        for (path, name) in vpn::client_paths(root)
            .into_iter()
            .zip(["Cisco Secure Client", "Cisco AnyConnect"])
        {
            let path = PathBuf::from(path);
            if !path.try_exists().unwrap_or(false) {
                continue;
            }
            if let Ok(Some(evidence)) = self.verify_image(&path) {
                return Ok(Some(TrustedCiscoClient {
                    path,
                    name,
                    _evidence: evidence,
                }));
            }
        }
        Ok(None)
    }

    fn verify_image(&self, path: &Path) -> Result<Option<ImageEvidence>, WindowError> {
        let image = path.to_str().ok_or(WindowError::UntrustedVpn)?;
        let root = self.root.to_str().ok_or(WindowError::UntrustedVpn)?;
        if !vpn::approved_path(dos_path(image), dos_path(root)) {
            return Ok(None);
        }
        let evidence = ImageEvidence::open(path)?;
        let canonical = std::fs::canonicalize(path).map_err(|_| WindowError::UntrustedVpn)?;
        let canonical = canonical.to_str().ok_or(WindowError::UntrustedVpn)?;
        if !vpn::approved_path(dos_path(canonical), dos_path(root)) {
            return Ok(None);
        }
        let signer = verified_signer(&evidence.file, path)?;
        if vpn::signer_accepted(true, Some(&signer)) {
            Ok(Some(evidence))
        } else {
            Ok(None)
        }
    }
}
impl VpnTrustVerifier for CiscoVerifier {
    fn verify(
        &mut self,
        process: &ProcessWatch,
    ) -> Result<Option<Box<dyn VpnTrustEvidence>>, WindowError> {
        if process
            .has_exited()
            .map_err(|_| WindowError::UntrustedVpn)?
        {
            return Err(WindowError::UntrustedVpn);
        }
        let path = process_image(process)?;
        let evidence = self.verify_image(&path)?;
        if process
            .has_exited()
            .map_err(|_| WindowError::UntrustedVpn)?
            || process_image(process)? != path
        {
            return Err(WindowError::UntrustedVpn);
        }
        Ok(evidence.map(|value| Box::new(value) as Box<dyn VpnTrustEvidence>))
    }
}
struct ImageEvidence {
    file: File,
    _directories: Vec<File>,
}
impl VpnTrustEvidence for ImageEvidence {}
impl ImageEvidence {
    fn open(path: &Path) -> Result<Self, WindowError> {
        let directories = hold_directories(path.parent().ok_or(WindowError::UntrustedVpn)?)?;
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .map_err(|_| WindowError::UntrustedVpn)?;
        let metadata = file.metadata().map_err(|_| WindowError::UntrustedVpn)?;
        if !metadata.is_file()
            || metadata.len() == 0
            || metadata.len() > MAX_IMAGE_BYTES
            || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        {
            return Err(WindowError::UntrustedVpn);
        }
        Ok(Self {
            file,
            _directories: directories,
        })
    }
}
struct ComString(*mut u16);
impl Drop for ComString {
    fn drop(&mut self) {
        unsafe {
            CoTaskMemFree(self.0.cast());
        }
    }
}
struct TrustState(WINTRUST_DATA);
impl Drop for TrustState {
    fn drop(&mut self) {
        self.0.dwStateAction = WTD_STATEACTION_CLOSE;
        let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        unsafe {
            WinVerifyTrust(
                (-1isize) as _,
                &mut action,
                std::ptr::from_mut(&mut self.0).cast(),
            );
        }
    }
}
fn verified_signer(file: &File, path: &Path) -> Result<String, WindowError> {
    let path = protected_file::wide(path.as_os_str()).map_err(|_| WindowError::UntrustedVpn)?;
    let mut info = WINTRUST_FILE_INFO {
        cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: path.as_ptr(),
        hFile: file.as_raw_handle(),
        ..Default::default()
    };
    let mut state = TrustState(WINTRUST_DATA {
        cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut info },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: TRUST_FLAGS,
        ..Default::default()
    });
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    if unsafe {
        WinVerifyTrust(
            (-1isize) as _,
            &mut action,
            std::ptr::from_mut(&mut state.0).cast(),
        )
    } != 0
    {
        return Err(WindowError::UntrustedVpn);
    }
    if state.0.hWVTStateData.is_null() {
        return Err(WindowError::UntrustedVpn);
    }
    let provider = unsafe { WTHelperProvDataFromStateData(state.0.hWVTStateData) };
    if provider.is_null() {
        return Err(WindowError::UntrustedVpn);
    }
    let signer = unsafe { WTHelperGetProvSignerFromChain(provider, 0, 0, 0) };
    if signer.is_null()
        || unsafe {
            (*signer).dwError != 0 || (*signer).csCertChain == 0 || (*signer).csCertChain > 32
        }
    {
        return Err(WindowError::UntrustedVpn);
    }
    let certificate = unsafe { WTHelperGetProvCertFromChain(signer, 0) };
    if certificate.is_null()
        || unsafe { (*certificate).dwError != 0 || (*certificate).pCert.is_null() }
    {
        return Err(WindowError::UntrustedVpn);
    }
    let certificate = unsafe { (*certificate).pCert };
    current_code_signing_chain(certificate)?;
    let mut name = [0u16; 256];
    let length = unsafe {
        CertGetNameStringW(
            certificate,
            CERT_NAME_SIMPLE_DISPLAY_TYPE,
            0,
            null(),
            name.as_mut_ptr(),
            name.len() as u32,
        )
    } as usize;
    if length < 2 || length > name.len() || name[length - 1] != 0 || name[..length - 1].contains(&0)
    {
        return Err(WindowError::UntrustedVpn);
    }
    String::from_utf16(&name[..length - 1]).map_err(|_| WindowError::UntrustedVpn)
}
struct Chain(*mut CERT_CHAIN_CONTEXT);
impl Drop for Chain {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CertFreeCertificateChain(self.0);
            }
        }
    }
}
fn current_code_signing_chain(certificate: *const CERT_CONTEXT) -> Result<(), WindowError> {
    let mut usage = c"1.3.6.1.5.5.7.3.3".as_ptr().cast::<u8>().cast_mut();
    let parameters = CERT_CHAIN_PARA {
        cbSize: std::mem::size_of::<CERT_CHAIN_PARA>() as u32,
        RequestedUsage: CERT_USAGE_MATCH {
            dwType: 0,
            Usage: CTL_USAGE {
                cUsageIdentifier: 1,
                rgpszUsageIdentifier: &mut usage,
            },
        },
        ..Default::default()
    };
    let mut chain = Chain(null_mut());
    if unsafe {
        CertGetCertificateChain(
            null_mut(),
            certificate,
            null(),
            (*certificate).hCertStore,
            &parameters,
            CHAIN_FLAGS,
            null(),
            &mut chain.0,
        )
    } == 0
        || chain.0.is_null()
        || unsafe { (*chain.0).TrustStatus.dwErrorStatus } != 0
    {
        return Err(WindowError::UntrustedVpn);
    }
    let policy = CERT_CHAIN_POLICY_PARA {
        cbSize: std::mem::size_of::<CERT_CHAIN_POLICY_PARA>() as u32,
        ..Default::default()
    };
    let mut status = CERT_CHAIN_POLICY_STATUS {
        cbSize: std::mem::size_of::<CERT_CHAIN_POLICY_STATUS>() as u32,
        ..Default::default()
    };
    if unsafe {
        CertVerifyCertificateChainPolicy(
            CERT_CHAIN_POLICY_AUTHENTICODE,
            chain.0,
            &policy,
            &mut status,
        )
    } == 0
        || status.dwError != 0
    {
        return Err(WindowError::UntrustedVpn);
    }
    Ok(())
}
fn process_image(process: &ProcessWatch) -> Result<PathBuf, WindowError> {
    let mut path = vec![0u16; 32_768];
    let mut length = path.len() as u32;
    if unsafe {
        QueryFullProcessImageNameW(process.raw_handle(), 0, path.as_mut_ptr(), &mut length)
    } == 0
        || length == 0
        || length as usize >= path.len()
    {
        return Err(WindowError::UntrustedVpn);
    }
    path.truncate(length as usize);
    if path.contains(&0) {
        return Err(WindowError::UntrustedVpn);
    }
    Ok(PathBuf::from(OsString::from_wide(&path)))
}
fn dos_path(path: &str) -> &str {
    path.strip_prefix(r"\\?\").unwrap_or(path)
}
fn hold_directories(path: &Path) -> Result<Vec<File>, WindowError> {
    if !path.is_absolute()
        || path.components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        })
    {
        return Err(WindowError::UntrustedVpn);
    }
    let mut held = Vec::new();
    for directory in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(directory)
            .map_err(|_| WindowError::UntrustedVpn)?;
        let metadata = file.metadata().map_err(|_| WindowError::UntrustedVpn)?;
        if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(WindowError::UntrustedVpn);
        }
        held.push(file);
    }
    Ok(held)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand_core::{OsRng, RngCore};
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "fairplay-vpn-trust-{}-{}",
                std::process::id(),
                OsRng.next_u64()
            ));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn installed_client_refuses_unsigned_images_at_both_approved_paths() {
        let fixture = Fixture::new();
        let root = std::fs::canonicalize(&fixture.0).unwrap();
        let verifier = CiscoVerifier { root: root.clone() };
        assert!(verifier.installed().unwrap().is_none());
        for path in vpn::client_paths(root.to_str().unwrap()) {
            let path = PathBuf::from(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"not a signed Cisco executable").unwrap();
        }
        assert!(verifier.installed().unwrap().is_none());
    }

    #[test]
    fn verification_flags_match_baseline_no_revocation_without_network_retrieval() {
        assert_ne!(TRUST_FLAGS & WTD_CACHE_ONLY_URL_RETRIEVAL, 0);
        assert_ne!(TRUST_FLAGS & WTD_REVOCATION_CHECK_NONE, 0);
        assert_eq!(
            TRUST_FLAGS
                & (WTD_REVOCATION_CHECK_CHAIN
                    | WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT
                    | WTD_REVOCATION_CHECK_END_CERT),
            0
        );
        assert_eq!(
            CHAIN_FLAGS
                & (CERT_CHAIN_REVOCATION_CHECK_CHAIN
                    | CERT_CHAIN_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT
                    | CERT_CHAIN_REVOCATION_CHECK_END_CERT
                    | CERT_CHAIN_REVOCATION_CHECK_CACHE_ONLY),
            0
        );
        assert_ne!(CHAIN_FLAGS & CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL, 0);
        assert_ne!(CHAIN_FLAGS & CERT_CHAIN_DISABLE_AUTH_ROOT_AUTO_UPDATE, 0);
    }

    #[test]
    fn real_system_root_refuses_the_current_test_process_before_trust() {
        let mut verifier = CiscoVerifier::system().unwrap();
        let process = ProcessWatch::current().unwrap();
        assert!(verifier.verify(&process).unwrap().is_none());
        let paths = vpn::client_paths(dos_path(verifier.root.to_str().unwrap()));
        assert!(paths[0].ends_with(r"\Cisco\Cisco Secure Client\UI\csc_ui.exe"));
        assert!(paths[1].ends_with(r"\Cisco\Cisco AnyConnect Secure Mobility Client\vpnui.exe"));
    }

    #[test]
    fn unsigned_and_malformed_images_are_never_trusted_offline() {
        let executable = std::env::current_exe().unwrap();
        let held = ImageEvidence::open(&executable).unwrap();
        assert!(verified_signer(&held.file, &executable).is_err());
        let fixture = Fixture::new();
        let path = fixture.0.join("malformed.exe");
        std::fs::write(&path, b"MZ not an executable or signed package").unwrap();
        let held = ImageEvidence::open(&path).unwrap();
        assert!(verified_signer(&held.file, &path).is_err());
        assert!(OpenOptions::new().write(true).open(&path).is_err());
        assert!(std::fs::rename(&path, path.with_extension("moved")).is_err());
        assert!(std::fs::rename(&fixture.0, fixture.0.with_extension("moved")).is_err());
    }

    #[test]
    fn existing_windows_signed_programs_cannot_satisfy_cisco_identity() {
        let mut units = [0u16; 32_768];
        let count = unsafe { GetSystemDirectoryW(units.as_mut_ptr(), units.len() as u32) } as usize;
        assert!(count > 0 && count < units.len());
        let root = PathBuf::from(OsString::from_wide(&units[..count]));
        let mut checked = 0;
        for relative in [
            r"WindowsPowerShell\v1.0\powershell.exe",
            "cmd.exe",
            "notepad.exe",
        ] {
            let path = root.join(relative);
            if !path.is_file() {
                continue;
            }
            let held = ImageEvidence::open(&path).unwrap();
            let signer = verified_signer(&held.file, &path);
            assert!(!vpn::signer_accepted(
                signer.is_ok(),
                signer.as_deref().ok()
            ));
            checked += 1;
        }
        assert!(checked >= 1);
    }
}
