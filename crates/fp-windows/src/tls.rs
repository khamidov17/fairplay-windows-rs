use fp_core::config::{CertificatePins, ReleaseConfig};
use fp_core::transport_policy::{
    BUNDLED_ROOTS, CertificateEvidence, MAX_CERTIFICATE_BYTES, MAX_CHAIN_CERTIFICATES,
    RebuiltChainEvidence, TlsDecision, certificate_digest, pinned_tls_decision,
};
use std::fmt;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{FILETIME, GetLastError};
use windows_sys::Win32::Security::Cryptography::*;

const LOCAL_CHAIN_FLAGS: u32 = CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL
    | CERT_CHAIN_DISABLE_AIA
    | CERT_CHAIN_DISABLE_AUTH_ROOT_AUTO_UPDATE
    | CERT_CHAIN_DISABLE_MY_PEER_TRUST;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CertificateError {
    InvalidInput,
    Windows(u32),
    InvalidChain,
    Refused,
}

impl fmt::Display for CertificateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput => f.write_str("TLS certificate input is invalid"),
            Self::Windows(code) => write!(f, "Windows certificate verification failed: {code}"),
            Self::InvalidChain => f.write_str("Windows returned an invalid certificate chain"),
            Self::Refused => f.write_str("TLS certificate identity, trust or pin was refused"),
        }
    }
}

impl std::error::Error for CertificateError {}

pub struct ServerCertificateVerifier {
    hostname: String,
    pins: CertificatePins,
    anchors: Vec<&'static [u8]>,
}

impl ServerCertificateVerifier {
    #[cfg(test)]
    pub(crate) fn for_transport_test(
        hostname: &str,
        pins: CertificatePins,
        root: &'static [u8],
    ) -> Self {
        Self {
            hostname: hostname.to_owned(),
            pins,
            anchors: vec![root],
        }
    }

    pub fn from_release(config: &ReleaseConfig) -> Self {
        let hostname = config.server().url().host_str().expect("validated server");
        Self {
            hostname: hostname
                .trim_start_matches('[')
                .trim_end_matches(']')
                .to_owned(),
            pins: config.pins().clone(),
            anchors: BUNDLED_ROOTS
                .iter()
                .filter(|root| config.pins().contains_digest(&certificate_digest(root.der)))
                .map(|root| root.der)
                .collect(),
        }
    }

    pub fn verify(
        &self,
        leaf_der: &[u8],
        issuer_der: &[&[u8]],
    ) -> Result<TlsDecision, CertificateError> {
        self.verify_at(leaf_der, issuer_der, None)
    }

    fn verify_at(
        &self,
        leaf_der: &[u8],
        issuer_der: &[&[u8]],
        time: Option<FILETIME>,
    ) -> Result<TlsDecision, CertificateError> {
        if self.hostname.is_empty()
            || self.hostname.len() > 253
            || !self.hostname.is_ascii()
            || self.hostname.bytes().any(|byte| byte.is_ascii_control())
            || issuer_der.len() >= MAX_CHAIN_CERTIFICATES
        {
            return Err(CertificateError::InvalidInput);
        }
        let leaf = Certificate::parse(leaf_der)?;
        let issuers = MemoryStore::new()?;
        for der in issuer_der {
            issuers.add(&Certificate::parse(der)?)?;
        }
        let mut hostname: Vec<u16> = self.hostname.encode_utf16().chain(Some(0)).collect();
        let platform = Chain::build(null_mut(), &leaf, &issuers, time.as_ref())?;
        let platform_der = platform.certificates()?;
        let platform_refs: Vec<&[u8]> = platform_der.iter().map(Vec::as_slice).collect();
        let platform_valid = platform.valid_for_server(&mut hostname)?;
        if platform_valid {
            let decision = pinned_tls_decision(
                &self.pins,
                &CertificateEvidence {
                    leaf_der: Some(leaf_der),
                    hostname_matches: true,
                    platform_trusted: true,
                    platform_chain_der: &platform_refs,
                    rebuilt_chain: None,
                },
                &self.anchors,
            );
            if decision == TlsDecision::AcceptPlatformPinnedChain {
                return Ok(decision);
            }
        }
        if self.anchors.is_empty() {
            return Err(CertificateError::Refused);
        }
        let roots = MemoryStore::new()?;
        for der in &self.anchors {
            roots.add(&Certificate::parse(der)?)?;
        }
        let engine = ChainEngine::exclusive(&roots)?;
        let rebuilt = Chain::build(engine.0, &leaf, &issuers, time.as_ref())?;
        let rebuilt_der = rebuilt.certificates()?;
        let rebuilt_refs: Vec<&[u8]> = rebuilt_der.iter().map(Vec::as_slice).collect();
        let rebuilt_valid = rebuilt.valid_for_server(&mut hostname)?;
        let decision = pinned_tls_decision(
            &self.pins,
            &CertificateEvidence {
                leaf_der: Some(leaf_der),
                hostname_matches: rebuilt_valid,
                platform_trusted: platform_valid,
                platform_chain_der: &platform_refs,
                rebuilt_chain: Some(RebuiltChainEvidence {
                    valid_for_server_auth: rebuilt_valid,
                    chain_der: &rebuilt_refs,
                }),
            },
            &self.anchors,
        );
        match decision {
            TlsDecision::AcceptPlatformPinnedChain | TlsDecision::AcceptRebuiltPinnedChain => {
                Ok(decision)
            }
            TlsDecision::Reject(_) => Err(CertificateError::Refused),
        }
    }
}

pub fn verify_native_certificate(
    profile: &fp_core::native_profile::NativeProfile,
    der: &[u8],
    server: bool,
) -> Result<(), CertificateError> {
    verify_private_authority(profile.authority_der(), der, server, None)
}

pub(crate) fn verify_private_authority(
    authority: &[u8],
    der: &[u8],
    server: bool,
    time: Option<&FILETIME>,
) -> Result<(), CertificateError> {
    let leaf = Certificate::parse(der)?;
    let roots = MemoryStore::new()?;
    roots.add(&Certificate::parse(authority)?)?;
    let engine = ChainEngine::exclusive(&roots)?;
    let issuers = MemoryStore::new()?;
    let chain = Chain::build_usage(engine.0, &leaf, &issuers, time, server)?;
    let valid = if server {
        if !native_ip_san(&leaf)? {
            return Err(CertificateError::Refused);
        }
        let mut host: Vec<u16> = "10.200.31.64".encode_utf16().chain(Some(0)).collect();
        chain.valid_for_server(&mut host)?
    } else {
        unsafe { (*chain.0).TrustStatus.dwErrorStatus == 0 }
    };
    if !valid {
        return Err(CertificateError::Refused);
    }
    let certs = chain.certificates()?;
    if certs.len() < 2 || certs.last().map(Vec::as_slice) != Some(authority) {
        return Err(CertificateError::Refused);
    }
    Ok(())
}

fn native_ip_san(leaf: &Certificate) -> Result<bool, CertificateError> {
    let info = unsafe { (*leaf.0).pCertInfo.as_ref() }.ok_or(CertificateError::InvalidInput)?;
    if info.cExtension > 256 || (info.cExtension != 0 && info.rgExtension.is_null()) {
        return Err(CertificateError::InvalidInput);
    }
    let ext = unsafe {
        CertFindExtension(szOID_SUBJECT_ALT_NAME2, info.cExtension, info.rgExtension).as_ref()
    };
    let Some(ext) = ext else {
        return Ok(false);
    };
    if ext.Value.cbData == 0 || ext.Value.cbData > 8192 || ext.Value.pbData.is_null() {
        return Err(CertificateError::InvalidInput);
    }
    let mut len = 0;
    if unsafe {
        CryptDecodeObjectEx(
            X509_ASN_ENCODING,
            X509_ALTERNATE_NAME,
            ext.Value.pbData,
            ext.Value.cbData,
            0,
            null(),
            null_mut(),
            &mut len,
        )
    } == 0
    {
        return Err(last_error());
    }
    if len < size_of::<CERT_ALT_NAME_INFO>() as u32 || len > 65536 {
        return Err(CertificateError::InvalidInput);
    }
    let mut data = vec![0usize; (len as usize).div_ceil(size_of::<usize>())];
    if unsafe {
        CryptDecodeObjectEx(
            X509_ASN_ENCODING,
            X509_ALTERNATE_NAME,
            ext.Value.pbData,
            ext.Value.cbData,
            0,
            null(),
            data.as_mut_ptr().cast(),
            &mut len,
        )
    } == 0
    {
        return Err(last_error());
    }
    let names = unsafe { &*data.as_ptr().cast::<CERT_ALT_NAME_INFO>() };
    if names.cAltEntry > 1024 || (names.cAltEntry != 0 && names.rgAltEntry.is_null()) {
        return Err(CertificateError::InvalidInput);
    }
    if names.cAltEntry == 0 {
        return Ok(false);
    }
    for entry in unsafe { std::slice::from_raw_parts(names.rgAltEntry, names.cAltEntry as usize) } {
        if entry.dwAltNameChoice != Certificates::CERT_ALT_NAME_IP_ADDRESS as u32 {
            continue;
        }
        let ip = unsafe { entry.Anonymous.IPAddress };
        if ip.cbData == 4
            && !ip.pbData.is_null()
            && unsafe { std::slice::from_raw_parts(ip.pbData, 4) } == [10, 200, 31, 64]
        {
            return Ok(true);
        }
    }
    Ok(false)
}

struct Certificate(*mut CERT_CONTEXT);

impl Certificate {
    fn parse(der: &[u8]) -> Result<Self, CertificateError> {
        if der.is_empty() || der.len() > MAX_CERTIFICATE_BYTES {
            return Err(CertificateError::InvalidInput);
        }
        let context = unsafe {
            CertCreateCertificateContext(X509_ASN_ENCODING, der.as_ptr(), der.len() as u32)
        };
        if context.is_null() {
            Err(last_error())
        } else {
            Ok(Self(context))
        }
    }
}

impl Drop for Certificate {
    fn drop(&mut self) {
        unsafe { CertFreeCertificateContext(self.0) };
    }
}

struct MemoryStore(HCERTSTORE);

impl MemoryStore {
    fn new() -> Result<Self, CertificateError> {
        let store = unsafe {
            CertOpenStore(
                CERT_STORE_PROV_MEMORY,
                0,
                0,
                CERT_STORE_CREATE_NEW_FLAG,
                null(),
            )
        };
        if store.is_null() {
            Err(last_error())
        } else {
            Ok(Self(store))
        }
    }

    fn add(&self, certificate: &Certificate) -> Result<(), CertificateError> {
        if unsafe {
            CertAddCertificateContextToStore(
                self.0,
                certificate.0,
                CERT_STORE_ADD_USE_EXISTING,
                null_mut(),
            )
        } == 0
        {
            Err(last_error())
        } else {
            Ok(())
        }
    }
}

impl Drop for MemoryStore {
    fn drop(&mut self) {
        unsafe { CertCloseStore(self.0, 0) };
    }
}

struct ChainEngine(HCERTCHAINENGINE);

impl ChainEngine {
    fn exclusive(roots: &MemoryStore) -> Result<Self, CertificateError> {
        let config = CERT_CHAIN_ENGINE_CONFIG {
            cbSize: size_of::<CERT_CHAIN_ENGINE_CONFIG>() as u32,
            hExclusiveRoot: roots.0,
            dwFlags: CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL,
            dwUrlRetrievalTimeout: 1000,
            ..Default::default()
        };
        let mut engine = null_mut();
        if unsafe { CertCreateCertificateChainEngine(&config, &mut engine) } == 0 {
            Err(last_error())
        } else if engine.is_null() {
            Err(CertificateError::InvalidChain)
        } else {
            Ok(Self(engine))
        }
    }
}

impl Drop for ChainEngine {
    fn drop(&mut self) {
        unsafe { CertFreeCertificateChainEngine(self.0) };
    }
}

struct Chain(*mut CERT_CHAIN_CONTEXT);

impl Chain {
    fn build(
        engine: HCERTCHAINENGINE,
        leaf: &Certificate,
        issuers: &MemoryStore,
        time: Option<&FILETIME>,
    ) -> Result<Self, CertificateError> {
        Self::build_usage(engine, leaf, issuers, time, true)
    }

    fn build_usage(
        engine: HCERTCHAINENGINE,
        leaf: &Certificate,
        issuers: &MemoryStore,
        time: Option<&FILETIME>,
        server: bool,
    ) -> Result<Self, CertificateError> {
        let mut server_auth = if server {
            szOID_PKIX_KP_SERVER_AUTH
        } else {
            szOID_PKIX_KP_CLIENT_AUTH
        }
        .cast_mut();
        let parameters = CERT_CHAIN_PARA {
            cbSize: size_of::<CERT_CHAIN_PARA>() as u32,
            RequestedUsage: CERT_USAGE_MATCH {
                dwType: USAGE_MATCH_TYPE_AND,
                Usage: CTL_USAGE {
                    cUsageIdentifier: 1,
                    rgpszUsageIdentifier: &mut server_auth,
                },
            },
            dwUrlRetrievalTimeout: 1000,
            ..Default::default()
        };
        let mut chain = null_mut();
        if unsafe {
            CertGetCertificateChain(
                engine,
                leaf.0,
                time.map_or(null(), |value| value),
                issuers.0,
                &parameters,
                LOCAL_CHAIN_FLAGS,
                null(),
                &mut chain,
            )
        } == 0
        {
            Err(last_error())
        } else if chain.is_null() {
            Err(CertificateError::InvalidChain)
        } else {
            Ok(Self(chain))
        }
    }

    fn valid_for_server(&self, hostname: &mut [u16]) -> Result<bool, CertificateError> {
        if unsafe { (*self.0).TrustStatus.dwErrorStatus } != 0 {
            return Ok(false);
        }
        let mut ssl = HTTPSPolicyCallbackData {
            Anonymous: HTTPSPolicyCallbackData_0 {
                cbSize: size_of::<HTTPSPolicyCallbackData>() as u32,
            },
            dwAuthType: AUTHTYPE_SERVER,
            fdwChecks: 0,
            pwszServerName: hostname.as_mut_ptr(),
        };
        let parameters = CERT_CHAIN_POLICY_PARA {
            cbSize: size_of::<CERT_CHAIN_POLICY_PARA>() as u32,
            dwFlags: 0,
            pvExtraPolicyPara: (&mut ssl as *mut HTTPSPolicyCallbackData).cast(),
        };
        let mut status = CERT_CHAIN_POLICY_STATUS {
            cbSize: size_of::<CERT_CHAIN_POLICY_STATUS>() as u32,
            ..Default::default()
        };
        if unsafe {
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_SSL,
                self.0,
                &parameters,
                &mut status,
            )
        } == 0
        {
            Err(last_error())
        } else {
            Ok(status.dwError == 0)
        }
    }

    fn certificates(&self) -> Result<Vec<Vec<u8>>, CertificateError> {
        let chain = unsafe { &*self.0 };
        if chain.cChain != 1 || chain.rgpChain.is_null() {
            return Err(CertificateError::InvalidChain);
        }
        let simple = unsafe { *chain.rgpChain };
        if simple.is_null() {
            return Err(CertificateError::InvalidChain);
        }
        let simple = unsafe { &*simple };
        if simple.cElement == 0
            || simple.cElement as usize > MAX_CHAIN_CERTIFICATES
            || simple.rgpElement.is_null()
        {
            return Err(CertificateError::InvalidChain);
        }
        let elements =
            unsafe { std::slice::from_raw_parts(simple.rgpElement, simple.cElement as usize) };
        let mut certificates = Vec::with_capacity(elements.len());
        for element in elements {
            if element.is_null() {
                return Err(CertificateError::InvalidChain);
            }
            let context = unsafe { (**element).pCertContext };
            if context.is_null() {
                return Err(CertificateError::InvalidChain);
            }
            let context = unsafe { &*context };
            if context.cbCertEncoded == 0
                || context.cbCertEncoded as usize > MAX_CERTIFICATE_BYTES
                || context.pbCertEncoded.is_null()
            {
                return Err(CertificateError::InvalidChain);
            }
            certificates.push(unsafe {
                std::slice::from_raw_parts(context.pbCertEncoded, context.cbCertEncoded as usize)
                    .to_vec()
            });
        }
        Ok(certificates)
    }
}

impl Drop for Chain {
    fn drop(&mut self) {
        unsafe { CertFreeCertificateChain(self.0) };
    }
}

fn last_error() -> CertificateError {
    CertificateError::Windows(unsafe { GetLastError() })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &[u8] = include_bytes!("../tests/fixtures/tls/root.der");
    const OTHER_ROOT: &[u8] = include_bytes!("../tests/fixtures/tls/other-root.der");
    const INTERMEDIATE: &[u8] = include_bytes!("../tests/fixtures/tls/intermediate.der");
    const LEAF: &[u8] = include_bytes!("../tests/fixtures/tls/leaf.der");

    fn verifier(hostname: &str) -> ServerCertificateVerifier {
        let manifest: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/tls/manifest.json")).unwrap();
        let pin = manifest["root.der"]["pin"].as_str().unwrap().to_owned();
        ServerCertificateVerifier {
            hostname: hostname.to_owned(),
            pins: CertificatePins::parse(&[pin]).unwrap(),
            anchors: vec![ROOT],
        }
    }

    fn test_time() -> FILETIME {
        let ticks = (1_796_515_200_u64 + 11_644_473_600) * 10_000_000;
        FILETIME {
            dwLowDateTime: ticks as u32,
            dwHighDateTime: (ticks >> 32) as u32,
        }
    }

    fn verify(leaf: &[u8]) -> Result<TlsDecision, CertificateError> {
        verifier("exam.example.test").verify_at(leaf, &[INTERMEDIATE], Some(test_time()))
    }

    #[test]
    fn builds_real_chain_to_exclusive_pinned_root_without_store_installation() {
        assert_eq!(verify(LEAF), Ok(TlsDecision::AcceptRebuiltPinnedChain));
        assert_eq!(
            verifier("alt.example.test").verify_at(LEAF, &[INTERMEDIATE], Some(test_time())),
            Ok(TlsDecision::AcceptRebuiltPinnedChain)
        );
    }

    #[test]
    fn wrong_hostname_and_wrong_pin_are_refused() {
        assert!(
            verifier("attacker.example.test")
                .verify_at(LEAF, &[INTERMEDIATE], Some(test_time()))
                .is_err()
        );
        let mut unpinned = verifier("exam.example.test");
        unpinned.anchors = vec![OTHER_ROOT];
        assert!(
            unpinned
                .verify_at(LEAF, &[INTERMEDIATE], Some(test_time()))
                .is_err()
        );
        unpinned.anchors.clear();
        assert!(
            unpinned
                .verify_at(LEAF, &[INTERMEDIATE, ROOT], Some(test_time()))
                .is_err()
        );
        let mut wrong_pin = verifier("exam.example.test");
        let manifest: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/tls/manifest.json")).unwrap();
        wrong_pin.pins = CertificatePins::parse(&[manifest["other-root.der"]["pin"]
            .as_str()
            .unwrap()
            .to_owned()])
        .unwrap();
        assert!(
            wrong_pin
                .verify_at(LEAF, &[INTERMEDIATE], Some(test_time()))
                .is_err()
        );
    }

    #[test]
    fn invalid_signature_validity_and_server_auth_are_refused() {
        for leaf in [
            include_bytes!("../tests/fixtures/tls/expired.der").as_slice(),
            include_bytes!("../tests/fixtures/tls/future.der").as_slice(),
            include_bytes!("../tests/fixtures/tls/client-only.der").as_slice(),
            include_bytes!("../tests/fixtures/tls/bad-signature.der").as_slice(),
            include_bytes!("../tests/fixtures/tls/critical.der").as_slice(),
        ] {
            assert!(verify(leaf).is_err());
        }
    }

    #[test]
    fn wildcard_names_are_one_label_and_ip_uses_ip_san() {
        let wildcard = include_bytes!("../tests/fixtures/tls/wildcard.der");
        assert_eq!(
            verifier("exam.example.test").verify_at(wildcard, &[INTERMEDIATE], Some(test_time())),
            Ok(TlsDecision::AcceptRebuiltPinnedChain)
        );
        for hostname in [
            "nested.exam.example.test",
            "example.test",
            "exam.attacker.test",
        ] {
            assert!(
                verifier(hostname)
                    .verify_at(wildcard, &[INTERMEDIATE], Some(test_time()))
                    .is_err()
            );
        }
        let ip = include_bytes!("../tests/fixtures/tls/ip.der");
        assert_eq!(
            verifier("127.0.0.1").verify_at(ip, &[INTERMEDIATE], Some(test_time())),
            Ok(TlsDecision::AcceptRebuiltPinnedChain)
        );
        assert!(
            verifier("127.0.0.2")
                .verify_at(ip, &[INTERMEDIATE], Some(test_time()))
                .is_err()
        );
        assert!(
            verifier("exam.example.test")
                .verify_at(ip, &[INTERMEDIATE], Some(test_time()))
                .is_err()
        );
    }

    #[test]
    fn constraints_and_untrusted_intermediate_are_refused() {
        let malformed_intermediate = include_bytes!("../tests/fixtures/tls/not-ca.der");
        let malformed_leaf = include_bytes!("../tests/fixtures/tls/not-ca-leaf.der");
        assert!(
            verifier("exam.example.test")
                .verify_at(malformed_leaf, &[malformed_intermediate], Some(test_time()))
                .is_err()
        );
        assert!(
            verifier("exam.example.test")
                .verify_at(LEAF, &[], Some(test_time()))
                .is_err()
        );
        let constrained = include_bytes!("../tests/fixtures/tls/constrained.der");
        let excluded = include_bytes!("../tests/fixtures/tls/excluded.der");
        assert!(
            verifier("exam.example.test")
                .verify_at(excluded, &[constrained], Some(test_time()))
                .is_err()
        );
    }

    #[test]
    fn bundled_root_rebuild_avoids_unpinned_cross_signed_path() {
        let cross_signed = include_bytes!("../tests/fixtures/tls/root-cross-signed.der");
        assert_eq!(
            verifier("exam.example.test").verify_at(
                LEAF,
                &[INTERMEDIATE, cross_signed, OTHER_ROOT],
                Some(test_time())
            ),
            Ok(TlsDecision::AcceptRebuiltPinnedChain)
        );
    }

    #[test]
    fn bounds_and_invalid_der_are_refused() {
        assert_eq!(verify(&[]), Err(CertificateError::InvalidInput));
        assert_eq!(
            verify(&vec![0; MAX_CERTIFICATE_BYTES + 1]),
            Err(CertificateError::InvalidInput)
        );
        assert!(verify(b"not a certificate").is_err());
        assert_eq!(
            verifier("exam.example.test").verify_at(
                LEAF,
                &vec![INTERMEDIATE; MAX_CHAIN_CERTIFICATES],
                Some(test_time())
            ),
            Err(CertificateError::InvalidInput)
        );
        assert_eq!(
            verifier("exam.example.test\0attacker.test").verify_at(LEAF, &[], Some(test_time())),
            Err(CertificateError::InvalidInput)
        );
    }
}
