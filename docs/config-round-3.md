# Round 3 configuration and TLS pin policy

This component implements immutable configuration parsing, bounded API address construction and a pure certificate-pin decision. It does **not** make network requests, validate X.509 chains or turn the current development host into a release build.

## Source contract

The implementation was compared with current read-only C# `AppConfig.cs`, `PinnedTls.cs`, `PinnedRoots.cs`, `FilePin.cs`, `ServerClient.cs`, `NetworkResilience.cs`, `tools/build.ps1`, release workflow pin values, configuration/pin tests in `Program.cs`, and Mac `Config.swift`/`BuildConfig.swift`.

`ReleaseConfig::from_embedded_json` accepts only the C# PascalCase configuration format, returns an error for missing/malformed configuration, and never reads the process environment or falls back to development defaults. Release and development are different Rust types. The future executable must select its flavor at compile time and supply embedded configuration; this portable library does not prove configuration embedding, executable signing or build-flavor isolation.

Release parsing requires HTTPS, a private app key of at least 32 UTF-16 code units as required by the C# release build script, and one or more valid full-certificate SHA-256 pins. Inputs are bounded, recognized duplicate JSON fields are refused, secrets are absent from Debug/error output, and the retained key is held in a zeroizing allocation. The input JSON and serde's temporary allocations are not claimed to be erased. Unknown fields are ignored for forward compatibility but never change release safety or build flavor.

Signed verdicts default to required; an explicit embedded `RequireSignedVerdicts: false` preserves the C# v1-server compatibility setting. Separate-desktop policy defaults to false. Release safety unlock is always zero. Native X25519/Ed25519 keys and the helper SHA-256 retain C# optional parsing behavior: absent or malformed optional values do not invalidate the general server config, but `native_trust()` refuses to provide native-lock readiness unless both keys and the native watchdog executable hash are present. The legacy DLL hash remains readable for migration; a Rust helper does not require a .NET DLL. Hash presence does not verify a file or a running helper.

The explicit development constructor takes an injected environment reader and retains C# local-server/public-key/180-minute defaults and development override names. It is never called by the release constructor. It validates URLs and input sizes; malformed development settings do not produce a partially configured object.

## Request authority and intentional hardening

API request construction refuses absolute and scheme-relative destinations, credentials, fragments, control characters, backslashes, dot traversal, encoded separators/dots/double-encoding and base-prefix escapes. The resulting origin is compared again after joining. Raw query bytes and duplicate query parameters are preserved. Explicit queries in the configured server URL are refused rather than being silently replaced.

A configured deployment prefix is normalized to end in `/` and retained when constructing `api/...` and `student` addresses. This intentionally corrects the inspected C# `ServerUri`/`BuildUri` behavior, which removes the trailing slash before relative URI resolution and can replace the last deployment path segment. Origin-bound authorization is stricter than the source's unrestricted `BuildUri` helper and prevents a future caller from forwarding app credentials to an absolute URL. These helpers do not authorize redirects: the future authenticated transport must disable all automatic redirects, including same-host redirects.

TLS pin scope follows C# host scoping across HTTPS ports. API credentials use the stricter complete origin comparison. Connect's independent HTTP exam-site support remains unaffected; release native API configuration still requires HTTPS.

## Certificate pins and bundled anchors

Six public certificate DER blobs are extracted unchanged from the read-only C# PEM sources: FairPlay DKU CA, ISRG X1/X2 and GTS R1/R3/R4. Their exact bytes reproduce all six baseline base64 SHA-256 pins. No certificate was downloaded and no production host was contacted. The certificate pin is the digest of the **whole DER certificate**, not its SPKI.

Only bundled roots whose full DER digest is configured are selected as candidate trust anchors. Valid pin strings are normalized to digest bytes (including C#-accepted base64 whitespace), so whitespace cannot make a configured pin silently fail to match. Inputs and chain lengths have explicit size caps.

`pinned_tls_decision` consumes **adapter-provided evidence**, not cryptographically verified Rust types. It always refuses a missing certificate or hostname mismatch. It accepts an OS-trusted chain only when that chain contains a configured certificate pin. Otherwise it requires successful custom-chain validation for server authentication, the same leaf, and a terminal certificate that is both configured and an explicitly allowed anchor. A pinned intermediate alone cannot make an unpinned custom root trusted. Inconsistent leaf/chain evidence, empty certificates and oversized chains are refused.

The Windows adapter still has to perform actual chain construction, hostname/SAN checks, server-auth EKU, certificate signatures, validity periods, name constraints and platform error interpretation. In the custom-root path it must use **only** the filtered anchors. The source uses no revocation checking for its custom chain, matching its HttpClient default; the future adapter must document its selected behavior. A caller inventing trusted evidence defeats this policy, so browser page input and decoded server data must never populate these fields. Synthetic DER strings in decision tests prove policy branches, not certificate validity.

The page pinning gap remains: WebView2's certificate-error callback does not fire for every normally trusted certificate chain, so applying this policy in that callback cannot prove pinning on every page response. No network-stack, WinHTTP proxy/PAC/default-credentials, redirect, timeout, cancellation, bounded response read or TLS/page integration is claimed here. The exposed 20-second timeout and response-size constants are integration contracts, not implemented I/O limits.

## Validation and review

Seventeen portable integration tests pass and `cargo clippy --locked -p fp-core --all-targets -- -D warnings` passes. Tests cover configuration failure/duplicates/limits, release-versus-development separation, key redaction, optional native readiness, safe request destinations, deployment prefix/query preservation, all six unchanged root hashes, platform pin matching, cross-signed-path policy, hostname and unpinned-root refusal, and malformed chain evidence. Final whole-workspace and Windows cross-check results are recorded by the coordinator.

Reviewed the configuration parser, URI normalization, base64/hex conversions, pin selection and both chain-decision branches line by line. Independent Windows-agent review identified URL-normalization ambiguities; empty authorities, empty user-info and Unicode whitespace are now explicitly refused with regression coverage. No new dependency is needed. The stricter input bounds, typed release/development split, release-script key requirement and origin checks are deliberate hardening; optional native key behavior and the legacy signed-verdict flag remain source compatible.

Independently reviewed the coordinator's deadline component against C# `ExamDeadlineFailsafe`, its tests and Mac `DeadlineFailsafe`. No definite defect was found in the reviewed version. The Rust policy follows the C# conservative `expires - 60` reference and exact deadline extension check; Mac instead uses `expires` and a 30-second fire-time tolerance. Held `finishing` contexts disarm before the missing-deadline exception, preserving the Mac rule and correcting the C# ordering. Private session ownership, accepted-generation deduplication and wide integer arithmetic prevent foreign/repeated observations and tick overflow from granting release. Runtime callers still need sleep-counting monotonic time, a fresh state after process/boot changes and a live native-owner check immediately before applying any release result.
