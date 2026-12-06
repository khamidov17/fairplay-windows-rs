# Native Rust architecture and migration plan

Round9 assembles one production Windows application from ten crates. The source-mapped design is implemented across the App, native shell, Windows adapters and helper; portable and cross-target validation is recorded in validation-round-9.md. Actual Windows runtime, configured installer migration, institutional integration and footprint acceptance remain open. Older round-specific documents are historical checkpoints.

The required behavior is the union of the current C# app and Mac0.9.1 Connect/generic/browser behavior, including the concurrent site-declared extension recorded in source-refresh-round-9.md. PROGRESS.md and the Windows/Connect/protocol checklists determine completion; implementation alone does not establish runtime parity.

## Crates and responsibilities

| Crate | Platform | Responsibility | Boundary |
|---|---|---|---|
| fp-core | Portable | Wire types, cryptography, configuration, URL/bridge policy, Connect/native verification, schedules, recovery codecs, assets and deterministic checks | No Win32/COM; explicit clocks, stores, keys and transport |
| fp-session | Portable | Managed/native session ownership, sealed answers/outbox, generic leave, parked site browser and homework policies | Typed signed results and attempt/generation checks; no OS effects |
| fp-modes | Portable | Per-mode navigation/resource/download/file/clipboard policy, reference tabs and university sign-in scope | View purpose and validated scope determine permissions |
| fp-app | Portable orchestration plus Windows adapters | App event loop, jobs/timers, lock ownership, all exam modes, bridge, diagnostics, drafts/remember, VPN and update UI | Host mutex serializes authorization; deferred work rechecks owner/source/generation; terminal shutdown discards callbacks |
| fp-windows | Windows | CNG/DPAPI, certificate/identity/mTLS/API transport, private files, journals, process/lease identity, clock/check observations and helper primitives | Narrow unsafe/RAII boundary; cancellation and process/file lifetime checks |
| fp-lockdown | Portable effects engine plus Windows adapters | Hooks, desktop host, foreground/window/process guards, clipboard/capture, settings and ordered restoration | OS changes have restoration evidence; page state never grants release |
| fp-shell | Windows executable and UI library | Win32 controls/dialogs, WebView2 STA, source/frame provenance, persistent/private profiles, certificate/cookie broker, asset streaming, loading and parking | COM stays on the UI thread; map shell IDs to App IDs and recheck App authority at sensitive effect boundaries |
| fp-watchdog | Windows executable | Parent image/session/creation-bound liveness, inherited release pipe, restoration/relaunch and durable missing/kill reports | Independent process; embedded pinned destination and helper identity; marker URLs carry no destination authority |
| fp-update | Portable policy plus Windows package/apply adapters | Answer/cache/feed/hash checks, public/dev sources, consented stage/apply, setup/uninstall/migration/rollback transactions | Installed copies only; lock/bound/preview/instance gates, authenticated transport, verified package and original-desktop handoff |
| fp-harness | Portable test executables | Core/coordinator/flow drivers and explicitly opt-in actual-App driver for isolated copied-server scenarios | Simulated OS/browser/storage clearly disclosed; never packaged as the production app |

A separate guard process is not a prerequisite for parity: the C# `FairPlay.Guard` project is a library referenced by shell and watchdog, while `FairPlay.Watchdog` is the helper executable. A managed LocalSystem service is outside the baseline. Keep OS adapters separate enough to run fault-injected tests without activating real lockdown.

Prefer one reusable WebView2 environment per compatible profile and the minimum set of controllers. WebView2's Evergreen runtime remains external/shared; the Rust host removes .NET/WPF but does not remove Chromium child-process memory. Native controls can use standard Win32 controls and custom drawing for the small toolbar/dialog surface. Avoid embedding a second web UI engine or a large GUI runtime just for the toolbar.

## Data and trust flows

```mermaid
flowchart TD
    Page[Untrusted exam page and subframes] -->|bounded messages with origin/frame provenance| UI[Win32 shell STA]
    UI --> App[App event loop and Host authorization]
    App --> Core[Portable policy and verification]
    Core -->|typed lock or release decision| App
    App --> Guard[Win32 guard effects]
    Guard --> Journal[Durable restore journal]
    UI -->|authenticated native API| API[FairPlay / OJ / Connect server]
    API -->|signed envelope| Core
    Core --> Store[DPAPI state + registry counters]
    UI -->|inherited release pipe| Watchdog[Independent watchdog]
    Watchdog -->|restore then relaunch after abnormal death| UI
    API -->|same-host update contract| Update[Update policy and package verification]
    Update -->|only after safe state recheck| Apply[Normal-desktop apply]
```

The shell owns the current lifecycle and lock generation. Browser content can request actions; it cannot set trusted lock state or assert completion. A URL resembling a finish page is an observation for the relevant protocol, never a universal release capability. C# owned exam, native OJ, Canvas, Connect v2 and device test remain distinct modes with explicit transitions. Connect's acceptance of HTTP exam sites does not weaken release API TLS requirements or other protocols' navigation restrictions.

Use verified wrappers whose constructors are private to signature/policy verification code. A `VerifiedContext` records request nonce, device, exam/session/lock identity, authority/key and time check. An arbitrary deserialized JSON struct is not a `VerifiedContext`. Persist the original signed envelope when offline validation needs it; never reserialize a payload and assume its signature applies to reconstructed bytes.

Cryptographic expectations come from existing vectors and exact server source. Reuse audited crates for HMAC/SHA, PBKDF2, P-256, Ed25519, X25519, HKDF and AEAD as required, and compare their serialization against fixtures. Do not invent a shared canonical JSON rule for protocols that sign raw payload bytes. Secrets should have explicit ownership and zeroization; Debug and error formatting must not expose keys, codes, tokens, CSR private material or payloads containing answers.

## Lifecycle and concurrency

The Win32/COM STA owns every WebView2 environment/controller and HWND. Network, hashing, PBKDF2 and process scans execute away from the UI thread. Workers return bounded immutable results tagged with lock generation, request id, document generation and binding. The shell compares those tags before applying them. This guards against an old signed response unlocking a later exam, an old frame getting a new token, or a callback dereferencing a disposed controller.

An explicit transition reducer should produce effects such as `PrepareEscrow`, `PersistPreparedLock`, `AcquireGuard`, `StartWatchdog`, `Navigate`, `QueueLeave`, `RestoreGuard` and `DeleteLockState`. Results return as events. Do not model a security transition as a set of unrelated booleans changed by callbacks. Releasing should be a single idempotent transition that retires browser/renewal work, restores the OS and clears the appropriate durable state in the defined order. A modal exit prompt has no release authority; if remote release wins while PBKDF2 runs, the prompt must close and its completion must be discarded.

Native first-lock ordering is strict: establish identity and readiness; validate helper; create escrow and receive signed verifier; persist and read back protected state; acquire hook/desktop lock; bind/watch. Failures before lock clear partial state and report that the PC is unlocked. Recovering an existing lock has different semantics: hook/browser initialization failure must not silently discard the lock or make an untrusted code valid.

Hook callbacks never block on UI, filesystem, network, process enumeration or crypto. Dedicated hook threads own message loops and native callbacks until joined. CNG/certificate objects need clear clone/ownership semantics during certificate renewal; late requests may still use the old certificate. A stop operation signals workers, rejects new work and joins/awaits in-flight uses before freeing native resources. Timers are single-flight per request class; timer tick coalescing is explicit.

Use monotonic elapsed time for cool-down, retry, preview and receipt age where specified. The Windows monotonic adapter must count sleep for deadline failsafe; ordinary Rust `Instant` behavior must be verified on Windows rather than assumed equivalent to the C# `GetTickCount64` contract. Server-synchronized time signs API calls. Wall-clock changes do not create additional exit guesses or override verified binding.

## OS effects and persisted data

Keep existing user-visible storage layout compatible where migration is required, but version Rust records explicitly. Read C# records only through validated parsers. Never trust registry-only verifier, boot or expiry values. Maintain native protected primary and counters-only secondary with generation/counter/guess-log merge and rollback rules. An atomic-write helper should write a new file in the destination directory, flush it, replace atomically and verify required data before reporting persistence success.

Registry restoration records retain exact value type, value and original absence. A durable write must succeed before its corresponding mutation. Retry failed restoration entries instead of deleting evidence. Restrict restoration paths/registry keys to owned allowlists so a writable journal cannot become an arbitrary registry-write primitive. Crash restoration must not consume the native release capability or clear lock evidence. Restore-only must identify a live owner using an OS process identity, not merely an editable PID field.

The native watchdog release channel is an inherited anonymous pipe handle, separate from filesystem state. Pin the built helper's SHA-256 in the shell. The watchdog should hold a parent process handle as well as recorded creation time, observe authenticated release, restore and relaunch on abnormal death, and never follow a marker-supplied remote origin. Do not add a full managed service solely to replace a user-mode helper; that changes installation, privilege and support assumptions.

File and download safety belongs at the actual file-open boundary. Path string checks alone do not prevent reparse-point replacement between validation and open. Use final-handle identity, create-new semantics, deny unsafe reparse traversal and stream-limit enforcement where required. Bundled assets are selected by an embedded manifest and hashed from the same locked handle subsequently streamed to WebView2. Retain licenses from bundled Pyodide/pdf.js.

## Transport and WebView2

The native API adapter needs system proxy/PAC and default Windows proxy credentials, configured TLS pin semantics, bundled root support, redirect policy, body size limits, timeout, cancellation, Retry-After and Date handling. Choosing `reqwest` with a generic TLS backend alone does not prove parity with .NET's system proxy authentication and pin-chain behavior. Keep transport behind a small interface and verify chosen Windows backend against campus proxy tests before shipping. A Windows WinHTTP/CNG-backed adapter may reduce binary footprint and align OS integration, but must implement the same certificate validation rules.

Every WebView2 surface gets a complete policy before navigation. Enforce top navigation, redirects, frame navigation, resource/document requests, SPA source changes, new-window requests, downloads, external schemes, permission prompts and client certificate selection. Set profile/environment arguments deliberately, scrub easy environment overrides, and keep private profiles separate from persistent offline-answer storage. Permission decisions must account for actual frame origin, not solely the top page.

The C# page pinning limitation is real: `ServerCertificateErrorDetected` fires for invalid chains, not every normally trusted chain. Native pinned requests do not prove that an owned exam page was delivered through the pinned authority. Record the limitation until there is a concrete tested mitigation; do not silently substitute "accept OS roots" for native pinning or claim complete page pinning.

## Installer and update compatibility

Retain the server `/api/app/update` schema: Windows platform/latest/min, same-host `feed_url` and `setup_url`, `setup_sha256`, per-file `package_sha256`, strong ETag/304, Date and optional aliases. Server response takes priority; legacy version endpoint and configured public release fallback preserve baseline behavior, but this mission must not contact or publish to GitHub. Local tests supply fixture feeds and packages.

The existing Windows update format is Velopack with package id **`FairPlay.Exam`**, `releases.win.json`, `FairPlay.Exam-<version>-full.nupkg` and per-user Setup.exe. An arbitrary ZIP manifest with the same JSON field names is not update compatibility. Preserve package identity for migration unless an explicit compatibility test demonstrates a safe transition. Verify available Rust/native Velopack integration and lifecycle callback requirements before finalizing the adapter; the current source uses vpk 1.2.161 and `SetAutoApplyOnStartup(false)`.

Release build sequence:

1. Validate version and build configuration; fail release on missing server/pins/keys. Run all portable tests and Windows unit/integration checks.
2. Build `fp-watchdog` first, hash final executable, embed that hash plus release config and asset manifest into shell at compile time. Recheck helper has not changed afterward. No runtime-readable build secret JSON ships.
3. Build optimized native shell/library with release size flags, preserve required native resources and DPI/OS manifest. Assert produced executable is Windows x64 and all required files exist.
4. Verify complete asset manifest. Stage shell, helper, assets, icons/support launcher content and required WebView2 loader if dynamically deployed. Do not bundle .NET/WPF or the full Evergreen browser runtime.
5. Use compatible packaging tooling to build portable ZIP and Velopack per-user installer/feed/full package, with WebView2 runtime bootstrap prerequisite. Missing WebView2 should yield an actionable startup message even in portable copies.
6. Hash every setup/ZIP/package/feed, write SHA256SUMS and a size report. Archive as CI artifacts only. No GitHub release, push, server upload or production update activation during this mission.

A CI workflow on `windows-latest` should run `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` and release builds, then package. Native checks must cover feature-gated Windows code rather than compiling an empty non-Windows fallback. Avoid a dangerous unattended exam lock in shared CI: isolated test desktop and disposable registry/profile directories are necessary for OS tests. Document hardware-only acceptance separately.

Update download/apply is prohibited during **any** lock, bound exam or device preview and rechecked after download and before process exit. Disable framework auto-apply on startup so watchdog relaunch cannot install. A separate-desktop child returns the apply request to its normal-desktop host (baseline exit code 76); the host rechecks instance/lock state before applying. Portable ZIP copies do not self-update. ETag cache must not elevate untrusted persisted URLs beyond the same parsing policy used for live answers.

## Verification and footprint report

Portable tests should use original fixture bytes, C# test tables and server-produced independent expected values. Adversarial cases include mutation of every signature binding field, alternate origins/ports/schemes, hidden/encoded path separators, duplicate parameters, stale/replayed nonce, negative/overflow timestamps, absent trusted storage, interrupted writes, wrong registry generation, late response after release, and token refresh during an in-flight call.

Run the real FastAPI server **from a workspace-local copy** with fixture credentials and disposable database/storage. Keep imports/cache/logs/uploads inside the Rust workspace or allowed temporary directories; never start the read-only source server in a way that mutates its source tree. Disable external delivery/integrations and ensure the driver uses only localhost. Use both HTTP and HTTPS connected exam pages; release authority verification stays intact. A self-signed test CA is an explicit harness trust configuration, never a production verification bypass.

Headless scenarios must drive start/discovery/ticket, preflight/lock, progress/heartbeat, signed completion, Exit rules before/after submission, instructor release, offline signed leave queue/replay, process restart, revoked/expired connection policy and update answer/cache. A core harness cannot demonstrate actual Windows UI enforcement. Follow with native WebView2 tests and real Windows PC checks for keyboard, desktop, capture, clipboard, VM/remote/display, IME/SSO/VPN, process/helper kills, shutdown/reboot and installer migration.

Measure four separate sizes: total installed payload, portable ZIP, installer bootstrap download and full update package. The C# baseline supplied by the user is approximately 192 MB installed / 79 MB download; record it as supplied until measured under the same method. This source snapshot's bundled app-assets occupy approximately 17 MiB on disk. The target is **<20,000,000 bytes (decimal 20 MB) per download including required parity assets**, not merely the stripped Rust executable. Build-time use of .NET vpk tooling does not imply shipping .NET.

For memory, report shell private bytes/working set, watchdog, normal-desktop host and WebView2 child-process totals separately at cold start, stable idle home, loaded exam and sustained native polling. Use identical server, pages, runtime, account and warm-up intervals for C# and Rust; include cold/warm runs and note shared pages. No footprint win should be reported until Windows binaries and comparable measurements exist.

## Order of remaining work

1. Finish portable protocol/state policy with vector and transition tests, then inspect fixture coverage against the C# source manifest and Mac Connect checklist.
2. Implement real transport and a local server harness early, before broad UI work, to validate identities, tickets, signed leave and release behavior independently.
3. Establish minimal native host plus WebView2 and CI compile/test path; implement guard restoration and watchdog together before advertising a usable exam lock.
4. Add owned exam/native OJ/Connect UI flows, then remaining integrations and polish, preserving the source checklist per feature.
5. Integrate compatible installer/updater, run Windows and local-server matrices, independent line-by-line review, measure footprint, and only then mark final completion.
