# Windows parity inventory

Round9 now integrates the real App with native identity/mTLS, draft recovery, reference tabs/hold, persistent university profiles, diagnostic/readiness UI, RememberDevice, VPN, battery, cookie cleanup, RunOnce/C# journal migration, protected helper reporting, packaged assets and source update UI/fallback. Read the round-9 component records and validation-round-9.md before using historical checkpoints below. Windows runtime and installer acceptance remain unchecked.

Round6 adds managed sessions/outbox, native identity/checks/network/process effects, watchdog launch and two-journal recovery, dialogs/parking, mouse/clipboard/window protection, physical screen geometry, Cisco verification and package validation. A separate bounded native development preview exercises selected adapters. These additions leave whole-feature parity unchecked: real Windows acceptance and production exam integration are still required. Latest supplied CI confirms the prior five browser tests pass but reports six adapter/fixture failures; current corrections await a fresh run. See [validation-round-6.md](validation-round-6.md) and [review-round-6.md](review-round-6.md). Earlier paragraphs are historical checkpoints.


Round 5 adds live Schannel pinning before API credentials, bounded HTTP framing/clock capture, system proxy/PAC discovery, and a real keyboard-hook adapter. W07 remains open for default proxy credentials and application integration; W25/W26 remain open for active-desktop behavior, guard/health orchestration and actual input tests. Round-4 Windows CI now confirms its 48 adapter tests and browser-load smoke, but the early-close smoke failed; round 5 corrects pending controller shutdown and awaits fresh CI. See [transport-round-5.md](transport-round-5.md), [keyboard-round-5.md](keyboard-round-5.md) and [shell-round-5.md](shell-round-5.md).


Round 4 corrects the development shell startup failure and adds profile ownership/shutdown, Windows certificate validation, policy journal/registry recovery and generic leave policy components. See [validation-round-4.md](validation-round-4.md) and [review-round-4.md](review-round-4.md). No whole-feature parity box is completed by these library and development-host changes.

Round 3 adds configuration/pin policy, signed-session deadline policy, process-consent policy, Windows runtime ownership/clock/process adapters and an offline Win32/WebView2 host. See [validation-round-3.md](validation-round-3.md) and [source-refresh-round-3.md](source-refresh-round-3.md). These slices do not complete W01, W03, W07, W18, W22, W30, W35 or W37 end to end; their whole-feature boxes stay unchecked.

Round 2 supplements this original baseline with the incoming C# Connect sources/tests and changed packaging evidence in [source-refresh-round-2.md](source-refresh-round-2.md). The original per-file inventory is retained; added files do not imply that WPF integration is complete.

Round 1 source inventory, 2026-12-06. Paths in this document are relative to the read-only `../fairplay-windows` source tree unless another root is named. The actual source version is **0.8.9** (`src/FairPlay.Core/AppConfig.cs`); README's 0.8.8 description is stale. Mac 0.9.0 Connect additions are tracked separately in `parity-connect.md` and must be combined with this inventory. A checkbox means implemented **and tested** in Rust; inventory or a passing portable unit test alone does not establish Windows end-to-end parity.

`source-inventory.tsv` records SHA-256 and byte size of every first-party source, test, configuration, documentation, workflow, tool and bundled asset file inventoried. The source trees may change during the parallel C# port: compare that manifest before later rounds, and inspect changed source before ticking a feature. No source file was modified or built during this inventory.

## Startup, configuration and identity

- [ ] **W01** Compile-time dev/release distinction; release ignores runtime configuration/environment overrides, requires HTTPS server and nonempty valid SHA-256 pins, never falls back to dev when embedded config is missing or invalid. Release signed-verdict default on, optional require-separate-desktop policy, no dev safety timer in release. Source: `Core/AppConfig.cs`; tests: `Program.cs`, `AuditFixTests.cs` (the shortened `Core/`, `Shell/`, `Guard/` prefixes below mean `src/FairPlay.*`).
- [ ] **W02** Native home screen, University entry, Test my device, current version/platform/build labels, readiness and unavailable/configuration screens; native mode never shows legacy six-digit start-code screen as home. Sources: `Shell/UniversityEntryView.xaml`, `MainWindow.University.cs`, `MainWindow.xaml.cs`, `Core/Brand.cs`.
- [ ] **W03** Per-user session single-instance ownership before recovery; reject elevation under another user's credentials; initialize on COM STA, create separate exam desktop before browser windows, explicit desktop-ready handshake, parent host restores original desktop on all exits. Sources: `Shell/App.xaml.cs`, `Guard/ExamDesktop.cs`, `MachinePolicy.cs`.
- [ ] **W04** Stable device identity with machine-bound protected install material and legacy migration; per-device P-256 signing key, TPM-backed where available and software fallback, SPKI public-key-derived id, optional device proof fields and unavailable event. Sources: `Core/DeviceIdentity.cs`, `DeviceKey.cs`, `Shell/DeviceBindingProvider.cs`, `CngDeviceKey.cs`; tests: `DeviceKeyTests.cs`, `Program.cs`.
- [ ] **W05** Native browser bundled gateway/enrollment/authority/policy-key profile; own-certificate selection only, enrollment CSR and mTLS transport; 7-day certificate reused with same key, renewal at <24 h before preparation and <6 h during session, preserve still-valid certificate on failed renewal; background single flight and 30/60/120/300/600/900 s retry. Sources: `config/native-browser-profile.json`, `Shell/NativeBrowserProfile.cs`, `NativeBrowserIdentity.cs`, `Core/NativeIdentityPolicy.cs`, `IdentityRenewal.cs`; tests: `ProfileTests.cs`, `NativeLockTests.cs`.

## Native API, time, events and owned exam lifecycle

- [ ] **W06** Exact HMAC wire formats for start, beats, hand-in, exit verdict, offline key, sealed answers and native registration; constant-time comparisons, field validation and payload bounds; P-256 device proof wire encoding. Sources: `Core/Signing.cs`, `DeviceKey.cs`; fixtures: `shared/test-vectors/protocol.json`, `native-exit-server.json`; tests: `Program.cs`, `DeviceKeyTests.cs`.
- [ ] **W07** HTTP API transport with release TLS pins/custom bundled roots, request headers/user agent/version/platform, no untrusted redirect of credentials, timeouts/cancellation, JSON errors and Retry-After; system proxy/PAC and Windows proxy authentication. Sources: `Core/ServerClient.cs`, `PinnedTls.cs`, `PinnedRoots.cs`, `Roots/fairplay-dku-ca.crt`, `NetworkResilience.cs`; tests: `Program.cs`, `AuditFixTests.cs`.
- [ ] **W08** Server HTTP Date plus monotonic progression, strictly increasing signed timestamps; local clock skew is informational, not an exam-start requirement. Separate native signed-context skew handling must retain fresh nonce-bound terminal receipt exception. Sources: `Core/ServerClock.cs`, `AppSession.cs`, `NativeDeviceContext.cs`; tests: `ClockTests.cs`, `NativeLockTests.cs`.
- [ ] **W09** Owned exam attestation; validated session bind; immutable attempt binding during lock; offline start adopts only first attempt; token-only refresh retains one-time offline key; beats every 5 s with real lock and checks; 404/409 triggers signed hand-in check, never immediate unlock; resume approval/pending state. Sources: `Core/AppSession.cs`, `Shell/MainWindow.xaml.cs`; tests: `UnlockPathTests.cs`, `AuditFixTests.cs`, `Program.cs`.
- [ ] **W10** Preflight reports and lists apps to close, explicit quitApps, prelock without attempt/events/beats, safe free preunlock only until exam binding, promote into exam with no unlocked interval, restart reporting and replace prelock watchdog before retiring old one. Sources: `Core/PreLock.cs`, `Shell/MainWindow.xaml.cs`, `Guard/Lockdown.cs`; tests: `Program.cs`, `UnlockPathTests.cs`.
- [ ] **W11** Signed nonce-bound hand-in check bound to attempt/session; submitted/gone/moved only after proof; unlock-pending retries; signed online invigilator verdict with retry/429/limit UI; offline challenge/8-digit response and expiry/attempt limits; source-specific exit flows must never collapse into a generic page-controlled unlock. Sources: `Core/AppSession.cs`, `OfflineExit.cs`, `ExitCodeInput.cs`, `Shell/ExitDialog*`; tests: `UnlockPathTests.cs`, `ExitCodeInputTests.cs`, `Program.cs`.
- [ ] **W12** Offline answer sealing over exact raw JSON and client sequence, write-once attempt-scoped file, retry upload when connected, preserve sealed payload until acknowledged. Sources: `Core/SealedAnswers.cs`, `Shell/MainWindow.xaml.cs`; tests: `Program.cs`.
- [ ] **W13** Event names/payloads and deduplication; tag events with attempt credentials and lock generation at occurrence, bounded queue survives page readiness delay, never deliver old attempt's events to new page, offline-start unbound events remain within same lock. Durable outbox retries 429/5xx/network, credential refresh for same attempt, blocked-shortcut coalescing and watchdog kill-outbox acknowledgment. Sources: `Core/Events.cs`, `EventQueuePolicy.cs`, `EventOutbox.cs`, `Shell/MainWindow.xaml.cs`; tests: `Program.cs`, `AuditFixTests.cs`.
- [ ] **W14** Redacted diagnostics (release 256 KiB plus one old log, dev-only verbose trace), crash restore/logging, no tokens/keys/codes/input values/Windows username in diagnostic output, short native poll reasons instead of sensitive payload. Sources: `Core/EventLog.cs`, `NativePollDiag.cs`, `Shell/App.xaml.cs`; tests: `DiagTests.cs`, `Program.cs`.

## Native OJ lock, escrow, persistence and release

- [ ] **W15** Prepare all lock safety prerequisites while unlocked: identity/readiness, trusted watchdog, random per-lock key, X25519 escrow, signed verifier registration, protected persistence/readback; erase raw exit key; exact HTTP 201 ok acknowledgment; failure leaves unlocked and clears partial state. Retry only transient registration failures, bounded 60 s budget, jitter/backoff and durable Retry-After. Sources: `Core/NativeLockSetup.cs`, `NativeExit.cs`, `Shell/MainWindow.University.cs`; tests: `NativeLockTests.cs` and native-exit vectors.
- [ ] **W16** Six-digit native code verified against server Ed25519-signed PBKDF2 verifier; bind device/lock and latest signed OJ context, 72 h trust window with deadline extension up to 14 days, constant-time hash, finite attempt/cooldown/hourly guess budgets, monotonic same-boot enforcement, fresh id does not reset device guess ledger, recheck snapshot before accepting slow computation. Sources: `Core/NativeExit.cs`, `NativeLockState.cs`; tests: `NativeLockTests.cs`.
- [ ] **W17** Dual state stores: DPAPI current-user protected file contains verifier/boot; registry copy contains only counters/binding. Primary-first atomic persistence, merge by maximum counters/generation and guess-log union, stale/replaced/lost primary penalized without trusting registry verifier, retry schedule/VPN budget survive restart, one mutation gate and protected readback. Sources: `Core/NativeLockState.cs`, `Shell/NativeLockStores.cs`; tests: `NativeLockTests.cs`.
- [ ] **W18** Relock after crash/kill in same boot/sign-in; explicit watchdog --relock locks even if saved state removed. Verified boot/sign-in change clears native lock and opens home; missing trusted boot retains lock; remove old login auto-start entry. Source: `Core/NativeLockState.cs`, `Shell/NativeLockStores.cs`, `MainWindow.University.cs`; tests: `NativeLockTests.cs`. This reboot behavior is explicit baseline policy, not an assumed anti-tamper guarantee.
- [ ] **W19** Native claim/recover/renew/state/abort wire forms; Ed25519 raw-envelope verification, nonce/device/session/user/exam/lock/expiry/state bounds, accepted immutable saved binding; unmatched terminal receipt cannot release a relock; claim refusal categories, retries and new-exam selection without forgetting established binding. Sources: `Core/NativeBrowserRequest.cs`, `NativeDeviceContext.cs`, `NativeExamSession.cs`, `UniversityExamContext.cs`, `IdentityRenewal.cs`; tests: `NativeLockTests.cs`, `ReleasePollTests.cs`.
- [ ] **W20** Native renew 20 s ±20%, watch 5 s ±20%, held polling 10 s ±20%, overload 2/4/8/16/30 s equal jitter, Retry-After capped at 30 s, approved-site lease floor 90 s; claim/recover precedence and response generation checks; hand-in in-flight banner and polling diagnostics. Sources: `Core/NativeRenewSchedule.cs`, `NativeReleasePoll.cs`, `NativePollDiag.cs`, `Shell/UniversityBrowserView.cs`; tests: `ReleasePollTests.cs`, `DiagTests.cs`, `NativeLockTests.cs`.
- [ ] **W21** Central release only from verified accepted matching terminal context, trusted code, or documented deadline failsafe; close browser before OS unlock/state delete, serialize simultaneous releases, cancel in-flight registration/renew/dialog work; closed prior attempt on first claim shows notice instead of ending new lock. Sources: `Core/ExamRelease.cs`, `NativeLockMode` in `NativeLockState.cs`, `Shell/MainWindow.University.cs`, `NativeLeaveDialog.cs`; tests: `NativeLockTests.cs`.
- [ ] **W22** Signed personal deadline converted to sleep-inclusive monotonic time, 20 min grace, extension replaces deadline, hold/terminal/no-deadline disarms (finishing exception), probe each minute before release, verified no-extension reply or two-hour continuous unreachable hard bound; memory-only deadline, never editable saved time. Source: `Core/ExamDeadlineFailsafe.cs`; tests: `NativeLockTests.cs`.
- [ ] **W23** Native emergency exit remains visible; displays lock code and six-digit input, inline wrong/wait/untrusted/stale messages, refresh on lock replacement, close dialog when remote release wins, no unlock from UI acceptance alone. Sources: `Shell/NativeLeaveDialog.cs`, `MainWindow.University.cs`, `Core/BlockingScreen.cs`; tests: `NativeLockTests.cs` plus real-window scenarios.

## Win32 lockdown and recovery

- [ ] **W24** Separate `FairPlayExam` desktop host, child readiness and timeout/fallback, desktop ownership and relaunch adoption, switch-back guaranteed, text-services and accessibility carryover. RequireSeparateDesktop blocks fallback when configured; otherwise event and `sep=0` reported. Sources: `Guard/ExamDesktop.cs`, `Shell/App.xaml.cs`, `Core/CheckEvaluator.cs`; hardware tests: `SMOKETEST.md`, `docs/DKU-NATIVE-WINDOWS-VALIDATION.md`.
- [ ] **W25** Dedicated low-level keyboard hook thread with tracked modifiers, injected-input telemetry and self-health probe/reinstall; initial hook failure refuses lock. Block Win/menu/PrintScreen/app-switch/task manager/browser shortcuts, respect allowed copy/paste, emergency Ctrl+Alt+E, native soft/hard reload only outside VPN. Sources: `Core/KeyPolicy.cs`, `Guard/KeyboardHook.cs`, `Native.cs`; tests: `Program.cs`, `NativeLockTests.cs` and actual input.
- [ ] **W26** Win+Space/Win+Shift+Space switch installed layouts on UI thread without shell switcher; launch only Microsoft Narrator/Magnifier/OSK shortcuts on current desktop, carry over existing accessibility apps, sticky/filter/toggle hotkey states restored. Sources: `Guard/InputLanguage.cs`, `AccessibilityLauncher.cs`, `AccessibilityKeys.cs`, `Core/KeyPolicy.cs`; tests: `Program.cs` and Windows accessibility/IME cases.
- [ ] **W27** Full physical-pixel borderless topmost coverage with PerMonitorV2 DPI, negative-coordinate/mixed-DPI monitors, display/DPI/window-state changes, no taskbar gaps; restore exact prior bounds/state. Sources: `Core/ScreenGeometry.cs`, `Guard/ScreenRects.cs`, `Shell/MainWindow.xaml.cs`, `app.manifest`; tests: `Program.cs`, real display matrix.
- [ ] **W28** Foreground reclaim every 300 ms, own modal/browser/allowed-app handling, synthetic mouse detection and middle/X button blocking, screenshot exclusion; don't overclaim Ctrl+Alt+Del, Win+L or external HDMI protection. Sources: `Guard/Guards.cs`, `KeyboardHook.cs`, `ILockSurface.cs`, `SessionMonitor.cs`.
- [ ] **W29** Shell/overlay defense on its own thread, hide/re-hide taskbars, move own window to active virtual desktop, hide foreign overlay windows and restore journaled handles safely against reuse; background/focus checks must not stall UI or hook callbacks. Sources: `Guard/ShellGuard.cs`, `WindowHider.cs`, `Core/AppWindowOwners.cs`.
- [ ] **W30** Close all disallowed windowed apps politely then force after 3 s; kill explicit deny-list apps immediately even when teacher-allowed; preserve Windows, own processes, VPN, accessibility and approved apps; leave non-denied windowless background processes. Include renamed executable metadata, UWP frame/child ownership and hidden windows, process handle/PID reuse protection, 2 s overlay grace and 10 s relaunch grace continuity. Sources: `Core/AppPolicy.cs`, `DenyLists.cs`, `AppWindowOwners.cs`, `CheckEvaluator.cs`, `Guard/ProcessGuard.cs`; tests: `Program.cs`, `AuditFixTests.cs`.
- [ ] **W31** Live checks initially and every 3 s: VM vendor/BIOS/PCI/MAC/services (Hyper-V bit alone insufficient), duplicate/extra displays including QueryDisplayConfig clones, console/remote session, input desktop ownership, hook health, process compliance; serialize cycles and rerun missed request, pending summary blocks until facts exist. Third-party IME is reported, not blocking. Sources: `Guard/SystemChecks.cs`, `Lockdown.cs`, `Core/CheckEvaluator.cs`; tests: `Program.cs`, `SMOKETEST.md`.
- [ ] **W32** Exact signed checks keys `vm,disp,mir,console,tap,inp,proc,desk,sep,elev,blk` with `blk` last, deduplicated per-lock events; startup settling/calmer native blocking overlay without exposing usable exam, close-apps action, hide all browser child surfaces under overlay. Sources: `Core/CheckEvaluator.cs`, `BlockingScreen.cs`, `Shell/MainWindow.xaml.cs`, `MainWindow.Box.cs`, `MainWindow.Canvas.cs`, `MainWindow.Homework.cs`.
- [ ] **W33** Clipboard unconditional clear at lock, change-driven checks every 200 ms honoring copy/paste policy, separate clear when moving exam tab to reference tab; cancellation and restoration on release. Sources: `Guard/Guards.cs`, `Lockdown.cs`, `Core/ClipboardSeparation.cs`; tests: `OpenBookTabsTests.cs`, `Program.cs`.
- [ ] **W34** Write durable restoration journal before any registry setting; preserve original value kind/value/absence, restore-before-reapply, retain failed restoration entries, corrupt-journal recovery; HKCU TaskMgr/lock/password/WinKeys/logoff/shutdown/GameDVR/clipboard/toasts/touchpad policies; exact accessibility flags/taskbar/windows restoration; optional elevated HideFastUserSwitching only under session account. Sources: `Guard/PolicyJournal.cs`, `MachinePolicy.cs`, `AccessibilityKeys.cs`, `WindowHider.cs`; needs fault-injected Windows tests in addition to pure policy tests.
- [ ] **W35** Watchdog actual parent PID+creation-time identity; native anonymous inherited pipe `0x52` release byte, no writable marker can authorize native release; restart killed watchdog; signed legacy clean sentinel; prelock watchdog never promotes itself or consumes exam clean sentinel; marker removal reported but supervision continues. Sources: `Core/NativeWatchdogPolicy.cs`, `PreLock.cs`, `LockMarker.cs`, `Watchdog/Program.cs`, `Shell/MainWindow.xaml.cs`; tests: `Program.cs`, `NativeLockTests.cs` and process-kill cases.
- [ ] **W36** Pin published watchdog file hash, validate path/identity/signature where available, do not launch substituted helper; crash restores policies but retains lock evidence; session end and --restore-only/RunOnce restore without undoing live locks; kill event posts only to configured pinned server with durable retry. Sources: `Core/FilePin.cs`, `LockMarker.cs`, `Shell/VpnLauncher.cs`, `App.xaml.cs`, `MainWindow.xaml.cs`, `Watchdog/Program.cs`; tests: `Program.cs`, `NativeLockTests.cs`.

## Browser, navigation and integrations

- [ ] **W37** WebView2 environment override scrubbing and fixed arguments disabling translation/overscroll; disable devtools, context menus, accelerators, status bar, password save/autofill, swipe/zoom, print/save PDF toolbar; keep normal JavaScript alert/confirm/prompt; block external schemes/permissions/new windows/file-system pickers as policy requires. Sources: `Core/WebViewArguments.cs`, `BrowserDialogPolicy.cs`, `Shell/MainWindow.xaml.cs`, `UniversityBrowserView.cs`, `BoxView.xaml.cs`, `HomeworkLoginView.xaml.cs`; tests: `Program.cs`, browser matrix.
- [ ] **W38** Main persistent profile preserves offline answers across crash, separate private profiles for Box/homework, stale cleanup after process exit, startup fallback for corrupt profile, day/sign-out clears only other sites' cookies while protecting exam server offline data and ongoing lock. Sources: `Core/ProfileFolders.cs`, `FileAccess.cs`, `Shell/PrivateProfile.cs`, `MainWindow.xaml.cs`; tests: `ProfileTests.cs`, `Program.cs`.
- [ ] **W39** Exact native bridge action/type/field contract, bounded JSON parser and one-shot page replies, origin+main-frame/nonce provenance before accepting privileged messages; ignore logs in release, no native bridge privileges in external pages/frames. Sources: `Core/Bridge.cs`, `Shell/MainWindow.xaml.cs`; tests: `Program.cs`, `AuditFixTests.cs`. Complete action/type register below.
- [ ] **W40** Owned page main/frame/navigation/SPA restrictions, teacher/API-doc routes denied, correct locked-attempt/prelock routes, controlled sign-in recovery, deny unsupported schemes; teacher allowed-site frames with IDNA/default HTTPS ports, public/shared-suffix wildcard rejection. Sources: `Core/NavigationPolicy.cs`, `SiteRule.cs`, `SiteDenyList.cs`, `FileAccess.cs`; tests: `Program.cs`, `AuditFixTests.cs`.
- [ ] **W41** University OJ main tab stays institution-only; signed references use origin+path boundary, expiry and deny-list; signed resource origins/wildcards are subresource/frame only, assets are exact HTTPS origins, OJ subresources exclude private/local services; separate exam/sign-in policies from Connect HTTP normalization. Sources: `Core/UniversityBrowserPolicy.cs`, `UniversityExamContext.cs`, `SiteDenyList.cs`; tests: `NativeLockTests.cs`, `OpenBookTabsTests.cs`.
- [ ] **W42** Duke NetID/Shibboleth/Duo scoped main-tab sign-in, strict host/port/path and no punycode/hidden separators; Box chain allowed only tabs opened from approved Box references, never global exemption. Sources: `Core/DukeNetIDSignIn.cs`, `BoxSignIn.cs`, `UniversityBrowserPolicy.cs`; tests: `DukeNetIDSignInTests.cs`, `OpenBookTabsTests.cs`, `NativeLockTests.cs`.
- [ ] **W43** Eight-tab cap including exam, server order/dedup and specific start page over bare origin, no duplicate on renewed policy, closed tabs stay closed, new references auto-open once after successful tab creation, expired/held references removed; tab labels, back/reload/close and Allowed websites picker; exam-to-reference clipboard boundary. Sources: `Core/OpenBookTabs.cs`, `ClipboardSeparation.cs`, `LoadOutcome.cs`, `Shell/UniversityBrowserView.cs`; tests: `OpenBookTabsTests.cs`.
- [ ] **W44** File selection/drop only on owned main server page while unlocked; deny prelock/exam/file-system APIs from document creation with native file-dialog backstop; target=_blank/_top/window.open in allowed-site frames remains within pane and navigation policy. Sources: `Core/FileAccess.cs`, `BrowserDialogPolicy.cs`, `Shell/MainWindow.xaml.cs`, `UniversityBrowserView.cs`; tests: `Program.cs`, `NativeLockTests.cs` plus actual WebView2 dialogs.
- [ ] **W45** Native OJ downloads only institution/signed asset origins, fixed Downloads/FairPlay Exam Files folder, sanitized non-device/ADS-safe basename, no reparse-point folder or overwritten file, 1 GiB announced and streamed limit, cleanup/cancel paths; no launch of downloaded executable. Sources: `Core/DownloadPolicy.cs`, `Shell/UniversityBrowserView.cs`; tests: `DownloadPolicyTests.cs`. `IsRisky` exists but `Decide` currently does not call it: do not claim an extension ban without consciously deciding and testing it.
- [ ] **W46** Bundled asset virtual origin `https://fairplay-assets.example/`, embedded trusted manifest, URL/path traversal containment, allowlisted MIME/CORS/cache headers, same read-locked handle hashed then streamed off UI, no file not in manifest; injected `fairplayAssets` only on owned server. Sources: `Core/AppAssets.cs`, `Shell/AssetServer.cs`, `assets/app-assets/manifest.json`; tests: `GatewayAssetsTests.cs`, `Program.cs`; build verifies every asset SHA.
- [ ] **W47** Network failure classification distinguishes HTTP content (even 4xx/5xx) from unreachable/TLS/proxy; requested-versus-committed reload target; 2/4/8/15/30 s retry, settled adapter-change debounce, never reload a healthy page just because network changed; WebView process failure recovery and preserving drafts. Sources: `Core/LoadOutcome.cs`, `NetworkResilience.cs`, `NativeBrowserRequest.cs`, `VpnPolicy.cs`, `Shell/UniversityBrowserView.cs`, `UniversityDraftScripts.cs`, `UniversityDraftStore.cs`; tests: `NativeLockTests.cs`.
- [ ] **W48** Cisco VPN opening only exact signed Cisco GUI executable and signer, no downloader/helpers; keep exam lock, bounded foreground window 300 s / total 900 s persisted across relaunch, one window at a time; offer only genuine repeat network failure, never TLS failure/already connected/recent reachable host; suspend native reload while VPN open. Sources: `Core/VpnPolicy.cs`, `LoadOutcome.cs`, `Shell/VpnLauncher.cs`, `UniversityBrowserView.cs`; tests: `NativeLockTests.cs`, `docs/VPN-TEST-MATRIX.md`.
- [ ] **W49** Canvas/external mode full scope parser/URL canonicalization, lobby versus armed quiz phase, exact course/item navigation, back/go-to-quiz, bounded SPA recovery/logs, isolated popup lifecycle and held overlay, restored scope/armed state; only usable bounded finish matcher can lock in. Sources: `Core/CanvasMode.cs`, `CanvasExamState.cs`, `CanvasFinish.cs`, `Shell/MainWindow.Canvas.cs`; tests: `CanvasTests.cs`, `CANVAS-MODE-TESTING.md`.
- [ ] **W50** External exam strip with title, server-aligned countdown, Finish and confirmation, external heartbeat/deadline logic, known finish observations feed the proper server-verified exit path, cookies/storage cleanup per visited origins excluding exam server, restore after crash. Sources: `Shell/MainWindow.xaml.cs`, `MainWindow.Canvas.cs`, `Core/LockMarker.cs`; tests: `CanvasTests.cs`, `UnlockPathTests.cs`, actual external flow.
- [ ] **W51** Duke Box in-window overlay only bound exam (never prelock), exact built-in host ceiling and share/path restriction, asset/sign-in host distinctions, private profile wipe, first-load opened/error exactly once, SPA checks, holds and closure on attempt change/unlock/crash. Sources: `Core/BoxPolicy.cs`, `Shell/BoxView*`, `MainWindow.Box.cs`; tests: `BoxPolicyTests.cs`.
- [ ] **W52** Homework sign-in private in-window panel, host ceiling/HTTPS/port limits, exact state-bound fragment finish ticket with duplicate rejection, at most three resume redirects, exam/preview exclusion, correct focus/hold and wipe-before-callback. Sources: `Core/HomeworkLogin.cs`, `HomeworkPanel.cs`, `Shell/HomeworkLoginView*`, `MainWindow.Homework.cs`; tests: `HomeworkLoginTests.cs`, `HomeworkPanelTests.cs`.
- [ ] **W53** Remember me protected current-user token/name, no token in state/log, Windows Hello/sign-in gate, check busy both before/after prompt, one prompt at a time, forget stale token on failed rotation/save, cancellation and unavailable states. Sources: `Core/HomeworkRemember.cs`, `Shell/HomeworkRememberStore.cs`, `MainWindow.Homework.cs`; tests: `HomeworkRememberTests.cs`.
- [ ] **W54** Native browser drafts copied/restored only for appropriate exam identity and safe field scripts; no credentials in draft persistence; bounded recovery and late result discard after disposal. Sources: `Shell/UniversityDraftScripts.cs`, `UniversityDraftStore.cs`, `UniversityBrowserView.cs`; needs Windows/browser evidence.

## Device preview, presentation and packaging

- [ ] **W55** Read-only Check this PC (`--check` and bridge) with OS/runtime/server/min-version/clock/desktop-render/display/remote/VM/apps/IME/VPN/disk/battery/elevation report and clipboard export; hidden desktop render self-test uses disposable profile, never under active exam. Sources: `Shell/DeviceCheck.cs`, `CheckWindows.cs`; tests: `Program.cs`, actual PC.
- [ ] **W56** 10–90 s device preview (60 default) uses monotonic deadline, harmless full-screen/hook preview without process closure/policy/clipboard changes/network/session events; explicit leave, timeout, display-cover failure, page disappearance, and errors restore exactly once and return home. Sources: `Core/DeviceTest.cs`, `ScreenGeometry.cs`, `NativeReleasePoll.cs`, `Guard/Lockdown.cs`, `Shell/MainWindow.University.cs`, `MainWindow.xaml.cs`; tests: `Program.cs`, `NativeLockTests.cs`.
- [ ] **W57** Battery `fairplayBattery` and event shape, skip unknown/no-battery readings, appropriate refresh; brand mark/icons, rounded toolbar/active tabs/disabled state, keyboard-accessible owned dialogs, visible emergency exit and app navigation states. Sources: `Core/BatteryScript.cs`, `Brand.cs`, `Shell/Toolbar.cs`, `AppDialog.cs`, XAML and icons; tests: `Program.cs` plus visual/keyboard Windows review.
- [ ] **W58** Server-first `/api/app/update?platform=windows&version=...`, Date/ETag/cache/304, legacy `/api/app/version` fallback on 404, optional aliases/fields, minimum/latest version order including fourth component/prerelease; own-host HTTPS feeds/setup URLs (HTTP only matching dev server), reject credentials/fragments/malformed hash/file names. Sources: `Core/UpdateFeed.cs`, `UpdatePolicy.cs`, `Shell/Updater.cs`; tests: `UpdateFeedTests.cs`, `Program.cs`.
- [ ] **W59** No update check/download/apply while locked, attempt-bound, previewing or another instance/host live; installed copies only, server first then configured public release fallback if unavailable/feed failure, dev-only override, hash-verify package, auto-apply-on-start disabled, recheck every ~6 h +30 min jitter and launch delay 10–30 s, mandatory update 0–3 s. Native desktop child requests apply using exit 76; apply/restart on original desktop. Sources: `Core/UpdatePolicy.cs`, `Shell/Updater.cs`, `App.xaml.cs`, `MainWindow.xaml.cs`; tests: `UpdateFeedTests.cs`, `Program.cs`, Windows updater integration.
- [ ] **W60** Windows CI native tests plus clippy/format/build, complete trusted asset pack, per-user x64 installer with WebView2 prerequisite, portable ZIP, `FairPlay.Exam` compatible full package/feed, hashes/size report, release embedded config and helper hash before shell build, no loose build secret file, no remote publish in this mission. Sources: `.github/workflows/release.yml`, `windows.yml`, `tools/build.ps1`, `src/*/*.csproj`, `Directory.Build.props`, `docs/UPDATE-CONTRACT.md`, `../fairplay/docs/APP-UPDATE-CONTRACT.md`.
- [ ] **W61** Real-PC end-to-end review for install/uninstall/update, kill/relaunch, network loss/recovery, code/signed/instructor/deadline exits, dual-store loss and Windows cleanup. Size/RAM comparison reports host separately from WebView2 child processes with identical pages and asset inclusion. Sources: `SMOKETEST.md`, `CANVAS-MODE-TESTING.md`, `docs/DKU-NATIVE-WINDOWS-VALIDATION.md`, `VPN-TEST-MATRIX.md`, `NATIVE-LOCK-RESIDUAL-RISKS.md`.

## Bridge register

All actions require parser shape limits and host/frame provenance from `Bridge.cs` and the receiving shell. Owned bridge actions: `hello`, `attest`, `session`, `lock`, `unlock`, `openExternal`, `log`, `checkDevice`, `seal`, `preflight`, `quitApps`, `installUpdate`, `prelock`, `preunlock`, `flushEvents`, `deviceTestStart`, `deviceTestLeave`, `openHomeworkLogin`, `clearHomeworkLogin`, `rememberSave`, `rememberUnlock`, `rememberForget`, `open_box`, `close_box`, `exitPrompt`, and the file guard's `fileRefused`.

Response types: `state`, `locked`, `lockFailed`, `unlocked`, `unlockPending`, `event`, `attestation`, `attestationFailed`, `externalFailed`, `preflight`, `appsQuit`, `updateProgress`, `updateFailed`, `preunlockRefused`, `deviceTest`, `homeworkLoginResult`, `rememberResult`, `boxResult`, `exited`, `fileRefused`, plus `deviceCheck`/sealing responses as emitted by the shell. `proctora-native` CustomEvent and `window.chrome.webview.postMessage` remain wire-compatible; state advertises only capabilities actually implemented.

## Review constraints and observed source limitations

1. Security decisions belong to typed verified contexts, not navigation URLs, page text, unsigned HTTP status, or arbitrary JSON. Owned exams, native OJ, Canvas, Connect v2 and device preview have different release rules. Implement explicit variants and test transitions between them.
2. A COM WebView2 object stays on its owning STA. Hook/check/network workers communicate through bounded commands posted to UI. Every async completion carries lock/session/document generation, so a late result cannot authorize a new lock or send old credentials to a new page.
3. Before slow PBKDF2/crypto/network work, capture immutable identity. Revalidate current identity and release generation after work; cancellation alone is not an authorization check. Protect dual-store read/modify/write as a single transaction.
4. Every Win32 effect needs a restoration path for normal release, hook failure, process panic, helper death, desktop timeout, shutdown and next launch. Test fault injection at each persistence/mutation boundary; don't test real registry lockdown on shared developer machines.
5. The C# README is historical, not sufficient evidence: mirror detection, P-256 device proofs and external countdown/Finish exist despite its pending-feature descriptions. Likewise no managed LocalSystem service is implemented, so Rust should not claim one is needed for baseline parity.
6. `PolicyJournal.WriteJournal` currently swallows write errors while `Apply` proceeds to mutate registry. Preserve restoration intent with a stronger Rust rule: a failed durable journal write must stop the corresponding mutation. Do not duplicate this flaw for textual parity.
7. `Watchdog/Program.cs:SendTarget` can fall back to dev configuration using a marker URL if release configuration is invalid. Rust should fail closed in release. Never transfer bearer credentials to a student-controlled origin.
8. `DownloadPolicy.IsRisky` is presently not called by `Decide`; a method/comment is not evidence of enforcement. Verify whether latest Mac behavior requires an extension ban before selecting policy.
9. Pinned native HTTP does not automatically pin every WebView2 page request. C# error-event checks are not a complete certificate callback for trusted-but-malicious user-root certificates; its docs explicitly record this limitation and HKCU browser-argument injection. Do not claim the Rust rewrite solves it until a tested design does.
10. Same-user DPAPI state and an unsigned user-writable installation are not an admin boundary. Existing code trusts signed server verifiers but allows documented replay within trust windows and reboot exits. Preserve explicit policies and disclose remaining limits; never call SHA-pinned helper full binary integrity.
11. The original asset pack is about 17 MiB on disk in this snapshot. Measure compressed payload plus binaries before promising <20 MB; dropping assets would break offline and startup parity.
12. Neither this inventory nor cross-compilation proves keyboard/desktop/COM behavior. All W24–W38 and installer/runtime scenarios need a real Windows runner/PC before final status.

## Exhaustive source coverage

The following register covers every file directly under the four C# project source directories, including XAML, icons, manifest, project definitions and bundled root. It identifies where its behavior is tracked; hashes live in `source-inventory.tsv`. Tests, tools, docs and assets follow the source table.

| Source | Checklist |
|---|---|
| `src/FairPlay.Core/AppAssets.cs` | W46 |
| `src/FairPlay.Core/AppConfig.cs` | W01 |
| `src/FairPlay.Core/AppPolicy.cs` | W30 |
| `src/FairPlay.Core/AppSession.cs` | W06, W08–W11 |
| `src/FairPlay.Core/AppWindowOwners.cs` | W29–W30 |
| `src/FairPlay.Core/BatteryScript.cs` | W57 |
| `src/FairPlay.Core/BlockingScreen.cs` | W23, W32 |
| `src/FairPlay.Core/BoxPolicy.cs` | W51 |
| `src/FairPlay.Core/BoxSignIn.cs` | W42 |
| `src/FairPlay.Core/Brand.cs` | W02, W57 |
| `src/FairPlay.Core/Bridge.cs` | W39 |
| `src/FairPlay.Core/BrowserDialogPolicy.cs` | W37, W44 |
| `src/FairPlay.Core/CanvasExamState.cs` | W49 |
| `src/FairPlay.Core/CanvasFinish.cs` | W49–W50 |
| `src/FairPlay.Core/CanvasMode.cs` | W49 |
| `src/FairPlay.Core/CheckEvaluator.cs` | W24, W30–W32 |
| `src/FairPlay.Core/ClipboardSeparation.cs` | W33, W43 |
| `src/FairPlay.Core/Connect/AllowedSites.cs` | W07 |
| `src/FairPlay.Core/DenyLists.cs` | W30 |
| `src/FairPlay.Core/DeviceIdentity.cs` | W04 |
| `src/FairPlay.Core/DeviceKey.cs` | W04, W06 |
| `src/FairPlay.Core/DeviceTest.cs` | W56 |
| `src/FairPlay.Core/DownloadPolicy.cs` | W45 |
| `src/FairPlay.Core/DukeNetIDSignIn.cs` | W42 |
| `src/FairPlay.Core/EventLog.cs` | W14 |
| `src/FairPlay.Core/EventOutbox.cs` | W13 |
| `src/FairPlay.Core/EventQueuePolicy.cs` | W13 |
| `src/FairPlay.Core/Events.cs` | W13 |
| `src/FairPlay.Core/ExamDeadlineFailsafe.cs` | W22 |
| `src/FairPlay.Core/ExamRelease.cs` | W21 |
| `src/FairPlay.Core/ExitCodeInput.cs` | W11 |
| `src/FairPlay.Core/FairPlay.Core.csproj` | W60 |
| `src/FairPlay.Core/FileAccess.cs` | W38, W40, W44 |
| `src/FairPlay.Core/FilePin.cs` | W36 |
| `src/FairPlay.Core/HomeworkLogin.cs` | W52 |
| `src/FairPlay.Core/HomeworkPanel.cs` | W52 |
| `src/FairPlay.Core/HomeworkRemember.cs` | W53 |
| `src/FairPlay.Core/IdentityRenewal.cs` | W05, W19 |
| `src/FairPlay.Core/KeyPolicy.cs` | W25–W26 |
| `src/FairPlay.Core/LoadOutcome.cs` | W43, W47–W48 |
| `src/FairPlay.Core/LockMarker.cs` | W18, W35–W36, W50 |
| `src/FairPlay.Core/NativeBrowserRequest.cs` | W19, W47 |
| `src/FairPlay.Core/NativeDeviceContext.cs` | W08, W19 |
| `src/FairPlay.Core/NativeExamSession.cs` | W19, W21 |
| `src/FairPlay.Core/NativeExit.cs` | W15–W16 |
| `src/FairPlay.Core/NativeIdentityPolicy.cs` | W05 |
| `src/FairPlay.Core/NativeLockSetup.cs` | W15 |
| `src/FairPlay.Core/NativeLockState.cs` | W16–W18, W21 |
| `src/FairPlay.Core/NativePollDiag.cs` | W14, W20 |
| `src/FairPlay.Core/NativeReleasePoll.cs` | W20, W56 |
| `src/FairPlay.Core/NativeRenewSchedule.cs` | W20 |
| `src/FairPlay.Core/NativeWatchdogPolicy.cs` | W35 |
| `src/FairPlay.Core/NavigationPolicy.cs` | W40 |
| `src/FairPlay.Core/NetworkResilience.cs` | W07, W47 |
| `src/FairPlay.Core/OfflineExit.cs` | W11 |
| `src/FairPlay.Core/OpenBookTabs.cs` | W43 |
| `src/FairPlay.Core/PinnedRoots.cs` | W07 |
| `src/FairPlay.Core/PinnedTls.cs` | W07 |
| `src/FairPlay.Core/PreLock.cs` | W10, W35 |
| `src/FairPlay.Core/ProfileFolders.cs` | W38 |
| `src/FairPlay.Core/Roots/fairplay-dku-ca.crt` | W07 |
| `src/FairPlay.Core/ScreenGeometry.cs` | W27, W56 |
| `src/FairPlay.Core/SealedAnswers.cs` | W12 |
| `src/FairPlay.Core/ServerClient.cs` | W07 |
| `src/FairPlay.Core/ServerClock.cs` | W08 |
| `src/FairPlay.Core/Signing.cs` | W06 |
| `src/FairPlay.Core/SiteDenyList.cs` | W40–W41 |
| `src/FairPlay.Core/SiteRule.cs` | W40 |
| `src/FairPlay.Core/UniversityBrowserPolicy.cs` | W41–W42 |
| `src/FairPlay.Core/UniversityExamContext.cs` | W19, W41 |
| `src/FairPlay.Core/UpdateFeed.cs` | W58 |
| `src/FairPlay.Core/UpdatePolicy.cs` | W59 |
| `src/FairPlay.Core/VpnPolicy.cs` | W48 |
| `src/FairPlay.Core/WebViewArguments.cs` | W37 |
| `src/FairPlay.Guard/AccessibilityKeys.cs` | W26, W34 |
| `src/FairPlay.Guard/AccessibilityLauncher.cs` | W26 |
| `src/FairPlay.Guard/ExamDesktop.cs` | W03, W24 |
| `src/FairPlay.Guard/FairPlay.Guard.csproj` | W60 |
| `src/FairPlay.Guard/Guards.cs` | W28, W33 |
| `src/FairPlay.Guard/ILockSurface.cs` | W27–W28 |
| `src/FairPlay.Guard/InputLanguage.cs` | W26 |
| `src/FairPlay.Guard/KeyboardHook.cs` | W25–W26 |
| `src/FairPlay.Guard/Lockdown.cs` | W24–W34, W56 |
| `src/FairPlay.Guard/MachinePolicy.cs` | W03, W34 |
| `src/FairPlay.Guard/Native.cs` | W25–W34 |
| `src/FairPlay.Guard/PolicyJournal.cs` | W34, W36 |
| `src/FairPlay.Guard/ProcessGuard.cs` | W30 |
| `src/FairPlay.Guard/ScreenRects.cs` | W27 |
| `src/FairPlay.Guard/SessionMonitor.cs` | W28 |
| `src/FairPlay.Guard/ShellGuard.cs` | W29 |
| `src/FairPlay.Guard/SystemChecks.cs` | W31 |
| `src/FairPlay.Guard/WindowHider.cs` | W29, W34 |
| `src/FairPlay.Shell/App.xaml` | W03, W36, W59 |
| `src/FairPlay.Shell/App.xaml.cs` | W03, W36, W59 |
| `src/FairPlay.Shell/AppDialog.cs` | W57 |
| `src/FairPlay.Shell/AssetServer.cs` | W46 |
| `src/FairPlay.Shell/BoxView.xaml` | W51 |
| `src/FairPlay.Shell/BoxView.xaml.cs` | W51 |
| `src/FairPlay.Shell/CheckWindows.cs` | W55 |
| `src/FairPlay.Shell/CngDeviceKey.cs` | W04 |
| `src/FairPlay.Shell/DKUOJ.ico` | W57 |
| `src/FairPlay.Shell/DeviceBindingProvider.cs` | W04 |
| `src/FairPlay.Shell/DeviceCheck.cs` | W55 |
| `src/FairPlay.Shell/ExitDialog.xaml` | W11 |
| `src/FairPlay.Shell/ExitDialog.xaml.cs` | W11 |
| `src/FairPlay.Shell/FairPlay.Shell.csproj` | W60 |
| `src/FairPlay.Shell/FairPlay.ico` | W57 |
| `src/FairPlay.Shell/HomeworkLoginView.xaml` | W52 |
| `src/FairPlay.Shell/HomeworkLoginView.xaml.cs` | W52 |
| `src/FairPlay.Shell/HomeworkRememberStore.cs` | W53 |
| `src/FairPlay.Shell/MainWindow.Box.cs` | W51 |
| `src/FairPlay.Shell/MainWindow.Canvas.cs` | W49–W50 |
| `src/FairPlay.Shell/MainWindow.Homework.cs` | W52–W53 |
| `src/FairPlay.Shell/MainWindow.University.cs` | W02, W15, W18, W21, W23, W56 |
| `src/FairPlay.Shell/MainWindow.xaml` | W09–W14, W27, W32, W37–W40, W44, W50, W55–W59 |
| `src/FairPlay.Shell/MainWindow.xaml.cs` | W09–W14, W27, W32, W37–W40, W44, W50, W55–W59 |
| `src/FairPlay.Shell/NativeBrowserIdentity.cs` | W05 |
| `src/FairPlay.Shell/NativeBrowserProfile.cs` | W05 |
| `src/FairPlay.Shell/NativeLeaveDialog.cs` | W23 |
| `src/FairPlay.Shell/NativeLockStores.cs` | W17–W18 |
| `src/FairPlay.Shell/PrivateProfile.cs` | W38 |
| `src/FairPlay.Shell/Toolbar.cs` | W57 |
| `src/FairPlay.Shell/UniversityBrowserView.cs` | W19–W23, W37–W38, W41–W48, W54 |
| `src/FairPlay.Shell/UniversityDraftScripts.cs` | W54 |
| `src/FairPlay.Shell/UniversityDraftStore.cs` | W54 |
| `src/FairPlay.Shell/UniversityEntryView.xaml` | W02 |
| `src/FairPlay.Shell/UniversityEntryView.xaml.cs` | W02 |
| `src/FairPlay.Shell/Updater.cs` | W58–W59 |
| `src/FairPlay.Shell/VpnLauncher.cs` | W36, W48 |
| `src/FairPlay.Shell/app.manifest` | W27, W60 |
| `src/FairPlay.Watchdog/FairPlay.Watchdog.csproj` | W60 |
| `src/FairPlay.Watchdog/Program.cs` | W35–W36 |

### Test source register

These are existing C# test anchors to port, not tests run by this Rust round.

| Test source | Covered behavior |
|---|---|
| `tests/FairPlay.Tests/AuditFixTests.cs` | Configuration/trust, session binding and regression defenses |
| `tests/FairPlay.Tests/BoxPolicyTests.cs` | Box host ceiling, path/share and lifecycle policy |
| `tests/FairPlay.Tests/CanvasTests.cs` | Canvas URLs, scope/phase, finish patterns, popup/recovery and restoration |
| `tests/FairPlay.Tests/ClockTests.cs` | Server-corrected clock, local skew and version checks |
| `tests/FairPlay.Tests/ConnectSuite.cs` | Test project and shared vector inclusion |
| `tests/FairPlay.Tests/DeviceKeyTests.cs` | P-256 proof, SPKI identity, fallback and protocol fields |
| `tests/FairPlay.Tests/DiagTests.cs` | Native poll diagnostics and redaction boundaries |
| `tests/FairPlay.Tests/DownloadPolicyTests.cs` | Origin, name/folder containment, size and collision rules |
| `tests/FairPlay.Tests/DukeNetIDSignInTests.cs` | Main-tab sign-in chain and resource scoping |
| `tests/FairPlay.Tests/ExitCodeInputTests.cs` | Online/offline code input and retry presentation |
| `tests/FairPlay.Tests/FairPlay.Tests.csproj` | Test project and shared vector inclusion |
| `tests/FairPlay.Tests/GatewayAssetsTests.cs` | Native gateway assets and navigation versus resource permissions |
| `tests/FairPlay.Tests/HomeworkLoginTests.cs` | Host/state/ticket/fragment and resume rules |
| `tests/FairPlay.Tests/HomeworkPanelTests.cs` | Hold/focus/close lifecycle |
| `tests/FairPlay.Tests/HomeworkRememberTests.cs` | Secure-store/gate/rotation/race outcomes |
| `tests/FairPlay.Tests/NativeLockTests.cs` | Escrow, verifier, persistence/merge, relaunch, native context, identity, VPN, deadline, browser, trust and recovery |
| `tests/FairPlay.Tests/OpenBookTabsTests.cs` | Reference select/open/dedup/closed tab, Box sign-in and clipboard separation |
| `tests/FairPlay.Tests/ProfileTests.cs` | Bundled native profile and certificate identity policy |
| `tests/FairPlay.Tests/Program.cs` | Protocol vectors, configuration, TLS, checks/keyboard/process, navigation, assets, lifecycle, update, markers and common test harness |
| `tests/FairPlay.Tests/ReleasePollTests.cs` | Native watch/renew/claim/hold scheduling and release decisions |
| `tests/FairPlay.Tests/UnlockPathTests.cs` | Signed hand-in and bound-attempt release paths |
| `tests/FairPlay.Tests/UpdateFeedTests.cs` | Feed parsing, source URLs, min/latest and package hashes |

### Auxiliary coverage

- `shared/test-vectors/protocol.json` and `native-exit-server.json`: W06, W11–W12, W15–W16.
- `config/native-browser-profile.json`, `Core/Roots/fairplay-dku-ca.crt`: W05, W07.
- `assets/app-assets/**`: W46, W60; retain manifest and every named file, including third-party licenses.
- `.github/workflows/*`, `tools/build.ps1`, `tools/release/*`, `Directory.Build.props`, `FairPlay.slnx`, `RELEASE_VERSION`: W36, W60; workflow only written here, never remotely invoked in this mission.
- `tools/sync-app-assets.*`: W46 verification; `tools/pin.ps1`, `check-pins.ps1`: W07 pin provenance; `tools/machine-policy.ps1`: W34 optional IT policy; `tools/test-on-windows.ps1`: W61.
- `docs/*`, `SMOKETEST.md`, `CANVAS-MODE-TESTING.md`, `README.md`, `REVIEW-2026-10-13.md`: acceptance/residual-risk evidence, always subordinate to current code for implemented behavior.
