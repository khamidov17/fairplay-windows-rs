# Round 1 independent review

Scope: portable input/update/clock/event modules, Connect URL/scope/wire/exit modules, crypto primitives and the initial Windows CNG adapter, compared against the read-only C# and Swift sources. This is a focused review of the first implementation slice, not the final whole-app line-by-line/end-to-end review required by the mission.

## Findings corrected during this round

| Finding | Correction | Regression evidence |
|---|---|---|
| Custom `fairplay://` query was decoded as HTML form data, changing literal `+` to a space and rejecting or changing nested signed exam addresses. Swift URLComponents does not use form decoding. | Decode percent escapes without replacing plus. | `review.rs::custom_scheme_query_is_not_form_urlencoded` |
| Custom-scheme host `OPEN` was compared case-sensitively while the Mac lowercases it. The standard URL crate does not canonicalize all custom-scheme hosts like HTTPS hosts. | Case-insensitive comparison of the known `open` host. | `review.rs::custom_scheme_host_is_case_insensitive_like_mac` |
| Sign-in actions lacked the Mac's authoritative frame security origin. An inherited-origin `about:blank` SAML form could not be recognized from its source URL; a future adapter could accidentally substitute the top page's origin. | Optional explicit source origin takes precedence over URL fallback; opaque origins carry no authority. | `review.rs::saml_forms_use_authoritative_frame_origin_even_for_about_blank`, `opaque_frame_origin_cannot_borrow_top_page_saml_authority` |

The four independent review tests pass after the Connect corrections. Run with the repo-local cargo cache when the configured toolchain cache is read-only:

```
./tools/cargo.sh test -p fp-core --test review
```

## Confirmed constraints for the CNG implementation

C# `CngDeviceKey` uses a named P-256 signing-only nonexportable user key, TPM provider before software provider, `device-key-name` record, SPKI DER public key and RFC3279 DER signature. Device id is the first 20 bytes of SHA-256(SPKI), lowercase hex. The signed bytes carry the `fp-device-v1|` domain prefix. Raw NCrypt r||s signatures must become DER before sending. An existing record whose key vanished must fail rather than silently create a new identity. A newly made key must be deleted when readiness signing or record persistence fails.

The initial Rust adapter's handle ownership, public-blob validation, SPKI construction and raw-signature conversion follow these constraints. The final follow-up review included the readiness correction: create, finalize, export and readiness sign/verify now succeed together before the provider is accepted, so a readiness failure can fall back to the next provider and the newly created key is marked for deletion. Actual TPM and software provider behavior remains a Windows runtime test obligation.

## Remaining integration obligations

- A verified Connect status currently records verified state/time/list but must still be delivered only to the attempt/request generation it was verified for. The API/orchestrator must bind these lifetimes explicitly; private constructor fields alone are insufficient to prevent mixing two valid attempts.
- The Windows WebView2 adapter must obtain genuine frame origin/navigation identity/redirect events. A caller-supplied source URL is not proof of frame origin; `AllowPending` must not commit until the corresponding real redirect is confirmed.
- Raw JSON body size and response parsing limits need enforcement before allocating unbounded server-controlled strings. Portable verification of an already-built `serde_json::Value` is not an HTTP size limit.
- Native verifier primitives and the portable native-exit engine do not yet supply the complete signed-context trust policy, durable dual stores, cross-process coordination or OS release. Guess-ledger/cooldown/reconciliation policies were added later in this round and are tested with injected stores. Do not expose the low-level verifier as an unlocked-by-code decision.
- Match Windows system proxy/PAC authentication and certificate chain pin semantics before selecting transport. Cross-compilation alone cannot test them.
- The old C# policy-journal write-error and watchdog invalid-release-config fallback weaknesses are documented in `parity-windows.md`; avoid carrying them into Rust.
- No full Windows shell/guard/watchdog/updater runtime, installer migration, real local-server flows or memory measurements were reviewed as complete in this slice.

## Final focused follow-up review

Read every line of `fp-windows/src/cng.rs` and the portable `clock.rs`, `events.rs`, `input.rs`, `update.rs` implementations, with their tests, after the readiness fallback correction. No additional definite unsafe acceptance or new source-parity defect was found in this slice. This is not a claim that the unfinished application is secure or that all lifetime interactions have been exercised.

| Area | Review result and exact boundary |
|---|---|
| CNG handles and wire format | Owned provider/key handles close on error; newly created keys are marked for deletion until publication succeeds. The key wrapper is not Send/Sync. Public export checks P-256 blob magic, length and point validity before DER SPKI; fixed-width NCrypt signatures become DER. The software key test checks proof verification, persistence and refused private export. Native provider behavior has only been cross-compiled here. |
| Existing identity records | A bounded read accepts the C# UTF-8 BOM and CRLF form. Invalid UTF-8, oversize, extra lines, unsupported providers, embedded NUL and malformed names fail without regeneration; a missing named key also fails. The record is metadata, not a separately authenticated same-user tamper boundary. Legacy device-id preservation remains a separate identity-resolution responsibility. |
| Record publication | Exclusive temporary file creation, file flush and non-overwriting hard-link publication prevent concurrent writers replacing the winner. A losing initialization opens the winner and deletes its own newly made key. Tests cover direct publication contention and four concurrent software-provider initializations. There is no injected process-kill or power-loss test, and no explicit directory-entry flush; do not describe this as a fully crash-transactional identity store. Killing the process between CNG creation and publication may leave an orphan key. |
| Keyboard policy | Pure decisions preserve C# escape chords, clipboard variants, native reload/VPN behavior, AltGr character handling, accessibility dispatch and swallowed-key repeat/release bookkeeping. The future hook must still dispatch emergency exit separately, swallow physical accessibility chords while launching allowed helpers, handle key-up, validate injected probes and enforce hook liveness. These pure tests do not demonstrate actual Windows lockdown. |
| Events and page readiness | Bound events remain attributed to their original exam; unbound events cannot cross lock generations. Superseded navigation completion cannot restore readiness for a different document. The future queue must capture credentials/generation when raised, apply the keep policy, and implement bounded delivery and retries. Page readiness is an orchestration input, not proof of an authenticated page. |
| Clock | Trusted observation plus monotonic elapsed time is independent of subsequent wall-clock changes; reversed monotonic inputs and arithmetic overflow fail. Caller must observe only authenticated server responses. Windows suspend/resume timing has not been compared at runtime to the C# GetTickCount64 contract. The informational skew threshold rounds to milliseconds. |
| Update contract | Same-host checks, permitted HTTP development mode, no userinfo/fragment, advertised digest normalization, minimum/latest ordering and exam-bound/preview/install gates match the reviewed source contract; rejecting backslashes and feed query parameters is stricter. Same hostname with a different port is intentionally allowed by the C# baseline. A missing advertised package hash means this optional cross-check has nothing to compare, not that the package has been verified. |
| Update integration | Feed/package verification, redirect restrictions, installed-layout detection and a fresh unlocked-state check immediately before apply are still required. The compatibility version parser is not strict SemVer. `full_package_name` is a string formatter, not filename validation: never use arbitrary version text as a filesystem path. No downloader or updater exists yet, so no untrusted filename reaches a file-write sink in this slice. |

Four additional Windows-only tests were added inside the CNG test module:

- `csharp_bom_and_crlf_record_reopens_the_same_signing_identity`: rewrites a real software key's record into the C# encoding/newline shape, then checks the same public identity and a valid proof without rewriting the record.
- `malformed_key_records_remain_unchanged_and_never_generate_identity`: malformed byte records remain unchanged and leave no new file artifacts.
- `concurrent_record_publication_has_one_complete_winner`: eight simultaneous writers produce one whole record and no leftover temporary files.
- `concurrent_initialization_reuses_the_published_key`: four simultaneous initializations all sign correctly with the same published public key.

The BOM/CRLF test models a C# record; it does not execute C# and export a record from the old app. Tests use the software provider, not a TPM. Provider-created-but-readiness-sign-fails injection and enumeration of orphaned losing keys are not covered. Cross-compiling these tests cannot establish runtime success.

The Windows workflow and development packaging script were also read. They build/check/lint/test on Windows, package the harness with both fixture collections and record size/hash metadata. They do not produce a production installer or updater feed, and their metadata states this limitation. CI has not been dispatched. The original 385-file inventory snapshot is preserved; a later source-tree check by the root agent observed a changed `Directory.Build.props` from the other team, so that file must be revisited before release packaging parity is signed off. The 192 MB installed / 79 MB download baseline is user-supplied, not measured in this round.

Follow-up verification on macOS: `./tools/cargo.sh test -p fp-core --test input --test update --test events_clock --test review` passed all 19 tests. `cargo check -p fp-windows --all-targets --target x86_64-pc-windows-msvc` with the supplied stable compiler passed, including the eight Windows CNG tests. `./tools/cargo.sh clippy -p fp-windows --all-targets --target x86_64-pc-windows-msvc -- -D warnings` passed. These are the review checks, not a replacement for the root agent's final whole-workspace validation.
