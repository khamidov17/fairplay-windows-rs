//! Image evidence for process identity (hardening of 2026-12-11, `docs/hardening-1211.md`).
//!
//! `fp_core::process_trust` decides; this module only collects what it needs: the real Windows
//! directory and known folders (never environment variables), the exact FairPlay install path, and an
//! Authenticode check (embedded signature, then the Windows catalogs) with a Microsoft signer that is
//! pinned to the Microsoft root program by `CERT_CHAIN_POLICY_MICROSOFT_ROOT`: a root certificate a user
//! added to their own store does not make a "Microsoft" signer. Results are cached by
//! path + size + last-write time. Anything that cannot be established is "not signed".

use fp_core::process_policy::FAIRPLAY_NAMES;
use fp_core::process_trust::{Evidence, ImageClass, Roots};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Security::Cryptography::Catalog::{
    CATALOG_INFO, CryptCATAdminAcquireContext2, CryptCATAdminCalcHashFromFileHandle2,
    CryptCATAdminEnumCatalogFromHash, CryptCATAdminReleaseCatalogContext,
    CryptCATAdminReleaseContext, CryptCATCatalogInfoFromContext,
};
use windows_sys::Win32::Security::Cryptography::*;
use windows_sys::Win32::Security::WinTrust::*;
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
use windows_sys::Win32::UI::Shell::{
    FOLDERID_ProgramData, FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86, SHGetKnownFolderPath,
};
use windows_sys::core::GUID;

const MAX_IMAGE_BYTES: u64 = 256 * 1024 * 1024;
const CACHE_LIMIT: usize = 4096;
const TRUST_FLAGS: u32 = WTD_CACHE_ONLY_URL_RETRIEVAL | WTD_REVOCATION_CHECK_NONE;
const CHAIN_FLAGS: u32 =
    CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL | CERT_CHAIN_DISABLE_AUTH_ROOT_AUTO_UPDATE;

/// The trusted places on this PC (resolved once).
pub fn roots() -> Option<&'static Roots> {
    static ROOTS: OnceLock<Option<Roots>> = OnceLock::new();
    ROOTS
        .get_or_init(|| {
            let windir = windows_directory()?;
            let program_files: Vec<String> = [&FOLDERID_ProgramFiles, &FOLDERID_ProgramFilesX86]
                .into_iter()
                .filter_map(known_folder)
                .collect();
            let program_data = known_folder(&FOLDERID_ProgramData);
            let mut extra = Vec::new();
            let mut webview2 = Vec::new();
            for folder in &program_files {
                webview2.push(format!("{folder}\\Microsoft\\EdgeWebView\\Application"));
                extra.push(format!("{folder}\\Common Files\\Microsoft Shared"));
                extra.push(format!("{folder}\\Windows Defender"));
                extra.push(format!(
                    "{folder}\\Windows Defender Advanced Threat Protection"
                ));
                extra.push(format!("{folder}\\WindowsApps"));
            }
            if let Some(data) = program_data {
                extra.push(format!("{data}\\Microsoft\\Windows Defender"));
            }
            Roots::new(&windir, &extra, &webview2, &own_files())
        })
        .as_ref()
}

fn own_files() -> Vec<String> {
    let Ok(exe) = std::env::current_exe() else {
        return Vec::new();
    };
    let Some(directory) = exe.parent() else {
        return Vec::new();
    };
    let mut files = vec![exe.to_string_lossy().into_owned()];
    for name in FAIRPLAY_NAMES {
        files.push(
            directory
                .join(format!("{name}.exe"))
                .to_string_lossy()
                .into_owned(),
        );
    }
    files
}

fn windows_directory() -> Option<String> {
    let mut buffer = [0u16; 512];
    let length = unsafe { GetSystemWindowsDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) };
    if length == 0 || length as usize >= buffer.len() {
        return None;
    }
    String::from_utf16(&buffer[..length as usize]).ok()
}

fn known_folder(id: &GUID) -> Option<String> {
    let mut path = null_mut();
    let result = unsafe { SHGetKnownFolderPath(id, 0, null_mut(), &mut path) };
    if result < 0 || path.is_null() {
        return None;
    }
    let mut length = 0;
    while length < 32_768 && unsafe { *path.add(length) } != 0 {
        length += 1;
    }
    let text = (length < 32_768)
        .then(|| String::from_utf16(unsafe { std::slice::from_raw_parts(path, length) }).ok())
        .flatten();
    unsafe { CoTaskMemFree(path.cast()) };
    text
}

/// What is known about the image at `path` (the path a running process was started from).
pub fn evidence_of(path: &Path) -> Evidence {
    let Some(roots) = roots() else {
        return Evidence::default();
    };
    evidence_with(roots, path)
}

fn evidence_with(roots: &Roots, path: &Path) -> Evidence {
    let Some(text) = path.to_str() else {
        return Evidence::default();
    };
    let class = roots.classify(text);
    let microsoft_signed = match class {
        ImageClass::System | ImageClass::WebView2Runtime => is_microsoft_signed(path),
        ImageClass::Other | ImageClass::FairPlayInstall => false,
    };
    Evidence {
        class,
        microsoft_signed,
    }
}

type CacheKey = (String, u64, u64);

fn cache() -> &'static Mutex<HashMap<CacheKey, bool>> {
    static CACHE: OnceLock<Mutex<HashMap<CacheKey, bool>>> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

/// The file passes Authenticode (embedded or catalog) with a Microsoft signer. Cached by path, size and
/// last-write time, so a replaced file is looked at again.
pub fn is_microsoft_signed(path: &Path) -> bool {
    let Ok(file) = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)
    else {
        return false;
    };
    let Ok(metadata) = file.metadata() else {
        return false;
    };
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > MAX_IMAGE_BYTES {
        return false;
    }
    let key = (
        path.to_string_lossy().to_lowercase(),
        metadata.len(),
        metadata.last_write_time(),
    );
    if let Some(known) = cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .copied()
    {
        return known;
    }
    let verdict = verify(&file, path);
    let mut cache = cache().lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= CACHE_LIMIT {
        cache.clear();
    }
    cache.insert(key, verdict);
    verdict
}

fn wide(path: &Path) -> Option<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    let units: Vec<u16> = path.as_os_str().encode_wide().collect();
    if units.contains(&0) {
        return None;
    }
    Some(units.into_iter().chain(Some(0)).collect())
}

fn verify(file: &File, path: &Path) -> bool {
    let Some(path) = wide(path) else {
        return false;
    };
    verify_embedded(file, &path) || verify_catalog(file, &path)
}

struct TrustState(WINTRUST_DATA);

impl TrustState {
    /// Runs `WinVerifyTrust`; the state is closed when this value is dropped.
    fn verify(data: WINTRUST_DATA) -> Option<Self> {
        let mut state = Self(data);
        let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        let result = unsafe {
            WinVerifyTrust(
                (-1isize) as _,
                &mut action,
                std::ptr::from_mut(&mut state.0).cast(),
            )
        };
        (result == 0).then_some(state)
    }
}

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

fn verify_embedded(file: &File, path: &[u16]) -> bool {
    let mut info = WINTRUST_FILE_INFO {
        cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: path.as_ptr(),
        hFile: file.as_raw_handle(),
        ..Default::default()
    };
    let data = WINTRUST_DATA {
        cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut info },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: TRUST_FLAGS,
        ..Default::default()
    };
    TrustState::verify(data).is_some_and(|state| microsoft_signer(&state))
}

struct CatAdmin(isize);

impl Drop for CatAdmin {
    fn drop(&mut self) {
        unsafe {
            CryptCATAdminReleaseContext(self.0, 0);
        }
    }
}

fn verify_catalog(file: &File, path: &[u16]) -> bool {
    // Windows' own files are signed through catalogs, most with SHA-256 hashes, older ones with SHA-1.
    let sha256: Vec<u16> = "SHA256".encode_utf16().chain(Some(0)).collect();
    [Some(sha256.as_slice()), None]
        .into_iter()
        .any(|algorithm| verify_catalog_with(file, path, algorithm))
}

fn verify_catalog_with(file: &File, path: &[u16], algorithm: Option<&[u16]>) -> bool {
    let mut admin = 0isize;
    let acquired = unsafe {
        CryptCATAdminAcquireContext2(
            &mut admin,
            null(),
            algorithm.map_or(null(), <[u16]>::as_ptr),
            null(),
            0,
        )
    };
    if acquired == 0 || admin == 0 {
        return false;
    }
    let admin = CatAdmin(admin);
    let mut length = 0u32;
    unsafe {
        CryptCATAdminCalcHashFromFileHandle2(
            admin.0,
            file.as_raw_handle(),
            &mut length,
            null_mut(),
            0,
        );
    }
    if length == 0 || length > 128 {
        return false;
    }
    let mut hash = vec![0u8; length as usize];
    if unsafe {
        CryptCATAdminCalcHashFromFileHandle2(
            admin.0,
            file.as_raw_handle(),
            &mut length,
            hash.as_mut_ptr(),
            0,
        )
    } == 0
    {
        return false;
    }
    hash.truncate(length as usize);
    let tag: Vec<u16> = hash
        .iter()
        .flat_map(|byte| format!("{byte:02X}").encode_utf16().collect::<Vec<_>>())
        .chain(Some(0))
        .collect();
    // Each enumeration call frees the context it is given and returns the next catalog that lists the
    // hash; the last one found is ours to release.
    let mut current = 0isize;
    for _ in 0..64 {
        let found = unsafe {
            CryptCATAdminEnumCatalogFromHash(
                admin.0,
                hash.as_ptr(),
                hash.len() as u32,
                0,
                &mut current,
            )
        };
        if found == 0 {
            return false;
        }
        current = found;
        let mut info = CATALOG_INFO {
            cbStruct: std::mem::size_of::<CATALOG_INFO>() as u32,
            wszCatalogFile: [0; 260],
        };
        if unsafe { CryptCATCatalogInfoFromContext(found, &mut info, 0) } == 0 {
            continue;
        }
        let mut member = WINTRUST_CATALOG_INFO {
            cbStruct: std::mem::size_of::<WINTRUST_CATALOG_INFO>() as u32,
            pcwszCatalogFilePath: info.wszCatalogFile.as_ptr(),
            pcwszMemberTag: tag.as_ptr(),
            pcwszMemberFilePath: path.as_ptr(),
            hMemberFile: file.as_raw_handle(),
            pbCalculatedFileHash: hash.as_mut_ptr(),
            cbCalculatedFileHash: hash.len() as u32,
            hCatAdmin: admin.0,
            ..Default::default()
        };
        let data = WINTRUST_DATA {
            cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
            dwUIChoice: WTD_UI_NONE,
            fdwRevocationChecks: WTD_REVOKE_NONE,
            dwUnionChoice: WTD_CHOICE_CATALOG,
            Anonymous: WINTRUST_DATA_0 {
                pCatalog: &mut member,
            },
            dwStateAction: WTD_STATEACTION_VERIFY,
            dwProvFlags: TRUST_FLAGS,
            ..Default::default()
        };
        if TrustState::verify(data).is_some_and(|state| microsoft_signer(&state)) {
            unsafe {
                CryptCATAdminReleaseCatalogContext(admin.0, found, 0);
            }
            return true;
        }
    }
    unsafe {
        CryptCATAdminReleaseCatalogContext(admin.0, current, 0);
    }
    false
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

/// The signer of a successful verification chains to a root of the Microsoft root program.
fn microsoft_signer(state: &TrustState) -> bool {
    if state.0.hWVTStateData.is_null() {
        return false;
    }
    let provider = unsafe { WTHelperProvDataFromStateData(state.0.hWVTStateData) };
    if provider.is_null() {
        return false;
    }
    let signer = unsafe { WTHelperGetProvSignerFromChain(provider, 0, 0, 0) };
    if signer.is_null() || unsafe { (*signer).dwError != 0 || (*signer).csCertChain == 0 } {
        return false;
    }
    let certificate = unsafe { WTHelperGetProvCertFromChain(signer, 0) };
    if certificate.is_null()
        || unsafe { (*certificate).dwError != 0 || (*certificate).pCert.is_null() }
    {
        return false;
    }
    let certificate = unsafe { (*certificate).pCert };
    let parameters = CERT_CHAIN_PARA {
        cbSize: std::mem::size_of::<CERT_CHAIN_PARA>() as u32,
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
    {
        return false;
    }
    let policy = CERT_CHAIN_POLICY_PARA {
        cbSize: std::mem::size_of::<CERT_CHAIN_POLICY_PARA>() as u32,
        ..Default::default()
    };
    let mut status = CERT_CHAIN_POLICY_STATUS {
        cbSize: std::mem::size_of::<CERT_CHAIN_POLICY_STATUS>() as u32,
        ..Default::default()
    };
    let verified = unsafe {
        CertVerifyCertificateChainPolicy(
            CERT_CHAIN_POLICY_MICROSOFT_ROOT,
            chain.0,
            &policy,
            &mut status,
        )
    };
    verified != 0 && status.dwError == 0
}

/// The trust of one process: its own image evidence, and (for WebView2 and FairPlay's own files) its
/// parent chain up to this process, every link checked by pid AND creation time.
pub fn trust_of(
    details: &crate::process_observation::ProcessDetails,
    row: &crate::process_observation::SnapshotProcess,
    rows: &[crate::process_observation::SnapshotProcess],
) -> fp_core::process_trust::Trust {
    use fp_core::process_trust::{TreeNode, resolve};
    let me = std::process::id();
    let ticks = |details: &crate::process_observation::ProcessDetails| {
        details
            .identity
            .legacy_ticks()
            .and_then(|ticks| u64::try_from(ticks).ok())
            .unwrap_or(0)
    };
    let mut nodes = vec![TreeNode {
        pid: row.pid,
        parent_pid: row.parent_pid,
        start_ticks: ticks(details),
        evidence: details.evidence,
    }];
    let mut next = row.parent_pid;
    for _ in 0..16 {
        if next == 0 || nodes.iter().any(|node| node.pid == next) {
            break;
        }
        let Some(parent) = rows.iter().find(|candidate| candidate.pid == next) else {
            break;
        };
        let Ok(parent_details) = crate::process_observation::inspect_process(parent) else {
            break;
        };
        nodes.push(TreeNode {
            pid: parent.pid,
            parent_pid: parent.parent_pid,
            start_ticks: ticks(&parent_details),
            evidence: parent_details.evidence,
        });
        if parent.pid == me {
            break;
        }
        next = parent.parent_pid;
    }
    resolve(&nodes, me)
        .get(&row.pid)
        .copied()
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

    fn system32() -> PathBuf {
        let mut buffer = [0u16; 512];
        let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) };
        assert!(length > 0);
        PathBuf::from(String::from_utf16(&buffer[..length as usize]).unwrap())
    }

    #[test]
    fn real_system_files_are_microsoft_signed_through_catalogs_or_embedded_signatures() {
        for name in [
            "svchost.exe",
            "cmd.exe",
            "conhost.exe",
            "dllhost.exe",
            "ctfmon.exe",
        ] {
            let path = system32().join(name);
            if !path.exists() {
                continue;
            }
            assert!(is_microsoft_signed(&path), "{name}");
            let evidence = evidence_of(&path);
            assert_eq!(evidence.class, ImageClass::System, "{name}");
            assert!(evidence.microsoft_signed, "{name}");
            // the second call comes from the cache and agrees
            assert!(is_microsoft_signed(&path), "{name}");
        }
        let explorer = PathBuf::from(windows_directory().unwrap()).join("explorer.exe");
        if explorer.exists() {
            let evidence = evidence_of(&explorer);
            assert_eq!(evidence.class, ImageClass::System);
            assert!(evidence.microsoft_signed);
        }
    }

    #[test]
    fn a_renamed_non_microsoft_program_is_not_a_system_process_by_name_path_or_copy() {
        let directory = std::env::temp_dir().join(format!("fp-trust-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        // our own (unsigned) test executable, called svchost.exe, in a user-writable folder
        let fake = directory.join("svchost.exe");
        std::fs::copy(std::env::current_exe().unwrap(), &fake).unwrap();
        assert!(!is_microsoft_signed(&fake));
        let evidence = evidence_of(&fake);
        assert_eq!(evidence.class, ImageClass::Other);
        assert!(!evidence.microsoft_signed);
        // an unsigned file even if it could be placed in a system folder is not Microsoft-signed
        // the runner's temp folder may be spelled with 8.3 names: use the long spelling
        let long = std::fs::canonicalize(&directory).unwrap();
        let long = long
            .to_str()
            .unwrap()
            .trim_start_matches(r"\\?\")
            .to_owned();
        let roots = Roots::new(&long, &[], &[], &[]).unwrap();
        let inside = PathBuf::from(&long).join("System32");
        std::fs::create_dir_all(&inside).unwrap();
        let planted = inside.join("svchost.exe");
        std::fs::copy(std::env::current_exe().unwrap(), &planted).unwrap();
        let evidence = evidence_with(&roots, &planted);
        assert_eq!(evidence.class, ImageClass::System);
        assert!(!evidence.microsoft_signed);
        // a genuine Microsoft file copied to a user folder is signed but not in a system folder
        let genuine = system32().join("svchost.exe");
        if genuine.exists() {
            let copy = directory.join("copy-of-svchost.exe");
            std::fs::copy(&genuine, &copy).unwrap();
            assert_eq!(evidence_of(&copy).class, ImageClass::Other);
            assert!(!evidence_of(&copy).microsoft_signed);
        }
        let _ = std::fs::remove_dir_all(&directory);
    }

    /// Started by the test below as a copy called svchost.exe: it only waits.
    #[test]
    fn idle_child_for_the_renamed_svchost_test() {
        if std::env::var_os("FAIRPLAY_TRUST_IDLE_CHILD").is_some() {
            std::thread::sleep(std::time::Duration::from_secs(40));
        }
    }

    struct Killed(std::process::Child);
    impl Drop for Killed {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn decision(
        details: &crate::process_observation::ProcessDetails,
        row: &crate::process_observation::SnapshotProcess,
        rows: &[crate::process_observation::SnapshotProcess],
    ) -> fp_core::process_consent::AppAction {
        fp_core::process_policy::decide(
            &row.executable_name,
            None,
            true,
            &fp_core::process_policy::AllowedApps::default(),
            &[],
            None,
            fp_core::process_trust::Identity {
                trust: trust_of(details, row, rows),
                newcomer: false,
            },
        )
    }

    #[test]
    fn a_renamed_svchost_is_not_kept_but_a_real_system32_svchost_is() {
        use crate::process_observation::{inspect_process, snapshot_processes};
        use fp_core::process_consent::AppAction;
        let directory = std::env::temp_dir().join(format!("fp-svchost-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let fake = directory.join("svchost.exe");
        std::fs::copy(std::env::current_exe().unwrap(), &fake).unwrap();
        let child = Killed(
            std::process::Command::new(&fake)
                .args([
                    "--exact",
                    "process_trust::tests::idle_child_for_the_renamed_svchost_test",
                ])
                .env("FAIRPLAY_TRUST_IDLE_CHILD", "1")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap(),
        );
        let rows = snapshot_processes().unwrap();
        let fake_pid = child.0.id();
        let row = rows.iter().find(|row| row.pid == fake_pid).unwrap();
        assert!(row.executable_name.eq_ignore_ascii_case("svchost.exe"));
        let details = inspect_process(row).unwrap();
        assert_eq!(details.evidence.class, ImageClass::Other);
        // a program called svchost.exe is an app like any other: closed politely, never kept
        assert_eq!(decision(&details, row, &rows), AppAction::Close);

        // the real thing: a running svchost from System32 that this user can inspect
        let mut real = 0;
        for row in rows.iter().filter(|row| {
            row.executable_name.eq_ignore_ascii_case("svchost.exe") && row.pid != fake_pid
        }) {
            let Ok(details) = inspect_process(row) else {
                continue;
            };
            assert_eq!(details.evidence.class, ImageClass::System);
            assert!(
                details.evidence.microsoft_signed,
                "{:?}",
                details.image_path
            );
            assert_eq!(decision(&details, row, &rows), AppAction::Keep);
            real += 1;
        }
        assert!(real > 0, "no inspectable system svchost on this PC");
        drop(child);
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn our_own_process_and_its_children_are_trusted_by_pid_and_creation_time() {
        use crate::process_observation::{inspect_process, snapshot_processes};
        use fp_core::process_trust::Trust;
        let child = Killed(
            std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "process_trust::tests::idle_child_for_the_renamed_svchost_test",
                ])
                .env("FAIRPLAY_TRUST_IDLE_CHILD", "1")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap(),
        );
        let rows = snapshot_processes().unwrap();
        let me = rows
            .iter()
            .find(|row| row.pid == std::process::id())
            .unwrap();
        let mine = inspect_process(me).unwrap();
        assert_eq!(trust_of(&mine, me, &rows), Trust::FairPlay);
        let row = rows.iter().find(|row| row.pid == child.0.id()).unwrap();
        let details = inspect_process(row).unwrap();
        // the child runs our exact file started by us
        assert_eq!(trust_of(&details, row, &rows), Trust::FairPlay);
        // the same row claiming a parent that started later (a reused pid) earns nothing
        let mut forged = row.clone();
        forged.parent_pid = rows
            .iter()
            .find(|candidate| {
                candidate.pid != me.pid && candidate.pid != row.pid && candidate.pid > 4
            })
            .map_or(0, |candidate| candidate.pid);
        let mut others = rows.clone();
        others.retain(|candidate| candidate.pid != me.pid);
        assert_ne!(trust_of(&details, &forged, &others), Trust::FairPlay);
    }

    #[test]
    fn unreadable_or_odd_paths_are_never_evidence() {
        for path in [
            PathBuf::from(r"C:\definitely\not\here\svchost.exe"),
            PathBuf::from(r"\\?\C:\Windows\System32\svchost.exe"),
            PathBuf::from("svchost.exe"),
        ] {
            let evidence = evidence_of(&path);
            assert!(!evidence.microsoft_signed, "{}", path.display());
            assert_eq!(evidence.class, ImageClass::Other, "{}", path.display());
        }
    }

    #[test]
    fn the_roots_know_the_real_windows_directory_and_our_own_file() {
        let roots = roots().expect("roots");
        let me = std::env::current_exe().unwrap();
        assert_eq!(
            roots.classify(me.to_str().unwrap()),
            ImageClass::FairPlayInstall
        );
        assert_eq!(
            roots.classify(system32().join("svchost.exe").to_str().unwrap()),
            ImageClass::System
        );
    }
}
