pub mod device;
pub mod native_exit;
pub mod sealed;
pub mod signing;

pub use signing::{constant_time_equals, is_safe_token, sha256_hex, sign, verify_hmac};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CryptoError {
    InvalidInput,
    InvalidEncoding,
    InvalidKey,
    InvalidSignature,
    AuthenticationFailed,
    RandomnessUnavailable,
}

impl std::fmt::Display for CryptoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidInput => "invalid cryptographic input",
            Self::InvalidEncoding => "invalid cryptographic encoding",
            Self::InvalidKey => "invalid cryptographic key",
            Self::InvalidSignature => "invalid signature",
            Self::AuthenticationFailed => "authentication failed",
            Self::RandomnessUnavailable => "secure randomness unavailable",
        })
    }
}

impl std::error::Error for CryptoError {}
