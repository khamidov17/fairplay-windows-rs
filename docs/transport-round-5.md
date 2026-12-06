# Round 5 native API transport component

This round adds a real Windows HTTP/1.1 client using native Schannel and the round-4 Crypt32 pin verifier. It is a component library; the offline development shell does not invoke it or accept exam URLs. Production transport parity remains open, particularly authenticated proxy tunnels, host integration, signed request orchestration and migration.

## Source contract

The read-only baseline is C# `src/FairPlay.Core/ServerClient.cs`, `NetworkResilience.cs` and `PinnedTls.cs`: bearer/session/version/platform headers, 20-second requests, no redirects, system proxy/PAC, default proxy credentials, pinned API TLS, response status/JSON/Date/Retry-After/ETag, and upgrade-required data. Portable crypto, Connect and update callers still construct and authenticate protocol messages; this adapter does not claim that transmitting arbitrary JSON makes it a signed request.

`ApiClient::from_release` requires the already validated immutable `ReleaseConfig`. Its URL builder retains the deployment prefix and original query bytes and refuses origin escapes. The client creates its verifier from that same config, with no public API for transport callers to inject certificate roots. A test-only constructor supplies owned public-test roots in unit tests; it is absent from production compilation.

## TLS connection authority

The client uses the maintained `schannel` crate's [handshake verification callback](https://docs.rs/schannel/0.1.30/schannel/tls_stream/struct.Builder.html#method.verify_callback). The callback receives the chain from the same Schannel security context as the live socket. It bounds the chain and DER sizes and invokes `ServerCertificateVerifier` for configured hostname, server-auth policy, signatures, validity, trust and full-DER SHA-256 pins. Callback success is required during the TLS handshake and recorded in a per-connection flag. The flag is checked again after successful handshake. Only then are the HTTP request headers or body written. The client enables TLS 1.2/1.3 and requests HTTP/1.1 ALPN. It supplies no client certificate or default server credentials.

A separate unauthenticated HTTP probe is never used as evidence for a later connection. No certificate-store installation or verification bypass is used. Every request has a fresh connection and verifier callback; redirects are returned as status responses without following `Location`. The transport does not expose arbitrary URLs or a certificate-callback override.

Schannel performs its own chain construction before invoking the callback; the crate's chain construction may use Windows intermediate/root retrieval. The custom Crypt32 verifier itself continues to disable AIA retrieval and root auto-update. The adapter therefore does not promise that Windows performs no ancillary certificate retrieval. Revocation freshness is not established; custom pinned-chain policy preserves the baseline's no-revocation-check behavior. Synchronous OS calls are subject to the bounded worker design below rather than assumed cancellable.

## Proxy and credentials

`resolve_proxy` consumes current-user Internet Options, PAC/auto-detection and default WinHTTP configuration through the new proxy adapter. PAC failure, malformed/unsupported routes and tunnel failure refuse the request. The client never silently falls back to a direct route. For an HTTP proxy, it sends only `CONNECT <validated API authority>` and `Host`; app bearer/session headers and body are sent later inside successfully verified TLS.

A proxy 407 returns `ProxyAuthenticationRequired` without app credentials. **Integrated/default Windows proxy credentials are not implemented.** PAC retrieval's `fAutoLogonIfChallenged` does not authenticate the later CONNECT tunnel. HTTPS/SOCKS proxy protocols and failover to subsequent proxy entries are also incomplete. These are explicit parity gaps, not successful proxy support claims. See `docs/proxy-round-5.md` for resolver bounds and tests.

`DevelopmentApiClient` is a separate public type. It permits plaintext HTTP only to literal loopback IPs; arbitrary names, non-loopback addresses and HTTPS development configs are refused. It is for local testing and cannot produce authenticated clock observations. HTTP exam website equivalence remains the separate browser/Connect requirement, not permission to send release API credentials over plaintext.

## Deadline, cancellation and ownership

Every client has one in-flight worker slot. Requests on that client return `Busy` while a prior worker is still active. The worker covers proxy/PAC, DNS, connection, TLS, request writes and response reads. The caller has a 20-second overall deadline and polls external cancellation at most every 25 milliseconds while waiting. Each socket read/write checks the same absolute deadline; cancellation/timeout shuts down an owned clone of the active TCP socket. Every post-discovery/post-handshake boundary checks cancellation before app data can be written.

Some synchronous Windows operations, DNS resolution and Schannel/Crypt32 calls may outlive caller cancellation. They cannot be forcibly stopped safely here. Their worker retains the busy slot until actual completion, preventing repeated requests on the same client from spawning unbounded blocked workers. A late result is discarded and the cancelled operation cannot later send HTTP credentials. The application must keep one long-lived API client and call its blocking `execute` method off the UI thread. Whole-app shutdown and singleton lifecycle integration remain open.

The native API returns a `TransportResponse` with a private optional authenticated clock observation. Date, local wall time and monotonic receive tick are captured when final response headers arrive, before the body is read. `observe_server_clock` applies that captured observation, so delayed body reads or delayed delivery cannot stamp an old server Date with a new receive time. Plain HTTP development responses clear Date and cannot update this clock. The core clock also ignores an observation whose captured tick precedes the current one, preventing delayed delivery of an older response from replacing newer authority. A portable reversed-delivery regression test covers this. Full signed-session clock integration remains open.

## HTTP framing and resource bounds

The portable `fp_core::http` codec has 32 KiB aggregate response-header metadata, 64 parsed headers, 1 MiB request/response body limits, strict CRLF framing, bounded chunk metadata/trailers and exact-length reads. It supports content length, chunked and connection-close response bodies; HEAD/204/304 and informational responses have explicit rules. Ambiguous duplicate lengths, simultaneous transfer encoding/content length, unsupported compression, malformed dates, truncated frames and protocol switching are refused. Chunk trailers require valid field names and printable-ASCII/tab values and never replace trusted headers. Chunk extensions support a conservative token-name/optional-token-value subset; quoted or malformed extensions and control bytes are refused. The client requests identity content encoding and closes every connection.

Request headers have explicit known names, printable-ASCII value limits, no CR/LF injection, duplicate extra-header refusal and bounded header names before normalization. Host, framing, version/platform, bearer and session headers cannot be overridden through extra headers. Encoded request bytes, request credentials and response bodies use zeroizing allocations. Temporary serde/Schannel/OS buffers are not claimed to be erased. Errors are fixed categories without request URLs, tokens, body contents or raw OS exception text. Cookie persistence, pooling, retry scheduling and automatic 426 UI notification are not implemented; status and response JSON are available for the eventual coordinator.

## Tests and evidence

Eight portable codec tests and one reversed-clock-delivery test cover request authority/header injection, exact queries, all body framing modes, malformed/truncated/ambiguous responses, bounds, informational/HEAD/CONNECT semantics, redirect status, update-required JSON and Date/ETag/Retry-After.

Seven Windows-only loopback test functions cover:

- Actual native TLS handshake and encrypted bearer/session delivery after pin verification, with captured authenticated clock observation.
- Wrong pin, wrong hostname and expired certificate refusal, with any partial received application bytes retained and checked for absence.
- HTTP CONNECT followed by pinned TLS and an unfollowed redirect response.
- Proxy authentication challenge with no app credentials in the tunnel request.
- Literal-loopback-only plaintext development and inability to update the authenticated server clock.
- Stalled response deadline/cancellation, concurrent `Busy` refusal and eventual worker-slot release.
- Sixteen consecutive requests on one client, verifying completion releases the busy slot before the result is delivered.

The tests use bound ephemeral loopback listeners only, no system proxy lookup, no Internet endpoints, no installed certificates and no persisted private keys. `PfxImportOptions::no_persist_key(true)` imports fixtures into an in-memory store. Three tiny PKCS12 identities and their CA are public test material derived from fixed test-only keys. `tools/generate-transport-fixtures.py --check` verifies certificate/private-key identity, expected chain and file hashes. PKCS12 serialization uses random MAC salts, so regeneration intentionally changes container hashes; certificate/key identities remain deterministic. The generator checks committed container hashes rather than claiming byte-deterministic PKCS12 regeneration. Fixtures expire in 2045; the expired fixture is intentionally fixed in 2002.

The coordinator's round-5 validation report records final compiler/lint/native test results. These new Windows transport tests have only cross-compilation evidence in this round until the coordinator runs fresh CI. No live Windows transport runtime, authenticated proxy, production server or browser-to-exam flow is claimed from macOS.

## Peer review

Reviewed the root's portable/native proxy implementation: bounded target and configuration parsing, explicit direct/bypass semantics, native buffer and WinHTTP handle cleanup, unsupported route refusal, and no silent PAC failure fallback. The public route enum does not grant authority to inject request headers: the CONNECT target is derived from validated `ServerAddress`, while the route only selects DNS/socket destination. Resolver limits remain documented separately.

Root review found a negative-test blind spot where a truncated TLS request could discard partial bytes; the test now retains partial application bytes before checking that none arrived. Root also requested authenticated receive-time capture, extra-header name bounds and a more tolerant deadline-test budget; all are incorporated. Shell peer review found malformed chunk trailers/extensions could be accepted; strict syntax and ten negative examples now cover this. Keyboard peer review found result delivery could race busy-slot release; the slot is now released after I/O completion and before the response is sent to the caller, with a repeated sequential-request Windows regression. This review does not replace real Windows execution or whole-application security review.
