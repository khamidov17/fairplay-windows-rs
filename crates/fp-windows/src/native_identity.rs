use crate::cng::{CngDeviceKey, KeyError};
use crate::tls::{CertificateError, verify_native_certificate};
use fp_core::crypto::device::DeviceKey;
use fp_core::native_profile::{self, Candidate, NativeProfile, ProfileError};
use schannel::RawPointer;
use schannel::cert_context::{CertContext, HashAlgorithm};
use schannel::cert_store::{CertAdd, CertStore, CertStoreBuilder};
use sha2::{Digest, Sha256};
use std::io;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{FILETIME, GetLastError};
use windows_sys::Win32::Security::Cryptography::*;

#[derive(Debug)]
pub enum IdentityError {
    Io(io::Error),
    Key(KeyError),
    Profile(ProfileError),
    Certificate(CertificateError),
    InvalidCertificate,
    StoreLimit,
}
impl std::fmt::Display for IdentityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "Native identity storage failed: {e}"),
            Self::Key(e) => write!(f, "{e}"),
            Self::Profile(e) => write!(f, "{e}"),
            Self::Certificate(e) => write!(f, "{e}"),
            Self::InvalidCertificate => f.write_str("Native identity certificate is invalid"),
            Self::StoreLimit => f.write_str("Native identity store exceeds its limit"),
        }
    }
}
impl std::error::Error for IdentityError {}
impl From<io::Error> for IdentityError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<KeyError> for IdentityError {
    fn from(e: KeyError) -> Self {
        Self::Key(e)
    }
}
impl From<ProfileError> for IdentityError {
    fn from(e: ProfileError) -> Self {
        Self::Profile(e)
    }
}
impl From<CertificateError> for IdentityError {
    fn from(e: CertificateError) -> Self {
        Self::Certificate(e)
    }
}

pub fn device_fingerprint(der: &[u8]) -> Result<String, IdentityError> {
    if der.is_empty() || der.len() > 8192 {
        return Err(IdentityError::InvalidCertificate);
    }
    Ok(hex_digest(
        &CertContext::new(der)?.subject_public_key_info_der()?,
    ))
}

#[derive(Clone)]
pub struct NativeIdentity {
    certificate: CertContext,
    thumbprint: String,
    fingerprint: String,
    expires: i64,
}
impl NativeIdentity {
    pub fn load(profile: &NativeProfile) -> Result<Option<Self>, IdentityError> {
        let store = CertStoreBuilder::new()
            .read_only()
            .open_current_user("MY")?;
        Self::load_store(profile, &store)
    }
    fn load_store(
        profile: &NativeProfile,
        store: &CertStore,
    ) -> Result<Option<Self>, IdentityError> {
        let all = certificates(store)?;
        let candidates: Vec<_> = all
            .iter()
            .map(|cert| describe(cert, profile))
            .collect::<Result<_, _>>()?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| IdentityError::InvalidCertificate)?
            .as_secs() as i64;
        let Some(chosen) = native_profile::select(&candidates, now) else {
            return Ok(None);
        };
        let index = candidates
            .iter()
            .position(|c| c.thumbprint == chosen.thumbprint)
            .ok_or(IdentityError::InvalidCertificate)?;
        Ok(Some(Self::from_certificate(all[index].clone())?))
    }
    fn from_certificate(certificate: CertContext) -> Result<Self, IdentityError> {
        let raw = raw(&certificate);
        let info = unsafe { (*raw).pCertInfo.as_ref() }.ok_or(IdentityError::InvalidCertificate)?;
        Ok(Self {
            thumbprint: thumbprint(&certificate)?,
            fingerprint: hex_digest(&certificate.subject_public_key_info_der()?),
            expires: unix_time(info.NotAfter)?,
            certificate,
        })
    }
    pub fn der(&self) -> &[u8] {
        self.certificate.to_der()
    }
    pub fn thumbprint(&self) -> &str {
        &self.thumbprint
    }
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }
    pub fn expires_utc_seconds(&self) -> i64 {
        self.expires
    }
    pub fn schannel_certificate(&self) -> Result<CertContext, IdentityError> {
        Ok(self.certificate.clone())
    }
}

pub struct NativeEnrollment {
    key: CngDeviceKey,
    name: String,
    csr: Vec<u8>,
    spki: Vec<u8>,
}
impl NativeEnrollment {
    pub fn open() -> Result<Self, IdentityError> {
        Self::open_named(native_profile::KEY_NAME)
    }
    fn open_named(name: &str) -> Result<Self, IdentityError> {
        let key = CngDeviceKey::open_native(name)?;
        let spki = key
            .public_key_der()
            .map_err(|_| IdentityError::InvalidCertificate)?;
        let info = native_profile::csr_request_info(&spki)?;
        let csr = native_profile::signed_csr(&info, &key.sign_data(&info)?)?;
        Ok(Self {
            key,
            name: name.into(),
            csr,
            spki,
        })
    }
    pub fn csr_der(&self) -> &[u8] {
        &self.csr
    }
    pub fn install(
        &self,
        profile: &NativeProfile,
        der: &[u8],
    ) -> Result<NativeIdentity, IdentityError> {
        let mut store = CertStore::open_current_user("MY")?;
        self.install_store(profile, der, &mut store)
    }
    fn install_store(
        &self,
        profile: &NativeProfile,
        der: &[u8],
        store: &mut CertStore,
    ) -> Result<NativeIdentity, IdentityError> {
        verify_native_certificate(profile, der, false)?;
        let cert = CertContext::new(der)?;
        if cert.subject_public_key_info_der()? != self.spki {
            return Err(IdentityError::InvalidCertificate);
        }
        let info =
            unsafe { (*raw(&cert)).pCertInfo.as_ref() }.ok_or(IdentityError::InvalidCertificate)?;
        let subject = name_string(&info.Subject)?;
        let issuer = name_string(&info.Issuer)?;
        if !native_profile::is_own(native_profile::FRIENDLY_NAME, &subject, &issuer) {
            return Err(IdentityError::InvalidCertificate);
        }
        let mut key_name: Vec<u16> = self.name.encode_utf16().chain(Some(0)).collect();
        let mut provider: Vec<u16> = native_profile::KEY_PROVIDER
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let key_info = CRYPT_KEY_PROV_INFO {
            pwszContainerName: key_name.as_mut_ptr(),
            pwszProvName: provider.as_mut_ptr(),
            dwProvType: 0,
            dwFlags: 0,
            cProvParam: 0,
            rgProvParam: null_mut(),
            dwKeySpec: CERT_NCRYPT_KEY_SPEC,
        };
        if unsafe {
            CertSetCertificateContextProperty(
                raw(&cert),
                CERT_KEY_PROV_INFO_PROP_ID,
                0,
                (&key_info as *const CRYPT_KEY_PROV_INFO).cast(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error().into());
        }
        if !has_private_key(&cert) {
            return Err(IdentityError::InvalidCertificate);
        }
        cert.set_friendly_name(native_profile::FRIENDLY_NAME)?;
        let installed = store.add_cert(&cert, CertAdd::ReplaceExisting)?;
        let identity = NativeIdentity::from_certificate(installed)?;
        let present = certificates(store)?;
        for old in present {
            if thumbprint(&old)?.eq_ignore_ascii_case(identity.thumbprint()) {
                continue;
            }
            let metadata = describe(&old, profile)?;
            if metadata.is_own() {
                old.delete()?;
            }
        }
        Ok(identity)
    }
    pub fn public_key_der(&self) -> &[u8] {
        &self.spki
    }
    pub fn prove_key(&self, message: &[u8]) -> Result<Vec<u8>, IdentityError> {
        Ok(self.key.sign_data(message)?)
    }
}

fn certificates(store: &CertStore) -> Result<Vec<CertContext>, IdentityError> {
    let mut result = Vec::new();
    let mut previous = null();
    loop {
        let next = unsafe { CertEnumCertificatesInStore(store.as_ptr().cast(), previous) };
        if next.is_null() {
            if unsafe { GetLastError() } != windows_sys::Win32::Foundation::CRYPT_E_NOT_FOUND as u32
            {
                return Err(io::Error::last_os_error().into());
            }
            break;
        }
        previous = next;
        if result.len() >= 4096 {
            unsafe {
                CertFreeCertificateContext(next);
            }
            return Err(IdentityError::StoreLimit);
        }
        let duplicate = unsafe { CertDuplicateCertificateContext(next) };
        if duplicate.is_null() {
            unsafe {
                CertFreeCertificateContext(next);
            }
            return Err(io::Error::last_os_error().into());
        }
        result.push(unsafe { CertContext::from_ptr(duplicate.cast()) });
    }
    Ok(result)
}
fn describe(cert: &CertContext, profile: &NativeProfile) -> Result<Candidate, IdentityError> {
    let info =
        unsafe { (*raw(cert)).pCertInfo.as_ref() }.ok_or(IdentityError::InvalidCertificate)?;
    let friendly_name = cert.friendly_name().unwrap_or_default();
    let subject = name_string(&info.Subject)?;
    let issuer = name_string(&info.Issuer)?;
    let own = native_profile::is_own(&friendly_name, &subject, &issuer);
    Ok(Candidate {
        thumbprint: thumbprint(cert)?,
        not_before: unix_time(info.NotBefore)?,
        not_after: unix_time(info.NotAfter)?,
        friendly_name,
        subject,
        issuer,
        has_private_key: own && has_private_key(cert),
        valid_for_profile: own && verify_native_certificate(profile, cert.to_der(), false).is_ok(),
    })
}
fn raw(cert: &CertContext) -> *const CERT_CONTEXT {
    unsafe { cert.as_ptr().cast() }
}
fn has_private_key(cert: &CertContext) -> bool {
    let mut handle = 0;
    let mut spec = 0;
    let mut free = 0;
    let ok = unsafe {
        CryptAcquireCertificatePrivateKey(
            raw(cert),
            CRYPT_ACQUIRE_ONLY_NCRYPT_KEY_FLAG
                | CRYPT_ACQUIRE_COMPARE_KEY_FLAG
                | CRYPT_ACQUIRE_SILENT_FLAG,
            null(),
            &mut handle,
            &mut spec,
            &mut free,
        )
    };
    if ok == 0 {
        return false;
    }
    if free != 0 {
        unsafe {
            NCryptFreeObject(handle);
        }
    }
    spec == CERT_NCRYPT_KEY_SPEC
}
fn thumbprint(cert: &CertContext) -> Result<String, IdentityError> {
    Ok(cert
        .fingerprint(HashAlgorithm::sha1())?
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect())
}
fn hex_digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn unix_time(time: FILETIME) -> Result<i64, IdentityError> {
    let ticks = (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
    i64::try_from(ticks / 10_000_000)
        .ok()
        .and_then(|value| value.checked_sub(11_644_473_600))
        .ok_or(IdentityError::InvalidCertificate)
}
fn name_string(blob: &CRYPT_INTEGER_BLOB) -> Result<String, IdentityError> {
    let flags = CERT_X500_NAME_STR | CERT_NAME_STR_REVERSE_FLAG;
    let len = unsafe { CertNameToStrW(X509_ASN_ENCODING, blob, flags, null_mut(), 0) };
    if len == 0 || len > 4096 {
        return Err(IdentityError::InvalidCertificate);
    }
    let mut buf = vec![0u16; len as usize];
    if unsafe { CertNameToStrW(X509_ASN_ENCODING, blob, flags, buf.as_mut_ptr(), len) } != len
        || buf[len as usize - 1] != 0
    {
        return Err(IdentityError::InvalidCertificate);
    }
    String::from_utf16(&buf[..len as usize - 1]).map_err(|_| IdentityError::InvalidCertificate)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_key_reopens_same_nonexportable_identity_and_csr_signs_it() {
        use p256::{
            ecdsa::{Signature, VerifyingKey, signature::Verifier},
            pkcs8::DecodePublicKey,
        };
        let name = format!(
            "FairPlay.Native.Test.{}.{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let mut first = NativeEnrollment::open_named(&name).unwrap();
        first.key.delete_native_for_test();
        let second = NativeEnrollment::open_named(&name).unwrap();
        assert_eq!(first.public_key_der(), second.public_key_der());
        let verifier = VerifyingKey::from_public_key_der(first.public_key_der()).unwrap();
        let signature = Signature::from_der(&first.prove_key(b"native probe").unwrap()).unwrap();
        assert!(verifier.verify(b"native probe", &signature).is_ok());
        assert!(
            first
                .csr_der()
                .windows(first.public_key_der().len())
                .any(|window| window == first.public_key_der())
        );
        drop(second);
        first.key.delete_native_for_test();
    }
    #[test]
    fn native_profile_rejects_server_fixture_and_wrong_ca_without_mutating_store() {
        let profile = NativeProfile::bundled().unwrap();
        assert!(
            verify_native_certificate(
                &profile,
                include_bytes!("../tests/fixtures/tls/leaf.der"),
                false
            )
            .is_err()
        );
        assert!(verify_native_certificate(&profile, profile.authority_der(), false).is_err());
        assert!(verify_native_certificate(&profile, b"invalid", true).is_err());
        fn send_sync<T: Send + Sync>() {}
        send_sync::<NativeIdentity>();
    }
    fn test_profile() -> NativeProfile {
        NativeProfile::parse(include_bytes!("../tests/fixtures/native/profile.json")).unwrap()
    }

    fn issue(spki: &[u8], serial: u8) -> Vec<u8> {
        use p256::ecdsa::{SigningKey, signature::Signer};
        fn der(tag: u8, value: &[u8]) -> Vec<u8> {
            let mut out = vec![tag];
            match value.len() {
                n if n < 128 => out.push(n as u8),
                n if n <= 255 => out.extend([0x81, n as u8]),
                n => out.extend([0x82, (n >> 8) as u8, n as u8]),
            }
            out.extend(value);
            out
        }
        let placeholder = include_bytes!("../tests/fixtures/native/placeholder-spki.der");
        let mut tbs = include_bytes!("../tests/fixtures/native/client-tbs.der").to_vec();
        assert_eq!(spki.len(), placeholder.len());
        let matches: Vec<_> = tbs
            .windows(placeholder.len())
            .enumerate()
            .filter_map(|(i, w)| (w == placeholder).then_some(i))
            .collect();
        assert_eq!(matches.len(), 1);
        tbs[matches[0]..matches[0] + spki.len()].copy_from_slice(spki);
        assert_eq!(&tbs[9..12], &[2, 1, 1]);
        tbs[11] = serial;
        let key = SigningKey::from_slice(&[11; 32]).unwrap();
        let signature: p256::ecdsa::Signature = key.sign(&tbs);
        let algo = [
            0x30, 0x0a, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02,
        ];
        der(
            0x30,
            &[
                &tbs[..],
                &algo,
                &der(3, &[&[0][..], signature.to_der().as_bytes()].concat()),
            ]
            .concat(),
        )
    }

    #[test]
    fn native_enrollment_binds_same_key_renews_and_prunes_only_own_memory_store_certificates() {
        use schannel::cert_store::Memory;
        let name = format!(
            "FairPlay.Native.Test.Renew.{}.{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let mut enrollment = NativeEnrollment::open_named(&name).unwrap();
        enrollment.key.delete_native_for_test();
        let profile = test_profile();
        let mut store = Memory::new().unwrap().into_store();
        let unrelated =
            CertContext::new(include_bytes!("../tests/fixtures/native/server.der")).unwrap();
        unrelated.set_friendly_name("University identity").unwrap();
        let unrelated_thumb =
            thumbprint(&store.add_cert(&unrelated, CertAdd::New).unwrap()).unwrap();
        let first = enrollment
            .install_store(&profile, &issue(enrollment.public_key_der(), 2), &mut store)
            .unwrap();
        assert!(has_private_key(&first.schannel_certificate().unwrap()));
        assert_eq!(first.fingerprint(), hex_digest(enrollment.public_key_der()));
        assert_eq!(
            NativeIdentity::load_store(&profile, &store)
                .unwrap()
                .unwrap()
                .thumbprint(),
            first.thumbprint()
        );
        let second = enrollment
            .install_store(&profile, &issue(enrollment.public_key_der(), 3), &mut store)
            .unwrap();
        assert_ne!(first.thumbprint(), second.thumbprint());
        assert_eq!(first.fingerprint(), second.fingerprint());
        assert!(has_private_key(&first.schannel_certificate().unwrap()));
        let remaining = certificates(&store).unwrap();
        assert_eq!(remaining.len(), 2);
        assert!(
            remaining
                .iter()
                .any(|c| thumbprint(c).unwrap() == unrelated_thumb)
        );
        assert_eq!(
            NativeIdentity::load_store(&profile, &store)
                .unwrap()
                .unwrap()
                .thumbprint(),
            second.thumbprint()
        );
        let before: Vec<_> = remaining.iter().map(|c| thumbprint(c).unwrap()).collect();
        assert!(
            enrollment
                .install_store(
                    &profile,
                    include_bytes!("../tests/fixtures/native/client.der"),
                    &mut store
                )
                .is_err()
        );
        assert_eq!(
            certificates(&store)
                .unwrap()
                .iter()
                .map(|c| thumbprint(c).unwrap())
                .collect::<Vec<_>>(),
            before
        );
    }

    #[test]
    fn private_ca_verifier_checks_client_eku_server_ip_time_and_signature() {
        let profile = test_profile();
        let client = include_bytes!("../tests/fixtures/native/client.der");
        let server = include_bytes!("../tests/fixtures/native/server.der");
        assert!(verify_native_certificate(&profile, client, false).is_ok());
        assert!(verify_native_certificate(&profile, server, true).is_ok());
        assert!(verify_native_certificate(&profile, server, false).is_err());
        assert!(verify_native_certificate(&profile, client, true).is_err());
        assert!(
            verify_native_certificate(
                &profile,
                include_bytes!("../tests/fixtures/native/wrong-host.der"),
                true
            )
            .is_err()
        );
        assert!(
            verify_native_certificate(
                &profile,
                include_bytes!("../tests/fixtures/native/expired.der"),
                false
            )
            .is_err()
        );
        assert!(
            verify_native_certificate(
                &profile,
                include_bytes!("../tests/fixtures/native/cn-only.der"),
                true
            )
            .is_err()
        );
        let mut corrupted = client.to_vec();
        *corrupted.last_mut().unwrap() ^= 1;
        assert!(verify_native_certificate(&profile, &corrupted, false).is_err());
    }
}
