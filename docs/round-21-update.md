# Round 21 updater recovery review

The startup Windows report was failed native run `47762644229` and package run `47762644234` at `962815c`, predating the protection-handle `READ_CONTROL` fix. During this round it advanced to failed native `47764336280` and package `47764336297` at `cbfaf344`, checked December 7 at 14:41:25 CST. The new installer failure has advanced beyond ACL protection to error 33 during payload/prior-installation inspection. No further speculative ACL change was made; installer success is still unproven.

Review identified the rollback counterpart of the earlier interrupted-update executable-presence defect. `swap_back` could replace the current application with a prior directory lacking its executable, then delete the failed/new version. Interrupted `RollingBack` recovery after the restore rename could likewise record a successful rollback and discard evidence even when the restored executable was missing.

The rollback source now must contain a regular, single-link main executable before any current/failed directory mutation. An already-restored interrupted rollback validates its current executable before recording the restored version, committing `RolledBack`, rejecting the new version or cleaning staging and failed evidence. Existing file validation rejects symlinks, Windows reparse points, nonregular files and multiply linked executables. This is presence/type validation, not a new authenticity claim about old installed binaries.

Two portable regressions cover missing and nonregular executables. Direct rollback preserves the new application and pre-existing failed evidence. Interrupted recovery exercises before either rename, after the first rename and after restoration; repeated refusal preserves the journal, staging manifest and available new application, attempts no launch and keeps startup recovery required. Replacing the invalid old executable permits normal recovery and exactly one relaunch.

Independent reviewer `/root/review` approved the final guards and regression coverage with no blocker. Cargo execution is serialized by the coordinator; consult the round-21 validation report for final test/check results. This workstream made no Git mutations, remote calls, source-sibling writes or prohibited-directory reads. Actual Windows ACL/installer, installed-App recovery, first-start health and rollback acceptance remain open.

## Native assignment failure coverage

The production job-assignment step now lives in a small helper retaining the existing failed-launch cleanup behavior. A new Windows regression opens a real named job with query-only access, creates a real suspended child, and passes that restricted handle through the production assignment helper. The actual `AssignProcessToJobObject` call must fail with access denied. Before the error returns, cleanup must positively establish child exit; the regression also checks that no job association was recorded and the job has no active processes. It uses neither fabricated API results nor invalid native handles. This closes the prior test gap between manually invoking cleanup and reaching cleanup through an actual failing assignment call. The fixture has a cleanup fallback before assertions if the behavior regresses.

The coordinator reports the focused fp-update suite passes after the rollback changes. Independent review approved the process extraction and native fixture with no blocker. Final Windows cross-check and Clippy are recorded by the coordinator. Native test execution still awaits Windows CI; no actual ResumeThread failure injection is claimed.


## Fresh Windows installer failure

The native setup and release-candidate failures now report Windows error 33, a locked file region, while inspecting payload and prior installation. Source tracing identifies a self-conflict: setup owns `OperationGuard`, which exclusively locks byte zero of `exam-update.lock`, then migration inventory opens and hashes every file in the same data directory through separate handles. Windows enforces that byte-range lock even against another handle in the owning process.

Inventory now omits only the root `exam-update.lock` coordination artifact from content hashing. It does not release, delete or replace that file, bypass access errors on other files, or omit exam markers, saved answers or nested files with the same name. A portable scope test checks those distinctions. A Windows regression holds the actual production operation guard, inventories saved answers successfully, verifies another guard remains refused and the lock file still exists, then verifies successful reacquisition and the same inventory after release. Existing native full setup tests exercise the complete failing path. Native execution of this candidate repair awaits the next supplied CI run.

Independent review also approved the exact-root migration exclusion and native held-gate fixture. This workstream independently reviewed the mouse probe change: callback-derived health authority and probe consumption remain intact; the native cursor/counter assertion is appropriate for unattended CI and awaits execution.

## Latest supplied CI checkpoint

A later report covers `973e308` (round 20): native `47765530956` and package `47765530958`, both failed, checked December 7 at 14:50:24 CST. It repeats setup error 33, the stale profile write-handle assertion, mouse probe readiness failure and hidden-screen failure. Browser restart now times out waiting for orphan-profile Deleted acknowledgement; Connect-owner wipe still times out. This report does not execute round-21 fixes.
