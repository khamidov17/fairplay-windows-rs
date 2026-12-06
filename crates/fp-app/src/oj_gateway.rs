//! The port to the DKU OJ gateway (`https://10.200.31.64:8443/`), the one server the native exam talks to
//! besides the FairPlay server. The OJ answers only a browser it knows: the calls carry the OJ session
//! cookies and CSRF token of the native browser profile and use that profile's client certificate and pins.
//! The app cannot hold any of that, so the host implements this trait over the native browser identity and
//! installs it with [`App::set_oj_gateway`] before `App::start`.
//!
//! Without a gateway a DKU OJ exam does not start (the PC stays unlocked and the student is told so); a
//! lock that is resumed after a crash still locks, and polls as soon as the host installs one.

use crate::app::App;
use crate::ports::NetFailure;
use std::sync::Arc;

/// What the native browser identity is: the Ed25519 key that signs the OJ's context answers (the policy
/// key of the OJ) and this browser's fingerprint (64 lowercase hex characters), which every signed answer
/// is bound to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OjIdentity {
    pub policy_key: [u8; 32],
    pub fingerprint: String,
}

/// One call to the OJ's native endpoints.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OjRequest {
    /// The path below the gateway's origin, query included: `api/fairplay/native/claim/<contest>`.
    pub path: String,
    /// `POST` (claim, recover, renew) or `GET` (the signed state poll).
    pub post: bool,
    /// The form body of a `POST` (`application/x-www-form-urlencoded`).
    pub body: Option<String>,
}

/// The gateway's answer to a call that got one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OjReply {
    pub status: u16,
    pub body: String,
    pub retry_after: Option<String>,
}

pub trait OjGateway: Send + Sync {
    fn cancel(&self);
    fn prepare(&self) -> Result<OjIdentity, NetFailure>;
    fn prepare_abort(&self, session: &str) -> Result<(), NetFailure>;
    /// The native browser identity, or `None` when this copy has none (the exam then cannot start).
    fn identity(&self) -> Option<OjIdentity>;
    /// One call. Blocks until the answer, the timeout or a failure; the host runs it on a worker thread.
    fn send(&self, request: OjRequest) -> Result<OjReply, NetFailure>;
}

impl App {
    /// Install the OJ gateway (once, before `start`).
    pub fn set_oj_gateway(&mut self, gateway: Arc<dyn OjGateway>) {
        self.oj.gateway = Some(gateway);
    }
}
