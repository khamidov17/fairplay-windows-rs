# FairPlay native Windows rewrite

STATUS: IN PROGRESS

## Round 29 checkpoint (Claude agents, 2026-12-11)

Merged into main: `claude/screen`, `claude/profile`, `claude/apphealth`, `claude/challenge`. Host workspace 1,513 tests pass; fmt and Windows all-target Clippy (-D warnings) pass. **First fully green Windows CI on main: native validation run 48729972461 (windows and installed_app_health jobs) and release candidate 48729972520.** The repository is public since 2026-12-11 (owner decision; Actions minutes).

- Hidden-screen selftest runs as a standard non-elevated user (`fpstudent`, Medium integrity) in CI and passes; it is skipped in the elevated run. Students run non-elevated; elevated hosts still hit the WebView2 de-elevation behaviour (unproven in production).
- Connect profile executed natively: stale data cleared before the first page, sign-in carried into the exam view, disk cache kept across views and restarts, last close clears personal data and keeps the cache (`shell_profile_tests.rs`).
- Box tabs follow Box's own sign-in steps (exact sign-in hosts only, never Duo) by link, script or form; an admitted step joins the chain (`admit_chain_step`, as Mac 0.9.6.1), so Duo is reachable only from the chain. Strict cross-site form-post rules covered by negative tests.
- Decision 4: challenged main-frame documents (`X-FairPlay-Exam`) are failed at the CDP Fetch response stage in the site pane, so the body never renders; fail closed. Cancel at the close-apps question stays on the site; after the lock the site pane returns to the page it showed (never the challenged URL).
- Installed-App fixture proves an exited tracked child (handle exit, exit code, creation time) instead of calling it a different process; uncertainty still denies uninstall.

Open:
- [ ] Full exam on a real (non-CI) Windows PC: lockdown and restoration, crash recovery, C# to Rust update and migration, installer.
- [ ] Measured download under 20 MB and host RAM against the C# app; independent review.
- [ ] Watch `fetch_probe::native_fetch_response_probe` and `real_host_drives_webview_start_navigation_home_and_parked_reuse` (each failed once, passed on rerun).

## Round 28 checkpoint (Claude agents, 2026-12-10, while Codex was paused)

Merged into main: `claude/ci-popup` (47887e3) and `claude/policy-1207` (4e4b73d). Host workspace 1,493 tests pass, fmt and Windows all-target Clippy (-D warnings) pass.

- Popup tests green on Windows CI (run 48492482320). Root cause 1 (production bug): `AssetServer::request` treated windows-rs's empty error (HRESULT 0) from `args.Response()` as a failure and kept its fail-closed 403, so verified assets were never served; now treated like E_POINTER. Root cause 2: this WebView2 runtime reports `fetch()` as CDP resource type `XHR`; the probe accepts Fetch|XHR and releases header-less `Fetch.requestPaused` events. Root cause 3: native WebView2 tests ran in parallel and timed out at startup under load; a process-wide `NATIVE_BROWSER` lock serializes them (no timeout changed). `default_profile_keeps_offline_answers_across_browser_environment_restart` may still be flaky (lingering browser processes).
- Owner decisions of 2026-12-07 implemented (`docs/policy-1207.md`): apps in the way are closed, never kept (no keep-open choice anywhere; explicit consent authority; polite policy never force-kills); with nothing in the way the exam locks at once (no question); one named non-InPrivate profile `fpconnect` for site browser, exam view and its tabs, so the sign-in carries into the lock and the HTTP disk cache survives; personal data kinds (listed explicitly, never DiskCache) cleared before the first page of a run and when the last view closes; the lock never clears it. Not yet executed on Windows.
- Hidden-screen selftest (`screen_selftest_renders_real_webview_on_hidden_desktop_and_cleans_its_profile`) still fails, root cause established: on the elevated GitHub runner the WebView2 runtime launches msedgewebview2.exe with explorer.exe as parent (de-elevated) on the Default desktop, so it cannot resolve our HWND on FairPlayCheck (Chromium log `browser-resolve reason=invalid-input`, controller 0x80070578). Ruled out: job object, environment options, controller-options call, desktop/winsta/thread assignment. Students run non-elevated, where this likely does not occur (unproven). Next: run this test under a standard non-admin user on the runner (CI change), or decide product behavior for elevated hosts. Experiments are on branch `claude/ci-screen` (not merged; discard).

Open:
- [ ] Hidden-screen selftest on a non-elevated account on Windows CI.
- [ ] Decision 4 gap: a challenged response still renders in the unlocked browser until the lock covers it (WebView2 cannot cancel responses); CDP Fetch interception route unimplemented. After Cancel on the question the Rust app returns to the start page (C# stays on the site).
- [ ] Execute the connect-profile sequence (clear, sign-in carried into the lock, cache kept) on Windows.

## Round 27 checkpoint (validation in progress)

Inherited round-26 changes were externally checkpointed during startup as `2c441d5`. The team uses all four available runtime slots: shell/native interception experiment, updater/installed-App cleanup, independent review and coordinator integration/server validation. No Git mutations, remote-service calls, prohibited-directory reads or source-sibling writes were performed by this team.

The supplied Windows report remains round-25 `cece710`, checked December 7 at 16:21:19 CST: release candidate succeeds, native popup navigation/hidden-screen/updater descendant failures predate the inherited round-26 repairs. Current Windows execution is not established; no existing native acceptance was waived.

Implemented so far:

- Installed-App fixture stops and confirms its retained supervisor before its final child observation, then cleans retained identities. Every uncertainty permanently denies uninstall. Deny-only watchdog/shell inventory detects unexpected processes without granting name-based termination authority. Extracted production-function regression scenarios await PowerShell on Windows.
- Native popup script-result and private cleanup assertions run outside COM callbacks so failures use normal fixture unwind cleanup. Actual completion and ledger retirement remain required.
- App real-server runner preserves primary failures and cleanup errors separately, reports both transports and fails overall on cleanup uncertainty. Shared driver shutdown attempts bounded child reaping and reader cleanup even after a broken input pipe; a live reader is a failure and is not synchronously closed while blocked. Fault-injection and actual subprocess regressions cover this path.

Baseline: all 943 inventoried source hashes match round 26; host workspace passes; Windows all-target check with `fp-harness/app-driver` passes. Fresh Python/frozen Cargo and copied-real-server evidence will be recorded in `docs/validation-round-27.md` before handoff. The source consent-policy conflict and challenged-response production implementation remain unchecked. A test-only Windows CDP interception experiment is in progress; it is not shipped behavior or native proof.

## Round 26 checkpoint

Inherited round-25 work was preserved and externally checkpointed as `cece710`. Four runtime slots covered shell failures, installed-App fixture ownership, independent review and coordinator integration/source/server validation. This team made no Git mutations, remote-service calls, prohibited-directory reads or source-sibling writes.

The supplied Windows report advanced during handoff to round-25 `cece710`, checked December 7 at 16:21:19 CST: release candidate `47778142780` succeeds; native `47778142869` fails later popup wipe-parent navigation, hidden-screen controller completion (`0x80070578`, valid same-thread parent on FairPlayCheck), and the updater descendant fixture precondition. The earlier persistent-navigation failure is not in this digest; absence alone does not establish every test's result. Installed-App health job success is not established by the supplied tail. Fresh follow-up fixes below require the next Windows run.

Implemented and independently reviewed:

- Clear-only private cleanup waits for its in-flight controller Close during reentrant callbacks instead of prematurely reporting failure. The first callback result, accepted clear request, successful Close, deadline, cancellation and durable-ledger retention remain mandatory. A Windows regression covers nested success/failure callbacks, successful/failed Close, cancellation and exactly one Close/completion.
- Persistent browser fixtures now retain COM/server ownership across both launches and perform bounded shell/window/profile cleanup on assertion unwind. Uncertain shutdown preserves the outer profile root. A native fault-path fixture checks actual window/profile/server cleanup; existing browser navigation/storage/orphan assertions remain mandatory.
- Test-only navigation observations distinguish Navigate HRESULT, missing/failed/cancelled starting callback, pending scripts and completion errors. Production handler errors log only IDs and HRESULT. The CI digest retains this first-cause diagnostic despite later cleanup output; its 16 tests pass. Hidden-screen root cause remains unresolved pending current native phase diagnostics.
- Installed-App fixture binds CIM PID/parent/image/command/creation time to retained process handles, including already tracked PID reuse. Enumeration failure, incomplete observations, process-open failure or identity mismatch permanently deny uninstall authority for that fixture. Extracted production-observer regressions cover matching/new/tracked/reused processes and uncertainty surviving a later empty scan. PowerShell execution remains Windows-only.

Fresh CI follow-up, independently reviewed:

- Browser fixtures had never opened the Start view, so the unchanged 30-second production startup timer could destroy their parent during later scenarios. They now open the actual Start page, wait for trusted script/navigation readiness and exercise that same timer. A negative native regression still requires missing-Start rejection and window destruction. Wipe-parent timeout diagnostics include lifecycle/HWND state.
- SelfTest shows its native ancestor on the already admitted hidden desktop, matching C# WPF Loaded setup. Smoke acceptance requires fresh actual visibility evidence on FairPlayCheck and unchanged input desktop. No desktop switch/admission or cleanup relaxation; resolution of the native HRESULT remains unproven.
- The updater descendant test replaces the external cmd/ping dependency with explicit bounded Rust host/leaf subprocess fixtures. The original five-second readiness, actual >=2 job processes, production kill, zero-survivor and host-exit assertions remain. Two ignored helper entrypoints are explicitly invoked by the active regression; they do not skip its acceptance checks. Errors reach cleanup before assertions and retain pre-cleanup count/exit diagnostics.

Validation: **1,469 final host workspace tests pass, zero failed/ignored; host Clippy, Windows all-target check/Clippy with optional App driver and warnings denied, formatting and diff checks pass.** Python tooling totals **75 passing cases** (74 baseline plus the added digest regression). Rebuilt copied-real-server suites pass **771 assertions** over HTTP/verified HTTPS: 511 coordinator/managed and 130 actual-App per transport. Browser/Windows/storage effects remain simulated. Evidence: `docs/validation-round-26.md`, `out/round-26-handoff-static.json`; reviews: `docs/round-26-{shell,update,review}.md`. Disk remains above 2 GiB, approximately 8.1 GiB at handoff.

Late source audit found external Mac edits while this run was active. Six changed paths are captured in `docs/source-snapshot-round-26.tsv` and `out/round-26-source-drift.json`: launch screen, exam launch watcher, lockdown consent, challenged-response handling and two test files. `docs/source-refresh-round-26.md` records the new behavior and conflicts with current C# policy. These are new unchecked requirements; no broader process authority or speculative response cancellation was introduced.

Component acceptance (not whole-app parity):

- [ ] Execute round-25/26 private cleanup, persistent browser unwind/navigation, hidden-screen diagnostics and installed-App observer regressions on Windows; obtain current green native CI.
- [ ] Resolve new Mac close-consent policy versus C# listed-process behavior, then implement coordinated App/core/guard/native changes with explicit action authority, ordinary refusal/blocking and process-identity regressions. Current portable tests prove the earlier policy only.
- [ ] Preserve the prior live page and prevent challenged-response body execution. WebView2 response notification has no cancellation/deferral; a Stop/GoBack approximation is not accepted as equivalent. Design and execute native HTTP/HTTPS, POST/redirect/frame/subresource and unlock-return tests.
- [ ] Complete genuine installed-App download/apply/recovery/rollback, physical lockdown/restoration/device/crash/relaunch, C# migration, institutional SSO/clipboard/Exit, current package size and comparable production host RAM. STATUS remains IN PROGRESS.

## Round 25 checkpoint

Inherited round-24 edits were preserved and externally checkpointed as `b8d8db1`. Four runtime slots covered shell cleanup, packaging/companion scopes, independent review, and coordinator integration. This team performed no Git mutations, remote-service calls, prohibited-directory reads or source-sibling writes.

The supplied Windows report advanced to round-24 `b8d8db1`, checked December 7 at 15:57:56 CST: release package `47774477838` succeeds; native `47774477845` fails persistent navigation, profile clear/controller completion and hidden-screen Engine20. Hidden-screen now reports HRESULT `0x80070578` (invalid window handle); installed-App pre-build fixture fails File.Move overwrite with access denied. Fresh follow-up changes and diagnostics are implemented and independently reviewed; their Windows outcome is pending. Current round-25 Windows execution is not established.

Implemented and independently reviewed:

- Clear-only private cleanup requires both initiating COM request acceptance and first callback success, successful controller Close and original deadline. Native regressions cover synchronous/asynchronous ordering, failed initiation, repeated callbacks and retained ledger. Timeout logs now include bounded operation state; Delete acknowledgement requirements remain intact.
- Native environment creation copies its profile path before COM, removing a reentrant RefCell borrow. Hidden-screen log evidence must occur after a fresh protected fixture boundary; stale completion cannot satisfy the diagnostic assertion. Engine20 cause remains unproven.
- Packaging maps dev to Cargo's debug directory. Production assignment regression covers profile arguments and paths; real subprocess fixtures cover normal exit and bounded forced termination. PowerShell execution remains Windows-only.
- Every Connect reference tab now has an independent strict sign-in scope. Confirmed redirects bind to admitted navigation IDs; own-site SourceChanged/completion and tab closure clear authority. Frames/documents share the scope, malformed/unrelated sources remain refused, and sign-in popups cannot bypass policy. Box keeps its path/host ceiling and gains only the source-backed recorded-chain Duo exception. Only exact OJ tabs get the HTTPS port-4431 service. Default exam/generic scopes retain their defaults. Blocked notices expose only the parsed host.
- Real-server App fixtures now query the actual navigation policy for signed reference views, covering direct Duo refusal, confirmed Box chain admission, account settings refusal, scope reset, generic SAML redirects and unrelated-link refusal. Browser callbacks remain explicitly simulated.
- Source refresh captures five Mac behavior files plus a later version-only Config.swift change to 0.9.3. The refreshed 943-path snapshot matches; source siblings remain untouched.
- Fresh CI follow-up separates synchronous script completion from deliberately deferred popup creation, retaining all real popup/cleanup assertions. Precise controller/pane phase, HWND/thread and pending-navigation diagnostics expose unresolved native causes. The digest retains first-cause/parent evidence through cleanup noise.
- Installed-App observer regression now tests the production Rust rename boundary with the reader held, old/new snapshot assertions and a negative sharing control; archived results distinguish actual native behavior without assuming the .NET failure cause. Windows execution remains required.

Frozen validation: **1,469 host workspace tests pass, zero failed/ignored; host Clippy, Windows all-target check/Clippy with optional App driver and warnings denied, formatting and driver build pass.** Python tooling passes **74 cases**. Rebuilt real-server suites pass **771 assertions** over HTTP/verified HTTPS: 511 coordinator/managed and 130 actual-App per transport. Correct harness build enables `fp-harness/app-driver`; a stale-driver feature mistake was diagnosed and corrected before these final results. Native browser, PowerShell, hardware and SSO success are not inferred. Exact evidence and retained failures: `docs/validation-round-25.md`. Reviews: `docs/round-25-{shell,update,review}.md`.

Component acceptance (not whole-app parity):

- [x] Companion strict scope, opt-in Duo chain, isolated OJ origin, popup/source/resource and host-only notice policies: implemented, portable regressions pass, independent review completed.
- [ ] Execute current profile clear/delete, hidden-screen diagnostic boundary and installed-App PowerShell/health regressions on Windows; obtain fresh green CI.
- [ ] Complete genuine installed-App download/apply/recovery/rollback, physical lockdown/restoration/device/crash/relaunch, C# migration, institutional SSO/clipboard/Exit, current package size and comparable production host RAM. STATUS remains IN PROGRESS.

## Round 24 checkpoint

Inherited round-23 edits were preserved and externally checkpointed as `e8c0f2c`. Four runtime slots covered shell cleanup, updater/installed-App acceptance, independent review/native input, and coordinator integration. This team performed no Git mutations, remote-service calls, prohibited-directory reads or source-sibling writes.

The supplied report advanced to **round 23 at `e8c0f2c`: package `47771712573` succeeds; native `47771712487` fails**, checked December 7 at 15:37:24 CST. The native failure digest now contains three shell cases (orphan-profile acknowledgement, failed-close-fixture cleanup and hidden-screen Engine20); `fp-windows` reports 209 passed. Installed-App health additionally fails at Cargo invocation before launch. Current round-24 native success is not established.

Implemented and independently reviewed:

- Full private site-data clear uses an owned live hidden controller after original panes close. Success requires clear acknowledgement, successful helper closure and the original deadline. Clear-only retains the ledger; subsequent deletion still requires actual Deleted acknowledgement. Persistent/shared and borrowed private owners are protected. Native regressions cover storage/cookies, persistent data preservation, overlapping close/orphan retry, failures, cancellation, expiry and repeated/reentrant callbacks.
- Mouse probe matching no longer requires undefined movement payload to equal zero. Exact nonzero marker, injected WM_MOUSEMOVE and actual callback observation remain mandatory. Arbitrary payload cases are covered in the Windows callback fixture; no native resolution is claimed.
- Installed-App evidence readers allow atomic replacement and enforce bounded strict UTF-8 reads. Setup/version/child/supervisor timeouts require confirmed termination; unknown process/observation state refuses uninstall. PowerShell sharing and cleanup-authority regressions await Windows execution.
- Bounded native-context HRESULT/process and pane-creation diagnostics distinguish browser failures. The hidden-screen child now opens a dedicated protected diagnostic log only after admission and flushes before readiness; native tests and CI retain bounded failure evidence without enabling inherited handles.
- Fresh Windows evidence prompted retaining the cleanup controller through actual Deleted acknowledgement, then requiring successful Close before ledger retirement. Successful Delete HRESULT is a separate gate for synchronous callbacks. This preserves authority and deadlines but remains an unproven native ordering candidate. Explicit teardown now marks stopping before closing controllers, preventing expected browser exit from overwriting the prior result as an engine failure.
- Fixed the installed-App job Cargo argument failure: explicitly typed PowerShell profile arrays prevent the single release option being splatted as characters. The existing pre-build fixture test now exercises actual assignment/native argument boundaries for release/dist/dev.
- A late source audit detected external edits to server `connect/site_api.py` and `connect/v2.py`. Optional exam discovery for site-declared connector redemption is backward compatible with named redemption and does not change the desktop signed schema. Nine new real-server assertions per transport cover identity/end, named compatibility, wrong exam, foreign site, ordinary exam refusal, replay and continued session use. Refreshed source evidence: `docs/source-refresh-round-24.md` and `docs/source-snapshot-round-24.tsv`.

Validation: baseline/final host workspace **1,461 tests pass, zero failed/ignored**; host Clippy, Windows all-target check/Clippy with optional App driver and warnings denied, formatting and diff checks pass. Python tooling passes **73 cases**. Initial server suites pass 731 assertions; refreshed coordinator/managed suites pass **511 assertions** after adding source-change coverage. The initial refreshed invocation loaded an in-flight fixture without its required reopen and failed before discovery; the corrected frozen fixture passes, with failed evidence retained. Refreshed App suites pass 119 per transport, giving **749 total assertions**; all 943 refreshed source hashes match. Exact results and retained failed-run evidence are in `docs/validation-round-24.md`. Final frozen Windows format/check/Clippy pass (`out/round-24-handoff-static.json`); disk remains above 2 GiB (about 9.3 GiB at handoff). Reviews: `docs/round-24-{shell,update,review}.md`.

Component acceptance (not whole-app parity):

- [ ] Execute current installer gate, mouse and clear/delete/controller regressions on Windows; obtain fresh native CI results.
- [ ] Execute actual installed-App seeded health fixture and its observation/cleanup tests; full download/apply/recovery/rollback remains open.
- [ ] Resolve persistent-navigation, browser shutdown and hidden-screen failures from fresh diagnostics; establish a bounded hidden-child diagnostic route without broad handle inheritance.
- [ ] Complete physical lockdown/restoration/device/crash/relaunch, C# migration and institutional SSO/clipboard/Exit acceptance; measure current package size and comparable production host RAM. STATUS remains IN PROGRESS.

## Round 23 checkpoint

Inherited round-22 work was externally checkpointed during startup as `a14b9f5`; it is preserved. Four available runtime slots covered installer/installed-App acceptance, shell cleanup, independent native review/mouse and coordinator validation. This team performed no Git mutations, remote-service calls, prohibited-directory reads or source-sibling writes.

The supplied Windows report advanced from failed round 20 through round 21 to **round 22 at `a14b9f5`: native `47768910437`, package `47768910471`, both failed**, checked December 7 at 15:16:04 CST. The current round is not included. Prior filename exclusion and mouse probe repairs did not resolve the native failures. Profile queries after controller Close return `0x8007139f`; native persistent navigation and browser exit/hidden-screen failures remain.

Implemented and independently reviewed:

- Installer inventory omits only the actual root `exam-update.gate`, case-insensitively. The protected-file helper changes `.lock` to `.gate`; the previous exclusion targeted the wrong file. Root `.lock`, nested `.gate`, markers and offline data remain inventoried. The gate stays locked; portable/native regressions cover actual naming and exclusion scope.
- Pane Close preserves its HRESULT across repeated/reentrant calls. A failed original close cannot authorize wiping. Owned private profiles use a hidden blank cleanup controller so identity, clearing and Delete use a valid profile. Durable ledger retirement requires successful cleanup-controller Close plus actual Deleted acknowledgement before the deadline. Reentry, failed close, cancellation and expiry preserve evidence.
- Mouse probes use a nonzero u32 random marker with exact injected-callback matching unchanged. Intermediate-width truncation is a candidate explanation only; added native diagnostics retain observed marker/data for verification. Actual callback health remains mandatory.
- Browser timeout diagnostics now retain bounded process/lifecycle state without borrowing lifecycle RefCells across COM. No speculative timeout extension or exit-acknowledgement bypass was introduced. Persistent navigation fixtures retain URL/title/error diagnostics.
- Separate `installed_app_health` Windows job builds a labelled fixture-configured genuine package and launches normal installed App entry with the production desktop supervisor. Seeded Swapped startup must produce counted confirmation and an exact version marker. Fixture authority, retained process identities/handles and desktop restoration are enforced. PowerShell/native execution remains pending; full download/swap/rollback is not covered by this new fixture.

Final validation: **1,461 host workspace tests pass, zero failed/ignored; 215 focused updater tests and 73 Python cases pass. Windows all-target check, host/Windows Clippy with optional App driver and warnings denied, formatting and diff checks pass.** Copied-real-server HTTP/verified HTTPS suites pass **731 assertions** (493 coordinator/managed plus 119 actual-App per transport), with simulated browser/Windows/persistence effects. The first coordinator run timed out during native PBKDF2 under concurrent compilation; one serialized rerun passed unchanged in about 58 seconds. Initial/final hashes match all **943 inventoried source paths**. Disk stayed above 2 GiB, about 10 GiB at handoff. Latest CI reread still reports failed `a14b9f5`; no current Windows success is claimed. Evidence: `docs/validation-round-23.md` and `docs/round-23-{update,shell,review}.md`.

Component acceptance (not whole-app parity):

- [ ] Execute current actual-gate installer, mouse marker and valid-profile cleanup regressions on Windows; confirm fresh native results.
- [ ] Execute genuine installed-App seeded health job; complete actual download/apply/recovery/rollback later.
- [ ] Diagnose remaining browser exit, hidden-screen and native navigation failures from current process/lifecycle/HRESULT evidence.
- [ ] Complete physical lockdown/restoration/device, crash/relaunch, C# migration and institutional SSO/clipboard/Exit acceptance, current green Windows CI, current package size and comparable production RAM. STATUS remains IN PROGRESS.

## Round 22 checkpoint

Inherited round-21 edits were externally checkpointed during startup as `738aac2`; they are preserved. Four runtime slots cover updater launch failures, shell/browser cleanup, independent review/native mouse lifecycle and coordinator validation. This team performs no Git mutations, remote-service calls, prohibited-directory reads or source-sibling writes.

The supplied Windows report still covers **round 20 at `973e308`: native `47765530956`, package `47765530958`, both failed**, checked December 7 at 14:50:24 CST. It predates both round-21 fixes and this round. Current Windows repair success is not established.

Implemented and independently reviewed:

- Mouse workers clear their thread identifier on completion; repeated stop/drop does not post after worker ownership ends. Native tests check no shutdown message reaches a reused identifier and completed workers clear their ID.
- Orphan-profile sweep refuses clearing/deletion if temporary controller Close fails, retaining durable ledger evidence and settling only its own callback. A real owned-profile controller fixture injects failed close and checks no deletion, retained evidence and still-usable controller.
- Native updater resume failure is exercised with a query-only duplicate of a real suspended child thread, after actual job assignment. Production cleanup must confirm child exit and zero active job processes before returning an ordinary error.
- Message-loop and platform-startup errors now reach normal bounded browser/profile cleanup. Message-loop failure synchronously closes the window even when no browser lifecycle work remains. Native fixtures check failure preservation and window destruction; the startup fixture has a five-second deadline checked even while messages keep arriving.

Host baseline and reviewed workspace tests pass **1,461 tests, zero failed/ignored**. Reviewed Windows all-target check, host/Windows Clippy with optional App driver and warnings denied, and formatting pass. Python tooling passes **73 cases**. Copied-real-server HTTP/verified HTTPS suites pass **731 assertions**, including 119 actual-App assertions per transport; browser, Windows and persistence effects remain simulated. All **943 inventoried source paths** match initial/final hashes. Final Windows-only cleanup formatting, all-target check and Clippy also pass. Evidence is recorded in `docs/validation-round-22.md`; reviews are in `docs/round-22-{update,shell,review}.md`. Disk stayed above 2 GiB. Final CI reread still covers the older `973e308` checkpoint; no current Windows success is claimed.

Component acceptance (not whole-app parity):

- [ ] Execute current installer held-gate, mouse lifecycle/probe, native resume/assignment cleanup and controller/deletion regressions on Windows; confirm actual reported failures clear.
- [ ] Execute message-loop/platform failure cleanup regressions on Windows, including actual window destruction and browser shutdown.
- [ ] Actual installed-App health/recovery/rollback remains open: package tests install/uninstall the real package, but update/health/rollback scenarios use fp-update-probe.
- [ ] Complete physical lockdown/restoration/device, crash/relaunch, C# migration and institutional SSO/clipboard/Exit acceptance; obtain green Windows workspace/package CI and comparable production RAM. STATUS remains IN PROGRESS.

## Round 21 checkpoint

Round 20 was initially uncommitted and was externally checkpointed during startup as `973e308`. Four available runtime slots covered updater/installer, shell, independent review/native readiness and integration validation. This team performed no Git mutations, pushes, remote-service calls, prohibited-directory reads or source-sibling writes.

The supplied CI advanced from `962815c` through `cbfaf344` to **round-20 checkpoint `973e308`: native `47765530956`, package `47765530958`, both failed**, checked December 7 at 14:50:24 CST. Setup gets past ACL protection and fails during inventory with file-lock error 33. The live-profile fixture fails a stale write-sharing assertion after root-rename refusal passes. Browser orphan/owner deletion acknowledgements and hidden-screen selftest still fail; preview identifies an installed/nonfailed mouse hook lacking probe acknowledgement. The final report does not cover this round's changes, so no current Windows success is claimed.

Implemented and independently reviewed:

- Installer migration inventory omits only the root operation-gate coordination file, avoiding hashing its own exclusively locked byte range. The lock stays held; marker/offline/nested data remain inventoried. Portable exclusion-scope and native actual-held-gate regressions cover the repair.
- Rollback validates a regular single-link restored executable before destructive changes or recovery commit/cleanup. Missing/nonregular paths preserve journal/payload evidence across repeated attempts; repaired retry is covered.
- A native query-only job fixture forces real assignment access denial through the production helper and requires confirmed suspended-child exit. Resume failure injection remains open.
- Orphan-profile callbacks settle only their own creation request. Private-pane wipes now wait through pending controller initialization/close/handoff, with active pane identities suppressing reentrant duplicates. Queueing retains the original ten-second deadline; expiry retains the ledger and permits retry. Late callbacks preserve observed browser exit. Native fixtures cover pending references, reentry, expiry/retry and expired-start refusal; the lifecycle exit-preservation regression passes portably.
- Mouse probes now send tagged nonzero/noncoalesced movement consumed by the exact-marker hook. Actual callback observation remains required. A native fixture requires health without cursor movement/input counting; this is a reviewed candidate readiness repair awaiting Windows execution.
- The profile fixture accepts intended directory write sharing while requiring DELETE/root-rename refusal and shutdown acknowledgement. Bounded CI diagnostics retain native profile HRESULTs, browser state and distinct selftest failure phases. Review preserved late-shutdown failure precedence and added coverage.

Final validation: **1,461 host workspace tests pass, zero failed/ignored; Windows all-target check, host/Windows all-target Clippy with optional App driver and warnings denied, formatting and diff checks pass.** Python tooling passes **73 cases**. Copied-real-server HTTP/verified HTTPS suites pass **731 assertions** (493 coordinator/managed and 119 actual-App per transport), with simulated browser/Windows/storage effects. All **943 inventoried source paths** match initial/final hashes. Builds stayed above 2 GiB free. Exact evidence and limits: `docs/validation-round-21.md`; reviews: `docs/round-21-{update,shell,review}.md`.

Component acceptance (not whole-app parity):

- [x] Rollback missing/nonregular executable refusal and repair/retry preservation: implemented, portable tests pass and independent review completed.
- [x] Exact-root inventory exclusion scope and transient callback exit-evidence preservation: portable regressions pass and independent review completed.
- [x] Failure digest retains selected pre-panic native diagnostics within the coordinator tail: fourteen Python regressions pass.
- [ ] Execute current installer held-gate, job-assignment cleanup, mouse, profile-sharing and controller/deletion regressions on Windows; confirm reported failures actually clear.
- [ ] Diagnose remaining hidden-screen/orphan-profile/browser failures from current native state/HRESULT evidence. Queue ordering is a proven defect, but its causal role in the CI timeout is not confirmed.
- [ ] Complete installed-App health/recovery/rollback, physical lockdown/restoration/device, crash/relaunch, C# migration and institutional SSO/clipboard/Exit acceptance.
- [ ] Obtain green workspace/package CI and comparable production host RAM. Prior checkpoint downloads are below 20,000,000 bytes; this round did not measure a new Windows package. STATUS remains IN PROGRESS.

## Round 20 checkpoint

Inherited round-19 work was externally checkpointed as `cbfaf34`; this round started with a clean worktree. Four runtime slots covered updater recovery/native launch, shell controller ownership, independent review/desktop lock observation and coordinator validation. No Git mutations, pushes, remote-service calls, source-sibling writes or prohibited-directory reads were performed.

Startup and final `ci/LAST-RUN.md` report the same completed failures at **`962815c`: native `47762644229`, package `47762644234`**, checked December 7 at 14:26:47 CST. These predate round-19 repairs. Installer SetSecurityInfo error 5, profile-sharing failures, browser smoke failures and preview readiness still require a fresh Windows run; no current native repair or green CI is claimed.

Implemented and independently reviewed:

- Interrupted Swapping recovery now validates the restored executable before retiring the recovered Staged journal. Missing executables preserve journal/version/payload evidence and refuse relaunch, including repeated retries.
- Failed job assignment or thread resume after native process creation must confirm child termination before returning an ordinary launch error. Unconfirmed cleanup carries a typed error; apply preserves Swapped/current/previous/staging and refuses rollback or another launch. Native suspended-child cleanup and portable full-transaction refusal regressions cover the boundary; actual Assign/Resume failure injection remains unexecuted.
- Failed WebView2 initialization closes its controller. Late callbacks without a pending slot also close supplied controllers. Completion accounting now requires ownership of that operation's pending slot, preventing duplicate/immediate-error callbacks from settling another controller request. Native fixtures cover failed/partial/successful initialization and two-operation completion ownership.
- Failed native lock-event observation retains the existing live-marker fallback; only WAIT_TIMEOUT is explicit unlocked evidence. Native tests cover reset/set events and invalid handles.
- A native legacy ACL regression now requires replacing inherited Everyone access on pre-existing descendants with effective user/SYSTEM permissions, preserving content and rename protection. Production DACL policy is unchanged.

Final validation: **1,457 native workspace tests pass, zero failed/ignored; Windows all-target check, host and Windows all-target Clippy with the optional App driver and warnings denied, formatting and diff checks pass.** Python tooling passes **71 cases**. Copied-real-server HTTP/verified HTTPS suites pass **731 assertions** (493 coordinator/managed and 119 actual-App per transport), with simulated OS/browser/storage effects. All **943 inventoried source paths** match initial/final hashes. Disk stayed above 2 GiB, approximately 9.1 GiB at handoff. Exact logs and scope: `docs/validation-round-20.md`; reviews: `docs/round-20-{update,shell,review}.md`.

Component acceptance (not whole-app parity):

- [x] Missing restored executable and unconfirmed launch cleanup preserve recovery evidence; portable regressions pass and independent review completed.
- [ ] Execute native legacy ACL inheritance, suspended-child cleanup, WebView2 initialization/completion and lock-event fallback regressions on Windows.
- [ ] Resolve reported installer/profile/browser/preview failures using current Windows CI; inherited round-19 fixes are not yet proven by the supplied report.
- [ ] Complete installed-App health/recovery/rollback, physical lockdown/restoration/device, crash/relaunch, C# migration and institutional SSO/clipboard/Exit acceptance.
- [ ] Obtain fresh green workspace/package CI and comparable production RAM. Historical checkpoint download sizes remain below 20,000,000 bytes; no current Windows package or RAM measurement was made. STATUS remains IN PROGRESS.

## Round 19 checkpoint

Inherited round-18 changes were preserved and externally checkpointed by the coordinator as `962815c`. Four available runtime slots covered updater, shell/App, independent recovery review and coordinator integration/validation. This team made no Git mutations, pushes, remote-service calls or source-sibling writes.

The startup report was still in progress. During the round `ci/LAST-RUN.md` advanced to **completed failures at `eee41fb`: native validation `47688775361` and release candidate `47688775354`**. Setup error 5 is now isolated to **SetSecurityInfo while setting the protected directory DACL**. Native profile tests report sharing error 32 on child-directory rename and ledger replacement; browser startup/navigation smoke tests also fail. The supplied tail omitted some earlier failures, so the failure digest now uses two lines per case and replays after artifact logging. The final reread advanced again to **round-18 checkpoint `962815c`: native `47762644229`, package `47762644234`, both failed**. It repeats the ACL and profile-sharing failures and retains an independent preview readiness failure whose hook fields were truncated. Panic context now goes on the digest header so capped detail lines retain the actual native flags. No round-19 Windows success is claimed.

Implemented and independently reviewed:

- Protection handles now request READ_CONTROL alongside WRITE_DAC. Current-user/SYSTEM ACLs, deny-delete sharing and reparse checks remain intact. A native regression reads security through that exact handle and checks rename refusal/effective ACL. This is a candidate installer repair pending Windows execution.
- Profile directory guards allow write sharing while retaining delete denial; ordinary file handles retain their prior sharing. This addresses the source-level conflict matching the two native sharing failures. Existing regressions require legitimate child/ledger operations and blocked ancestor/root rename. Browser smoke resolution still needs Windows evidence.
- Private-profile Delete and Deleted callbacks enforce the existing deadline before requesting deletion or retiring durable evidence, even when callbacks arrive before the next poll.
- New update work waits for first-start health confirmation. Staging refuses pending/corrupt recovery journals before cleanup/network and rechecks before extraction. Independent review caught and corrected a resulting stale-Staged retry dead-end: abandoned staging now routes through guarded recovery, rereads authority/freshness after the parent wait, preserves payloads and relaunches the current app only after guards drop. Fresh/future/replaced authority and missing current executables are refused.
- Desktop readiness failure permits normal-desktop fallback only after the startup child has confirmed exit. Failed termination or wait no longer authorizes a second app startup.

Final validation: **1,454 native workspace tests pass, zero failed/ignored; Windows all-target check, host and Windows all-target Clippy with the optional App driver and warnings denied, formatting and diff checks pass.** The late recovery/App focused suite passes 489 tests. Exact evidence and limits: `docs/validation-round-19.md`. Python checks pass **71 cases**. Copied-real-server HTTP/verified HTTPS suites pass **731 assertions** (493 coordinator/managed and 119 actual-App per transport); OS/browser/storage effects are simulated. All **943 inventoried source paths** match initial/final hashes. Disk stayed above 2 GiB, roughly 9.5 GiB at the final check.

The supplied release-candidate log reports Setup **13,308,013 bytes**, ZIP **10,785,337 bytes** and update package **13,422,746 bytes**, all strictly below 20,000,000 bytes at `eee41fb`. These are coordinator-supplied checkpoint measurements, not measurements of the current changed tree. Comparable production host RAM remains unproven.

Component acceptance (not whole-app parity):

- [x] First-start staging protection and abandoned-stage recovery/retry implemented with portable regressions and independent review; final validation recorded below/in the validation document.
- [x] Failure digest preserves 56 cases plus 50 cleanup lines in a 200-line tail; twelve Python regressions pass, including readiness details under the coordinator's 400-character line cap.
- [x] Under-20,000,000-byte configured checkpoint downloads reported by supplied Windows release-candidate evidence at `eee41fb`; current rebuild remains required.
- [ ] Execute ACL access/inheritance, profile sharing/deadline and startup-child termination regressions on Windows; verify installer and browser failures actually clear.
- [ ] Validate actual App first-start/health/recovery/rollback, physical lockdown/restoration/device behavior, crash/relaunch, C# migration and institutional SSO/clipboard/Exit UX.
- [ ] Obtain fresh green workspace/package CI and comparable production RAM measurements. STATUS remains IN PROGRESS.

## Round 18 checkpoint

Inherited round-17 edits were preserved and externally checkpointed by the coordinator as `eee41fb`. Four available runtime slots covered installer and recovery fixes, shell lifecycle, independent review and integration/server validation, with follow-up reviews between slices. This team made no Git mutations, remote-service calls or source-sibling writes.

Startup CI was failed package run `47687770906` at `7afc9af`, reporting root-protection error 5. The report advanced to **in-progress run `47688775361` at `eee41fb`**. Its result is not yet available. No exact native failing operation or installer repair is claimed; inherited finer diagnostics and the new actual DACL readback/inheritance regression await Windows execution.

Implemented and independently reviewed:

- Updater rollback requires confirmed root-process and tracked-job termination; failed native waits no longer count as process exit. Unconfirmed termination preserves both versions and the Swapped journal.
- Apply, rollback and interrupted recovery now acquire explicit operation/app-exclusion guards for mutations and release them before launch. This fixes the whole-helper operation gate blocking actual App startup recovery and closes manual rollback's live-app exclusion gap. Rollback rechecks activity and journal after stopping the child. Confirmed health skips duplicate helper cleanup; marker-only fallback commits only under an available operation gate and defers cleanup.
- Watchdog verified relaunch precedes bounded network-report waits, avoiding the proven report-delay conflict with the desktop supervisor's ten-second adoption window. A successful relaunch owns the newly persisted crash notice; failed/no relaunch retains direct-delivery fallback. Recovery leases, durable evidence and at-least-once delivery semantics are preserved.
- Device-check dialog creation failure stops before spawning background work. Interactive uninstall handoff preserves reporting while explicit quiet mode remains quiet. Private-profile diagnostics retain previously discarded native HRESULTs without changing deletion authority or success rules.

Validation: **1,446 native workspace tests pass, zero failed/ignored; Windows all-target check, host and Windows all-target Clippy with the optional App driver and warnings denied, formatting and diff checks pass.** The final bounded native child fixture is included in the passing Windows Clippy check. Python tooling passes **69 cases**. Copied-real-server HTTP/verified HTTPS flows pass **731 assertions** (493 coordinator/managed plus 119 actual-App per transport); browser/OS/storage effects are simulated. All **943 inventoried source paths** match initial/final rehashes. Disk remained above 2 GiB, about 7.1 GiB at handoff. Evidence and limits: `docs/validation-round-18.md`, `docs/round-18-{update,shell,review}.md`.

Component acceptance (not whole-app parity):

- [x] Portable rollback termination refusal, scoped guard release/exclusion and confirmed-health regressions; full native host suite passes and independent review completed.
- [x] Portable watchdog relaunch/report ownership ordering and failure-code regressions; independent shell review completed.
- [ ] Execute actual DACL inheritance, child startup gate reacquisition, native termination, uninstall argument and failed device-check dialog regressions on Windows. The explicitly ignored child fixture is invoked by its parent acceptance test.
- [ ] Obtain current workspace/package Windows results and resolve setup error 5, private-profile deletion, preview and hidden-screen selftest failures from actual native evidence.
- [ ] Execute actual App updater startup/health/rollback and watchdog desktop-adoption/report overlap on Windows; portable fake-port tests do not prove native timing or institutional behavior.

Physical lockdown/restoration/device acceptance, crash/relaunch and C# migration, browser/SSO/clipboard/Exit UX, corrected download sizes and comparable production RAM remain open. STATUS remains IN PROGRESS.

## Round 17 checkpoint

Inherited round-16 work was preserved and externally checkpointed as `7afc9af`. Four available runtime slots covered integration/server validation, installer investigation, shell lifecycle and independent review, with follow-up reviews of directory ownership and shutdown ordering. This team made no Git mutations, pushes, remote-service calls or source-sibling writes.

Startup CI reported package failure `47686470114` at `1dda67d`. A late reread advanced to **`47687770906` at `7afc9af`**, where Setup exits 1 with `setup protect installation root: Access is denied (os error 5)`. This narrows the initial failure to root presence/protection before extraction/registration; the exact native call remains unlocated. This round separates presence from protection and supplies directory/SID/descriptor context. No fresh Windows success is claimed.

Implemented and independently reviewed: private-profile Deleted acknowledgements now require a live requested deletion before retiring durable evidence; late/unsolicited/repeated callbacks preserve terminal ownership. Setup Windows fixtures now use a flat unique mutex name instead of embedding a registry path with an invalid extra separator. Entry-stage and directory-operation errors retain original IO kind/native text and identify the operation. The first installer CI acceptance step now prints a bounded setup-log tail and archives the log on failure, preserving its original failure. Four updater Windows regressions cover directory diagnostics, actual guarded placement/cleanup, mutex lifecycle and missing executable context; three shell Windows regressions cover acknowledgement authority/durable failure. Two PowerShell diagnostic cases cover bounded output and missing logs.

Validation: **1,440 native workspace tests pass, zero failed/ignored; host and Windows all-target Clippy pass with warnings denied and optional App driver enabled; final Windows all-target check, formatting and diff checks pass.** A final focused updater rerun passes **201 tests** after the late phase split. Python tools pass **69 cases**. Copied-real-server HTTP/verified HTTPS suites pass **731 assertions** (493 coordinator/managed, 119 actual-App per transport); browser/OS/storage are simulated. All **943 inventoried source paths** match initial/final hashes. Disk stayed above 2 GiB, about 3.8 GiB at handoff. Exact evidence and limits: `docs/validation-round-17.md`.

Component evidence (not full feature acceptance):

- [ ] Execute new private-profile acknowledgement regressions on Windows and confirm actual COM deletion/sweep; cross-compilation and independent review pass.
- [ ] Execute corrected setup fixture and guarded-directory lifecycle tests on Windows; cross-compilation and independent review pass.
- [ ] Run installer diagnostic mocks and actual install/update/health/rollback acceptance with retained phase logs; PowerShell/native execution unavailable locally.
- [ ] Locate the exact setup root-protection error-5 call and hidden-screen/preview/private-profile runtime failures using fresh native diagnostics. Shutdown review found no proven additional cause; no lifetime or protection behavior was relaxed speculatively.

Remaining gates include physical lockdown/device/restoration, crash/relaunch and legacy migration, institutional browser/SSO/clipboard/Exit UX, corrected package/download measurements and comparable production RAM. STATUS remains IN PROGRESS.

## Round 16 checkpoint

Inherited round-15 edits were preserved and externally checkpointed as `1dda67d`. Four available runtime slots covered CI/packaging and directory ownership, App/shell flows, independent updater review, and integration/server validation. This team made no Git mutations, pushes, remote service calls or source-sibling writes.

CI advanced from historical package timeout `47684701676` to workspace failure `47685538600` at `ad1f489` (five targets), then package failure **`47686470114` at `1dda67d`**. Quiet native Setup now exits promptly with **Access is denied (Windows error 5)**; only 1/9 package acceptance checks passed. Its failing operation is not yet known. Current installation phase diagnostics, widened failure digest and native fixes require a new Windows run; no CI green claim is made.

Implemented and independently reviewed: directory guards request list access so deny-delete sharing participates in rename protection; protected setup log appends and exclusive uninstaller copies preserve linked/occupied paths; bootstrapper termination is bounded and unconfirmed children retain their files; uninstall refuses a live/unconfirmed parent and safely transports literal-percent cleanup paths. Fresh Windows installations retain their original classification. Setup acceptance waits cover the installer's ten-minute prerequisite allowance, fail immediately on nonzero exit and dispose processes. Connect Exit now shows its actual countdown without granting early leave. Shell smoke fixtures preserve visible-label whitespace semantics, synthetic input types and blocking socket I/O; configuration refusal precedes diagnostic state creation, and check-window tests inject a disclosed screen probe rather than relaunch libtest as the app. Native deletion/preview/selftest diagnostics distinguish unresolved failure phases. The Windows digest now retains up to 56 failures instead of hiding 27 of the observed 39.

Validation: **1,439 native workspace tests pass, zero failed/ignored**, followed by **292 focused shell/updater tests** after final edits, including one additional selftest-code regression. Host and Windows all-target Clippy pass with warnings denied and optional App driver enabled; Windows all-target check, final formatting and diff checks pass. Python tools pass **69 cases**. Copied-real-server HTTP/verified HTTPS suites pass **731 assertions** (493 coordinator/managed plus 119 actual-App per transport); OS/browser/storage are simulated. All **943 source paths** match initial/final hashes. Disk stayed above 2 GiB, about 5.1 GiB at handoff. Exact commands, logs and evidence limits: `docs/validation-round-16.md`.

Component evidence (not full feature acceptance):

- [x] Countdown deadline authority and bounded child termination: portable regressions pass and independent review completed.
- [x] Bounded diagnostic digest preserving 39 failures and their assertions: ten Python regressions pass.
- [ ] Windows execution of directory rename protection, setup log/copy/link preservation, parent wait, literal-path cleanup and PowerShell process regressions: compiled/reviewed, not executed locally.
- [ ] Resolve native setup error 5 using phase-tagged output; actual install/update/health/rollback acceptance remains failed.
- [ ] Resolve private profile Deleted timeout, hidden-screen selftest and preview readiness using the new diagnostics; native behavior remains unconfirmed.

Remaining gates also include physical lockdown/device/restoration, crash/relaunch and legacy migration, institutional browser/SSO/clipboard/Exit UX, corrected package/download measurements and comparable production RAM. STATUS remains IN PROGRESS.

## Round 15 checkpoint

Inherited round-14 work was preserved and externally checkpointed as `ad1f489`. This team made no Git mutations, remote calls or source-sibling writes. Startup CI reported pre-x64-fix run `47683438784` at `bed0225`. The report advanced during this round to `47684701676` at `d7e1cca`: packaging reached install/update validation, then native Setup timed out after five minutes. The failed checkpoint used `--silent` (error dialogs remain enabled); the inherited round-14 `--quiet --no-launch` repair addresses that unattended modal path. The supplied log does not identify the underlying setup error. Fresh corrected installer and separate workspace Windows outcomes remain required.

Four runtime slots covered integration/server validation, App lifecycle, updater recovery, CI/packaging and independent shell/recovery review. Implemented: App refuses already queued parked-site content/challenge/query work and quietly discards parked renderer/initialization failures; reopening retains normal warm reuse. Health probes and WebView2 bootstrapper setup refuse occupied temporary paths without overwriting/deleting existing content. Windows validates and holds parent directories before creating those paths. Asset request cancellation and pane teardown release mutable borrows before COM deferral completion, with recursive shutdown/exactly-once regression coverage. Updater acceptance cleanup requires the installation directory boundary; PowerShell regressions preserve that rule and quiet setup arguments, with bounded failure diagnostics.

Validation: **1,434 native workspace tests pass, zero failed/ignored; host and Windows all-target Clippy pass with warnings denied, including the optional App driver; Windows all-target check, driver dev build and final formatting pass.** Python checks pass **68 cases**. Copied-real-server suites pass **731 assertions**: coordinator/managed 493 plus actual App 119 per HTTP/verified HTTPS transport. Browser, OS and storage effects are simulated. All **943** source paths match initial/final hashes. Free disk stayed above 2 GiB, approximately 6.0 GiB at handoff. Exact logs, intermediate review correction and limits: `docs/validation-round-15.md`.

Component evidence (not whole-app acceptance):

- [x] Parked App callback/query authority and quiet stale-failure disposal: portable regressions and actual-App HTTP/HTTPS scenarios pass; independently reviewed.
- [x] Health-probe existing file/hardlink/symlink preservation: portable regressions pass; independently reviewed.
- [ ] Windows health/bootstrapper junction/occupied-directory regressions: cross-compiled, native execution pending.
- [ ] Reentrant asset/pane shutdown regression with real WebView2: cross-compiled, native execution pending.
- [ ] PowerShell process-boundary/quiet invocation/diagnostic regressions and corrected setup/update/rollback execution: Windows evidence pending.

Remaining gates: fresh workspace and package Windows CI, physical lockdown/device/restoration, crash/relaunch and legacy migration, institutional browser/SSO/clipboard/Exit UX, configured installer/feed/apply/rollback, corrected download measurements and comparable production RAM. STATUS remains IN PROGRESS.

## Round 14 checkpoint

Inherited round-13 work was preserved and externally checkpointed as `d7e1cca`. This team made no Git mutations, remote calls or source-sibling writes. The supplied CI report at startup and handoff remains failed release-candidate run `47683438784` at `bed0225`, predating the explicit x64 packaging repair. No fresh Windows success or explanation for the earlier six workspace failures is available. Strict tests, PE auditing and download limits remain enabled.

Four runtime slots handled workspace/updater validation, CI/packaging, application lifecycle, and independent shell/cross-slice review. Fixed delayed generic consent admitting a lock after its server-reachability evidence expired; the same way-out policy now runs immediately before binding/locking. Backward/overflowing reach timestamps and invalid windows are refused. This is a documented tightening relative to C# pre-dialog checking. Atomic updater writes now preserve preexisting temporary files when exclusive creation fails, while cleaning their own temporary file after rename failure.

Installer prerequisite failures now return failure before app launch, retain installed files for repair, and honor quiet mode even when setup environment initialization fails. Native unattended CI install calls use `--quiet`. The Windows failure digest retains the first panic/assertion after verbose output. Release-candidate memory collection now reuses strict readiness/sample/exit/cleanup gates and explicitly reports development-host scope; production RAM remains unmeasured.

Validation: **1,430 native workspace tests pass, zero failed/ignored; final updater rerun passes 195 tests; host and Windows all-target Clippy pass with warnings denied, including the optional App driver; Windows all-target check, dev driver build and final formatting pass.** Python checks pass 68 cases. Copied-real-server suites pass **717 assertions**: coordinator/managed 493 and actual App 112 per HTTP/verified HTTPS transport. Actual App tests exercise delayed offline consent refusal and successful reconnect/retry. All 943 source paths match at initial/final verification. Final disk remains approximately 5.4 GiB free. Exact logs and limits: `docs/validation-round-14.md`.

Component evidence (not whole-app acceptance):

- [x] Generic deferred-consent freshness and safe reach arithmetic: portable boundary/regression tests plus actual-App HTTP/HTTPS fixture pass; independently reviewed.
- [x] Updater temporary-file ownership: collision and rename-failure regressions pass; independently reviewed.
- [x] Windows failure digest preserves original panic after verbose output: nine tests pass.
- [ ] Installer missing-runtime/quiet/repair regressions execute on Windows; compiled here, actual Windows result pending.
- [ ] Corrected x64 packages and strict memory collection execute on Windows; fresh CI/artifact evidence pending.

Remaining gates: fresh workspace and package Windows CI, real keyboard/desktop/display/device/restoration behavior, crash/relaunch and legacy migration, institutional browser/SSO/clipboard/Exit UX, configured installer/feed/apply/rollback, corrected download measurements and comparable production RAM. STATUS remains IN PROGRESS.

## Round 13 checkpoint

Inherited round-12 work was preserved and externally checkpointed by the coordinator as `bed0225`. This team made no Git mutations, remote calls or source-sibling writes. The initial supplied Windows report was `47682293146` at `b0177bb`: six failed targets, with only the already-corrected watchdog-report assertion visible. During this round the report changed to release-candidate run `47683438784` at `bed0225`: native packaging failed its x64 audit after Velopack explicitly defaulted to x86. Packaging now specifies `--runtime win-x64`, refuses a mismatched Rust target, and reports exact failing PE filenames/archive members. Strict audit and size checks remain enabled. Both the repaired candidate and separate Windows test workflow still need fresh execution; earlier shell/updater test traces remain unavailable.

Four runtime slots were reused for coordinator/workspace/CI/server evidence, shell lifecycle and cleanup, generic authorized-release integration, and independent updater/recovery/lifecycle reviews. All 943 inventoried source paths match at initial verification. Free disk started at 6.3 GiB and remains above 2 GiB.

Implemented and reviewed: generic authorized release retains its covered browser for 60 seconds, wipes with acknowledgement/timeout, then returns Home once; stale tickets, controls, new locks and premature wipe callbacks are fenced. A release during an existing leave preserves its timer and changes completion to Home, an explicitly documented difference from C# immediate teardown in that case. A parked renderer exit invalidates browser reuse. Native data clearing cancels pending popup authority before asynchronous wiping. A protected persistent cursor rotates bounded orphan-profile cleanup across restarts instead of repeatedly attempting only the first 64 names. Names remain pending until acknowledged deletion; malformed or unwritable cursor state explicitly refuses browser startup.

CI retains a bounded failure digest after the complete Cargo log, selecting diagnostics fairly across test targets and preserving Cargo's failure status. Seven regression tests cover truncation, many failures, crashes and ANSI output. This should make future coordinator tails useful without weakening Windows tests.

Validation: **1,426 native workspace tests pass, zero failed/ignored; host and Windows all-target Clippy, Windows all-target check, optional driver checks/dev build and final formatting pass.** Python checks pass 66 cases; sixteen DER and three PKCS12 fixtures verify. Copied-real-server suites pass **711 assertions**: coordinator/managed 493 plus actual App 109 per HTTP/verified HTTPS transport. These fixtures simulate OS/browser/storage effects. All 943 source paths match at final rehash. See docs/validation-round-13.md for command logs, intermediate formatting correction and evidence limits. Final free disk is about 5.2 GiB.

The supplied failed candidate measured Setup 13,297,226 bytes, ZIP 10,785,814 and full update 13,070,665, all below the strict download budget. Corrected artifacts must be remeasured; production RAM remains unknown. See docs/footprint-round-13.md. Remaining gates include fresh Windows CI, physical input/desktop/display/device behavior, cross-process crash/relaunch and C# migration, institutional SSO/Box/Canvas/OJ and clipboard/Exit UX, configured installation/feed/apply/rollback, and comparable production RAM. STATUS remains IN PROGRESS.

## Round 12 checkpoint

Round 12 preserves and continues the round-11 work, which the coordinator checkpointed as `b0177bb` during this run. No Git mutations or remote/GitHub calls were made by this team. Four runtime slots were used for coordinator recovery/integration, App flows, WebView lifecycle and independent updater/CI review.

The Windows report initially remained run `47677551868` (asset checkout failure). During work it changed to run `47681197705`, checkpoint `764f0c41d4c104aa43ea4c167452393321aa9d72`: six Windows test targets failed. The supplied 250-line tail exposes only the watchdog-report assertion; that test incorrectly expected one notice after intentionally removing/observing the live marker. It now asserts the two distinct missing-marker and app-killed notices, original credentials and no duplication after repeated persistence. Production behavior is unchanged. A still-newer report for `b0177bb` (run `47682293146`) reproduces the same six targets and visible reporter failure; it predates these round-12 fixes. Source review separately corrected watchdog process fixtures that expected no files after attachment, although opening the outbox intentionally creates an empty gate file. Full diagnostics for fp-shell lib/production_smoke/windows_smoke, fp-update lib and fp-watchdog windows_process are requested from the coordinator; remaining failure causes are unconfirmed. Do not infer Windows success from macOS checks.

Implemented and reviewed slices: Home parking invalidates deferred popup/draft authority and queued navigation; browser failure classification retains actual process exits separately from initialization failures and ignores transient GPU/hung notifications; reused HWND identities are re-journaled before hiding and every hide requires retained journal ownership; update staging/downloads reject preexisting directory redirects and linked/hardlinked cache files before cleanup or writing. Generic/Canvas renderer recovery reopens the start URL or requests fresh signed tickets after an immediate locked heartbeat and fences superseded responses. The immediate heartbeat bypasses only the normal schedule; in-flight and signing rules remain enforced.

Validation: **1,418 native workspace tests pass, zero failed/ignored; host and Windows all-target Clippy pass with warnings denied; Windows all-target check, optional App driver host/Windows Clippy/dev build and formatting pass.** Python fixture/asset/PE tests pass 57 cases; 16 DER and 3 PKCS12 fixtures verify. Copied-real-server suites pass **701 assertions** over HTTP and certificate-verified HTTPS: coordinator/managed 493 plus actual-App 104 per transport. All 943 inventoried source paths match. See docs/validation-round-12.md for commands, retained intermediate failures and simulation limits. Disk remains above 2 GiB (about 6.2 GiB observed at handoff). STATUS remains IN PROGRESS.

## Round 11 checkpoint

Latest supplied Windows report at start and handoff remains run `47677551868`, checkpoint `7d64253eed566d482b56601972150a207bb4b81f`, failing asset SHA-256 after Windows checkout conversion. The inherited byte-preserving repair passes its three local regression tests; no fresh Windows outcome was supplied. Round-10 edits were initially uncommitted and preserved; the coordinator's `764f0c4` checkpoint appeared during this run. This team made no Git mutations, pushes or GitHub calls.

Four available runtime slots were reused for coordinator recovery/integration/validation, App/Connect, shell lifecycle, and independent packaging/updater review, with cross-review between slices. Implemented: reference-source provenance refusal, immediate reference loading state, suppression of covered-exam events after release; closed-pane readiness/navigation/download fencing and exactly-once reentrant readiness cancellation coverage; preservation of corrupt/changed recovery evidence and dangling-link pending state; updater root-to-leaf directory validation before swap/rollback/recovery/manifest reads and rejection of linked staged trees. Details are in docs/round-11-{app,shell,recovery,review}.md.

Validation: **1,404 native workspace tests pass, zero failures/ignored; final focused updater/lockdown rerun passes 329 tests; host and Windows all-target Clippy pass with warnings denied; Windows all-target check and formatting pass.** Optional App driver host/Windows Clippy and dev build pass. Python fixture/asset/PE tests pass 57 cases; sixteen DER and three PKCS12 fixtures verify. Copied-real-server suites pass **701 assertions**: coordinator/managed HTTP 168+76 and HTTPS 173+76, plus actual-App 104 per transport. See docs/validation-round-11.md for logs, late-check ordering and simulation limits. New Windows junction and real-WebView callback assertions compile but have not executed here.

All 943 inventoried source paths match at initial and final rehash; sources stayed read-only. Builds used the supplied Cargo and one target directory with debug-free dev/test profiles. Disk stayed above the 2 GiB floor; final observed free space is approximately 6.0 GiB. No Windows download-size or production RAM result is claimed.

Component evidence (does not complete the whole-feature parity checklist):

- [x] App provenance/loading/release-cover fixes: three new portable regressions, combined native suite and actual-App server suite pass.
- [x] Recovery evidence preservation and no-follow pending decisions: portable corrupt/changed/oversized/dangling-link regressions pass; independent review completed.
- [x] Updater preexisting directory-link and staged-tree refusal: portable root/leaf/ancestor regression cases pass, with independent second review.
- [ ] Windows execution of the corresponding junction cases, real shared-profile readiness cancellation and download fencing; cross-compilation only here.

Remaining gates are unchanged: fresh Windows CI/package artifacts, physical lockdown/device/display/restoration, cross-process crash/relaunch and C# migration, institutional SSO/Box/Canvas/OJ and clipboard/Exit UX, configured installation/feed/apply/rollback, strict download budget and comparable production RAM. STATUS remains IN PROGRESS.

## Round 10 checkpoint

Latest supplied Windows report: release-candidate run `47677551868`, checkpoint `7d64253eed566d482b56601972150a207bb4b81f`, failed packaging at `pdfjs/cmaps/LICENSE` SHA-256 verification. Locally reproduced Windows Git CRLF conversion; `.gitattributes` now preserves all shipped asset bytes. Both workflows run a regression checking all 195 assets and the manifest through Windows checkout filtering. Strict package hashes/budgets remain unchanged. This repair awaits fresh Windows CI; no green runtime result is claimed.

Four available runtime slots were reused for coordinator/updater/server validation, App/Connect work, native shell/recovery, and independent packaging/tooling reviews. The working tree started clean. Source refresh found new Connect reference tabs, clipboard protection and signed per-exam allowed websites. The source owners subsequently released Mac 0.9.2 and C# 0.9.1 during final validation; the refreshed snapshot contains 943 paths. The late Mac clipboard/tab deltas are integrated and independently reviewed; the final 943-path snapshot matches. Sources, Git metadata and remote hosts remained untouched; no commits, pushes or GitHub calls were made.

Implemented: signed Connect reference tabs with shared private exam profile, scoped Box/NetID navigation, dynamic revocation, exact-GET routing, modal-safe closing, release cleanup and elapsed lock clock; all-frame clipboard restrictions, preserved file uploads with print/filesystem pickers refused, native active-pane history; stale managed-response generation fences; bounded/cancellable link-pipe shutdown and Unicode parsing; update response/cancellation bounds; strict journal authority before update cleanup/rollback, link/reparse refusal and confirmation/termination race recovery; stronger fixture source-write checks with verified pipe support.

Validation: **1,394 native tests pass, zero failures/ignored; host and Windows all-target checks/Clippy pass with warnings denied; optional App driver host/Windows Clippy and dev build pass; formatting passes.** Asset tests pass 3 cases, PE parser 13; sixteen DER and three PKCS12 fixtures verify. Copied-real-server suites pass **701 assertions**: coordinator/managed HTTP 168+76 and HTTPS 173+76, plus actual-App 104 per transport. Python fixture tests pass 41 cases (57 including asset/PE checks). See docs/validation-round-10.md for exact evidence and simulation limits. Failed intermediate evidence is retained. New Windows tests compile here but have not executed here. Final free disk space is approximately 5.9 GiB, above the 2 GiB floor.

Remaining gates: fresh Windows CI/package artifacts; physical lockdown/display/device behavior, cross-process crash/relaunch and legacy migration; real shared-profile reference/Box/SSO/clipboard/Exit interactions; trusted configured installer/feed/update/rollback; measured under-20,000,000-byte downloads and equivalent production host RAM. Whole-feature parity remains unchecked where runtime acceptance is missing. STATUS remains IN PROGRESS.

## Round 9 checkpoint

The latest supplied Windows report is release-candidate run `47661946348`, checkpoint `49665a7ea64d6d265d8e6f776ef0db483994d2a3`: dist compilation succeeded but packaging selected an empty executable name from library-only fp-app. Packaging now explicitly selects fp-shell/fairplay and validates Cargo metadata, embedded version, full asset manifest, binary resources and native dependencies. This local repair awaits a new Windows run; CI is not claimed green.

The four available runtime slots were reused across App/core integration, shell/profile lifecycle, native gateway/lockdown/watchdog and independent reviews. Inherited work was preserved. Ten source files changed externally during the round and one server test was added; the read-only refresh records the website-declared Connect extension in docs/source-drift-round-9.tsv. All935 refreshed snapshot paths currently match. No source-repository writes, commits, pushes, GitHub calls or external-server requests were performed.

Implemented this round: terminal App/Host shutdown and bounded transport cancellation; concurrent protected outbox reconciliation; durable watchdog reports; device diagnostics and isolated screen checks; Windows Hello/DPAPI RememberDevice; persistent university WebView profile and exact own-certificate selection; native CSR/enrollment/mTLS/renewal; approved reference tabs and signed hold; native draft capture/recovery; source battery events; VPN budget/retry/trust; redacted diagnostics; RunOnce/restore-only; C# policy/accessibility/machine journal compatibility; all bundled offline assets; consent-first update download with native progress/cancel; public-release fallback and installer crash recovery. Final UI/security fixes include immediate loading presentation, physical/logical authority at draft execution, cookie callback ID mapping and live legacy-owner exclusion. Detailed tests and limits are in docs/round-9-*.md.

The combined validation checkpoint passed1,366 native tests with zero failures/ignored, native/Windows all-target checks and clippy with warnings denied, plus the optional App driver checks. A final targeted recovery review is being resolved before the handoff count is finalized. Windows tests are compiled here, not executed. The final evidence record is docs/validation-round-9.md; its commands/logs supersede earlier component counts.

Copied-real-server suites passed681 assertions:485 coordinator/managed (HTTP164+76, HTTPS169+76) and196 actual-App (98 per transport). Website-declared cases cover proof refusal, signed deadline extension/no-shortening, personal windows, site hand-in and reentry. App effects for Windows/browser/protected storage are simulated; DKU OJ is a local stand-in. Fixture isolation tests passed34; sixteen DER fixtures and three PKCS12 identities verify. Thirteen portable PE dependency-parser tests pass. Failed intermediate crypto-contention and fixture-observation logs are retained; cryptographic work factors and timeouts were not weakened.

Packaging now enforces strictly less than20,000,000 bytes per Setup/ZIP/full update download. The complete195-file asset pack is present. Windows icon/version/asInvoker/PerMonitorV2 resources and static CRT configuration are wired, with resource/import/budget fixtures and artifact preservation. Actual Windows linking, package size, installed size and production host RAM remain unmeasured; see docs/footprint-round-9.md.

Open acceptance gates: fresh Windows CI and package artifacts; all new Windows runtime tests; physical keyboard/desktop/display/device behavior; cross-process crash/relaunch and C#/Rust migration; institutional SSO/Canvas/Box/OJ and browser UX; configured installation and actual App update/feed acceptance; equivalent C# versus Rust download/RAM measurements. Whole-feature parity remains unchecked where those gates apply. STATUS remains IN PROGRESS.

## Round 8 result

The coordinator CI report at both start and handoff is Windows run `47643563298`, checkpoint `b023861d3285b8f5c61a9e14d00db560cbd4b741`, failed at formatting before compilation/tests. Formatting and whole-workspace Windows type-check/clippy now pass locally. This is not a Windows runtime success claim.

Four runtime slots (coordinator plus three agents) were reused across app flows, shell/desktop/browser work, independent recovery/migration review, and updater/CI/server validation. Inherited generic/Connect changes were preserved and completed. No commit, push, GitHub/API request or source-directory write was performed. All 934 inventoried source files match their snapshot. Final free disk space is approximately 12 GiB; builds used the supplied toolchain and one small-profile target directory.

Implemented slices include Canvas and generic application flows, owned popup/SSO children, real Host-driven browser smoke, persistent C# Default browser storage, private-profile ledger and acknowledged orphan sweep, separate-desktop startup/adoption, worker/native-hook shutdown fencing, verified watchdog restart/disarm and durable managed crash reporting, protected exam/update exclusion, startup health and interrupted-update recovery, Default-desktop updater launch and failed-child process-tree termination, native saved-lock gates, and legacy pending/event/kill outbox import. Managed markers remain until durable recovery reporting succeeds, with idempotent retries. Configured packaging pins the actual first-pass watchdog build and verifies the staged payload. Detailed implementation and limits live in `docs/round-8-{app,shell,review,updater,state-files}.md`.

Final validation: **1,217 native tests passed, zero failures/ignored; native and Windows all-target clippy passed with warnings denied; Windows all-target check and formatting passed.** Python isolation/orchestration tests passed 21 cases. Sixteen DER fixtures and three transport identities verify. Copied real-server Connect and managed suites each passed 76 assertions on each of HTTP and certificate-verified HTTPS. The broader flow suite passed 453 assertions: 148 HTTP flow + 76 managed, and 153 HTTPS flow + 76 managed. Its initial HTTPS crypto-driver timeout under concurrent test load was resolved by a serialized rerun without changing timeout or assertions. See `docs/validation-round-8.md` for commands, evidence boundaries and logs.

Remaining blockers include Windows runtime/crash/relaunch/desktop/update acceptance, institutional SSO, complete watchdog network/tamper reporting, cleanup of known legacy C# private UDF folders and pre-ledger Rust profiles, trusted configured release execution, genuine Velopack migration and production pinned update acceptance, and comparable size/RAM measurements. Source crash recovery is mode-specific: native locks resume, managed markers report interrupted runs, and Connect/generic replay pending leave and clean retained state. Neither source persists a live Connect attempt for automatic relock. Whole-feature parity boxes below remain unchecked until all required runtime/end-to-end evidence exists. **STATUS remains IN PROGRESS.**

## Round 7 interrupted checkpoint (historical)

The merged workspace now has ten crates, including the other team's app, lockdown, session, modes and updater. The latest coordinator CI report at round start is failure `47628203796`, checkpoint `ff833efd0b99d0abaf95f7da57c4cafb0cd1d485`: formatting stopped the job before compilation/tests. The merged app also lacked `win/updater.rs`; the harness used deleted polling types. These are being repaired before new parity claims.

Four available runtime slots are occupied by the coordinator (workspace/CI, updater review, packaging, server fixtures), app integration, shell integration, and independent lockdown/recovery review. The original sources remain read-only. All 934 existing inventory paths match the round-6 snapshot; `docs/source-snapshot-round-7.tsv` records the refreshed evidence. No claim is made about paths outside that inventory.

Initial inspection found substantial incomplete merged work: the `fairplay` executable uses `StandaloneBrain`, the app's Connect/generic/Canvas modules are empty flow implementations, and native OJ/managed app test modules contain no flow tests. Component libraries alone do not complete these paths. These are explicit remaining parity blockers, even when compilation succeeds.

Current work: restore host/Windows checks; connect the shell to `Host`; implement the Windows updater adapter; repair lockdown lock-order/lifecycle races, journal-before-hide and restoration evidence; validate updater version directories and fail closed on damaged journals; run the merged real-server harness over both transports; extend CI artifacts without claiming an exam-ready release. Final executed results and next-run priorities will replace this checkpoint before handoff.

## Round 6 result

Resumed interrupted round 5, repaired the reported profile hard-link and Schannel test fixtures/socket handling, and added native components plus a bounded device preview. **This remains a development shell and component libraries, not an exam-ready application.** Production exam/browser integration, separate-desktop supervision, complete recovery, installer/updater application and final footprint acceptance remain open.

**Validation: 369 native tests pass; all-target Windows check and native/Windows clippy pass with warnings denied; formatting, whitespace and six Python isolation tests pass.** Sixteen deterministic DER fixtures and three Schannel test identities pass fixture checks. Real copied-server Connect scenarios pass 76 HTTP + 76 certificate-verified HTTPS assertions; managed scenarios separately pass 76 + 76, including sealed answers and event outbox behavior. Driver persistence and native lock effects remain explicitly simulated. See `docs/validation-round-6.md` and `docs/review-round-6.md`.

**Windows CI:** the latest available coordinator report remains `976724a740a106e6db8d9157dfaec4fc75826510`, run `47618929314`: all five previous browser subprocess tests pass, 61 Windows adapter tests pass, one profile fixture and five transport tests fail. Current corrections and new Windows tests await the next run. Cross-compilation does not establish runtime success. No GitHub request, commit or push was made.

**Source evidence:** the start snapshot records 934 paths. The Mac config now reports 0.9.1; the requested 0.9.0 Connect contract remains the minimum. All 934 inventoried paths matched at final rehash. This is not an exhaustive claim about unlisted/generated files. Source siblings were not modified.

The runtime permits four concurrent agents total. The coordinator and three subagents continuously reused separate file scopes and one target directory, with review rotation after completed slices. Team work covered shell/managed/clipboard/foreground/preview; transport/network/outbox/updater/helper/Cisco trust; watchdog/process/identity/accessibility/screen; and coordinator checks/managed policy/mouse/server scenarios/CI/integration. Component docs identify source mappings and specific remaining gaps.

## Round 6 component checkpoints

These checkmarks describe implemented portable or protocol components with executed tests. They do not complete the whole-feature parity checklist below. New Windows effects remain unchecked until runtime evidence exists.

- [x] Managed request/attempt/lock binding, attestation/heartbeat/offline-key/hand-in/Exit rules and sealed answer driver; eleven core tests and eight driver process tests. Actual server suite passes 76 assertions on each transport.
- [x] Bounded durable outbox policy with coalescing, immutable in-flight credentials, retry/auth refresh, batch splitting and CAS/readback failure behavior; thirteen portable tests plus real server delivery/refresh/rejection scenarios. Driver persistence is simulated.
- [x] Device identity migration/fallback policy, check summary/grace policy, process allow/deny/teacher policy and network observation/debounce; eight, nine, nine and seven portable tests respectively.
- [x] Watchdog release/death model and accessibility exact-bit snapshot/recovery policy; four and eight portable tests. Full process supervision and startup recovery remain open.
- [x] Mouse, clipboard, foreground and screen policies; five, eight, four and seven portable tests. Native production ownership remains open.
- [x] Bounded Velopack asset/feed and NuGet validation; ten portable tests. No network download, installer or package application.
- [x] Native-dialog model, browser-parking model, preview controller and lifecycle/measurement gates; 23 portable shell tests. These are development modes, not a complete exam UI.
- [x] Cisco name/path/publisher policy; seven portable tests. Actual signature acceptance needs an authentic Cisco fixture.
- [ ] Windows CI fixture corrections, native dialogs/parking and actual native device-preview readiness/cancellation/cleanup; implemented and cross-checked, awaiting Windows execution.
- [ ] Windows protected outbox/identity, policy/accessibility recovery, watchdog and pinned helper startup; implemented and cross-checked, awaiting new Windows tests and production integration.
- [ ] Windows process/check/network/clipboard/input/foreground/capture/screen/Cisco adapters and held update staging; implemented and cross-checked, awaiting Windows runtime plus hardware/fault acceptance.
- [ ] Updated five-executable development ZIP and idle-host memory sampler; reviewed and wired into CI, no new Windows artifact or measured result available yet.

Final disk checks stayed above the 2 GiB build floor; the handoff reports approximately 5.8 GiB free. Local output is about 1.2 GiB for `target`, 243 MiB for the crate cache and 242 MiB for `out`. No SDK/toolchain download, release build on this Mac or source-directory write was attempted. These local sizes are not product footprint measurements; see `docs/footprint-round-6.md`.

## Historical round 5 interrupted work (superseded by round 6)

At start, CI described failed round-3 checkpoint `d2f877cb`. During this round the coordinator committed round 4 as `04210ded9f211390a62eca5a030d947498e6bb6d` and supplied run `47617603901`: the original real-browser smoke now passes, all 48 Windows adapter tests pass, and four profile plus two navigation tests pass. The remaining failure is `closing_during_async_environment_creation_is_safe`, which times out waiting for browser exit/profile cleanup. That was the first priority at the interrupted checkpoint; round-6 CI evidence above confirms the inherited early-close fix. No coordinator action was initiated by this agent.

Team: shell/CI audit and independent review; native Schannel transport plus bounded HTTP codec; native keyboard hook plus deterministic input-session policy; coordinator system proxy/PAC resolution, source refresh, integration and validation. New code remains outside the offline development shell until full ownership/recovery and runtime gates pass.

Source refresh: `docs/source-snapshot-round-5.tsv` records 923 source/config/test/asset paths. Relative to the round-4 initial snapshot, nine known files changed and five were previously unlisted (four server tools and C# loading-bar policy). No source sibling was modified. Read `docs/source-refresh-round-5.md` for scope and drift limits.

Interrupted checkpoint scope: system proxy/PAC discovery, transport-before-credentials pinning, native keyboard hooks and inherited-file review. The round-6 validation and handoff above supersede this historical status. **STATUS remains IN PROGRESS.**

## Round 4 result

Recovered and completed interrupted profile, TLS and recovery work. Corrected the reported WebView2 startup admission defect, added bounded stage diagnostics and browser-exit-aware profile cleanup; implemented native Crypt32 chain/hostname/pin verification, protected policy journals with exact registry restoration, and generic-exam leave/self-start policy. Peer review fixed cleanup reparse races, early-close acknowledgment and stale recovery-generation reuse. **This remains a development shell and component libraries, not an exam-ready application.**

**Validation: 205 native tests pass; all-target Windows check and native/Windows clippy pass with warnings denied; formatting and five Python fixture tests pass. Rebuilt harness/server scenarios pass 76 assertions over HTTP and 76 over certificate-verified HTTPS.** Sixteen deterministic DER fixtures are checked; independent Python chain validation confirms two positive/seven negative cases. See `docs/validation-round-4.md` and `docs/review-round-4.md`.

**Windows CI:** start and final `ci/LAST-RUN.md` still report **failure** for round-3 checkpoint `d2f877cb`, run `47553618071`. Four shell subprocess tests passed; the required real browser test returned `0x80004005`. The startup correction is implemented and cross-checked but requires the next Windows run to confirm resolution. The supplied tail stops before adapter tests/packaging, so those results remain unknown. CI now runs tests with `--no-fail-fast` to collect later-crate evidence while preserving failure status. No GitHub access, commit or push was attempted.

**Source drift:** all 918 round-4 snapshot paths matched at resumed start. Nine changed during the round (C# browser/UI/tests/docs and a server test), recorded in `docs/source-drift-round-4-final.tsv`. Current C# unlocked-browser Home/park/reuse/15-minute wipe behavior is newly recorded as an open parity requirement. The sources used for generic leave, registry policies and pinning did not change in this comparison.

## Round 4 team and component checkpoints

- Shell agent: CI startup correction, protected profiles, shutdown lifecycle and tests; independent TLS review.
- TLS agent: Crypt32 verifier, deterministic fixtures and tests; independent shell review that found the in-place reparse race.
- Recovery agent: portable journal/fault tests and Windows backend; independent generic-policy review.
- Coordinator: source/CI evidence, generic policy/tests, integration, early-close/generation fixes, local server/native/cross-target validation and handoff.

These are component-only gates; the whole parity checklist below stays open.

- [x] Generic v1 immutable leave setup, complete trigger table, prelock escape policy, self-start admission and safe routing: eleven portable tests. No Quit UI, timer, bridge, storage or OS-release integration.
- [x] Policy journal snapshot-before-effect, exact raw values/absence, owner/generation checks, partial restore and durable retries: thirteen portable fault tests.
- [x] Offline shell initial-navigation one-shot policy and completion-ID binding: two portable regression tests. This does not confirm the real Windows CI failure is resolved.
- [ ] Crypt32 server certificate verifier: implemented, seven Windows test functions cross-compile; actual Windows execution and live HTTP transport are pending.
- [ ] Protected policy-journal Windows registry backend: implemented, four Windows tests cross-compile against isolated test keys; runtime, watchdog and production restoration remain pending.
- [ ] Protected development profiles/browser-exit shutdown: implemented, four Windows profile tests and five mandatory subprocess tests compile; stricter share-handle and WebView2 runtime behavior await CI.
- [ ] Complete production transport, configuration embedding, native lock/guard/watchdog and exam-mode host integration remain open.

Round-4 handoff disk: about **8.8 GiB free**; `target` about **638 MiB**, crate cache 234 MiB and `out` 213 MiB. No build began below 2 GiB. No SDK/toolchain/browser-runtime download or commit was attempted.

## Round 3 result

Implemented an actual offline Win32/WebView2 development host with native Quit, strict startup settings and bounded shutdown; immutable release/development configuration and TLS-pin policy; signed-session deadline recovery and process-consent policies; and Windows sleep-aware clocks, boot/sign-in observations, creation-bound process watches and a cooperative application-ownership lease. Production exam integration, transport, lockdown, guard/watchdog restoration, migration, installer and updater remain missing. This is not an exam-ready app.

**Validation: 179 native tests pass; all-target Windows check and native/Windows clippy pass with warnings denied; formatting and five Python fixture tests pass.** Final current-server scenarios passed **76 assertions over HTTP and 76 over certificate-verified HTTPS**, including default-off refusal, active-attempt survival/reuse and signed teacher-end limits. See `docs/validation-round-3.md` and `docs/review-round-3.md` for evidence and limits.

**Windows CI:** the coordinator's latest `ci/LAST-RUN.md` reports success for round-2 checkpoint `1cc2bf96822e5d0969c2ebfcf13b2bcefd53df58`, run `47551811457`. Its workflow runs workspace tests and packaging; unchanged prior adapters therefore have coordinator-reported Windows execution evidence. Read-only local Git inspection confirms the new runtime module and shell are absent from that checkpoint. Their eleven plus five Windows test functions await the next CI run. No GitHub API, push or dispatch was attempted.

**Source drift:** the start snapshot hashes 913 paths (20 known changes plus 103 previously unlisted paths compared with prior manifests). Eleven of those paths changed again during this round, recorded in `docs/source-drift-round-3-final.tsv`. The newest binding docs add per-exam-switch section Q. The current server now mounts the teacher exam API; test fixtures use that API. Mac/C# UI changes still require comparison when implementing actual exam modes.

## Round 2 result

This round extends the tested portable core with signed native-context trust, request-bound Connect orchestration, and Windows protected storage adapters. Actual copied-server HTTP and certificate-verified HTTPS flows now exercise Rust protocol and lifecycle logic. The native shell, OS lockdown, guard/watchdog, production transport, installer and updater are still missing. No production exam application or whole-feature parity is claimed.

**Final validation: 144 native tests pass; Windows all-target check and native/Windows clippy pass with warnings denied; formatting passes; five Python isolation/cleanup tests pass. Actual server fixtures passed 49 assertions over HTTP and 49 over certificate-verified HTTPS.** At the original macOS handoff all 26 Windows-only test functions were unexecuted; the later coordinator-reported round-2 CI success supersedes that limitation for those tests, not for hardware/full-application acceptance. See `docs/validation-round-2.md` and `docs/review-round-2.md` for evidence and limitations.

## Phase plan and status

1. **Inventory and architecture:** ten crates form one production application. The source-mapped Windows61-group and Connect/protocol checklists remain authoritative. The latest snapshot records 943 source files including the Connect allowed-reference and clipboard additions; see docs/source-refresh-round-10.md.
2. **Core and application integration:** cryptography, managed/native/Connect/generic state machines, recovery and release rules, event delivery, draft/remember logic and updater orchestration have portable tests. The opt-in driver executes the actual App against the copied server with explicitly simulated OS, browser and storage effects.
3. **Windows implementation:** production Win32/WebView2, all browser modes, persistent/private profiles, native identity and mTLS, lockdown/guard/watchdog, diagnostics, VPN, Windows Hello, protected stores and restore-only are wired. New native code is cross-checked; Windows runtime, physical-device and institutional acceptance are still required.
4. **Local-server end to end:** run both HTTP and verified HTTPS suites serially after the combined Cargo validation. The coordinator/protocol suite and actual-App suite include signed release/refusal/offline/recovery and the new site-declared cases. Genuine Windows desktop/server flows and institutional SSO remain open.
5. **Review, package and footprint:** focused independent reviews found and fixed lifecycle, identity, restoration, updater and async callback defects. Windows CI builds/tests all crates and exercises installer/update/resource fixtures; release-candidate packaging builds the full asset pack and feed. Current CI is still the supplied failed checkpoint. Configured production package/migration acceptance and equivalent C#/Rust size/RAM measurements remain outstanding.

## Working constraints

- All writes stay in this repository; both source siblings are read-only. Do not push or contact deployment hosts, production services or GitHub.
- Do not read or execute anything under `~/.claude`, `~/.agents`, `.claude/skills` or `agents/`.
- `.git` is read-only by task instruction. Do not attempt commits; the coordinator commits checkpoint work. No commit or push was attempted in rounds 2 or 3.
- Use `tools/cargo.sh` to select the supplied `$CARGO_HOME/bin` compiler and repository-local crate cache; inherited PATH otherwise selects the wrong compiler.
- Use dev builds on this Mac. Dev/test profiles now set `debug = 0` and `incremental = false`. Check `df -h .` before builds; stop building below 2 GiB free. Round 2 cleaned obsolete Cargo outputs; available space fluctuates with other activity and was 2.2 GiB at the lowest full-test start; the final disk check reported 4.3 GiB free.
- Code stays free of comments. Documentation holds source references and rationale.
- Only mark a whole parity item complete after implementation and its required runtime/end-to-end tests pass. Never write STATUS: DONE until the full mission passes review.

## Round 3 team

- Coordinator: source drift, signed-session deadline, process consent, server scenarios, integration, CI/package changes and final evidence.
- Configuration agent: immutable config, strict API targets, source certificate roots and TLS-pin policy; independent deadline review.
- Windows runtime agent: native clocks/restart identity, process lifetime and app-owner lease; independent config, consent, shell and packaging review.
- Shell agent: actual Win32/WebView2 offline host, async shutdown and Windows subprocess smoke tests.

## Round 2 team

- Coordinator: source drift, smaller build profiles, real-server fixture/HTTP+HTTPS driver, integration, workflow/package updates, final validation and handoff.
- Native trust agent: OJ envelope/session/verifier policy, captured C# vectors, independent Connect/storage and server-isolation review.
- Connect agent: attempt/request-generation coordinator, pending queue gate, persistent bounded development driver, native trust peer review.
- Windows agent: shared protected-file primitives, native DPAPI/registry transactions, pending DPAPI store, portable C# codec, rollback correction and Windows runtime tests.

## Parity checklist

Detailed source-mapped checklists are in `docs/parity-windows.md` (61 groups and every one of 132 C# project files), `docs/parity-connect.md` (including security sections A–Q) and `docs/parity-protocol.md`. They are part of this root checklist. `docs/source-inventory.tsv` records 385 initial source/config/test/asset hashes. An unchecked item is not complete. Pure policy tests do not prove desktop or server integration.

- [x] Initial C# source inventory and test mapping; all listed source records rehashed, one concurrent packaging change identified.
- [x] Initial Mac 0.9.0 Connect v2 inventory and test mapping.
- [ ] Signed app requests/verdicts, per-device proofs and server clock.
- [ ] Native exit code verification, escrow, signed registration/release and durable tamper recovery.
- [ ] Connect discovery, origin-bound challenges, signed tickets, lock acknowledgement and state polling.
- [ ] Connect signed hand-in/leave, Exit rules, pending offline leave and restart recovery.
- [ ] HTTP/HTTPS exam equivalence, strict sign-in scope, start page and connected-site UX.
- [ ] Managed exams, sealed answers, bridge, events/outbox and network recovery.
- [ ] Generic authorized-unlock gentle abort: implemented with App/session regressions and real signed-release HTTP/HTTPS App fixtures in round 13; actual Windows cover, data wiping and physical release acceptance remain required. See docs/round-13-app.md.
- [ ] Win32 shell, Edge WebView2, all existing modes and dialogs, file/download/clipboard restrictions.
- [ ] Native keyboard/desktop/window/process/session lockdown and restoration.
- [ ] VM/remote/VPN/security checks and device preview.
- [ ] Guard/watchdog identity, crash handling, protected journals and restoration.
- [ ] Update contract, minimum versions, package hashes, install/apply constraints and feed.
- [ ] Windows installer, asset manifest, WebView2 prerequisite and upgrade migration.
- [x] Headless local real-server HTTP and HTTPS full-flow tests: 731 assertions across coordinator/managed and actual App in round 15; OS/browser/storage effects simulated. Windows end-to-end remains a separate open gate.
- [ ] Windows end-to-end tests and independent review.
- [ ] Measured download under 20 MB and host-process RAM comparison.

## Round 10 additional source parity gates

- [ ] Connect allowed-website reference tabs from refreshed C# source: shared private exam profile, signed list replacement/revocation, safe navigation/popups, tab switching/closing, Exit hiding and release cleanup. Implemented with portable lifecycle/policy tests and compiled Windows integration tests; Windows runtime evidence required.
- [ ] Connect clipboard restrictions in every exam/reference document and frame, including DOM clipboard APIs, with native keyboard/clipboard enforcement preserved. Implemented with a local script check and compiled real-WebView frame tests; physical Windows acceptance required.

## Implemented portable components

These checkmarks apply only to the named component and its local tests, not to its eventual native integration. The larger feature groups above remain unchecked until end-to-end parity exists.

- [x] Exact app request HMAC, offline/native exit code derivation, P-256 proof format, X25519/HKDF/ChaCha escrow, PBKDF2 and signed verifier parsing, sealed-answer payload creation; unchanged shared fixtures and negative cases.
- [x] Portable native-exit engine and dual-store reconciliation: counted save before comparison, five-wrong cooldown, rolling-hour cap, repeated-clock refusal, stale-authority recheck, merge/penalty and relaunch decisions; 25 tests with injected stores. Round 2 supplies a Windows durable-store adapter; Windows execution and OS release integration remain open.
- [x] Connect request/state proof binding, increasing timestamps, origin-bound challenge/ticket/deep-link handling, preserved query bytes, strict SSO scope, allowed-site policy, monotonic Exit and pending-leave signing/ack policy.
- [x] Pure Windows update answer/version/hash/location checks and lock/binding/preview/install gates; no downloader or install side effects.
- [x] Keyboard shortcut, AltGr, reload/accessibility/input-language decisions and allocation-free swallowed-key bookkeeping; no OS hook is installed.
- [x] Event attribution and navigation readiness; server-observation clock independent of later wall-clock changes. Transport authentication, queue persistence and Windows sleep behavior remain outside this slice.
- [x] Bounded development harness commands for signing, state verification, update inspection and Exit evaluation, including process-level tests and error redaction.
- [x] Incoming CNG/protected/native/pending adapter test suite: the coordinator reports successful Windows workspace tests for unchanged round-2 adapter sources. This does not establish hardware, cross-account or power-loss acceptance.
- [ ] New Windows runtime/shell acceptance: eleven runtime and five shell test functions compile; their real execution awaits the next Windows CI run.
- [x] Round-2 development ZIP workflow: coordinator-reported successful Windows build/test/package checkpoint.
- [ ] Round-3 development ZIP and shell runtime validation: updated workflow and PowerShell package script are reviewed/cross-checked but await the next Windows run.

## Round 2 implemented component checkpoints

These are component-level claims. Full desktop/server feature groups above remain unchecked.

- [x] Bounded signed OJ context verification, current-request nonce/device/session/lock binding, live-versus-stored type separation, terminal clock exception, acceptance-time expiry recheck and verifier age/deadline trust policy. Captured C# active/release vector bytes and negative tests pass locally. See `docs/native-trust-round-2.md`.
- [x] Connect attempt/request generations, one-poll scheduling, bounded ticket retries, echoed nonce/HMAC checks, timeout and stale-callback refusal, confirmation recheck/cancel, native-ack gate and one-shot release action. Tests run with injected clocks/stores. See `docs/connect-session.md`.
- [x] Pending queue persistence-before-release, readback/CAS failures, strict corrupt/capacity handling, serial replay, fresh signatures and full-record acknowledgment binding; portable fault-injection tests pass.
- [x] Native lock JSON codec compatible with current C# PascalCase/base64/Unix-time fields; malformed/oversized/future data is refused. Same-lock secret-loss state cannot be cleared by restoring an older primary; fresh higher-generation registration still reconciles. Portable tests pass.
- [x] Bounded persistent `connect-driver` harness around the actual coordinator, with process tests. Its memory store and lock acknowledgments are deliberately simulated and disclosed in protocol/docs/artifact metadata.
- [x] Actual local-server protocol and lifecycle flows over HTTP and certificate-verified HTTPS: create, lock/ticket gating, progress, hand-in, early leave, offline timeout/save failure/replay/reentry, server deadline and update contract. This covers only the stated harness boundary.
- [ ] Complete Windows acceptance of DPAPI current-user encryption, owner/SYSTEM DACL, byte-lock transaction lifetime, write/flush/replace/readback, registry recovery and pending CAS storage. The coordinator reports the existing test suite passed Windows CI; cross-account, fault/power-loss, migration and physical-device acceptance remain open. See `docs/native-store.md` and `docs/pending-store.md`.
- [x] Incoming Windows development ZIP: the coordinator reports round-2 CI passed build/test/packaging for both harness binaries with limitations and hashes. The updated round-3 shell package is a separate pending gate.

## Decisions and review limits

- Portable crates forbid unsafe code; CNG, DPAPI, registry/file locks and ACL calls are isolated in `fp-windows`. Native storage transactions hold a process-wide file lock through count/compare/recheck, not only individual reads/writes.
- `VerifiedStatus`, `SessionAction` and code-check results alone do not prove live OS ownership. The future shell must recheck the matching native owner/generation immediately before releasing, and coordinate durable recovery/watchdog state.
- Stored OJ contexts may extend verifier trust; only a freshly nonce-bound live context can drive session release. Verified live contexts are checked again at acceptance.
- Connect only treats signed Submitted/Ended as leave receipts. Signed Started/Progress retains the lock even though the inspected C#/Swift clients formerly accepted Started. The real server only returns terminal successful leave receipts.
- Same-ID `secret_lost` survives dual-store reconciliation and strips verifier/boot authority. Both current copies must save/read back before ordinary native-store success. Final code-counter-reset failure still follows the baseline after the guess was durably counted; Accepted is not itself OS release permission.
- Pending stores refuse unreadable/corrupt/duplicate records and full queues instead of silently dropping evidence. The Windows pending format is encrypted with a separate DPAPI entropy domain. Round 8 adds explicit C# pending-file import before replay, with conflict/capacity refusal and protected readback before identity-bound plaintext removal; real Windows migration acceptance remains required.
- File ACL and reparse checks do not establish a complete filesystem namespace defense against a hostile same-user process. All cooperating instances must use the same trusted application-data paths. The old C# app does not participate in the new byte lock and must be stopped before migration.
- The local server fixture copies actual source and records hashes; it uses a minimal environment, random test credentials, local SQLite, no Redis/GitHub/external integrations, and loopback-only Python audit guards with explicit asyncio. This is defense in depth, not an OS network sandbox. The HTTPS fixture validates its generated CA/IP certificate.
- No Windows executable size, installer download size or host RAM measurement was collected from this macOS validation. The development harness is not a production installer/feed. New C# package-size numbers are source-reported, not remeasured here.

## Historical round-2 source changes

- At the round-2 handoff, the server defaulted discovered exams to protection off and imported the new teacher exam router without mounting it. Round 3 resolves this observation: the current source mounts it and the fixture exercises it. The fixture uses that API when present and otherwise seeds protection in its own isolated SQLite database; dashboard integration is not validated. Repeat against a stable completed source snapshot first.
- C# is now 0.9.0. New shell views, `ExamLockCoordinator`, `ExamExitController`, `PoliteLock`, `ClipboardKeeper` and `NavMethod` arrived after the initial round-2 inventory. Existing guard changes now consume explicit per-process consent for polite Connect closing and never force those processes. The final drift file records paths/hashes; review these latest sources before implementing the Rust host.

## Round 3 implemented component checkpoints

- [x] Immutable release/dev configuration, bounded strict API origin/path construction, source-compatible optional native readiness and full-DER SHA-256 pin decisions; 17 portable tests pass. Actual X.509 validation, proxy/PAC and production configuration embedding remain open.
- [x] Signed-session deadline failsafe with private owner/generation binding, repeat-observation refusal, extension/hold/finishing/probe/hard-bound behavior and clock error handling; 13 signed-envelope/session tests pass. Real OS release is not implemented.
- [x] Per-process consent policy preserving DKU actions and never forcing polite Connect apps, PID/creation-time matching and consent reset; five portable tests pass. Guard effects remain open.
- [ ] Native clocks, boot/sign-in identity, process handles and whole-app ownership lease: implemented and cross-compiled, eleven Windows tests awaiting CI.
- [ ] Win32/WebView2 development host: actual HWND/COM/controller/message loop, offline policy, visible Quit and bounded shutdown implemented; five Windows subprocess tests awaiting CI. All exam-mode integration remains open.
- [ ] Updated development package: builds all crates, includes the shell, verifies x64 PE/ZIP hashes and records sizes; reviewed but not executed yet. No production installer or updater feed.

Round-3 handoff disk check: about 2.9 GiB free; `target` about 591 MiB. No build started below 2 GiB. Keep dev/test profiles and avoid redundant target builds.

## Round 3 decisions and open problems

- A release config type does not make the executable a release application. Select build flavor at compile time and require embedded trusted config when implementing the production shell. Never feed public page data into the TLS evidence API.
- Windows `QueryInterruptTime` supplies deadline ticks; `GetTickCount64` supplies the source-compatible native guess clock. Missing registry BootId refuses the local guess clock rather than synthesizing wall-clock authority. Missing boot/sign-in identity is never evidence of reboot.
- `ApplicationLease` closes races across cooperating Rust hosts only if retained for the entire host lifecycle before replay/create/recovery. It does not exclude C# or harden every same-user namespace race; migration still needs explicit old/new exclusion.
- Deadline `Release` and process-close decisions require immediate live owner/generation/process-identity rechecks at the eventual OS-effect boundary. The failsafe is never persisted and restarts disarmed until a fresh accepted context.
- The shell is deliberately an offline development executable, not a partially locked exam browser. It links the WebView2 loader statically and requires Evergreen. Every `WEBVIEW2_*` override is refused. Actual production page/frame provenance, browser policy, lockdown and recovery must be integrated before accepting exam URLs.
- Shell async shutdown is bounded and callbacks weakly owned; profile removal can still leave a reported temporary directory if browser processes retain files. Complete BrowserProcessExited cleanup, stale-profile sweeping, trusted profile roots and migration remain open.
- Binding docs now include section Q: default-off per-exam protection, fixed signed deadlines for existing attempts and no release from turning the switch off. Preserve those semantics and explicit `exam_off`/`exam_ended` UX when integrating create errors.
- No Windows installer/download or idle-memory measurements are available. The next CI artifact reports development executable/ZIP sizes only, which cannot prove the full-app budget.

## Next run first

1. Read `ci/LAST-RUN.md` and uncommitted files. Latest supplied report covers round-25 `cece710`: package succeeds; native fails popup wipe-parent navigation, hidden-screen controller completion with valid parent, and updater descendant precondition. Execute the round-26 startup/visibility/descendant follow-ups before claiming native repairs. Coordinator owns commits/pushes.
2. Read `docs/validation-round-26.md`, `docs/round-26-{shell,update,review}.md` and `docs/source-refresh-round-26.md`; use all four runtime slots and check disk before builds. Build the actual App driver explicitly with `tools/cargo.sh build --profile dev -p fp-harness --features app-driver --bins`.
3. Verify the actively edited source against `docs/source-snapshot-round-26.tsv`. Settle the newer Mac close-consent contract against the current C# baseline before changing effect authority; the source-refresh report lists exact App/core/guard/native dependencies and regression requirements. Keep this parity gap visible.
4. Execute current profile clear/delete/request-acceptance/close/reentry/expiry and unwind regressions. Delete still needs actual Deleted acknowledgement; clear-only never retires the ledger. Verify real Start readiness prevents the fixture startup timer destroying its parent, then use navigation request/starting/completion and HRESULT traces for any remaining failures.
5. Execute hidden-screen selftest and fresh diagnostic-boundary regression. Require fresh visible=true/FairPlayCheck evidence and unchanged input desktop; use controller/pane phase and HWND/thread evidence to diagnose Engine20. Do not broaden inherited handles, relax admission, or infer shutdown from absent process enumeration.
6. Execute the deterministic updater host/leaf containment regression, then installed_app_health and its actual rename-reader/identity/sticky-uncertainty regressions. Genuine installed-App download/swap/recovery/rollback remains open beyond seeded health.
7. Design exact challenged-response suppression without losing the prior live document or permitting response body execution. The current WebView2 notification cannot directly cancel; do not claim Stop/GoBack establishes parity. Preserve signed origin admission and test real HTTP/HTTPS and navigation variants.
8. Complete native reference SAML/Box/Duo/OJ, clipboard/Exit, physical lockdown/device/crash/relaunch and C# migration acceptance. Measure final configured download and comparable production host RAM. Keep STATUS: IN PROGRESS until every parity/runtime/review gate and current Windows CI pass.

Suggested checkpoint groups: clear-only reentry; native fixture unwind/navigation evidence; installed-App observation/cleanup authority; validation and late source-parity inventory.
