# Round 19 validation

Inherited round-18 edits were preserved and externally checkpointed by the coordinator as `962815c`. This team made no Git mutations, pushes, remote-service calls, source-sibling writes or prohibited-directory reads. Four runtime slots covered updater, shell/App, independent review and coordinator integration. All Cargo commands use `tools/cargo.sh`, the supplied toolchain, locked dependencies, shared target and debug-free dev/test profiles; no toolchain or SDK was downloaded.

## Supplied Windows evidence

Startup `ci/LAST-RUN.md` still reported run `47688775361` at `eee41fb` in progress. During the round it advanced to completed failures for native run `47688775361` and release-candidate run `47688775354`, checked December 7 at 14:20 CST. The final reread advanced to round-18 checkpoint `962815c`: native `47762644229` and release-candidate `47762644234`, both completed failures, checked at 14:26:47 CST. It repeats the ACL and profile-sharing failures; hidden-screen startup returns 1 and the independent preview reports ready=false, but its hook fields were truncated. These results still predate the round-19 fixes.

The native diagnostic now locates installer error 5 at SetSecurityInfo while setting the protected directory DACL. Shell profile tests fail with sharing error 32 at child rename and ledger replacement; browser controller/navigation smoke failures also remain. The updater protection handle now includes READ_CONTROL, and profile directory guards allow write sharing while retaining delete denial. These source fixes are independently reviewed and cross-compiled, but Windows must establish whether the reported failures actually resolve. No ACL or deletion-authority check was removed.

The supplied native tail omitted some early failures because artifact logs followed the digest. The digest now emits two bounded lines per case and the workflow repeats it after artifact uploads. Twelve Python cases pass, including 56 failures surviving a 200-line tail with 50 cleanup lines. The final supplied report also caps individual prefixed lines at 400 characters; panic context now sits on the header, leaving the following line for actual error/assertion details. A synthetic capped-line regression retains the full keyboard/mouse readiness diagnostic. This last change affects only Python evidence formatting and was tested separately after Rust validation. The original Cargo failure status and full-log artifact are retained. PowerShell execution remains Windows-only.

The release-candidate log reports configured checkpoint sizes: Setup 13,308,013 bytes, ZIP 10,785,337 bytes, update package 13,422,746 bytes. All pass the strict 20,000,000-byte budget at `eee41fb`. These are supplied runner measurements rather than current-tree local measurements. The tail shows a memory-measurement step but supplies no comparable production RAM result; no RAM acceptance is claimed.

## Local validation

| Check | Evidence | Result |
|---|---|---|
| Initial native workspace | `out/round-19-workspace-initial.log` | 1,446 passed; zero failed/ignored |
| Initial Windows all-target check | `out/round-19-windows-check.log` | Passed |
| Intermediate full suite | `out/round-19-workspace-final.log` | 1,451 passed before late stale-stage correction |
| Recovery/App focused suite | `out/round-19-recovery-final.log` | 489 passed |
| Final native workspace | `out/round-19-workspace-complete.log` | 1,454 passed; zero failed/ignored |
| Final host Clippy | `out/round-19-host-clippy-complete.log` | All targets, optional App driver, warnings denied: passed |
| Final Windows check | `out/round-19-windows-check-complete.log` | Workspace all targets: passed |
| Final Windows Clippy | `out/round-19-windows-clippy-complete.log` | All targets, optional App driver, warnings denied: passed |
| Formatting and whitespace | `out/round-19-format-complete.log`, `git diff --check` | Passed |
| Python tools | `out/round-19-python.json` | 71 cases across ten scripts; all passed |
| Source hashes | `out/round-19-source-{initial,final}.json` | All 943 inventoried paths match |

Command arguments, timings and disk readings for final Cargo checks are in `out/round-19-validation-complete.json`. Disk started at approximately 9.6 GiB and remained above 2 GiB; final readings were approximately 9.5 GiB. No build began below the floor.

The final suite includes the late independent-review correction: refusing every pending stage originally made abandoned Staged journals unrecoverable because startup previously proceeded normally. Startup now routes stale staging through the guarded recovery helper. Tests require preserved payloads, live-app exclusion, current journal authority/freshness after waiting, refusal of fresh/future evidence or a missing executable, successful retry/relaunch, and App retry after helper failure. New update work remains blocked until first-start confirmation completes. See `docs/round-19-update.md` and `docs/round-19-shell.md`.

## Real-server integration

The dev driver build passed (`out/round-19-drivers.log`). `out/e2e-venv/bin/python -B tools/e2e-all.py --source ../fairplay --no-build` passed 493 assertions across HTTP and certificate-verified HTTPS, with evidence in `out/round-19-server-coordinator.log` and `out/e2e-all-eurde8iv/report.json`.

`out/e2e-venv/bin/python -B tools/app-server-e2e.py --source ../fairplay` passed 119 actual-App assertions per transport, with evidence in `out/round-19-server-app.log` and `out/app-server-e2e-f4pto__4/report.json`. Combined total: 731 assertions. The fixtures copy the real read-only server, use loopback and isolated databases, and simulate browser, Windows and persistence effects. They do not execute native update helpers, protected directory APIs, physical lockdown or institutional SSO. The driver build preceded the late stale-stage recovery correction; those recovery paths are covered by the final Rust tests, not this server suite.

## Review and open acceptance

Independent review covered updater staging/health/recovery, ACL candidate repair, directory sharing, profile callback deadlines, desktop startup-child termination authority and failure evidence retention. Shell and updater owners cross-reviewed one another; the shell owner independently reviewed the reviewer's desktop change. The detected stale-stage regression was fixed and reviewed before final checks. See `docs/round-19-review.md`.

New native tests require real execution for descriptor access/inheritance, expired private-profile callbacks and failed/confirmed hidden-child termination. Existing profile-sharing and setup/package acceptance remain enabled. Actual installed-App startup/health/rollback, watchdog desktop adoption, physical restoration/device behavior, legacy migration and institutional SSO/Box/Canvas/OJ/clipboard/Exit acceptance remain open. Fresh Windows CI and comparable production RAM are still required. STATUS remains IN PROGRESS.
