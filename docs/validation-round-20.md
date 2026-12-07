# Round 20 validation

Inherited round-19 work was externally checkpointed as `cbfaf34`; this round began with a clean worktree. Four available runtime slots covered updater recovery/native launch, shell controller ownership, independent review/desktop event observation and coordinator validation. No Git mutations, pushes, remote-service calls, prohibited-directory reads or source-sibling writes were performed. Cargo uses `tools/cargo.sh`, locked dependencies, shared target output and debug-free dev/test profiles. No SDK or toolchain was downloaded.

## Supplied Windows evidence

At startup, the supplied `ci/LAST-RUN.md` reports completed failures at `962815c`: native validation `47762644229` and release candidate `47762644234`, checked December 7 at 14:26:47 CST. This predates round-19 repairs. It identifies installer SetSecurityInfo error 5, private-profile sharing failures, WebView2 controller/navigation timeouts and unsuccessful preview/startup smoke tests. The final reread is unchanged. Current-tree Windows success cannot be inferred from that report. No failure gate or security policy was relaxed.

Round 19's protection-handle READ_CONTROL and profile directory-sharing fixes still need native execution. Round 20 adds effective-ACL coverage for inherited broad access on pre-existing descendants, without changing production DACL behavior. The independent preview readiness failure still needs the complete native diagnostic from a new run; cross-compilation does not prove hook readiness.

## Changes and independent review

- Interrupted Swapping recovery validates the restored current executable before retiring a recovered Staged journal. Missing executables retain journal/version/payload evidence and refuse relaunch, including repeated recovery attempts.
- Failed native launch after suspended child creation distinguishes confirmed termination from uncertain cleanup. The latter carries a typed error through the launcher and refuses rollback, preserving Swapped/current/previous/staging. Portable regressions cover classification and the complete apply refusal; a native test exercises actual suspended-child cleanup. Actual AssignProcessToJobObject/ResumeThread failures are reviewed source paths, not end-to-end fault-injected Windows evidence.
- Failed WebView2 initialization closes the supplied controller before reporting failure. Unowned late callbacks also close controllers. Only the callback or immediate-error path that consumes its pending slot can settle that controller request, so duplicate completion cannot settle another operation. Native fixtures exercise failure before/after settings, success transfer and duplicate completion with two pending operations.
- Failed native lock-event waits now return unavailable evidence; only WAIT_TIMEOUT means explicitly unlocked. Existing live-marker fallback remains effective. A native regression covers real reset/set events and an invalid handle.

Independent reviewers approved the final changes and found/fixed the additional shell completion-ownership paths during review. See `docs/round-20-update.md`, `docs/round-20-shell.md` and `docs/round-20-review.md`.

## Local validation

Initial workspace tests passed 1,454 cases, zero failures/ignored; initial Windows all-target check passed. Intermediate workspace validation passed 1,455 cases before the native-launch correction. Final results:

| Check | Evidence | Result |
|---|---|---|
| Native workspace | `out/round-20-workspace-complete.log` | 1,457 passed; zero failed/ignored |
| Windows all-target check | `out/round-20-windows-check-complete.log` | Passed |
| Host all-target Clippy | `out/round-20-host-clippy-complete.log` | Optional App driver, warnings denied: passed |
| Windows all-target Clippy | `out/round-20-windows-clippy-complete.log` | Optional App driver, warnings denied: passed |
| Formatting and whitespace | `out/round-20-format-complete.log`, `git diff --check` | Passed |

Exact final Cargo arguments, timings and pre-build disk readings are recorded in `out/round-20-validation-complete.json`.

Python tooling passed 71 cases across ten scripts, including asset checkout validation (`out/round-20-python.json`). All 943 inventoried source paths matched the recorded snapshot at both checks (`out/round-20-source-{initial,final}.json`). Disk began at 9.4 GiB free and remained above the 2 GiB build floor; no cleanup or additional toolchain was necessary.

## Copied-real-server integration

The dev driver build passed (`out/round-20-drivers.log`). The coordinator/managed suite passed 493 assertions across HTTP and certificate-verified HTTPS (`out/round-20-server-coordinator.log`, `out/e2e-all-lg7gztq9/report.json`). The actual-App suite passed 119 assertions per transport (`out/round-20-server-app.log`, `out/app-server-e2e-_o4x99y3/report.json`); combined total is 731.

Commands: `out/e2e-venv/bin/python -B tools/e2e-all.py --source ../fairplay --no-build` and `out/e2e-venv/bin/python -B tools/app-server-e2e.py --source ../fairplay`. They run copied server code on loopback with isolated databases; browser, Windows and persistence effects are simulated. These suites do not execute native updater/process/COM/desktop changes. The driver build preceded the final native-launch fix; the final Rust suite covers its portable behavior.

## Open acceptance

Fresh Windows workspace/package CI is required for inherited and current fixes. Actual installed-App health/recovery/rollback, physical lockdown/restoration/device behavior, crash/relaunch, C# migration, institutional SSO/Box/Canvas/OJ/clipboard/Exit UX and comparable production RAM remain open. Prior supplied package sizes are historical checkpoint measurements; this round neither rebuilt Windows artifacts nor measured production RAM. STATUS remains IN PROGRESS.
