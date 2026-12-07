# Round 23 independent review

The starting coordinator report remains `973e308`, native run `47765530956` and package run `47765530958`, both failed. It predates the round-21 and round-22 repairs. Review uses current source and supplied local evidence; no remote service calls, source-sibling writes or Git mutations were made.

## Inherited native input work

Reviewed mouse worker startup, readiness, exact-tag probe consumption, callback fault containment, installation cleanup, bounded stop and repeated stop/drop. The completed worker clears its thread identifier before sending completion. A stopped owner returns before posting to a thread identifier, preserving the round-22 regression. The probe remains a nonzero noncoalesced movement, and its matching injected callback consumes it before cursor delivery or synthetic-input counting. Successful SendInput alone never establishes native health. No additional blocker found in this slice. Current native execution remains required.

The production lockdown mouse port is explicitly advisory and uses installation status, while the device preview requires actual callback health. Checked this against the read-only C# source: `src/FairPlay.Guard/Lockdown.cs` intentionally does not fail locking when the mouse hook is missing. No policy change was made on the basis of the preview's stricter readiness fixture.

## Inherited updater failure cleanup

Reviewed suspended creation, job assignment, thread resume and confirmed process/job termination. Job ownership is transferred before resume. Assignment or resume failures retain their native error and must confirm cleanup before ordinary error return. The query-only thread-handle regression reaches a real ResumeThread failure after assignment. No new blocker found; Windows execution remains required.

## Acceptance limits

Cross-compilation and source review cannot prove the reported installer, private-profile deletion or hidden-desktop readiness failures resolved. Installed-App health/recovery/rollback, physical lockdown/restoration/device acceptance, institutional SSO and comparable production host memory remain open. No whole-app completion or current green Windows CI is claimed.

## Pane close failure authority

Reviewed the new `Pane::close_with` implementation and its real-controller regression against `wipe_pane`, `remove_view` and `close_everything`. Previously the first failed Close removed the controller, allowing a second call to return success and authorize deletion. The stored HRESULT now remains authoritative across repeated calls; a provisional error also refuses reentrant close while the native call is pending. Ready callbacks run after the final result is stored. Retaining controller ownership for retry is not necessary for this slice: removed panes already rely on the durable profile ledger and next-start sweep for recovery, and the failed close must never become affirmative deletion authority.

The regression holds an actual controller, injects failure, checks reentrant and repeated refusal, and verifies no deletion or ledger change across repeated wipe/removal. It explicitly closes the retained controller before fixture cleanup. No blocker found. This native fixture has not been executed by this reviewer.

## New coordinator CI evidence and installer repair

The report advanced during this round to the round-21 checkpoint `738aac2` and still reports failure, including the actual mouse callback fixture and held-operation-gate inventory regression. This supersedes the initial assumption that the supplied report predated round-21 repairs.

Independently confirmed the installer cause in source: `OperationGuard::acquire` passes `exam-update.lock` to `protected_file::prepare`, which returns `path.with_extension("gate")`. The migration inventory must exclude the actual root `exam-update.gate`. Reviewed the corrected exact-root case-insensitive exclusion, retained nested-gate/root-lock/marker coverage and native held-lock fixture. No blocker; current Windows execution still required.

## Mouse probe candidate and diagnostics

The round-21 actual native fixture still fails to acknowledge the nonzero tagged motion probe. The mouse marker is now generated as a nonzero random u32 expanded to usize, avoiding dependence on upper pointer bits surviving native mouse input transport. MOUSEINPUT and MSLLHOOKSTRUCT expose pointer-sized fields; intermediate Windows mouse input structures use ULONG extra information, but the current CI log does not prove that this particular SendInput path truncates the tag. This is explicitly a candidate compatibility correction, not an established root cause or a passing Windows repair.

Exact injected-motion/tag/data matching, callback-required health, stale health and failure rules are unchanged. A native unit regression checks zero/max/high-bit entropy inputs fit u32 and reach MOUSEINPUT unchanged. The real callback fixture now captures test-only observed injected movement, marker and mouseData for its failure diagnostic, so a subsequent native failure distinguishes no callback from marker/data mismatch. This does not synthesize callback evidence or bypass readiness.

## Installed App fixture initial review

Reviewed the separate configured fixture package, known-folder agreement, fresh-install/data/registration refusal, create-new journal, exact version/hash checks, confirmed journal/start-count/health-marker authority and normal separate-desktop launch. The workflow uses a dedicated disposable runner and retains a clear seeded-post-swap scope. Requested that child process handles be opened immediately before retaining Process objects for cleanup, and that supervisor identity be recorded. Native parsing/execution and desktop restoration remain unexecuted here.

Final fixture review confirmed the requested retained child/supervisor handles and supervisor identity evidence. The version query now uses a bounded redirected native process; the configured package build receives a relative output directory, consistent with build.ps1 joining it to the repository root. The authority tests also reject either an existing install or data directory. No blocker found in the final scripts or dedicated workflow job. Native PowerShell and installed-App execution remain required.

Reviewed bounded WebView process snapshot diagnostics: at most four PID/kind entries, read-only environment query and HRESULT fallback. Requested computing the COM snapshot before borrowing lifecycle RefCells, preventing a reentrant browser callback from encountering a diagnostic-held borrow. Diagnostics must not alter lifecycle success or timeout authority.

## Live cleanup controller and deletion ordering

Reviewed the new private-profile cleanup path against the newer native diagnostics reporting unavailable profile identity/interface after controller closure. Pane profile names are captured while live. Cleanup opens a hidden owned-profile controller and keeps its profile usable through clear and Delete request, then closes that controller. Ledger retirement requires both successful close and a real Deleted acknowledgement; callbacks arriving during Delete or Close cannot retire early. Refusal, deadline, failed Close and already-settled failure retain the ledger, and the controller-closing closure is consumed once. Pending controller accounting and the original wipe deadline remain in force.

The new ordering regression exercises acknowledgement before and during close, successful retirement, failed close and reentrant failed completion; a late acknowledgement cannot reverse failure or duplicate completion. Requested accurate naming for reentrant failed completion, which is not itself elapsed-deadline injection. Existing deadline regressions remain separate. No further blocker found in this review; new real-controller cleanup behavior awaits Windows execution.

The host and shell diagnostic paths now compute the native process snapshot before borrowing lifecycle state. The updater owner independently reviewed the mouse sentinel change and found no authority bypass; it remains an unproven compatibility candidate pending native execution and marker diagnostics.

## Remaining browser exit source audit

The coordinator report advanced again to round-22 checkpoint `a14b9f5`, native run `47768910437` and package run `47768910471`, checked December 7 at 15:16. It still fails. The actual-Host fixture reports a browser-exit timeout after profile identity failure; the persistent fixture reports native-context navigation timeout. This evidence does not include the current live-controller cleanup repair or process snapshot diagnostics.

Read `host.rs`, `native_context.rs`, shell controller accounting and the relevant native fixtures without further builds. Host handlers hold weak owner references; closure takes/drops the controller and WebView references and explicitly calls Close. The retained environment supports browser-exit observation; no concrete strong-reference cycle was established. Secondary-context controller accounting shares the shell's pending-controller bookkeeping, but the apparent scenario of a secondary request erasing previously observed main exit is blocked by synchronous stopping plus make_pane_in's stopping guard. It is not a validated defect.

No source-backed cause of the remaining browser-exit timeout was established, so no speculative lifetime or timeout change was made. The five-second post-callback exit budget and thirty-second pending-callback budget remain unchanged. Current native execution with the bounded process/lifecycle snapshot is needed to distinguish remaining live browser ownership from delayed or missing exit notification.
