use base64::{Engine, engine::general_purpose::STANDARD};
use fp_core::proxy_auth::{
    DefaultCredentials, MAX_ROUNDS, Scheme, Session, TunnelError, connect_request, open_tunnel,
    select, server_token,
};
use std::io::{self, Read, Write};

/// A scripted proxy: every complete CONNECT written to it releases the next reply.
struct Proxy {
    replies: Vec<Vec<u8>>,
    requests: Vec<String>,
    pending: Vec<u8>,
    outgoing: io::Cursor<Vec<u8>>,
}

impl Proxy {
    fn new(replies: &[&str]) -> Self {
        Self {
            replies: replies
                .iter()
                .rev()
                .map(|r| r.as_bytes().to_vec())
                .collect(),
            requests: Vec::new(),
            pending: Vec::new(),
            outgoing: io::Cursor::new(Vec::new()),
        }
    }
}

impl Read for Proxy {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.outgoing.read(buf)
    }
}

impl Write for Proxy {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.pending.extend_from_slice(buf);
        while let Some(end) = self.pending.windows(4).position(|w| w == b"\r\n\r\n") {
            let request: Vec<u8> = self.pending.drain(..end + 4).collect();
            self.requests.push(String::from_utf8(request).unwrap());
            let reply = self.replies.pop().expect("the proxy was asked too often");
            let position = self.outgoing.position() as usize;
            let mut rest = self.outgoing.get_ref()[position..].to_vec();
            rest.extend_from_slice(&reply);
            self.outgoing = io::Cursor::new(rest);
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Fake {
    started: Vec<Scheme>,
    fail: bool,
}

struct FakeSession(u8);

impl Session for FakeSession {
    fn step(&mut self, server_token: Option<&[u8]>) -> io::Result<Vec<u8>> {
        self.0 += 1;
        Ok(match server_token {
            None => b"first".to_vec(),
            Some(token) => [b"answer:".as_slice(), token].concat(),
        })
    }
}

impl DefaultCredentials for Fake {
    fn session(&mut self, scheme: Scheme, _host: &str) -> io::Result<Box<dyn Session>> {
        self.started.push(scheme);
        if self.fail {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(Box::new(FakeSession(0)))
    }
}

fn credentials() -> Fake {
    Fake {
        started: Vec::new(),
        fail: false,
    }
}

fn challenge(headers: &[&str]) -> String {
    let mut reply = String::from("HTTP/1.1 407 Proxy Authentication Required\r\n");
    for header in headers {
        reply.push_str(&format!("Proxy-Authenticate: {header}\r\n"));
    }
    reply.push_str("Content-Length: 0\r\n\r\n");
    reply
}

const OK: &str = "HTTP/1.1 200 Connection established\r\n\r\n";

#[test]
fn negotiate_is_preferred_and_basic_digest_are_never_answered() {
    let offered = |values: &[&str]| values.iter().map(|v| v.to_string()).collect::<Vec<_>>();
    assert_eq!(
        select(&offered(&["Basic realm=\"x\"", "NTLM", "Negotiate"])),
        Some(Scheme::Negotiate)
    );
    assert_eq!(
        select(&offered(&["Basic realm=\"x\"", "ntlm"])),
        Some(Scheme::Ntlm)
    );
    assert_eq!(
        select(&offered(&["Basic realm=\"x\"", "Digest nonce=1"])),
        None
    );
    assert_eq!(select(&[]), None);
    assert_eq!(select(&offered(&["NegotiateX token"])), None);
}

#[test]
fn only_a_valid_nonempty_server_token_is_returned() {
    let token = STANDARD.encode(b"server");
    let offered = vec![format!("NTLM {token}")];
    assert_eq!(
        server_token(&offered, Scheme::Ntlm),
        Some(b"server".to_vec())
    );
    assert_eq!(server_token(&offered, Scheme::Negotiate), None);
    assert_eq!(server_token(&["NTLM".into()], Scheme::Ntlm), None);
    assert_eq!(server_token(&["NTLM !!!".into()], Scheme::Ntlm), None);
}

#[test]
fn request_carries_credentials_only_as_the_proxy_authorization_header() {
    let plain = connect_request("exam.example:443", None);
    assert_eq!(
        plain,
        "CONNECT exam.example:443 HTTP/1.1\r\nHost: exam.example:443\r\n\r\n"
    );
    let answered = connect_request("exam.example:443", Some((Scheme::Ntlm, b"abc")));
    assert!(answered.contains("Proxy-Authorization: NTLM YWJj\r\n"));
    assert!(answered.ends_with("\r\n\r\n"));
}

#[test]
fn ntlm_handshake_continues_on_the_same_connection_until_the_tunnel_opens() {
    let type2 = STANDARD.encode(b"challenge");
    let reply2 = challenge(&[&format!("NTLM {type2}")]);
    let mut proxy = Proxy::new(&[&challenge(&["NTLM"]), &reply2, OK]);
    let mut creds = credentials();
    open_tunnel(&mut proxy, "exam.example:443", "proxy.local", &mut creds).unwrap();
    assert_eq!(creds.started, [Scheme::Ntlm]);
    assert_eq!(proxy.requests.len(), 3);
    assert!(!proxy.requests[0].contains("Proxy-Authorization"));
    assert!(proxy.requests[1].contains(&format!("NTLM {}", STANDARD.encode(b"first"))));
    assert!(proxy.requests[2].contains(&format!("NTLM {}", STANDARD.encode(b"answer:challenge"))));
}

#[test]
fn a_proxy_that_only_offers_basic_gets_nothing() {
    let mut proxy = Proxy::new(&[&challenge(&["Basic realm=\"corp\""])]);
    let mut creds = credentials();
    assert!(matches!(
        open_tunnel(&mut proxy, "exam.example:443", "proxy.local", &mut creds),
        Err(TunnelError::AuthenticationRequired)
    ));
    assert!(creds.started.is_empty());
    assert_eq!(proxy.requests.len(), 1);
}

#[test]
fn missing_credentials_or_a_bare_407_are_authentication_required() {
    let mut proxy =
        Proxy::new(&["HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\n\r\n"]);
    assert!(matches!(
        open_tunnel(&mut proxy, "a:1", "p", &mut credentials()),
        Err(TunnelError::AuthenticationRequired)
    ));
    let mut proxy = Proxy::new(&[&challenge(&["Negotiate"])]);
    let mut refusing = credentials();
    refusing.fail = true;
    assert!(matches!(
        open_tunnel(&mut proxy, "a:1", "p", &mut refusing),
        Err(TunnelError::AuthenticationRequired)
    ));
    assert_eq!(proxy.requests.len(), 1);
}

#[test]
fn a_rejected_answer_stops_and_rounds_are_bounded() {
    // The proxy refuses the first answer without a continuation token.
    let mut proxy = Proxy::new(&[&challenge(&["Negotiate"]), &challenge(&["Negotiate"])]);
    assert!(matches!(
        open_tunnel(&mut proxy, "a:1", "p", &mut credentials()),
        Err(TunnelError::AuthenticationRequired)
    ));
    assert_eq!(proxy.requests.len(), 2);
    // A proxy that keeps sending tokens is cut off after MAX_ROUNDS requests.
    let token = STANDARD.encode(b"again");
    let again = challenge(&[&format!("Negotiate {token}")]);
    let replies: Vec<&str> = std::iter::repeat_n(again.as_str(), MAX_ROUNDS + 2).collect();
    let mut proxy = Proxy::new(&replies);
    assert!(matches!(
        open_tunnel(&mut proxy, "a:1", "p", &mut credentials()),
        Err(TunnelError::AuthenticationRequired)
    ));
    assert_eq!(proxy.requests.len(), MAX_ROUNDS);
}

#[test]
fn a_closing_or_chunked_challenge_cannot_continue_and_other_statuses_are_refused() {
    let closing = "HTTP/1.1 407 X\r\nProxy-Authenticate: NTLM\r\nConnection: close\r\nContent-Length: 0\r\n\r\n";
    assert!(matches!(
        open_tunnel(&mut Proxy::new(&[closing]), "a:1", "p", &mut credentials()),
        Err(TunnelError::AuthenticationRequired)
    ));
    let chunked =
        "HTTP/1.1 407 X\r\nProxy-Authenticate: NTLM\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n";
    assert!(matches!(
        open_tunnel(&mut Proxy::new(&[chunked]), "a:1", "p", &mut credentials()),
        Err(TunnelError::AuthenticationRequired)
    ));
    let forbidden = "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n";
    assert!(matches!(
        open_tunnel(
            &mut Proxy::new(&[forbidden]),
            "a:1",
            "p",
            &mut credentials()
        ),
        Err(TunnelError::Refused)
    ));
}

#[test]
fn a_small_challenge_body_is_drained_so_the_next_request_is_aligned() {
    let reply = "HTTP/1.1 407 X\r\nProxy-Authenticate: NTLM\r\nContent-Length: 5\r\n\r\nhello";
    let type2 = STANDARD.encode(b"c");
    let second =
        format!("HTTP/1.1 407 X\r\nProxy-Authenticate: NTLM {type2}\r\nContent-Length: 0\r\n\r\n");
    let mut proxy = Proxy::new(&[reply, &second, OK]);
    open_tunnel(&mut proxy, "a:1", "p", &mut credentials()).unwrap();
}
