use crate::config::CertificatePins;
use sha2::{Digest, Sha256};
use std::time::Duration;

pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
pub const MAX_CERTIFICATE_BYTES: usize = 65_536;
pub const MAX_CHAIN_CERTIFICATES: usize = 32;
pub const MAX_RESPONSE_BYTES: usize = 1_048_576;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsDecision {
    AcceptPlatformPinnedChain,
    AcceptRebuiltPinnedChain,
    Reject(TlsRefusal),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsRefusal {
    MissingCertificate,
    HostnameMismatch,
    InvalidChainEvidence,
    NoPinnedAnchor,
    UntrustedChain,
    UnpinnedRoot,
}

pub struct CertificateEvidence<'a> {
    pub leaf_der: Option<&'a [u8]>,
    pub hostname_matches: bool,
    pub platform_trusted: bool,
    pub platform_chain_der: &'a [&'a [u8]],
    pub rebuilt_chain: Option<RebuiltChainEvidence<'a>>,
}

pub struct RebuiltChainEvidence<'a> {
    pub valid_for_server_auth: bool,
    pub chain_der: &'a [&'a [u8]],
}

#[derive(Debug, Clone, Copy)]
pub struct BundledRoot {
    pub name: &'static str,
    pub der: &'static [u8],
}

pub const BUNDLED_ROOTS: &[BundledRoot] = &[
    BundledRoot {
        name: "FairPlay DKU CA",
        der: include_bytes!("roots/fairplay-dku-ca.der"),
    },
    BundledRoot {
        name: "ISRG Root X1",
        der: include_bytes!("roots/isrg-root-x1.der"),
    },
    BundledRoot {
        name: "ISRG Root X2",
        der: include_bytes!("roots/isrg-root-x2.der"),
    },
    BundledRoot {
        name: "GTS Root R1",
        der: include_bytes!("roots/gts-root-r1.der"),
    },
    BundledRoot {
        name: "GTS Root R3",
        der: include_bytes!("roots/gts-root-r3.der"),
    },
    BundledRoot {
        name: "GTS Root R4",
        der: include_bytes!("roots/gts-root-r4.der"),
    },
];

pub fn certificate_digest(der: &[u8]) -> [u8; 32] {
    Sha256::digest(der).into()
}

pub fn pinned_anchors<'a>(
    pins: &CertificatePins,
    roots: &'a [BundledRoot],
) -> Vec<&'a BundledRoot> {
    roots
        .iter()
        .filter(|root| {
            valid_certificate_bytes(root.der) && pins.contains_digest(&certificate_digest(root.der))
        })
        .collect()
}

pub fn pinned_tls_decision(
    pins: &CertificatePins,
    evidence: &CertificateEvidence<'_>,
    allowed_anchor_der: &[&[u8]],
) -> TlsDecision {
    let Some(leaf) = evidence.leaf_der else {
        return TlsDecision::Reject(TlsRefusal::MissingCertificate);
    };
    if !evidence.hostname_matches {
        return TlsDecision::Reject(TlsRefusal::HostnameMismatch);
    }
    if !valid_certificate_bytes(leaf)
        || evidence.platform_chain_der.len() > MAX_CHAIN_CERTIFICATES
        || evidence
            .platform_chain_der
            .iter()
            .any(|der| !valid_certificate_bytes(der))
        || evidence
            .platform_chain_der
            .first()
            .is_some_and(|der| *der != leaf)
        || allowed_anchor_der.len() > MAX_CHAIN_CERTIFICATES
        || allowed_anchor_der
            .iter()
            .any(|der| !valid_certificate_bytes(der))
    {
        return TlsDecision::Reject(TlsRefusal::InvalidChainEvidence);
    }
    if evidence.platform_trusted
        && evidence
            .platform_chain_der
            .iter()
            .any(|der| pins.contains_digest(&certificate_digest(der)))
    {
        return TlsDecision::AcceptPlatformPinnedChain;
    }
    if !allowed_anchor_der
        .iter()
        .any(|der| pins.contains_digest(&certificate_digest(der)))
    {
        return TlsDecision::Reject(TlsRefusal::NoPinnedAnchor);
    }
    let Some(rebuilt) = &evidence.rebuilt_chain else {
        return TlsDecision::Reject(TlsRefusal::UntrustedChain);
    };
    if rebuilt.chain_der.is_empty()
        || rebuilt.chain_der.len() > MAX_CHAIN_CERTIFICATES
        || rebuilt
            .chain_der
            .iter()
            .any(|der| !valid_certificate_bytes(der))
        || rebuilt.chain_der[0] != leaf
    {
        return TlsDecision::Reject(TlsRefusal::InvalidChainEvidence);
    }
    if !rebuilt.valid_for_server_auth {
        return TlsDecision::Reject(TlsRefusal::UntrustedChain);
    }
    let root = rebuilt.chain_der.last().expect("nonempty chain checked");
    if !pins.contains_digest(&certificate_digest(root)) || !allowed_anchor_der.contains(root) {
        return TlsDecision::Reject(TlsRefusal::UnpinnedRoot);
    }
    TlsDecision::AcceptRebuiltPinnedChain
}

fn valid_certificate_bytes(der: &[u8]) -> bool {
    !der.is_empty() && der.len() <= MAX_CERTIFICATE_BYTES
}
