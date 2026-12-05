# FairPlay native Windows rewrite

STATUS: IN PROGRESS

## Round 2 result

This round extends the tested portable core with signed native-context trust, request-bound Connect orchestration, and Windows protected storage adapters. Actual copied-server HTTP and certificate-verified HTTPS flows now exercise Rust protocol and lifecycle logic. The native shell, OS lockdown, guard/watchdog, production transport, installer and updater are still missing. No production exam application or whole-feature parity is claimed.

**Final validation: 144 native tests pass; Windows all-target check and native/Windows clippy pass with warnings denied; formatting passes; five Python isolation/cleanup tests pass. Actual server fixtures passed 49 assertions over HTTP and 49 over certificate-verified HTTPS.** All 26 Windows-only test functions compile but remain unexecuted. See `docs/validation-round-2.md` and `docs/review-round-2.md` for evidence and limitations.

## Phase plan and status

1. **Inventory refreshed:** all 385 original hashes rechecked; current C# Connect additions mapped in `docs/source-refresh-round-2.md`. `docs/source-additions-round-2.tsv` expands the source inventory, including previously unlisted server files. Original snapshots remain intact. Late source drift advanced C# to 0.9.0, added Connect shell/coordinator/polite-close files and changed server exam protection. See `docs/source-drift-round-2-final.tsv`; recheck this active work next round.
2. **Portable core in progress:** crypto, Connect scope/wire/Exit/lifecycle, signed OJ context/session/verifier trust, native exit accounting/reconciliation and C# storage codec, update/input/event/clock policies implemented with focused tests. Configuration/pins, complete managed-exam API/state/bridge/outbox and remaining baseline policies are open.
3. **Windows infrastructure in progress:** CNG identity plus DPAPI protected-file/registry native-lock store and DPAPI pending-leave store implemented. Real OS acceptance, identity/legacy store migration, Win32/WebView2 host, guard/watchdog and updater are open.
4. **Local real-server slice implemented:** actual FastAPI sources copied read-only into isolated repository-local fixtures, exercised over HTTP and certificate-verified HTTPS. Rust signs/verifies requests and drives lifecycle, with simulated lock acknowledgment and an explicitly in-memory pending store in the harness. No browser/connector installation, actual Windows enforcement or restart/power-loss flow has run.
5. **Focused slice review complete:** cross-agent review fixed signed Started leave acceptance, delayed native-context expiry and same-lock lost-secret rollback. Whole-app review, production installer/feed and measured Windows size/RAM gates remain open.

## Working constraints

- All writes stay in this repository; both source siblings are read-only. Do not push or contact deployment hosts, production services or GitHub.
- Do not read or execute anything under `~/.claude`, `~/.agents`, `.claude/skills` or `agents/`.
- `.git` is read-only by task instruction. Do not attempt commits; the coordinator commits checkpoint work. No commit or push was attempted in round 2.
- Use `tools/cargo.sh` to select the supplied `$CARGO_HOME/bin` compiler and repository-local crate cache; inherited PATH otherwise selects the wrong compiler.
- Use dev builds on this Mac. Dev/test profiles now set `debug = 0` and `incremental = false`. Check `df -h .` before builds; stop building below 2 GiB free. Round 2 cleaned obsolete Cargo outputs; available space fluctuates with other activity and was 2.2 GiB at the lowest full-test start; the final disk check reported 4.3 GiB free.
- Code stays free of comments. Documentation holds source references and rationale.
- Only mark a whole parity item complete after implementation and its required runtime/end-to-end tests pass. Never write STATUS: DONE until the full mission passes review.

## Round 2 team

- Coordinator: source drift, smaller build profiles, real-server fixture/HTTP+HTTPS driver, integration, workflow/package updates, final validation and handoff.
- Native trust agent: OJ envelope/session/verifier policy, captured C# vectors, independent Connect/storage and server-isolation review.
- Connect agent: attempt/request-generation coordinator, pending queue gate, persistent bounded development driver, native trust peer review.
- Windows agent: shared protected-file primitives, native DPAPI/registry transactions, pending DPAPI store, portable C# codec, rollback correction and Windows runtime tests.

## Parity checklist

Detailed source-mapped checklists are in `docs/parity-windows.md` (61 groups and every one of 132 C# project files), `docs/parity-connect.md` (including security sections A–P) and `docs/parity-protocol.md`. They are part of this root checklist. `docs/source-inventory.tsv` records 385 initial source/config/test/asset hashes. An unchecked item is not complete. Pure policy tests do not prove desktop or server integration.

- [x] Initial C# source inventory and test mapping; all listed source records rehashed, one concurrent packaging change identified.
- [x] Initial Mac 0.9.0 Connect v2 inventory and test mapping.
- [ ] Signed app requests/verdicts, per-device proofs and server clock.
- [ ] Native exit code verification, escrow, signed registration/release and durable tamper recovery.
- [ ] Connect discovery, origin-bound challenges, signed tickets, lock acknowledgement and state polling.
- [ ] Connect signed hand-in/leave, Exit rules, pending offline leave and restart recovery.
- [ ] HTTP/HTTPS exam equivalence, strict sign-in scope, start page and connected-site UX.
- [ ] Managed exams, sealed answers, bridge, events/outbox and network recovery.
- [ ] Win32 shell, Edge WebView2, all existing modes and dialogs, file/download/clipboard restrictions.
- [ ] Native keyboard/desktop/window/process/session lockdown and restoration.
- [ ] VM/remote/VPN/security checks and device preview.
- [ ] Guard/watchdog identity, crash handling, protected journals and restoration.
- [ ] Update contract, minimum versions, package hashes, install/apply constraints and feed.
- [ ] Windows installer, asset manifest, WebView2 prerequisite and upgrade migration.
- [ ] Local real-server HTTP and HTTPS full-flow tests.
- [ ] Windows end-to-end tests and independent review.
- [ ] Measured download under 20 MB and host-process RAM comparison.

## Implemented portable components

These checkmarks apply only to the named component and its local tests, not to its eventual native integration. The larger feature groups above remain unchecked until end-to-end parity exists.

- [x] Exact app request HMAC, offline/native exit code derivation, P-256 proof format, X25519/HKDF/ChaCha escrow, PBKDF2 and signed verifier parsing, sealed-answer payload creation; unchanged shared fixtures and negative cases.
- [x] Portable native-exit engine and dual-store reconciliation: counted save before comparison, five-wrong cooldown, rolling-hour cap, repeated-clock refusal, stale-authority recheck, merge/penalty and relaunch decisions; 25 tests with injected stores. Round 2 supplies a Windows durable-store adapter; Windows execution and OS release integration remain open.
- [x] Connect request/state proof binding, increasing timestamps, origin-bound challenge/ticket/deep-link handling, preserved query bytes, strict SSO scope, allowed-site policy, monotonic Exit and pending-leave signing/ack policy.
- [x] Pure Windows update answer/version/hash/location checks and lock/binding/preview/install gates; no downloader or install side effects.
- [x] Keyboard shortcut, AltGr, reload/accessibility/input-language decisions and allocation-free swallowed-key bookkeeping; no OS hook is installed.
- [x] Event attribution and navigation readiness; server-observation clock independent of later wall-clock changes. Transport authentication, queue persistence and Windows sleep behavior remain outside this slice.
- [x] Bounded development harness commands for signing, state verification, update inspection and Exit evaluation, including process-level tests and error redaction.
- [ ] Windows runtime acceptance: CNG and durable-store adapter tests are authored and cross-compiled, but none have executed on Windows.
- [ ] CI execution and development ZIP validation: workflow and PowerShell script authored and reviewed, YAML parsed locally; neither CI nor PowerShell packaging has executed here.

## Round 2 implemented component checkpoints

These are component-level claims. Full desktop/server feature groups above remain unchecked.

- [x] Bounded signed OJ context verification, current-request nonce/device/session/lock binding, live-versus-stored type separation, terminal clock exception, acceptance-time expiry recheck and verifier age/deadline trust policy. Captured C# active/release vector bytes and negative tests pass locally. See `docs/native-trust-round-2.md`.
- [x] Connect attempt/request generations, one-poll scheduling, bounded ticket retries, echoed nonce/HMAC checks, timeout and stale-callback refusal, confirmation recheck/cancel, native-ack gate and one-shot release action. Tests run with injected clocks/stores. See `docs/connect-session.md`.
- [x] Pending queue persistence-before-release, readback/CAS failures, strict corrupt/capacity handling, serial replay, fresh signatures and full-record acknowledgment binding; portable fault-injection tests pass.
- [x] Native lock JSON codec compatible with current C# PascalCase/base64/Unix-time fields; malformed/oversized/future data is refused. Same-lock secret-loss state cannot be cleared by restoring an older primary; fresh higher-generation registration still reconciles. Portable tests pass.
- [x] Bounded persistent `connect-driver` harness around the actual coordinator, with process tests. Its memory store and lock acknowledgments are deliberately simulated and disclosed in protocol/docs/artifact metadata.
- [x] Actual local-server protocol and lifecycle flows over HTTP and certificate-verified HTTPS: create, lock/ticket gating, progress, hand-in, early leave, offline timeout/save failure/replay/reentry, server deadline and update contract. This covers only the stated harness boundary.
- [ ] Real Windows acceptance of DPAPI current-user encryption, owner/SYSTEM DACL, byte-lock transaction lifetime, write/flush/replace/readback, registry recovery and pending CAS storage. Tests compile; cannot execute on macOS. See `docs/native-store.md` and `docs/pending-store.md`.
- [ ] Windows development ZIP execution: workflow now builds/packages both harness binaries with limitations and hashes; no CI dispatch or PowerShell packaging occurred here.

## Decisions and review limits

- Portable crates forbid unsafe code; CNG, DPAPI, registry/file locks and ACL calls are isolated in `fp-windows`. Native storage transactions hold a process-wide file lock through count/compare/recheck, not only individual reads/writes.
- `VerifiedStatus`, `SessionAction` and code-check results alone do not prove live OS ownership. The future shell must recheck the matching native owner/generation immediately before releasing, and coordinate durable recovery/watchdog state.
- Stored OJ contexts may extend verifier trust; only a freshly nonce-bound live context can drive session release. Verified live contexts are checked again at acceptance.
- Connect only treats signed Submitted/Ended as leave receipts. Signed Started/Progress retains the lock even though the inspected C#/Swift clients formerly accepted Started. The real server only returns terminal successful leave receipts.
- Same-ID `secret_lost` survives dual-store reconciliation and strips verifier/boot authority. Both current copies must save/read back before ordinary native-store success. Final code-counter-reset failure still follows the baseline after the guess was durably counted; Accepted is not itself OS release permission.
- Pending stores refuse unreadable/corrupt/duplicate records and full queues instead of silently dropping evidence. The Windows pending format is encrypted with a separate DPAPI entropy domain. Plaintext C#/Mac pending-file migration is intentionally not automatic and is still required before upgrades.
- File ACL and reparse checks do not establish a complete filesystem namespace defense against a hostile same-user process. All cooperating instances must use the same trusted application-data paths. The old C# app does not participate in the new byte lock and must be stopped before migration.
- The local server fixture copies actual source and records hashes; it uses a minimal environment, random test credentials, local SQLite, no Redis/GitHub/external integrations, and loopback-only Python audit guards with explicit asyncio. This is defense in depth, not an OS network sandbox. The HTTPS fixture validates its generated CA/IP certificate.
- No Windows executable size, installer download size or host RAM measurement is possible from this macOS validation. The development harness is not a production installer/feed. New C# package-size numbers are source-reported, not remeasured here.

## Late source changes affecting the next run

- The actual server now defaults discovered exams to protection off. In the tested snapshot it imports the new teacher exam router but does not mount it. The fixture uses that API when present and otherwise seeds protection in its own isolated SQLite database; dashboard integration is not validated. Repeat against a stable completed source snapshot first.
- C# is now 0.9.0. New shell views, `ExamLockCoordinator`, `ExamExitController`, `PoliteLock`, `ClipboardKeeper` and `NavMethod` arrived after the initial round-2 inventory. Existing guard changes now consume explicit per-process consent for polite Connect closing and never force those processes. The final drift file records paths/hashes; review these latest sources before implementing the Rust host.

## Next run first

1. Read this file, `docs/validation-round-2.md` and `docs/review-round-2.md`; check disk space and run the README checks. Refresh original and round-2 source inventories, including current C# Connect integration and packaging changes.
2. Have the coordinator checkpoint this work. Do not attempt Git writes in this sandbox. Suggested checkpoints: source/build-profile refresh; native trust/codec; Connect coordinator/driver; protected Windows stores; local server fixtures and evidence.
3. Execute all Windows adapter tests on an explicitly supplied Windows runner or authorized CI. First inspect ACL-setting access rights, DPAPI provider behavior, file replacement/flush, process-kill gate recovery, registry faults, pending CAS/restart and actual C# record migration. Cross-checks are not substitutes.
4. Implement release configuration/pins, trusted transport including Windows proxy/PAC behavior, OS clock/boot/session identity, and device identity migration. Bind native-context trust and counted code checks to durable stores and live OS owner; implement registration/retry/recovery ordering before any unlock effect.
5. Build the Win32/WebView2 host plus guard/watchdog and restoration journal around these boundaries. Preserve all W01-W61 and Connect A-P requirements, including genuine frame provenance, visible Exit/Quit, signed-release timing, old/new process exclusion and emergency restoration.
6. Integrate `WindowsPendingLeaveStore` with the Connect coordinator, add explicit legacy plaintext migration, network-change/startup replay and actual Windows failure/crash tests. Ensure multiple app instances cannot race creation with another process's new pending leave; store CAS alone does not provide whole-app ownership.
7. Extend actual server tests to managed exams, OJ registration/release/native exit, real connector/exam pages and browser SSO. Replace simulated native acknowledgment and memory persistence with actual Windows adapters. Then finish installer/Velopack-compatible updater feed, end-to-end review, measured download under 20 MB and host RAM comparison.
