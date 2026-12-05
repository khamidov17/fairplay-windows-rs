# Native context and verifier trust, round 2

This slice ports the portable trust and OJ binding policy. It performs no Windows lock or unlock, certificate enrollment, network request, store mutation, or recovery action.

## Source mapping

- `fairplay-windows/src/FairPlay.Core/NativeDeviceContext.cs`: exact Ed25519 payload envelope; signed version, nonce, fingerprint, session, state, sites/resources/assets, hold, lock, deadline and lease fields; 120-second clock skew; matching completed/released live answer exception when the local clock differs by up to a year; stored context verification.
- `fairplay-windows/src/FairPlay.Core/NativeExamSession.cs` and `ExamRelease.cs`: immutable session/device/user/contest binding, registered lock refusal, no terminal acceptance without a saved binding, rejected state retains a bound lock, active/finishing establishes binding, completed/released returns to first screen.
- `fairplay-windows/src/FairPlay.Core/NativeLockSetup.cs::TrustedWith`: signed verifier and current app device identity, 72-hour registration/context age, same-lock signed deadline plus 12-hour grace, 14-day maximum, accepted live lock takes precedence over stored context, future registration reference clamps to now.
- `fairplay-windows/src/FairPlay.Core/NativeExit.cs::NativeVerifierSigning`: server iterations and exact signed verifier message, reused from existing `crypto/native_exit.rs`.
- `fairplay/mac/Sources/Proctora/NativeDeviceContext.swift`: deadline must be nonnegative and no more than 100 years beyond the signed expiration; live terminal clock exception matches the C# implementation.
- `fairplay-windows/tests/FairPlay.Tests/ReleasePollTests.cs`: `OjPublicKey`, `OjNow`, `OjActiveNonce`, `OjActive`, `OjReleasedNonce`, `OjReleased` copied without changing their decoded string values into `fixtures/native-oj-vectors.json`. These are historical captured OJ replies supplied by the C# tests, not responses obtained from a live server this round.
- `fairplay-windows/tests/FairPlay.Tests/NativeLockTests.cs::ReplayWindow`, `TerminalReceipts`, and `UnlockPathTests.cs`: negative cases and age/terminal scenarios.

## Decisions and API boundary

`native_trust` keeps live and stored verified contexts in distinct types with private constructors. A stored envelope can extend verifier trust but cannot be passed to session acceptance. A `NativeSession` produces fresh UUID-v4 nonces and binds each request to a random session owner and increasing generation. Acceptance rechecks the signed time window with the current clock and consumes the current request; replaced, duplicate and foreign-session results cannot change the binding or return a release action. The Windows adapter must preserve this serial lifecycle and construct a new `NativeSession` when native ownership changes. Network errors must retain the existing lock and saved binding.

`SessionAction::ReleaseToFirstScreen` is a portable policy decision, not a durable OS release capability. Its future consumer must run within the current lock owner, recheck native lock generation and persist the required recovery effects before releasing the OS. `VerifierTrust::trusts` is suitable as the trust callback of the existing counted native-code engine; it does not bypass that engine's counted-before-compare, stale-authority and durable-store requirements. Its `session`, device identity, policy key and current time must come from the trusted platform runtime. A restored `Binding` is not authenticated by this module; the durable native store must supply it only after reconciliation.

Inputs are bounded before base64 decoding and deserialization. Signed payload fields cannot be modified through the verified wrapper. Duplicate required JSON properties are rejected rather than selecting one interpretation. Time arithmetic is widened and checked, avoiding signed overflow. Current time must be representable by the C# `DateTimeOffset` contract.

The Windows baseline accepts up to 64 asset entries of at most 2048 UTF-16 units; the Mac currently allows 16 entries of 300 bytes. The Rust Windows implementation retains the broader C# limit so valid existing Windows exam contexts remain usable, and uses Mac deadline validation. Required text and list lengths follow C# UTF-16 counts. Raw envelope and decoded payload are capped at 24,000 and 16,384 bytes. Unicode-heavy envelopes that passed the C# character cap may therefore be rejected earlier. Standard Guid D/N/B/P/X shapes are accepted and original session strings are preserved for ordinal binding comparison.

`NativeExamSession` already refuses terminal states without a saved binding, making `ExamRelease.ClosedExamNotice` unreachable through its accepted-context path. This slice preserves that refusal rather than adding an alternate terminal release path.

## Validation scope and remaining work

Tests cover the unchanged captured OJ active/released bytes, nonce/device/key/time errors, malformed and oversized input, lists/lock/deadline bounds, clock fallback, persisted-context age, hold, missing/foreign binding, fresh claim failure, stale and duplicate results, verifier signature/device/lock changes, registration age, offline deadline extension and its hard maximum. Refer to the coordinator's round-2 validation record for observed command results.

Still required: actual OJ WebView2 request transport and response bounds, TLS/client identity and certificate renewal, durable signed-context/binding persistence, native lock generation/owner coupling at OS release, Windows code-check integration, signed deadline failsafe, registration retry/rate limits and cancellation, state/renew polling and UI hand-in progress, local real-server flows and Windows runtime tests. No broad parity group is complete based on this portable slice alone.

Focused native validation observed in this round:

- `./tools/cargo.sh test --locked -p fp-core --test native_trust`: 20 tests passed.
- `./tools/cargo.sh test --locked -p fp-core --lib native_trust`: captured OJ request-bound active/released flow passed (1 test).
- Targeted `rustfmt` completed for the implementation and tests.

Review follow-up: a verified live context could initially be held and accepted later without rechecking the clock. Acceptance now takes the current time, repeats the normal/terminal exception window checks against the session's own binding, and consumes the request on expiry. The delayed-active-context regression confirms that it cannot establish a binding. Release actions remain portable decisions and still require native ownership and generation checks at the OS boundary.

`./tools/cargo.sh clippy --locked -p fp-core --all-targets -- -D warnings` also passed after the delayed-acceptance correction.
