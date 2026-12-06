# Round 4 Windows certificate verification

`fp_windows::tls::ServerCertificateVerifier` turns the existing portable pin policy into a Windows Crypt32 certificate verifier. This is a library adapter, not an HTTP client: the development shell and harness do not call it, and production transport remains unfinished.

## Source contract and authority

Reviewed the current read-only C# `src/FairPlay.Core/PinnedTls.cs`, `ServerClient.cs` and pinning tests in `tests/FairPlay.Tests/Program.cs`. The verifier is constructed from a validated `ReleaseConfig`; the server hostname, whole-certificate SHA-256 pins and filtered bundled roots come from that configuration. Callers cannot inject trust anchors through a network response. Certificate inputs are limited to a 65,536-byte leaf and at most 31 additional certificates of that same maximum size.

Crypt32 builds the platform chain, applies the server-auth application policy, rejects every chain trust error, and applies `CERT_CHAIN_POLICY_SSL` with the configured hostname and no ignore flags. A platform-valid chain still needs a configured DER pin. Otherwise a separate chain engine uses an in-memory exclusive root store containing only the bundled roots selected by configured pins. The rebuilt chain must pass the same checks and terminate at an exact allowed, pinned root. A server-supplied self-signed root cannot add trust.

The SSL chain policy performs hostname validation with Windows semantics. This is the API transport adapter; C# `AcceptForPage` additionally requires SAN-only matching, and a future WebView page adapter must preserve that rule independently. No page certificate-event integration is claimed.

Chain construction disables AIA fetching and automatic trust-root updates and permits only cached URL retrieval. It requests no revocation check, matching the inspected C# custom-chain and HttpClient defaults. Consequently this component does not establish online revocation status. Intermediate certificates must be supplied by the future authenticated transport or be available in the OS cache. The adapter never installs certificates into user or machine trust stores and uses no test network endpoint.

## Ownership and errors

Certificate contexts, memory stores, chain engines and chain contexts have RAII cleanup. Additional stores outlive chain construction; the exclusive root store outlives its engine. The chain result is copied with explicit pointer/count bounds before it becomes portable policy evidence. Errors contain fixed messages or Windows numeric error codes, not certificates, URLs, credentials or request bodies. A malformed chain, hostname, DER buffer or Windows operation fails closed.

The future transport must obtain leaf/intermediate bytes from its own live TLS handshake, enforce this verifier before transmitting credentials, and bind success to that exact connection. Decoded page/server JSON is never certificate evidence. Calling `verify` against arbitrary bytes does not authenticate a socket. Redirect refusal, proxy/PAC/default credentials, deadlines/cancellation, bounded reads and authenticated clock observations remain open.

## Fixtures and tests

`tools/generate-tls-fixtures.py` creates 16 small DER fixtures and a SHA-256/base64 pin manifest. It uses fixed P-256 public-test keys, deterministic ECDSA signatures, fixed subjects and validity periods. These keys are intentionally reproducible, confined to fixtures and unsuitable for any real identity. No private-key file is created. Test verification time is 2026-12-06 UTC, so the Windows tests do not expire with the calendar. Regenerate or check using the existing repository environment:

```sh
out/e2e-venv/bin/python tools/generate-tls-fixtures.py
out/e2e-venv/bin/python tools/generate-tls-fixtures.py --check
```

Seven Windows test functions exercise a valid exclusive-root chain and alternate SAN, wrong hostname/pin/root, server-supplied untrusted root, expired/future/client-only/bad-signature/unknown-critical-extension certificates, non-CA issuer, absent intermediate, DNS name constraints, one-label wildcards, IP SAN matching, cross-sign rebuilding, malformed input and allocation bounds. They run as part of the Windows workspace test command; no test skips or certificate-store mutations were added.

Fixture regeneration is byte-for-byte stable. Independent Python cryptography chain verification accepted the ordinary and wildcard chains and refused seven invalid chains: expired, future, client-only, bad signature, unknown critical extension, non-CA issuer and excluded DNS name. This validates fixture construction, not Crypt32 behavior. Windows execution of the seven new test functions requires the coordinator's next CI run; the round-3 CI failed earlier in the shell smoke suite and cannot establish new TLS results.

## Review limits

Reviewed all unsafe operations against the local windows-sys declarations, chain/store ownership, the exclusive-anchor configuration and the source pin policy. There is no new dependency. Whole-application TLS security remains unchecked until a real transport uses the adapter before sending secrets and runs end-to-end negative certificate tests. The Windows compiler/clippy results are recorded in the round validation handoff after integration.
