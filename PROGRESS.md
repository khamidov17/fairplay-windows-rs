# FairPlay native Windows rewrite

STATUS: IN PROGRESS

## Phase plan and status

1. **Initial inventory complete:** source-mapped C# baseline and Mac 0.9.0 Connect v2 union, test mapping and architecture. C# source reports 0.8.9; its README was stale. Refresh for concurrent source changes each round.
2. **In progress:** portable core has crypto, Connect scope/wire/Exit, native exit accounting/reconciliation, update, keyboard, event and clock policies. Existing cross-language vectors and rejection paths are covered. Native OJ signed contexts, configuration, transport, full exam state machine and many baseline policies remain.
3. **Initial Windows adapter only:** NCrypt/CNG device keys implemented and Windows tests authored. Win32/WebView2 shell, protected stores, identity migration, guard, watchdog and runtime updater remain unimplemented.
4. **Not started:** complete flows against an isolated local copy of the real FastAPI server over HTTP and HTTPS, then real Windows integration/UI tests. The development harness supplies signing/verification/policy commands but performs no network or lockdown actions.
5. **First-slice review only:** independent review corrected concrete URL and origin bugs; parent review strengthened native-exit race handling. Full application review, installer/feed, download size and memory gates remain outstanding. Mark DONE only after every gate passes.

## Working constraints

- Work and commits stay in this repository; never push or contact deployment hosts or GitHub.
- `../fairplay-windows` and `../fairplay` are read-only evidence. No edits or execution that writes into either tree.
- Do not read or execute anything under `~/.claude`, `~/.agents`, `.claude/skills` or `agents/`.
- Use `$CARGO_HOME/bin/cargo`; native tests on macOS, Windows cross-check and clippy, Windows CI for real Windows execution.
- No production exam application will be claimed until actual lockdown and recovery are implemented and tested.
- Code is kept free of comments. Documentation carries source references and rationale.

## Team and ownership

- Coordinator: workspace, update/input policies, integration, CI, validation and commits.
- Protocol agent: C#/server crypto formats, fixtures, protocol tests and inventory.
- Connect agent: Mac Connect v2 wire, URL scopes, ticket/leave/Exit policies and inventory.
- Windows inventory agent: complete C# source coverage, parity checklist, architecture and independent review.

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
- [x] Portable native-exit engine and dual-store reconciliation: counted save before comparison, five-wrong cooldown, rolling-hour cap, repeated-clock refusal, stale-authority recheck, merge/penalty and relaunch decisions; 25 tests with injected stores. No durable native store or OS release is supplied.
- [x] Connect request/state proof binding, increasing timestamps, origin-bound challenge/ticket/deep-link handling, preserved query bytes, strict SSO scope, allowed-site policy, monotonic Exit and pending-leave signing/ack policy.
- [x] Pure Windows update answer/version/hash/location checks and lock/binding/preview/install gates; no downloader or install side effects.
- [x] Keyboard shortcut, AltGr, reload/accessibility/input-language decisions and allocation-free swallowed-key bookkeeping; no OS hook is installed.
- [x] Event attribution and navigation readiness; server-observation clock independent of later wall-clock changes. Transport authentication, queue persistence and Windows sleep behavior remain outside this slice.
- [x] Bounded development harness commands for signing, state verification, update inspection and Exit evaluation, including process-level tests and error redaction.
- [ ] Windows CNG runtime acceptance: adapter and eight tests are present and cross-compiled, but no Windows test execution has occurred.
- [ ] CI execution and development ZIP validation: workflow and PowerShell script authored and reviewed, YAML parsed locally; neither CI nor PowerShell packaging has executed here.

## Review decisions

- `fp-core` and `fp-harness` forbid unsafe code. `fp-windows` contains the narrow unsafe NCrypt adapter; key handles are thread-bound and freed with RAII.
- CNG creation tries TPM then software provider, denies private export, checks readiness before publishing the record, and preserves an existing identity. C# BOM/CRLF metadata is accepted. Atomic non-overwriting publication handles concurrent initializations; power-loss durability and actual TPM behavior are still unverified.
- Connect review corrected literal `+` decoding, case-insensitive custom-link hosts and authoritative frame security origins. The Windows adapter must supply actual frame provenance and request generations.
- Native exit policy uses a rolling 15-guesses/hour ledger across lock IDs, not a lifetime 15-guess lockout. It counts before PBKDF2, retains cooldown/rollback/merge rules and rechecks identity/trust after computation. Native persistence and trust/context adapters remain mandatory before it can release anything.
- Pure `VerifiedStatus` and code-check results cannot alone establish live Windows lock ownership or durable offline leave. Future orchestration must bind attempt/generation and persist before release.
- Update URL parsing deliberately rejects backslashes and feed query parameters; optional server hash absence is not evidence that a package is authentic.
- The CI package is explicitly a **development harness ZIP**, not an exam installer or substitute Velopack feed. It emits artifact hashes and size metadata without asserting the final application meets the size/RAM target.

## Decisions

- Portable core has no Win32 calls or unsafe code. Platform enforcement and persistence are separate trust boundaries.
- Use RustCrypto implementations with supplied cross-language vectors, not home-grown cryptographic primitives.
- Retain four-part Windows version semantics and server-first update policy.
- Commit small reviewable milestones. Do not create placeholder implementations for missing runtime paths.

## Evidence and open problems

Final combined validation: **99 native tests pass**, Windows `check --all-targets` passes, native and Windows `clippy --all-targets -- -D warnings` pass, and formatting passes. The native release harness builds and its subprocess smoke test passes. The eight Windows-only CNG tests compile but have not run. See `docs/validation-round-1.md` for exact commands and test breakdown; raw logs are under ignored `out/validation/`.

- Repository was empty at round start; no previous PROGRESS.md.
- Toolchain observed: cargo 1.100.1; native aarch64-apple-darwin and x86_64-pc-windows-msvc targets installed.
- Windows cannot execute locally on this macOS host. Cross-compilation checks are not runtime validation.
- Exact packaging size, WebView2 host RAM, installer migration and Windows lockdown remain unmeasured.
- Local commits are blocked by the supplied sandbox: `.git` is explicitly read-only and `git add` fails creating `.git/index.lock` with `Operation not permitted`. Approval policy is never; no permission escalation is available. Work remains in the working tree until Git metadata is writable.
- The original Cargo cache is also read-only. `tools/cargo.sh` retains the supplied toolchain while moving its cache inside the repo. It explicitly selects rustc/rustdoc because the inherited PATH otherwise selects Homebrew Rust without the Windows target.
- Source drift observed during this round: `fairplay-windows/Directory.Build.props` changed after the initial inventory hash (new satellite-resource/runtime-diagnostic packaging reductions). The original hash is retained as snapshot evidence; re-inventory this and new packaging docs next round. No listed C# application source changed in that scan.
- The available system Python lacks FastAPI, uvicorn, SQLAlchemy, httpx and cryptography. No source server was started, no remote service contacted, and no live-server E2E claimed.

## Next run first

1. Read this file plus `docs/review-round-1.md`; run the four commands in README using `tools/cargo.sh`. Check the source inventory against both read-only siblings, especially changed/new packaging files and incoming C# Connect work.
2. If the environment permits Git metadata writes, commit the untracked round-1 work locally before expanding it. No commit was possible in this sandbox. Suggested milestones: inventory/architecture; portable core and fixtures; CNG adapter; harness/CI/handoff. Do not push.
3. Finish the native trust boundary: signed OJ context/release/device binding, trusted verifier age/lock rules, release configuration/pins and monotonic OS clock. Implement DPAPI primary plus registry counters and durable repair/readback around the tested core; add store-failure/crash/race tests before wiring an exit to OS unlock.
4. Add Connect attempt/request-generation orchestration and an owner-only durable pending-leave store, with persistence-before-offline-release and serial replay before new attempts. Then build the Win32/WebView2 host and guard/watchdog on these verified boundaries; retain every W01–W61 requirement.
5. Prepare a local server fixture with every writable path redirected into this repo, using the actual server and its tests. Install/use an explicitly local Python environment when available; never start it against default production services. Drive HTTP and HTTPS flows using the harness, then replace simulated effects with real Windows tests.
6. Run Windows CI/device tests when separately authorized to interact with GitHub or supplied a local Windows runner. Keep runtime-only CNG/TPM, shell, lockdown, installer/update and memory/size checkboxes empty until observed passing.
