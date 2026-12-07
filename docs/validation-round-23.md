# Round 23 validation

Round-22 edits were initially uncommitted, preserved and externally checkpointed as `a14b9f5` during startup. Four available runtime slots covered updater/installer, shell/profile cleanup, independent review/native mouse and coordinator validation. This team performed no Git mutations, remote-service calls, prohibited-directory reads or source-sibling writes. Cargo uses `tools/cargo.sh`, the supplied toolchain, locked dependencies and shared debug-free dev/test output.

## Supplied Windows evidence

Startup report covered failed round-20 `973e308`; it advanced to failed round-21 `738aac2` and then round-22 `a14b9f5`, native `47768910437` and package `47768910471`, checked December 7 at 15:16:04 CST. The newer reports establish that the prior installer filename exclusion and mouse movement repair did not resolve their native failures. Profile diagnostics show HRESULT `0x8007139f` querying identity after controller Close. Current repairs are not in those runs. No successful current-tree Windows execution is claimed.

## Changes and independent review

- Installer inventory now excludes only the actual root operation gate, `exam-update.gate`, case-insensitively. `protected_file::prepare` changes the requested `.lock` extension to `.gate`; the old exclusion missed the exclusively locked file. Root `.lock` data, nested `.gate` data and exam markers remain inventoried. The native held-gate test checks the actual filename and lock exclusion before/after inventory.
- Pane closure caches its actual HRESULT, so failed or reentrant closure never becomes success on a second call. Private cleanup creates a hidden blank controller for the ledger-owned profile after original panes close. Identity, clear, subscription and Delete use the live profile; ledger retirement requires successful cleanup-controller closure AND an actual Deleted event before the deadline. Failure, cancellation and expiry retain the ledger. Tests cover repeated failed closure, callback reentry, acknowledgement-before-close and expiry.
- Mouse probe random markers fit a nonzero u32 carrier while exact injected-move matching remains required. This is a candidate interoperability repair, not a proven explanation: public Win32 structures use pointer-width fields, and truncation in an intermediate mouse path remains an inference. Test-only native diagnostics now report observed marker/data and callback state. No installation-only or synthetic callback health is accepted.
- Browser timeout diagnostics include bounded WebView2 process information and lifecycle state. COM queries run without lifecycle RefCell borrows. Browser exit acknowledgement and timeout rules remain unchanged; source review established no additional concrete shutdown cause.
- A separate fresh Windows CI job builds an explicitly fixture-configured release package and launches the actual installed App normally through its desktop supervisor. It seeds a genuine Swapped journal and requires counted first-start confirmation plus the exact version health marker. Fixture authority, retained process identities/handles, cleanup and desktop restoration are checked. This covers seeded startup health only, not actual download/swap/rollback; its PowerShell/native execution is pending Windows. No production trust or separate-desktop bypass was added.

Independent review notes: `docs/round-23-{update,shell,review}.md`. Both other owners reviewed the profile acknowledgement gate and diagnostics; the updater owner cross-reviewed the mouse candidate. Review caught and fixed COM reentrancy borrows and fixture process-handle/output-path issues.

## Local validation

Baseline and final host workspace: **1,461 passed, zero failed/ignored**. Focused updater suite: **215 passed**. Python tooling: **73 cases across ten scripts**. Initial and reviewed Windows all-target checks pass; host all-target Clippy with optional App driver passes. Windows Clippy found one type-complexity lint in the new cleanup callback slot; a named callback alias fixes it. Final formatting, Windows all-target check and Windows all-target Clippy with optional App driver and warnings denied all pass (`out/round-23-final-static-validation.json`, `out/round-23-final-{format,windows-check,windows-clippy}.log`). Runtime commands/results are in `out/round-23-final-runtime-validation.json`; logs are `out/round-23-final-workspace.log` and `out/round-23-update-tests.log`. Workflow YAML also parses successfully with Ruby Psych and contains the isolated health job.

Initial and final hashes match all **943 inventoried source paths** (`out/round-23-source-{initial,final}.json`). Disk remained above 2 GiB; no toolchains or SDKs were downloaded. PowerShell is unavailable locally, so script parsing/execution and actual native acceptance remain Windows CI work.

## Copied-real-server integration

Actual-App server fixtures passed 119 assertions per transport over HTTP and certificate-verified HTTPS: `out/app-server-e2e-ecgwdyqb/report.json`, log `out/round-23-server-app.log`. These execute fp_app::App with simulated browser, Windows and persistence effects.

The first broader coordinator suite failed its unchanged 30-second driver-response timeout during native wrong-code verification on both transports; managed flows passed 76 assertions per transport. Evidence: `out/e2e-all-0yzbkb6k/report.json` and `out/round-23-server-coordinator.log`. The synchronous failing command performs 600,000-iteration PBKDF2 and no network I/O. Concurrent compilation and slower unchanged managed flows suggest host load, but do not prove the cause. The single serialized rerun after compilation passed **493 assertions** in about 58 seconds with the same timeouts and cryptography: `out/e2e-all-y8rpue_v/report.json`, log `out/round-23-final-server-retry.log`. Together with actual-App fixtures, **731 assertions pass** over both transports. The initial failed run is retained as evidence; its cause is consistent with contention but not conclusively established.

## Remaining acceptance

Execute current native installer, mouse, cleanup-controller, startup-health and shutdown regressions. Diagnose remaining browser exit/hidden-screen/native navigation failures using new lifecycle/process evidence. Full installed-App network update/recovery/rollback, physical lockdown/restoration/device/crash/relaunch, C# migration, institutional SSO/clipboard/Exit, fresh package size and comparable production host RAM remain open. STATUS remains IN PROGRESS.

Final coordinator CI reread still reports failed round-22 `a14b9f5`, native `47768910437` and package `47768910471`, checked December 7 at 15:16:04 CST. Final free disk is approximately 10 GiB. Final diff whitespace checks pass. No current native repair, installed-App runtime success or production memory result is claimed.
