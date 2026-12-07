# Round 19 independent review

Reviewed the inherited round-18 updater mutation guards, termination authority, watchdog report handoff and recovery leases; team API contracts; current shell deletion lifecycle; native desktop supervision; and the round-19 staging and first-start update changes. No builds, Git mutations, remote calls, source-sibling writes or prohibited-directory reads were performed by this reviewer. The coordinator owns test results.

The CI report initially listed native run `47688775361` at `eee41fb` as in progress. It later changed to completed failures for that native run and release-candidate run `47688775354`. The new setup diagnostic identifies `SetSecurityInfo` while protecting the installation root DACL, with Windows error 5. Native shell failures include sharing error 32 in held-profile lifecycle tests and browser smoke readiness failures. These failures were sent to the relevant owners; cross-compilation is not evidence of their resolution.

## Confirmed desktop fallback defect

`run_host` previously discarded the result of terminating its startup child and the subsequent three-second wait, then returned `HostResult::Unavailable`. The shell treats that result as permission to start normally on the default desktop. If the hidden child survived, it could retain the single-instance/application leases and leave the fallback trying to activate inaccessible UI; a delayed child could also continue its startup while fallback began.

The readiness-failure path now permits fallback only after `WaitForSingleObject` confirms `WAIT_OBJECT_0`. An unconfirmed stop returns `Finished` with exit code 1. The termination error, wait result and native wait failure are logged without treating timeout as a native error. Already-exited children still allow fallback. No desktop or security policy is relaxed.

The Windows regression supplies a current-process handle with only SYNCHRONIZE access, proving a refused termination leaves the process live and cannot authorize fallback; it also covers an invalid handle, actual bounded termination of a contained child, and a repeated already-exited check. The fixture child is contained solely for test cleanup. Production startup does not gain kill-on-close behavior that could interfere with its watchdog. The regression requires Windows execution; the reviewer did not run it.

## Staging and first-start review

The staging change refuses unfinished or corrupt update journals and pending setup transactions before removing staged versions or downloading. It checks again before extraction. Regression cases preserve existing manifest/journal bytes, prove no network call before initial refusal, cover a transaction appearing during download and retain next-version staging after completed journals. The guards are state checks, not a general cross-process serialization mechanism. Supported production paths additionally retain the native adapter mutex and live-shell exclusion.

The App first-start change blocks update checks, scheduled checks and manual installation while its new version is awaiting health confirmation. Its update context also reports that busy state. Successful confirmation schedules the next check once. This prevents the supported live App from starting staging while its own health confirmation removes the previous staging tree. No blocker found in the reviewed changes; tests and native timing remain coordinator acceptance responsibilities.

## Profile deadline review

Late clear-data callbacks now consult the deletion deadline before acquiring Delete authority. Deleted callbacks require a requested live operation and consult the deadline before retiring durable evidence. Expiration preserves the ledger and completes failure once; duplicate callbacks retain terminal state. No blocker found in these changes. This deadline repair does not establish the cause or resolution of native profile-sharing/browser failures.

## Remaining evidence limits

No additional proven defect was found in the inherited watchdog relaunch-before-report handoff or updater guard release ordering. Desktop adoption still depends on synchronous recovery and restarted UI readiness fitting the existing bounded search. Physical restoration, native startup/rollback, WebView2 cleanup, institutional browser flows and fresh Windows CI remain unverified.

## Native failure repairs and diagnostic review

Reviewed the updater's protection-handle adjustment after the new CI trace located error 5 at `SetSecurityInfo`: READ_CONTROL is added alongside WRITE_DAC only when acquiring the protection handle. Ordinary ancestor guards remain unchanged. Current-user/SYSTEM-only ACL contents, reparse validation and deny-delete sharing remain intact. A native regression reads the existing DACL through that exact protection handle, checks that rename is still refused, then verifies the final protected DACL. No blocker found. Missing descriptor-read access remains a candidate explanation until the next Windows run proves the actual ACL call succeeds.

Reviewed the profile guard sharing adjustment after native tests reported error 32 for a child-directory rename and ledger replacement under held roots. Directory handles now share reads and writes while continuing to deny delete sharing; ordinary file cleanup handles retain read-only sharing. Reparse and identity validation remain unchanged. Existing native regressions require held roots/ancestors to resist renaming while permitting legitimate child operations and ledger updates. No blocker found; Windows execution must confirm the repair and downstream smoke behavior.

Reviewed the coordinator's compact two-line Windows failure digest and its final workflow replay after artifact logging. The original failure status and full-log artifact are retained. The new synthetic regression covers 56 failures plus 50 cleanup lines fitting the coordinator's last-200-lines capture, reducing the prior loss of early shell failures. No blocker found; this improves evidence transport and does not mask failing tests.

The shell owner independently reviewed the desktop fallback change and native fixture and found no blocker. Actual Windows termination and fallback acceptance remains pending.

## Follow-up staging integration finding

Deeper review found an interaction requiring correction before acceptance: `startup_check` returns Proceed for a stale Staged journal, while App startup does not recover its staged-version field from that journal. The new blanket staging refusal would therefore leave an interrupted pre-swap helper permanently unable to retry through ordinary UI downloads. This finding was sent to the updater owner and coordinator. The remedy must preserve live-journal authority and use guarded recovery/retry; simply deleting a pending journal during staging is not acceptable.

The first-start regressions exercise native and page-triggered update requests before health, preserve rollback evidence, advance beyond the normal update timer, then require a single post-confirmation check and successful download/apply. A failed renderer keeps all new update work blocked. Review of queued timer callbacks and job completions found they recheck the new busy context at destructive/action boundaries; initial startup sets first-start state before scheduling or job creation. Confirmation runs synchronously and returns from its cleanup before marking App confirmation and scheduling new work.

The updater owner corrected the stale-Staged integration finding. Startup now routes that state through RecoveryRequired; the recovery helper accepts it, waits for its parent, acquires operation and shell-exclusion guards, reloads matching journal authority, and refuses fresh/future timestamps or a missing/nonregular current executable. Only a stale staged transaction is cleared; its staged manifest/payload remain, and guards drop before relaunch. Tests cover exclusion refusal/retry, preserved payload and later apply, refresh during parent wait, future timestamps and missing current. The App regression covers failed helper retry while withholding exam entry and new update work. No blocker found in the correction. Coordinator tests determine acceptance; Windows execution remains required.

At final documentation review, `ci/LAST-RUN.md` advanced again to checkpoint `962815c`: native run `47762644229` and release-candidate run `47762644234`, both failed, checked December 7 at 14:26:47 CST. Setup still fails at SetSecurityInfo with error 5. The native tail now also includes private-profile tests failing with sharing error 32, hidden-screen selftest exit 1 and preview readiness failure. This report covers inherited round-18 changes, not the current round-19 repairs. The coordinator and shell owner were notified before handoff. Final local validation JSON records zero exit codes for formatting, native workspace, Windows check and both Clippy runs; summing the final workspace log confirms 1,454 passed, zero failed/ignored.

Reviewed the final diagnostic-only refinement after the coordinator identified an additional 400-character per-line cap. The first panic location now shares the case header, allowing the second bounded line to begin with the assertion/native details. A synthetic case includes a 100-character log prefix and that cap and retains both keyboard and mouse readiness flags. Original first-panic selection, backtrace stopping, round-robin case limits and full-log evidence remain intact. No blocker found; the coordinator reports 12 digest tests passed. The reviewer ran no additional builds or tests for this refinement.
