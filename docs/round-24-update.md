# Round 24 updater and installed-App fixture review

The supplied starting CI report covers failed round-22 checkpoint `a14b9f5`, native `47768910437` and package `47768910471`, checked December 7 at 15:16:04 CST. It predates inherited round-23 fixes. The actual `exam-update.gate` exclusion and native held-gate regression remain intact; review reconfirmed that `protected_file::prepare` changes the requested `.lock` extension to `.gate`. No newer installer runtime result is claimed.

## Evidence observation must not obstruct the App

The inherited installed-App fixture used `Get-Content` and `File.ReadAllText` while polling files the real updater atomically replaces. A reader that denies delete sharing can transiently prevent the Windows rename even though the observer is read-only. Polling now opens journal and health files with explicit `ReadWrite | Delete` sharing. Reads are bounded at 65,536 bytes and decode strict UTF-8. Missing or transiently unavailable evidence cannot establish health; the existing deadline and exact journal/version checks remain unchanged.

The PowerShell regression retains the same observation handle across an actual overwrite rename. The old handle must read the original snapshot and a new reader must see replacement bytes. Additional cases accept exactly the byte limit and reject oversize and malformed UTF-8 input. Independent review found no blocker in this slice.

## Confirm termination before uninstalling fixture files

Setup timeout previously requested process-tree termination and immediately allowed the `finally` block to uninstall. Version-query and App cleanup could likewise leave an unconfirmed process after a termination error. All four paths now use one bounded helper: wait normally, request tree termination on timeout, and wait ten seconds for confirmed process exit. A timeout with confirmed termination still fails the original operation; it only makes subsequent cleanup eligible. Failed kill or unconfirmed wait never grants that eligibility.

Setup authority and App-process authority are tracked separately. Unconfirmed version-query, retained child, or supervisor termination leaves App-process authority false; child/supervisor cleanup errors do not get overwritten by later success. Independent review also identified that a failed final child enumeration must refuse uninstall; that catch now sets the same sticky refusal. Uninstall requires both authorities, preserving installation/evidence if any owned process exit remains unconfirmed. Desktop restoration and evidence collection still run.

Mock process cases cover normal exit, timeout followed by confirmed kill, timeout without confirmation, and a kill exception, including exact bounded waits and tree-termination requests. A truth table requires both authorities before uninstall. These mocks test the orchestration and do not substitute for actual Windows process-tree execution. Waiting for a killed parent does not prove every unobserved descendant exited; the retained-process checks do not claim that broader guarantee.

## Validation and limits

`git diff --check` passes. PowerShell is unavailable on this Mac; script execution and the native held-handle replacement regression remain pending the existing `installed_app_health` Windows job, which runs `test-app-health-script.ps1` before the genuine installed-App fixture. The later diagnostic-only shell cross-review followup requires coordinator Rust formatting/type-check validation; no updater Rust source changed. Full installed-App download, apply, recovery and rollback remain open. The health fixture still explicitly claims only seeded post-swap startup health, real WebView2, and production desktop supervision.

No Git mutations, remote-service calls, source-sibling writes or prohibited-directory reads were performed.

## Cross-review of shell cleanup and native navigation

Read-only cross-review found no blocker in the new clear-only profile operation: success requires the clear callback, successful cleanup-controller closure and an unexpired deadline; the durable ledger remains for later actual deletion. The native persistent-navigation fixture uses HTTP-allowing site policy, the expected separate University environment/profile and consistent shell/brain identifiers. No concrete cause of the stale Windows timeout was established. The shell owner was notified that native environment creation failures can be lost when the fixture's StandaloneBrain ignores application events, while common-shell stage diagnostics do not expose native-context creation HRESULTs. Fresh native diagnostics are needed; no timeout change or speculative production behavior change was recommended.

Final supplied CI reread remains failed `a14b9f5`, checked 15:16:04 CST. No current native repair or PowerShell pass is claimed.


With explicit shell-owner allocation, the cross-review followup adds native-context diagnostic status (requested/stopped/epoch/pending, retained environment HRESULT, lifecycle and bounded process snapshot) for native fixtures, plus environment/pane creation failure logs. Snapshot COM calls happen before formatting borrows. The shell owner wires the fixture's context diagnostic, cloning its context Rc before calling across COM. These changes preserve error handling and browser behavior; they only make a future native failure distinguishable from navigation/title mismatches. Coordinator owns compilation and formatting verification.

Independent review found no blocker in the diagnostic followup: environment cloning precedes COM process queries, formatting borrows follow those queries, and error retention/logging changes no authority or timing.

## Read-only source refresh and omitted-exam connector redemption

A later external source change makes connector `redeem.exam` optional for site-declared tickets. Read-only review of `server/app/connect/site_api.py` and `v2.py` confirms explicit-exam redemption keeps its original response shape, while omission requires an authenticated matching site and a site-declared exam key. The response supplies the actual exam reference, stripped site key and declared end. Rust App/device signed request and response formats are unchanged; this is a site-connector contract change.

`tools/e2e_flows.py` now retains named redemption and asserts its unchanged shape, explicitly reopens the Rust coordinator ticket flow, then verifies a fresh ticket rejects a wrong named exam and an authenticated foreign site without being consumed. The rightful connector redeems it with exam omitted and must receive the exact exam reference, site key and declared end. A replay is refused; subsequent progress, extension and hand-in use that returned exam reference. Teacher-defined tickets refuse omitted exam before existing successful named redemption, proving refusal did not spend the ticket. This adds nine assertions per transport. Coordinator executes the refreshed copied-real-server suites; no server source is modified by this workstream.

## Fresh Windows evidence and release argument repair

The coordinator report advanced to checkpoint `e8c0f2c`, checked December 7 at 15:37:24 CST: package run `47771712573` succeeds, native workflow `47771712487` fails. The installed-App health job now supplies concrete evidence that the configured watchdog build receives an unexpected `-` argument before the App fixture can run.

`build.ps1` assigned the output of an `if` expression to an untyped variable. The release branch emitted one item, so PowerShell reduced it to a scalar string; splatting that scalar lost the intended argument boundaries. The profile argument variable is now explicitly `string[]`, covering watchdog, configured shell and ordinary package builds without changing profile selection.

The existing health fixture script test parses the actual production assignment from `build.ps1`, executes it for release/dist/dev, requires an array, and round-trips the full watchdog build argument list through a native Python process. The assertion compares exact tokens, so the one-element release case cannot regress into character arguments. This test runs before the real installed-App fixture in the existing workflow. Local whitespace checks pass; PowerShell and actual configured Windows build execution remain pending. No Rust compilation is needed for this repair.

Independent review accepted the explicit profile-argument array and AST/native-argv regression without changes. PowerShell execution is still pending.

A further shell cross-review examined the candidate Delete → actual Deleted acknowledgement → cleanup-controller Close ordering after fresh Windows evidence showed Delete accepted but no acknowledgement before timeout. The `delete_accepted` gate prevents a synchronous Deleted callback from authorizing Close or retirement before Delete returns success. Successful Close and acknowledgement remain necessary for ledger retirement; taken closure ownership and sticky result/deadline polling preserve failure through reentry. Requested regression coverage includes acknowledgement before failed Delete, accepted Delete without acknowledgement, and repeated acknowledgement during Close. No authority blocker was found; actual Windows event ordering remains a candidate requiring native execution, not a proven repair.
