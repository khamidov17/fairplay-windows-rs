# Round 26 independent review

## Evidence boundary

Read `PROGRESS.md`, `ci/LAST-RUN.md`, the team App contract, the four `claude-*` handoff documents, round-25 reviews and the inherited scope, browser and packaging changes. During this round the coordinator externally checkpointed inherited work as `cece710`. This review made no Git mutations, remote requests, prohibited-directory reads or source-sibling writes.

The supplied CI report at review startup still covers `b8d8db1`, checked December 7 at 15:57:56 CST: release candidate succeeds, native validation fails. It does not execute the round-25 checkpoint or this round. Native runtime, institutional SSO, PowerShell, installed-App recovery and physical lockdown acceptance cannot be inferred from source review or cross-checks.

## Companion sign-in policy

Read the actual App reference-tab query/event integration, `fp-modes::connect_tabs`, `fp-core::connect::scope`, their regression tests and current read-only Swift `SiteTabs.swift`, `ExamScope.swift` and `ExamNavigator.swift`.

Each reference owns its own scope, derived from the signed reference specification. A navigation first passes the site-specific ceiling before mutating that scope. Redirect authority requires the admitted navigation ID and the browser redirect flag; a new script navigation does not acquire it. Source parsing refuses malformed/credential-bearing input and does not turn non-web origins into an absent source. Frames and document requests use the recorded scope. The own-site commit removes transient authority, navigation completion retires navigation bookkeeping, and closure removes the whole scope. Box additionally retains its host/account-path ceiling; only Box opts into the recorded-chain Duo handoff. The nondefault OJ sign-in service belongs only to the exact OJ reference. Popup routing does not grant sign-in authority. Block notices expose the parsed host rather than full URLs. No concrete blocker found in these changes.

The 16-origin cap belongs to the source's newly added Duo jump branch. The existing source redirect/form paths do not apply a universal cap, so this review does not mislabel that existing parity rule as a new regression. The actual-App server scenarios exercise signed configuration and real policy queries, but inject browser callbacks and therefore do not prove native source/method attribution or live SSO.

## Windows workflow and inherited observer fixture

The native workflow preserves formatting, PowerShell parsing, portable fixture tests, all-target Windows checks/lints, all workspace tests with no-fail-fast, WebView2-required smoke tests, bounded failure diagnostics, built installer/development artifacts and the separate installed-App health job. Package-only success remains distinct from native validation. No test skip, failure masking or weaker acceptance gate was found.

The inherited observer fixture calls Rust `std::fs::rename`, matching the production atomic replacement boundary. It holds the actual evidence reader during replacement, checks both old-handle and new-path snapshots and retains a negative delete-sharing control. It also exercises bounded normal and forced child termination. This is valid targeted coverage, but its current Windows result remains unavailable; source review cannot identify the old .NET File.Move error as repaired.

## Private-profile clear/delete ownership audit

Read `private_profiles.rs` end to end, including ledger identity/durability, subscription ownership, clear initiation and completion, Delete acceptance and acknowledgement, controller closure, timeout/cancellation and callback regressions. COM callbacks hold weak operation references; borrowed profile/controller/completion cells are released before invoking external code. Delete success requires request acceptance, actual Deleted acknowledgement, successful controller Close, the original deadline and durable ledger retirement. Clear-only success never retires the ledger. Failure/cancellation settles once before closing or invoking client completion. No weakening of these gates is needed.

Found and fixed a clear-only reentrancy defect. `complete_clear` takes its controller-close closure before calling it. A duplicate clear callback during that call previously interpreted the absent in-flight closure as a failed close and settled the whole operation false before the original Close returned. The delete path already handles this case by returning while closure completion remains pending. Clear-only now does the same. The first clear acknowledgement remains authoritative, the outer Close result/deadline still decide success, and cancellation cannot be overwritten.

Added `clear_only_reentrant_completion_waits_for_close_and_preserves_cancellation`: three outcomes cover successful Close, failed Close and cancellation during Close; nested callbacks supply both success and failure, proving first-result retention and no premature completion. Every outcome requires exactly one Close and completion, preserved durable ledger and no Delete. This test is Windows-gated; coordinator cross-check evidence and eventual Windows execution must be reported separately. No claim is made that this defect caused the existing CI failure.

## Installed-App child-observer change

Reviewed the updater owner's new `Test-AppHealthChildObservation` and caller after held-handle capture. An earlier CIM command-line/PID observation previously could be paired with a later same-image process object without creation-time equality. The helper now binds PID, parent PID, both image paths, the exam-desktop marker and CIM microsecond-resolution UTC creation time to the held process object's StartTime, and rejects children predating the supervisor. Mismatches dispose the candidate without granting child cleanup authority. Fixtures independently vary each identity field and cover the microsecond boundary. No blocker found; actual PowerShell execution remains required on Windows.

The shell workstream independently reviewed the clear-only fix and new regression against `finish`, `poll` and delete-mode behavior. It found no blocker: the close-cell borrow ends before external Close, reentry preserves the first acknowledgement, cancellation stays terminal and ledger ownership is unchanged. Windows execution remains required.

## Follow-up observation failure review

The coordinator found that mismatched/unopenable child observations also must remove uninstall authority, since the genuine desktop child is not contained in the screen-check job. The updater now makes this uncertainty sticky. Review then found that CIM enumeration itself remained outside that new catch: an early enumeration failure followed by an empty final observation could still leave cleanup authority true. The updater moved the catch around the entire observation and added incomplete-row refusal. The extracted-production-function fixture now covers matching handle retention, changed creation time, process-open failure, enumeration failure and incomplete row, plus a subsequent successful empty observation that must still refuse uninstall. Evidence capture occurs before transfer to the retained child table, avoiding a disposed handle in that table on evidence failure. Re-reviewed final patch; no remaining blocker found in this slice.

## Navigation diagnostics and native fixture cleanup

Reviewed the shell owner's test-only navigation trace and runtime navigation-start HRESULT diagnostic. The trace distinguishes actual Navigate requests/results, NavigationStarting admission/errors and completion status. Counters are bounded by saturation and carry no URL. The runtime diagnostic contains view/pane identity and HRESULT only; the guard retains cancellation-first behavior and propagates errors. The persistent profile fixture still requires actual navigation and now asserts observed accepted request/start events. This is better evidence for the unresolved about:blank timeout, not a diagnosed native repair.

Reviewed extracted apartment/server guards and per-launch fixture ownership. The persistent test previously could unwind before shutting down the browser, closing the window or stopping the server. It now follows bounded browser shutdown on both successful and failing paths. Drop ordering keeps the COM apartment alive through pane/controller/profile/window cleanup. The local server retains its bounded read/write operations and is signalled and joined on unwind. The new injected-panic regression checks window destruction, profile removal and server exit. No blocker found; native execution remains required.

Reviewed the coordinator's digest marker for navigation-start failures and its regression with verbose progress and many cleanup lines. It retains the first cause and timeout within existing line/output bounds; it does not change test acceptance or suppress failures. The coordinator reports all 16 digest tests pass.

Final review read of `ci/LAST-RUN.md` still covers failed native checkpoint `b8d8db1`; no round-25/26 Windows success is claimed. `git diff --check` passes. Coordinator validation owns the frozen workspace compilation/test evidence; this workstream did not execute Windows-only tests on macOS.

## Tracked PID follow-up

The coordinator identified an additional existing-key shortcut: a PID already in the retained-child table bypassed subsequent identity comparison. The final observer now validates every such CIM row against the retained process identity before image/command filtering. A reused/mismatched PID makes uncertainty sticky and preserves the old held handle; it cannot authorize cleanup of a newly observed process. The extracted production-observer fixture covers a matching tracked child without reopening it or duplicating evidence, and a reused tracked PID with retained table/handle and persistent uninstall denial. Final follow-up review found no blocker. PowerShell execution remains pending.

## Late external source drift

Reviewed the newly changed Mac consent/controller/launch code and both updated source test files. This is a material new policy, conflicting with existing Rust and C# per-listed-process/no-force semantics: empty-list consent and later apps are covered, refusing apps block, and a separate explicit app-force action is introduced while automatic app requests remain normal and helper signaling remains SIGTERM. No broad effect authority was added during the audit. `docs/source-refresh-round-26.md` records exact differences and coordinated UI, identity, guard, blocker, action and native-test dependencies as an unchecked parity gate.

The same refresh records the shell-reviewed challenged-response precommit cancellation gap. The available WebResourceResponseReceived callback is observational; no native precommit equivalence is established. These late changes are not covered by the round's passing old-contract tests or by the earlier companion-scope component checkmark. Sources were read only; new Mac tests were inspected, not executed.

## Fresh cece710 Windows evidence and hidden-screen assessment

The coordinator report advanced to round-25 `cece710`, checked December 7 at 16:21:19 CST: native run `47778142869` fails while release candidate `47778142780` succeeds. This supersedes the earlier report limitation above, but still does not execute round-26 changes.

The hidden-screen error is now specifically controller completion HRESULT `0x80070578`, with `parent_valid=true`, matching parent/current UI thread and desktop `FairPlayCheck`. This excludes the simple claim that the supplied parent HWND was already invalid in the host at logging time. It does not identify an internal Chromium window or prove the browser's own desktop/thread context. The failure occurs before visibility/pane settings and script initialization, so later pane policy calls cannot be assigned as its observed cause.

Read the C# SelfTestWindow/ExamDesktop and Rust desktop launcher, admission, Shell window creation, environment and controller setup. Both create the named desktop with default security and launch the child on `WinSta0\FairPlayCheck`; neither switches input for this test. Rust's retained job specifies kill-on-close only, with no UI handle restriction, so there is no source basis to remove containment or broaden handle inheritance. Unique profile and controller choices differ, but the report alone does not identify them as causal.

A concrete source parity difference is window visibility: C# creates WebView2 after the shown WPF window's Loaded event; Rust creates an unshown top-level Shell for every isolated mode, including SelfTest. Showing only the admitted SelfTest window on the non-input test desktop is a justified candidate correction to reproduce the source setup. It must keep exact desktop/event admission, avoid SwitchDesktop, keep other isolated modes unchanged, and preserve full rendering/shutdown/profile/readiness gates. Native tests should observe a visible parent/ancestor and unchanged input desktop. No claim is made that visibility explains the HRESULT until the candidate executes on Windows.

## Fresh-CI fixes reviewed

The shell workstream identified a concrete fixture contract violation: the popup and persistent-profile tests created a normal Shell but never opened its Start view. The production 30-second INIT timer consequently classifies the fixture as incomplete and closes its window during long cleanup/navigation cases. The patch opens the real Start page, waits for trusted readiness, explicitly exercises the same production INIT handler and requires the window to remain live/nonstopping. A negative fixture proves that missing Start still triggers the production timeout path and actual destruction. The guard is not skipped and its deadline is unchanged. The persistent root is also marked browser-requested so unwinding cannot delete nested profile data before confirmed browser shutdown. Reviewed with no blocker; Windows execution remains required to establish the reported failures clear.

Reviewed the SelfTest-only visibility correction in `prod.rs`, actual visibility/desktop diagnostic and fresh-boundary smoke assertion. Other isolated modes stay hidden. The test retains unchanged input-desktop, actual rendering, shutdown and profile cleanup assertions. This reproduces the C# shown-window setup on the non-input desktop; causality for controller completion HRESULT remains pending native execution.

The new updater CI failure reaches the descendant-presence assertion after kill succeeded: its cmd/ping fixture did not establish two job processes. The patch replaces that external utility dependency with a test-binary host spawning a test-binary leaf. Both helper entries are ignored during ordinary libtest enumeration solely because the active parent invokes them explicitly with exact names. The original parent test is still active and still requires at least two actual job processes, successful production kill, zero remaining job processes and host exit. Query/count errors are collected before cleanup and assertions. The leaf self-exits after 30 seconds; the host bounds its wait to 30 seconds plus up to five seconds of termination confirmation. No production updater behavior changes. No blocker found; the helper routing is not a skip of the native acceptance test, and its Windows outcome remains pending.
