# Round 22 validation

Round-21 work was initially uncommitted and externally checkpointed during startup as `738aac2`. Four available runtime slots covered updater launch failures, shell/browser cleanup, independent review/native mouse lifecycle and coordinator validation. This team performed no Git mutations, remote-service calls, prohibited-directory reads or source-sibling writes. The supplied Cargo toolchain is invoked through `tools/cargo.sh` with locked dependencies, one shared target and debug-free dev/test profiles.

## Supplied Windows evidence

Startup and latest rereads of `ci/LAST-RUN.md` report completed failures at round-20 checkpoint `973e308`: native `47765530956`, package `47765530958`, checked December 7 at 14:50:24 CST. Installer error 33, the stale profile-sharing assertion, orphan/owner profile deletion, hidden-screen selftest and mouse readiness failures predate the inherited round-21 repairs. No successful current-tree Windows execution is inferred from cross-compilation.

## Changes and independent review

- Mouse workers clear their thread identifier before publishing completion. Stop/drop returns without posting when worker ownership has ended, preventing repeated shutdown messages to a reused identifier. Native fixtures require no message delivered to a simulated reused identifier and ID clearing on real worker completion.
- Orphan-profile sweep requires successful temporary controller Close before clearing/deleting data. On failure, the durable ledger remains and the owned callback is settled. A real owned private controller fixture injects close failure and checks no deletion, unchanged ledger and retained controller usability before explicit fixture cleanup.
- The updater resume helper is exercised using a query-only duplicate of a real suspended child thread after actual job assignment. Actual ResumeThread access denial must yield confirmed child exit and an empty tracked job before an ordinary error returns. Production default desktop, command line, flags, assignment-before-resume and typed unconfirmed-cleanup behavior are preserved.
- Message-loop failure captures the Win32 error immediately and routes through controller/window closure and the common bounded lifecycle/profile cleanup. Platform installation failure skips browser startup and also reaches normal cleanup. Native fixtures check failure preservation and destruction of the window, including when no browser lifecycle work exists; these model failure paths rather than claiming a real GetMessage or platform initialization failure was reproduced.

Independent reviews: `docs/round-22-{update,shell,review}.md`. The updater owner also reviewed mouse shutdown and all migration inventory callers: the exact-root, case-insensitive operation-gate exclusion remains narrow, the gate stays held and nested files/exam data remain inventoried. No additional installer change was justified by the stale report.

## Local validation

Baseline and reviewed host workspace suites pass **1,461 tests, zero failed/ignored**. The reviewed batch passes Windows all-target check, host and Windows all-target Clippy with optional App driver and warnings denied, and formatting. Commands/timings/free-disk readings are in `out/round-22-reviewed-validation.json`; full logs are `out/round-22-reviewed-{format,workspace,windows-check,host-clippy,windows-clippy}.log`. The later Windows-only error cleanup changes also pass final formatting, Windows all-target check and Windows all-target Clippy with the optional App driver and warnings denied (`out/round-22-final-validation.json`, `out/round-22-final-{format,windows-check,windows-clippy}.log`). They do not add runnable host tests.

Python tooling passes **73 cases across ten scripts**, recorded in `out/round-22-python.json`, including asset integrity, PE import policy, server fixture isolation and the failure digest. No packaging PowerShell or native Windows tests run on this Mac. All 943 inventoried source paths match both initial and final hashes (`out/round-22-source-{initial,final}.json`). Disk stayed above 2 GiB, with 4.7 GiB available at final handoff. No toolchains or SDKs were downloaded. Final diff whitespace checks pass.

## Copied-real-server integration

Driver build passed with `tools/cargo.sh build --locked -p fp-harness --bins --features app-driver --profile dev`. Both suites passed:

- `out/e2e-venv/bin/python -B tools/e2e-all.py --source ../fairplay --no-build`: 493 assertions; report `out/e2e-all-wk3vvjcs/report.json`, log `out/round-22-server-coordinator.log`.
- `out/e2e-venv/bin/python -B tools/app-server-e2e.py --source ../fairplay`: 119 assertions per transport; report `out/app-server-e2e-wqullnjd/report.json`, log `out/round-22-server-app.log`.

Total **731 assertions** across plain HTTP and certificate-verified HTTPS. Server source is copied into this workspace and runs on loopback with isolated databases. Browser, Windows and persistence effects remain simulated; these are protocol/App integration results, not native controller/hook/updater acceptance.

## Remaining acceptance

Fresh Windows execution is required for inherited installer/profile/mouse fixes and all new native regressions. Installed-App update health/recovery/rollback is specifically not covered by the existing probe package: the real package is installed without launching, then uninstalled; update scenarios substitute fp-update-probe. Current CI builds also supply no embedded trusted release configuration, so normal production startup correctly refuses them. The updater note documents a fixture-configured normal-App first-start acceptance path without weakening configuration, HTTPS or desktop requirements.

Physical lockdown/restoration/device tests, crash/relaunch, C# migration, institutional SSO/Box/Canvas/OJ/clipboard/Exit acceptance, current package sizes and comparable production host RAM remain open. STATUS remains IN PROGRESS.
