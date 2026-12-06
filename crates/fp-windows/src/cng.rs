use fp_core::crypto::{CryptoError, device::DeviceKey};
use p256::{PublicKey, ecdsa::Signature, pkcs8::EncodePublicKey};
use rand_core::{OsRng, RngCore};
use sha2::{Digest, Sha256};
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::marker::PhantomData;
use std::path::Path;
use std::ptr::null;
use std::rc::Rc;
use windows_sys::Win32::Security::Cryptography::*;

const RECORD_NAME: &str = "device-key-name";
const KEY_PREFIX: &str = "FairPlay.DeviceKey.";

#[derive(Debug)]
pub enum KeyError {
    Windows(i32),
    Io(io::Error),
    InvalidRecord,
    InvalidPublicKey,
    InvalidSignature,
    Randomness,
}

impl fmt::Display for KeyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Windows(code) => write!(formatter, "Windows key operation failed: 0x{code:08X}"),
            Self::Io(error) => write!(formatter, "device key record I/O failed: {error}"),
            Self::InvalidRecord => formatter.write_str("device key record is damaged"),
            Self::InvalidPublicKey => formatter.write_str("device key is not ECDSA P-256"),
            Self::InvalidSignature => {
                formatter.write_str("device key produced an invalid signature")
            }
            Self::Randomness => formatter.write_str("secure randomness unavailable"),
        }
    }
}

impl std::error::Error for KeyError {}

impl From<io::Error> for KeyError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Platform,
    Software,
}

impl Provider {
    fn name(self) -> &'static str {
        match self {
            Self::Platform => "Microsoft Platform Crypto Provider",
            Self::Software => "Microsoft Software Key Storage Provider",
        }
    }

    fn parse(name: &str) -> Result<Self, KeyError> {
        match name {
            "Microsoft Platform Crypto Provider" => Ok(Self::Platform),
            "Microsoft Software Key Storage Provider" => Ok(Self::Software),
            _ => Err(KeyError::InvalidRecord),
        }
    }

    fn open(self) -> Result<Handle, KeyError> {
        let mut handle = Handle::empty();
        let name = wide(self.name());
        status(unsafe { NCryptOpenStorageProvider(&mut handle.raw, name.as_ptr(), 0) })?;
        Ok(handle)
    }
}

struct Handle {
    raw: NCRYPT_HANDLE,
    delete_on_drop: bool,
    thread_bound: PhantomData<Rc<()>>,
}

impl Handle {
    fn empty() -> Self {
        Self {
            raw: 0,
            delete_on_drop: false,
            thread_bound: PhantomData,
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        if self.raw != 0 {
            unsafe {
                if !self.delete_on_drop || NCryptDeleteKey(self.raw, 0) != 0 {
                    NCryptFreeObject(self.raw);
                }
            }
        }
    }
}

pub struct CngDeviceKey {
    handle: Handle,
    public_der: Vec<u8>,
}

impl CngDeviceKey {
    pub(crate) fn open_native(name: &str) -> Result<Self, KeyError> {
        let provider = Provider::Software.open()?;
        let mut handle = Handle::empty();
        let name_wide = wide(name);
        let result = unsafe {
            NCryptOpenKey(
                provider.raw,
                &mut handle.raw,
                name_wide.as_ptr(),
                0,
                NCRYPT_SILENT_FLAG,
            )
        };
        if result == windows_sys::Win32::Foundation::NTE_BAD_KEYSET {
            match Self::create(name, Provider::Software) {
                Ok(mut key) => {
                    key.handle.delete_on_drop = false;
                    return Ok(key);
                }
                Err(KeyError::Windows(code))
                    if code == windows_sys::Win32::Foundation::NTE_EXISTS =>
                {
                    status(unsafe {
                        NCryptOpenKey(
                            provider.raw,
                            &mut handle.raw,
                            name_wide.as_ptr(),
                            0,
                            NCRYPT_SILENT_FLAG,
                        )
                    })?;
                }
                Err(error) => return Err(error),
            }
        } else {
            status(result)?;
        }
        let key = Self::from_handle(handle)?;
        for (property, expected) in [
            (NCRYPT_EXPORT_POLICY_PROPERTY, 0),
            (NCRYPT_KEY_USAGE_PROPERTY, NCRYPT_ALLOW_SIGNING_FLAG),
        ] {
            let mut bytes = [0u8; 4];
            let mut written = 0;
            status(unsafe {
                NCryptGetProperty(
                    key.handle.raw,
                    property,
                    bytes.as_mut_ptr(),
                    4,
                    &mut written,
                    NCRYPT_SILENT_FLAG,
                )
            })?;
            if written != 4 || u32::from_le_bytes(bytes) != expected {
                return Err(KeyError::InvalidRecord);
            }
        }
        Ok(key)
    }

    #[cfg(test)]
    pub(crate) fn delete_native_for_test(&mut self) {
        self.handle.delete_on_drop = true;
    }

    #[cfg(test)]
    pub(crate) fn software_for_test(folder: &Path) -> Result<Self, KeyError> {
        Self::load_or_create_with_providers(folder, &[Provider::Software])
    }

    #[cfg(test)]
    pub(crate) fn delete_for_test(folder: &Path) {
        if let Ok(mut key) = Self::load(folder) {
            key.handle.delete_on_drop = true;
        }
    }

    pub fn load_or_create(folder: &Path) -> Result<Self, KeyError> {
        Self::load_or_create_with_providers(folder, &[Provider::Platform, Provider::Software])
    }

    fn load_or_create_with_providers(
        folder: &Path,
        providers: &[Provider],
    ) -> Result<Self, KeyError> {
        match Self::load(folder) {
            Err(KeyError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {}
            result => return result,
        }
        fs::create_dir_all(folder)?;
        let name = random_name()?;
        let mut last = KeyError::InvalidRecord;
        for provider in providers {
            match Self::create(&name, *provider) {
                Ok(mut key) => match write_record(folder, &name, *provider) {
                    Ok(()) => {
                        key.handle.delete_on_drop = false;
                        return Ok(key);
                    }
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                        return Self::load(folder);
                    }
                    Err(error) => return Err(KeyError::Io(error)),
                },
                Err(error) => last = error,
            }
        }
        Err(last)
    }

    pub fn load(folder: &Path) -> Result<Self, KeyError> {
        let file = fs::File::open(folder.join(RECORD_NAME))?;
        let mut record = String::new();
        file.take(1025).read_to_string(&mut record)?;
        if record.len() > 1024 {
            return Err(KeyError::InvalidRecord);
        }
        let mut lines = record.trim_start_matches('\u{feff}').lines();
        let name = lines.next().ok_or(KeyError::InvalidRecord)?;
        let provider = Provider::parse(lines.next().ok_or(KeyError::InvalidRecord)?)?;
        if lines.next().is_some() || !valid_name(name) {
            return Err(KeyError::InvalidRecord);
        }
        let provider = provider.open()?;
        let mut handle = Handle::empty();
        let name = wide(name);
        status(unsafe { NCryptOpenKey(provider.raw, &mut handle.raw, name.as_ptr(), 0, 0) })?;
        Self::from_handle(handle)
    }

    fn create(name: &str, provider: Provider) -> Result<Self, KeyError> {
        let provider = provider.open()?;
        let mut handle = Handle::empty();
        let name = wide(name);
        status(unsafe {
            NCryptCreatePersistedKey(
                provider.raw,
                &mut handle.raw,
                NCRYPT_ECDSA_P256_ALGORITHM,
                name.as_ptr(),
                0,
                0,
            )
        })?;
        handle.delete_on_drop = true;
        set_u32(handle.raw, NCRYPT_EXPORT_POLICY_PROPERTY, 0)?;
        set_u32(
            handle.raw,
            NCRYPT_KEY_USAGE_PROPERTY,
            NCRYPT_ALLOW_SIGNING_FLAG,
        )?;
        status(unsafe { NCryptFinalizeKey(handle.raw, 0) })?;
        let key = Self::from_handle(handle)?;
        let public = p256::ecdsa::VerifyingKey::from_sec1_bytes(&key.export_point()?)
            .map_err(|_| KeyError::InvalidPublicKey)?;
        use p256::ecdsa::signature::Verifier;
        let signature = key.sign_data(b"FairPlay device key readiness")?;
        let signature = Signature::from_der(&signature).map_err(|_| KeyError::InvalidSignature)?;
        public
            .verify(b"FairPlay device key readiness", &signature)
            .map_err(|_| KeyError::InvalidSignature)?;
        Ok(key)
    }

    fn from_handle(handle: Handle) -> Result<Self, KeyError> {
        let mut key = Self {
            handle,
            public_der: Vec::new(),
        };
        let point = key.export_point()?;
        let public = PublicKey::from_sec1_bytes(&point).map_err(|_| KeyError::InvalidPublicKey)?;
        key.public_der = public
            .to_public_key_der()
            .map_err(|_| KeyError::InvalidPublicKey)?
            .as_bytes()
            .to_vec();
        Ok(key)
    }

    fn export_point(&self) -> Result<Vec<u8>, KeyError> {
        let mut blob = [0u8; 72];
        let mut written = 0;
        status(unsafe {
            NCryptExportKey(
                self.handle.raw,
                0,
                BCRYPT_ECCPUBLIC_BLOB,
                null(),
                blob.as_mut_ptr(),
                blob.len() as u32,
                &mut written,
                0,
            )
        })?;
        if written != 72
            || u32::from_le_bytes(
                blob[..4]
                    .try_into()
                    .map_err(|_| KeyError::InvalidPublicKey)?,
            ) != BCRYPT_ECDSA_PUBLIC_P256_MAGIC
            || u32::from_le_bytes(
                blob[4..8]
                    .try_into()
                    .map_err(|_| KeyError::InvalidPublicKey)?,
            ) != 32
        {
            return Err(KeyError::InvalidPublicKey);
        }
        let mut point = Vec::with_capacity(65);
        point.push(4);
        point.extend_from_slice(&blob[8..]);
        Ok(point)
    }

    pub fn sign_data(&self, data: &[u8]) -> Result<Vec<u8>, KeyError> {
        let hash = Sha256::digest(data);
        let mut signature = [0u8; 64];
        let mut written = 0;
        status(unsafe {
            NCryptSignHash(
                self.handle.raw,
                null(),
                hash.as_ptr(),
                hash.len() as u32,
                signature.as_mut_ptr(),
                signature.len() as u32,
                &mut written,
                0,
            )
        })?;
        if written != 64 {
            return Err(KeyError::InvalidSignature);
        }
        Ok(Signature::from_slice(&signature)
            .map_err(|_| KeyError::InvalidSignature)?
            .to_der()
            .as_bytes()
            .to_vec())
    }

    pub fn derived_device_id(&self) -> Result<String, CryptoError> {
        fp_core::crypto::device::derive_id(&self.public_der)
    }
}

impl DeviceKey for CngDeviceKey {
    fn public_key_der(&self) -> Result<Vec<u8>, CryptoError> {
        Ok(self.public_der.clone())
    }

    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, CryptoError> {
        self.sign_data(message)
            .map_err(|_| CryptoError::InvalidSignature)
    }
}

fn status(code: i32) -> Result<(), KeyError> {
    if code == 0 {
        Ok(())
    } else {
        Err(KeyError::Windows(code))
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}

fn valid_name(name: &str) -> bool {
    name.strip_prefix(KEY_PREFIX)
        .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn random_name() -> Result<String, KeyError> {
    let mut random = [0u8; 16];
    OsRng
        .try_fill_bytes(&mut random)
        .map_err(|_| KeyError::Randomness)?;
    let mut name = String::from(KEY_PREFIX);
    for byte in random {
        use fmt::Write;
        write!(name, "{byte:02x}").expect("writing a String cannot fail");
    }
    Ok(name)
}

fn set_u32(handle: NCRYPT_HANDLE, property: *const u16, value: u32) -> Result<(), KeyError> {
    let value = value.to_le_bytes();
    status(unsafe { NCryptSetProperty(handle, property, value.as_ptr(), value.len() as u32, 0) })
}

fn write_record(folder: &Path, name: &str, provider: Provider) -> io::Result<()> {
    let temporary = folder.join(format!(".{name}.tmp"));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let result = (|| {
        write!(file, "{name}\n{}\n", provider.name())?;
        file.sync_all()?;
        drop(file);
        fs::hard_link(&temporary, folder.join(RECORD_NAME))
    })();
    let _ = fs::remove_file(temporary);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        folder: std::path::PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            Self {
                folder: std::env::temp_dir().join(random_name().unwrap()),
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            if let Ok(mut key) = CngDeviceKey::load(&self.folder) {
                key.handle.delete_on_drop = true;
            }
            let _ = fs::remove_dir_all(&self.folder);
        }
    }

    #[test]
    fn software_key_persists_signs_server_format_and_refuses_private_export() {
        let fixture = Fixture::new();
        let key =
            CngDeviceKey::load_or_create_with_providers(&fixture.folder, &[Provider::Software])
                .unwrap();
        let first = key.public_key_der().unwrap();
        assert_eq!(key.derived_device_id().unwrap().len(), 40);
        let proof = fp_core::crypto::device::prove(&key, "attempt|a1|device1|123").unwrap();
        assert!(fp_core::crypto::device::verify(
            &proof,
            "attempt|a1|device1|123"
        ));
        assert!(!fp_core::crypto::device::verify(
            &proof,
            "attempt|a2|device1|123"
        ));
        let mut bytes = 0;
        let mut private_blob = [0u8; 104];
        let result = unsafe {
            NCryptExportKey(
                key.handle.raw,
                0,
                BCRYPT_ECCPRIVATE_BLOB,
                null(),
                private_blob.as_mut_ptr(),
                private_blob.len() as u32,
                &mut bytes,
                0,
            )
        };
        assert_ne!(result, 0);
        drop(key);
        let reopened = CngDeviceKey::load_or_create(&fixture.folder).unwrap();
        assert_eq!(reopened.public_key_der().unwrap(), first);
    }

    #[test]
    fn damaged_record_does_not_silently_generate_a_new_identity() {
        let fixture = Fixture::new();
        fs::create_dir_all(&fixture.folder).unwrap();
        for bad in [
            "bad",
            "bad\nMicrosoft Software Key Storage Provider\n",
            "FairPlay.DeviceKey.00000000000000000000000000000000\nUntrusted Provider\n",
        ] {
            fs::write(fixture.folder.join(RECORD_NAME), bad).unwrap();
            assert!(matches!(
                CngDeviceKey::load_or_create(&fixture.folder),
                Err(KeyError::InvalidRecord)
            ));
            assert_eq!(
                fs::read_to_string(fixture.folder.join(RECORD_NAME)).unwrap(),
                bad
            );
        }
    }

    #[test]
    fn missing_persisted_key_does_not_replace_the_record() {
        let fixture = Fixture::new();
        fs::create_dir_all(&fixture.folder).unwrap();
        write_record(&fixture.folder, &random_name().unwrap(), Provider::Software).unwrap();
        let original = fs::read(fixture.folder.join(RECORD_NAME)).unwrap();
        assert!(matches!(
            CngDeviceKey::load_or_create(&fixture.folder),
            Err(KeyError::Windows(_))
        ));
        assert_eq!(
            fs::read(fixture.folder.join(RECORD_NAME)).unwrap(),
            original
        );
    }

    #[test]
    fn publishing_a_record_never_overwrites_an_existing_identity() {
        let fixture = Fixture::new();
        fs::create_dir_all(&fixture.folder).unwrap();
        write_record(&fixture.folder, &random_name().unwrap(), Provider::Software).unwrap();
        let original = fs::read(fixture.folder.join(RECORD_NAME)).unwrap();
        assert_eq!(
            write_record(&fixture.folder, &random_name().unwrap(), Provider::Software)
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(
            fs::read(fixture.folder.join(RECORD_NAME)).unwrap(),
            original
        );
    }

    #[test]
    fn csharp_bom_and_crlf_record_reopens_the_same_signing_identity() {
        let fixture = Fixture::new();
        let key =
            CngDeviceKey::load_or_create_with_providers(&fixture.folder, &[Provider::Software])
                .unwrap();
        let original_public = key.public_key_der().unwrap();
        drop(key);
        let record_path = fixture.folder.join(RECORD_NAME);
        let original = fs::read_to_string(&record_path).unwrap();
        let csharp_record = format!("\u{feff}{}", original.replace('\n', "\r\n"));
        fs::write(&record_path, csharp_record.as_bytes()).unwrap();
        let reopened = CngDeviceKey::load_or_create(&fixture.folder).unwrap();
        assert_eq!(reopened.public_key_der().unwrap(), original_public);
        let proof = fp_core::crypto::device::prove(&reopened, "start|nonce123|device123").unwrap();
        assert!(fp_core::crypto::device::verify(
            &proof,
            "start|nonce123|device123"
        ));
        assert_eq!(fs::read(&record_path).unwrap(), csharp_record.as_bytes());
    }

    #[test]
    fn malformed_key_records_remain_unchanged_and_never_generate_identity() {
        let fixture = Fixture::new();
        fs::create_dir_all(&fixture.folder).unwrap();
        let name = random_name().unwrap();
        let valid_shape = format!("{name}\n{}\n", Provider::Software.name());
        let records = [
            Vec::new(),
            vec![0xff, 0xfe, 0x00, 0x61],
            vec![b'a'; 1025],
            format!("{name}\0\n{}\n", Provider::Software.name()).into_bytes(),
            format!("{}extra\n", valid_shape).into_bytes(),
            format!("{name}\n{}\0\n", Provider::Software.name()).into_bytes(),
            format!("{name}\nMicrosoft Smart Card Key Storage Provider\n").into_bytes(),
            format!(
                "FairPlay.DeviceKey.{}\n{}\n",
                "g".repeat(32),
                Provider::Software.name()
            )
            .into_bytes(),
        ];
        for record in records {
            fs::write(fixture.folder.join(RECORD_NAME), &record).unwrap();
            assert!(CngDeviceKey::load_or_create(&fixture.folder).is_err());
            assert_eq!(fs::read(fixture.folder.join(RECORD_NAME)).unwrap(), record);
            assert_eq!(fs::read_dir(&fixture.folder).unwrap().count(), 1);
        }
    }

    #[test]
    fn concurrent_record_publication_has_one_complete_winner() {
        use std::sync::{Arc, Barrier};

        let fixture = Fixture::new();
        fs::create_dir_all(&fixture.folder).unwrap();
        let barrier = Arc::new(Barrier::new(8));
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let barrier = Arc::clone(&barrier);
                let folder = fixture.folder.clone();
                std::thread::spawn(move || {
                    let name = random_name().unwrap();
                    barrier.wait();
                    (
                        name.clone(),
                        write_record(&folder, &name, Provider::Software),
                    )
                })
            })
            .collect();
        let mut winners = Vec::new();
        for thread in threads {
            let (name, result) = thread.join().unwrap();
            match result {
                Ok(()) => winners.push(name),
                Err(error) => assert_eq!(error.kind(), io::ErrorKind::AlreadyExists),
            }
        }
        assert_eq!(winners.len(), 1);
        let wanted = format!("{}\n{}\n", winners[0], Provider::Software.name());
        assert_eq!(
            fs::read_to_string(fixture.folder.join(RECORD_NAME)).unwrap(),
            wanted
        );
        assert_eq!(fs::read_dir(&fixture.folder).unwrap().count(), 1);
    }

    #[test]
    fn concurrent_initialization_reuses_the_published_key() {
        use std::sync::{Arc, Barrier};

        let fixture = Fixture::new();
        let barrier = Arc::new(Barrier::new(4));
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let barrier = Arc::clone(&barrier);
                let folder = fixture.folder.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    let key =
                        CngDeviceKey::load_or_create_with_providers(&folder, &[Provider::Software])
                            .unwrap();
                    let proof =
                        fp_core::crypto::device::prove(&key, "start|nonce123|device123").unwrap();
                    assert!(fp_core::crypto::device::verify(
                        &proof,
                        "start|nonce123|device123"
                    ));
                    key.public_key_der().unwrap()
                })
            })
            .collect();
        let public_keys: Vec<_> = threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect();
        assert!(public_keys.iter().all(|key| key == &public_keys[0]));
        assert_eq!(fs::read_dir(&fixture.folder).unwrap().count(), 1);
    }
}
