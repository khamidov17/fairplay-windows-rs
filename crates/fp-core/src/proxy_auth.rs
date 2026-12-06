//! Default proxy credentials (C# `handler.DefaultProxyCredentials = CredentialCache.DefaultCredentials`).
//!
//! When the system proxy answers a `CONNECT` with `407`, the app may answer with the signed-in
//! Windows user's own credentials, and only through a connection-bound scheme (Negotiate or NTLM).
//! It never sends a Basic or Digest answer, never an app bearer, session, key or any secret of
//! its own, and never more than [`MAX_ROUNDS`] attempts. Anything else stays
//! `ProxyAuthenticationRequired`.

use crate::http::read_connect_reply;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::io::{self, BufReader, Read, Write};

pub const MAX_ROUNDS: usize = 4;
const MAX_TOKEN_BYTES: usize = 48 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scheme {
    Negotiate,
    Ntlm,
}

impl Scheme {
    pub fn name(self) -> &'static str {
        match self {
            Self::Negotiate => "Negotiate",
            Self::Ntlm => "NTLM",
        }
    }
}

/// One security context of the signed-in user against one proxy.
pub trait Session {
    /// The next token to send. `None` is the first call; afterwards the proxy's token. An empty
    /// answer means the exchange has nothing more to send.
    fn step(&mut self, server_token: Option<&[u8]>) -> io::Result<Vec<u8>>;
}

/// The signed-in user's default credentials.
pub trait DefaultCredentials {
    fn session(&mut self, scheme: Scheme, proxy_host: &str) -> io::Result<Box<dyn Session>>;
}

#[derive(Debug)]
pub enum TunnelError {
    Io(io::Error),
    AuthenticationRequired,
    Refused,
}

impl From<io::Error> for TunnelError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// The scheme to answer with: Negotiate first, then NTLM. Basic, Digest and anything else are never
/// answered.
pub fn select(challenges: &[String]) -> Option<Scheme> {
    let has = |scheme: Scheme| {
        challenges
            .iter()
            .any(|challenge| token_of(challenge, scheme).is_some())
    };
    [Scheme::Negotiate, Scheme::Ntlm]
        .into_iter()
        .find(|scheme| has(*scheme))
}

/// `Some(None)`: the scheme is offered without a token. `Some(Some(bytes))`: it carries one.
fn token_of(challenge: &str, scheme: Scheme) -> Option<Option<Vec<u8>>> {
    let challenge = challenge.trim();
    let (name, rest) = match challenge.split_once([' ', '\t']) {
        Some((name, rest)) => (name, rest.trim()),
        None => (challenge, ""),
    };
    if !name.eq_ignore_ascii_case(scheme.name()) {
        return None;
    }
    if rest.is_empty() {
        return Some(None);
    }
    if rest.len() > MAX_TOKEN_BYTES * 2 {
        return Some(Some(Vec::new()));
    }
    Some(Some(STANDARD.decode(rest).unwrap_or_default()))
}

/// The proxy's token for `scheme`, when it sent one (a malformed token counts as none).
pub fn server_token(challenges: &[String], scheme: Scheme) -> Option<Vec<u8>> {
    challenges
        .iter()
        .find_map(|challenge| token_of(challenge, scheme))
        .flatten()
        .filter(|token| !token.is_empty() && token.len() <= MAX_TOKEN_BYTES)
}

pub fn connect_request(authority: &str, answer: Option<(Scheme, &[u8])>) -> String {
    let mut request = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    if let Some((scheme, token)) = answer {
        request.push_str(&format!(
            "Proxy-Authorization: {} {}\r\n",
            scheme.name(),
            STANDARD.encode(token)
        ));
    }
    request.push_str("\r\n");
    request
}

/// Opens a tunnel to `authority` through an HTTP proxy, answering a connection-bound `407`
/// challenge with the user's default credentials. On `Ok` the stream is positioned right after
/// the `200` head.
pub fn open_tunnel<S: Read + Write>(
    stream: &mut S,
    authority: &str,
    proxy_host: &str,
    credentials: &mut dyn DefaultCredentials,
) -> Result<(), TunnelError> {
    let mut answer: Option<(Scheme, Vec<u8>)> = None;
    let mut session: Option<(Scheme, Box<dyn Session>)> = None;
    for _ in 0..MAX_ROUNDS {
        let request = connect_request(
            authority,
            answer
                .as_ref()
                .map(|(scheme, token)| (*scheme, token.as_slice())),
        );
        stream.write_all(request.as_bytes())?;
        stream.flush()?;
        let reply = read_connect_reply(&mut BufReader::with_capacity(1, &mut *stream))?;
        match reply.status {
            200..300 => return Ok(()),
            407 => {}
            _ => return Err(TunnelError::Refused),
        }
        if !reply.reusable {
            return Err(TunnelError::AuthenticationRequired);
        }
        let token = match &mut session {
            None => {
                let scheme =
                    select(&reply.challenges).ok_or(TunnelError::AuthenticationRequired)?;
                let mut fresh = credentials
                    .session(scheme, proxy_host)
                    .map_err(|_| TunnelError::AuthenticationRequired)?;
                let token = fresh
                    .step(None)
                    .map_err(|_| TunnelError::AuthenticationRequired)?;
                session = Some((scheme, fresh));
                token
            }
            Some((scheme, open)) => {
                // A proxy that keeps refusing without a continuation token has rejected us.
                let theirs = server_token(&reply.challenges, *scheme)
                    .ok_or(TunnelError::AuthenticationRequired)?;
                open.step(Some(&theirs))
                    .map_err(|_| TunnelError::AuthenticationRequired)?
            }
        };
        if token.is_empty() || token.len() > MAX_TOKEN_BYTES {
            return Err(TunnelError::AuthenticationRequired);
        }
        let scheme = session.as_ref().map(|(scheme, _)| *scheme);
        answer = scheme.map(|scheme| (scheme, token));
    }
    Err(TunnelError::AuthenticationRequired)
}
