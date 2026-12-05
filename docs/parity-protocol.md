# Protocol and cryptography parity

Round 1, 2026-12-06. Paths below are relative to the read-only sibling `fairplay-windows/` (C#) or `fairplay/` (Mac/server). Checkmarks cover the named portable component only; no production exam, Windows key store, network transport, or release path is complete. Tests are `crates/fp-core/tests/protocol.rs` unless specified otherwise.

## Implemented and tested components

- [x] HMAC-SHA256 lowercase hex signing and constant-time verification: C# `src/FairPlay.Core/Signing.cs`; server `app/app_client.py`. All four shared signatures, altered message/key, malformed signature and uppercase rejection. Strict lowercase preserves C# equality against generated lowercase proof.
- [x] Exact `start`, `beat`, `offkey`, `handin`, `exit-verdict`, `offkey-resp` message builders, including booleans as `1`/`0`, timestamp milliseconds, and no trailing newline. Builders are primitives: callers must validate untrusted token fields before using them.
- [x] ASCII safe-token grammar and exact byte comparisons, including delimiter, Unicode, whitespace and length rejection.
- [x] Eight-digit offline exit code derivation, including big-endian first four HMAC bytes, modulo 100,000,000, and leading zeros: both C# protocol vectors and server offline vector.
- [x] Native exit lock alphabet, eight-character generation with rejection sampling, C# parsing, display, six-digit HMAC code, high-bit masking, modulo and leading zeros: both native vector sets.
- [x] Native legacy escrow cryptographic format: X25519, HKDF-SHA256 with lock ID salt and `fairplay-native-exit-seal|v1` info, ChaCha20-Poly1305 with lock ID AAD, standard padded base64 of ephemeral public key + nonce + ciphertext + tag (92 bytes). Exact deterministic external vector, wrong lock, tamper, wrong server key, invalid size, all-zero peer, and random round-trip tested. X25519 all-zero agreements are rejected. The deterministic entropy entry point is for vector tests; production callers use `seal`.
- [x] PBKDF2-SHA256 verifier bytes with domain + lock ID + salt, including external 600,000-iteration server vector, wrong code/lock and malformed input. Arbitrary derivation is bounded to 20,000,000 iterations. Server verifier replies accept exactly 600,000 iterations before expensive work.
- [x] Native server-secret registration request format and optional device proof, without secret/blob/verifier transmission. Optional device proof is validated against this request before serialization.
- [x] Native verifier reply shape/bounds and Ed25519 verification over exact v2 domain, lock, device, creation time, base64 salt, iterations and base64 hash. Tests cover signed tampering, lock/device changes, wrong key, missing fields, malformed encodings, excessive body and work factor. Test-only Ed25519 key signs the external server message vector.
- [x] Native verifier allowed-age calculation: 72-hour default, signed deadline + 12-hour grace, 14-day cap and invalid deadline handling. This computes an allowance; it does not establish trust in the deadline or stored context.
- [x] Device proof wire format: P-256 SPKI, first 20 SHA-256 bytes lowercase hex device ID, `fp-device-v1|` domain separation, unpadded base64url, DER and raw signatures. Tests reject wrong message, missing prefix and invalid key. Trait accepts OS-backed signing; test implementation is software-only. Proof generation verifies the returned signature before exposing fields.
- [x] Sealed answer creation and upload body: exact original JSON bytes, SHA-256 digest, exact `attempt|session|device|seq|UTC timestamp with milliseconds|digest`, HMAC with the 32-byte offline key; clock label excluded from signature. Tests compare an independently calculated Python hashlib/hmac value, verify UTC conversion, exact Unicode byte hashing, JSON string transmission, invalid IDs/sequence/JSON, byte-size cap, and separate upload/persisted shapes.

## Remaining C# protocol and lifecycle features

- [ ] Configure and embed release app keys, key rotation, server API origin, trusted native-exit verification key and X25519 escrow key; development overrides must never downgrade a release (`AppConfig.cs`, `NativeBrowserProfile.cs`, release workflow).
- [ ] Windows CNG/TPM-backed non-exportable P-256 creation/reopen/fallback; device key failure event; compatibility of legacy IDs, machine binding and migration (`CngDeviceKey.cs`, `DeviceKey.cs`, `DeviceIdentity.cs`, `DeviceBindingProvider.cs`). The Windows adapter in `crates/fp-windows/src/cng.rs` is implemented and cross-checked; Windows runtime validation, device failure event, migration and lifecycle integration remain open.
- [ ] App session challenge/start handshake, retry/idempotency, authentication token attachment, heartbeat scheduling/checks and session swap handling (`AppSession.cs`, `ServerClient.cs`). Message primitives alone do not perform these actions.
- [ ] Signed hand-in/verdict enforcement, missing/malformed proofs, signed offline key fetch and pinned transport, clearing secrets on session end (`ExamRelease.cs`, `OfflineExit.cs`, `PinnedTls.cs`, `PinnedRoots.cs`).
- [ ] Offline app-exit UI challenge lifetime, five guesses followed by five-minute wait, attempt reset and unavailable-key behavior (`OfflineExit.cs`, `ExitCodeInput.cs`). No development fixed exit code is implemented.
- [ ] Native lock registration before lock, server-secret production mode, immutable verifier binding, registration retry/backoff/429, fatal versus temporary failure (`NativeLockSetup.cs`).
- [ ] Full native verifier trust gate: current device, bound lock ID, verified last OJ context, registration/reference age, future-clock tolerance, server-issued deadline, boot and recovery rules (`NativeLockSetup.cs`, `NativeExamSession.cs`, `NativeDeviceContext.cs`, `NativeIdentityPolicy.cs`). Cryptographic verification alone must never authorize unlock.
- [ ] Integrate the tested portable native attempt engine with durable Windows stores, authenticated context trust and the actual release action (`NativeExit.cs`). The current source has no 15-guess lifetime refusal: it limits 15 guesses per rolling hour, while the total counter remains evidence and caps tamper-penalty accounting.
- [ ] Dual persistent lock stores with DPAPI primary and secondary counters, crash-safe ordered writes and real boot/sign-in lifecycle (`NativeLockState.cs`, shell `NativeLockStores.cs`). Pure reconciliation, generation/counter merge, deleted-store penalties, verifier stripping and relaunch decisions are implemented and tested below; persistence and OS effects remain absent.
- [ ] Native signed OJ identity/context/release parsing, nonce/freshness/binding, signature validation, offline duration and signed deadline failsafe, authorized release only (`NativeBrowserRequest.cs`, `NativeExamSession.cs`, `NativeReleasePoll.cs`, `ExamDeadlineFailsafe.cs`).
- [ ] Integrate the implemented portable server clock and monotonic elapsed-time logic (`crates/fp-core/src/clock.rs`, tested in `events_clock.rs`) with HTTP Date headers and sealed-answer creation. Current sealing accepts a supplied timestamp and source label.
- [ ] Sealed-answer durable write-through atomic save, highest sequence retention, safe read/list, retry/upload acknowledgement, 14-day archival without deletion (`SealedAnswers.cs`, shell launch upload path). No filesystem persistence is implemented here.
- [ ] Durable event outbox, queue bounds, event sanitization, signed/request identity linkage and submission replay (`EventOutbox.cs`, `EventQueuePolicy.cs`, `EventLog.cs`, `Events.cs`).
- [ ] TLS system trust plus DKU roots and configured pins, pin rotation, origin binding and no permissive certificate fallback (`PinnedTls.cs`, `PinnedRoots.cs`, `Roots/fairplay-dku-ca.crt`, `docs/TLS-PINS.md`).
- [ ] Credential protection for remembered homework logins, native sign-in cookies and isolated profiles (`HomeworkRemember.cs`, shell `HomeworkRememberStore.cs`, `PrivateProfile.cs`).
- [ ] Local real-server HTTP/HTTPS integration covering signing, escrow, state replay, failed proof and signed release. Current evidence is portable unit/vector testing only.

Connect v2 message/answer and leave state parity is tracked separately in `docs/parity-connect.md`; update feed and binaries are tracked by the parent inventory. None of the server-only site-secret challenge generation/verification, device hashing or connector trust decisions are ported into the student application.

## Fixture provenance

Copied without modification into `crates/fp-core/tests/fixtures/`:

| Fixture | Read-only source | SHA-256 |
| --- | --- | --- |
| `protocol.json` | `fairplay-windows/shared/test-vectors/protocol.json` | `c45bcc6e34410bd66951b211465544c680d8788c39f8c4d68956a136a2fb4d96` |
| `native-exit-server.json` | `fairplay-windows/shared/test-vectors/native-exit-server.json` | `af74c69963581c696eacaa5d1a196a23258fb80beb3b546bd5505bd557557cc9` |
| `native-exit-vectors.json` | `fairplay/docs/native-exit-vectors.json` | `09dd8c4acab742ccf655773c8db7f0ce61c5c4eac7c15defad1192ea8968f4dc` |

`protocol.json` also includes site-rule cases; those are outside this cryptographic module. `native-exit-server.json` has server-side normalization cases allowing spaces and underscores. C# `NativeExit.ParseLockId` only removes hyphens and uppercases; the Rust client intentionally matches C# and does not claim the server-only normalization cases. Source test keys are public test fixtures and must never become production configuration.

## Review notes

Pure `Verifier::verifies` is a cryptographic primitive, not an unlock verdict. `NativeExitEngine` now performs counted-save-before-compare, cooldown/hour-window checks and authenticated-state rereading through an injected store/trust policy. Production orchestration must supply durable stores and the complete signed context trust gate, then perform an authorized OS release. No current Rust binary uses this primitive to unlock a desktop.

`SignedVerifierReply::verifies_signature` checks cryptographic authenticity and shape only; caller-supplied expected lock/device come from trusted session state. Allowed age is separately computed because trusted signed exam context has not been ported yet. HMAC helpers intentionally preserve byte strings without URL/JSON normalization.


## Portable native lock policy added in round 1

Implemented in `crates/fp-core/src/native_lock.rs`, with 25 tests in `tests/native_lock.rs` ported from the scenarios in C# `NativeLockTests.cs` (`Attempts`, `Stores`, `GuessLedger`, and `Relaunch`). These checkmarks cover pure policy and the injected in-memory test store only.

- [x] Serialize read/count/save through a mutex and release it for PBKDF2. No successful counted save means no comparison and no acceptance. The code is counted even when correct; a successful comparison resets only the current wrong-code cooldown.
- [x] Five wrong guesses start a 300-second wait. The correct fifth guess is accepted; a correct guess during an existing wait is refused. Store-read failure, missing lock, malformed code, missing verifier, invalid clock and untrusted verifier cannot accept.
- [x] Wall rollback extends the cooldown and reanchors last-attempt time. Within a boot, wall fast-forward cannot shorten the monotonic wait. A changed boot restarts the full 300 seconds and supplies a new monotonic anchor.
- [x] Fifteen counted guesses per rolling hour across lock IDs, retained as the newest 15 unique ledger records; each ages out only when both wall time and same-boot monotonic time permit. A high lifetime `attempts` value alone does not refuse the correct code, matching the source's explicit tests.
- [x] Counter-copy stripping removes verifier, signature, verifier creation time and protected boot identity. Merge keeps maximum counters, later waits/retry hold, unioned guess history, primary identity/verifier/boot and primary context when present.
- [x] Missing protected store incurs one penalty and never reconstructs a verifier from the secondary. Different identities require a strictly newer primary generation plus a verifier to count as an interrupted new registration; otherwise the secondary identity wins without a verifier. Repair plans specify which copies need writing.
- [x] Relaunch uses protected boot/sign-in identity, not wall time. A previous boot returns the rebooted decision; same or unknown boot relocks. Watchdog relock overrides the previous-boot decision; missing state during watchdog relock produces a fresh lock without a trusted verifier.
- [x] Re-read after comparison detects deletion, changed lock ID/verifier, and the additional authority changes documented below. Tests mutate state during the unlocked comparison phase.
- [x] Duplicate clock snapshots cannot collapse distinct guesses: a repeated wall-second/boot/monotonic tuple returns `ClockNotAdvanced` before PBKDF2. A fresh monotonic reading works. Concurrent duplicate snapshots perform at most one comparison and one counted write.

### Review corrections and precise differences

C# `NativeExit.Attempt` currently only rechecks lock ID and verifier after PBKDF2. The Rust policy additionally checks generation, signature, verifier creation time, device, saved binding, contest, lock creation time, protected boot and secret-loss flag, then reruns the supplied trust policy on the latest state. Thus an invalid replacement context or changed authority cannot obtain `Accepted` from an older successful comparison. A newly verified context may replace an older one when the authority fields remain unchanged and current trust still passes.

The original three-field `wall|boot|mono` ledger format is retained. No fourth field or persistence-schema extension was introduced. C# deduplicates equal stamps during union; callers normally sample fresh time. Rust explicitly refuses another comparison on a repeated snapshot, which avoids losing a distinct guess through deduplication. The caller should obtain a fresh monotonic reading and retry after `ClockNotAdvanced`.

Wall times in this portable policy are Unix milliseconds, matching the C# persisted converter. Monotonic readings remain finite floating-point seconds bounded to 100 billion seconds (well beyond a physical boot lifetime). A fractional millisecond wait rounds upward, never downward. Invalid/nonfinite clocks are refused; counters use saturating arithmetic rather than overflow. Boot identifiers are bounded to 128 bytes and exclude control characters so a valid generated guess history remains bounded.

The source deliberately accepts a correct code even if the final cooldown-reset write fails: its counted attempt was already saved. Rust preserves this behavior and tests it. If the counted write itself fails, the source-compatible wrong/wait result is returned without comparison. The injected trust function must be a pure check; it can run under the store mutex and must not reenter that engine.

The mutex protects one engine instance, not independent processes. A single production owner or a shared cross-process store gate is still required. The current module emits state/repair/relaunch decisions and has no DPAPI, registry, file-writing, watchdog launch or desktop-unlock side effects.

Known source limits are retained and tested: after a reboot (or lower uptime with the same boot identifier), the guess window uses wall time; a wall fast-forward plus reboot can age out the prior window. Deleting both store copies loses the ledger. Watchdog relock restores a lock but cannot reconstruct deleted historical guesses. These are source limitations, not evidence of completed OS protection.
