# Round 21 validation

Round 20 began this run as uncommitted work and was externally checkpointed during startup as `973e308`. Four runtime slots covered updater/installer, shell, independent review/native mouse readiness and coordinator integration. This team performed no Git mutations, pushes, remote-service calls, prohibited-directory reads or source-sibling writes. Builds use the supplied toolchain through `tools/cargo.sh`, locked dependencies, a shared target and debug-free profiles.

## Supplied Windows evidence

Startup `ci/LAST-RUN.md` reported failures at `962815c` (native `47762644229`, package `47762644234`). During work it advanced to completed failures at `cbfaf344` (native `47764336280`, package `47764336297`), checked December 7 at 14:41:25 CST. The new installer reaches payload/prior-installation inspection and reports file-lock error 33 rather than the former ACL error 5. The remaining profile fixture fails its stale write-handle assertion, after passing root-rename refusal. Browser fixtures time out at persistent navigation and Connect-owner profile wipe. Hidden selftest returns generic code 1. Preview records an installed/nonfailed but unhealthy mouse hook while keyboard health is true. The final supplied report advances again to `973e308` (native `47765530956`, package `47765530958`), checked December 7 at 14:50:24 CST; it repeats the same classes of failure, with browser restart now reaching orphan-profile Deleted acknowledgement timeout. It covers round 20, not these fixes. No current-tree Windows success is inferred.

## Changes and review

- Migration inventory skips only the root operation-gate file, avoiding a read through a separately opened handle while setup owns its exclusive byte lock. The gate stays held. Portable scope and actual Windows held-gate regressions cover this candidate installer repair.
- Rollback validates a regular single-link restored executable before destructive renames or recovery commit/cleanup. Portable missing/nonregular, repeated-refusal, payload preservation and repaired-retry cases pass.
- A real Windows query-only job fixture forces assignment failure through the production helper and requires confirmed suspended-child exit before the error returns. Resume failure injection remains open.
- Orphan-profile sweep callbacks and immediate failures settle only their own pending request. Late/shutdown callbacks close controllers without authorizing fresh deletion. Native fixtures cover duplicate, shutdown and failed-HRESULT callbacks.
- The mouse liveness probe uses tagged nonzero, noncoalesced movement, consumed by the exact-marker hook before cursor delivery or input counting. Actual callback observation remains mandatory. The new native fixture requires observed health, unchanged cursor/counters and confirmed stop. This candidate repair is independently reviewed but unexecuted on Windows here.
- The profile fixture now accepts intended directory write sharing while requiring DELETE/root-rename refusal, normal child operations and acknowledged shutdown. No production sharing policy was loosened.
- Browser timeout details and bounded pre-panic native diagnostics retain profile HRESULT/state in the coordinator tail. Hidden selftest distinguishes engine failure and startup timeout. Review caught and corrected late-shutdown result precedence; native regression added.

Independent reviews are in `docs/round-21-update.md`, `docs/round-21-shell.md` and `docs/round-21-review.md`. Final shell deletion ordering is also implemented and reviewed: closed-pane wipes wait through pending controller callbacks, active pane identities suppress reentrant duplicate wipes, and queueing preserves the original ten-second deadline. Expiry retains durable evidence and allows retry. Transient late callbacks preserve prior browser-exit evidence. Native fixtures cover pending references, reentry, expiry/retry and expired-start data preservation; a portable lifecycle regression passes.

## Local validation

Initial host workspace: 1,457 tests passed. Initial Windows all-target check passed. A focused updater run passed after the rollback change. One intermediate Windows check caught the new native fixture importing JOB_OBJECT_QUERY from the wrong namespace; the import and explicit Windows feature were corrected.

The final reviewed-tree batch passes **1,461 native host tests, zero failed/ignored**, Windows all-target check, formatting and host/Windows all-target Clippy with optional App driver enabled and warnings denied. Final logs are `out/round-21-reviewed-{format,workspace,windows-check,host-clippy,windows-clippy}.log`; exact arguments, timings and disk readings are in `out/round-21-reviewed-validation.json`. Intermediate complete/final batches also passed before the last reviewed lifecycle/reentrancy fixes. `git diff --check` passes.

Python tools pass 73 cases across ten scripts (`out/round-21-python.json`), including fourteen digest regressions. All 943 inventoried source paths matched at startup and the final rehash (`out/round-21-source-{initial,final}.json`). Initial available disk was 8.2 GiB and all checks stayed above the 2 GiB floor. No toolchains/SDKs were downloaded.

## Copied-real-server integration

The dev harness/actual-App driver build passed (`out/round-21-drivers.log`). Commands:

- `out/e2e-venv/bin/python -B tools/e2e-all.py --source ../fairplay --no-build`
- `out/e2e-venv/bin/python -B tools/app-server-e2e.py --source ../fairplay`

The coordinator/managed suite passed 493 assertions across HTTP and certificate-verified HTTPS (`out/round-21-server-coordinator.log`, `out/e2e-all-ycodus6k/report.json`). Actual-App flows passed 119 assertions per transport (`out/round-21-server-app.log`, `out/app-server-e2e-h3xoqv7t/report.json`), totaling 731. Server source is copied into this workspace and runs on loopback with isolated databases; browser, Windows and persistence effects are simulated. These suites do not establish native controller, hook or updater acceptance.

## Open acceptance

Fresh Windows workspace/package results must validate the installer, profile, mouse and browser changes. Actual installed-App health/recovery/rollback, physical lockdown/restoration/device behavior, crash/relaunch, C# migration, institutional SSO/Box/Canvas/OJ/clipboard/Exit UX and comparable production host RAM remain open. Historical package sizes are not a measurement of this tree. STATUS remains IN PROGRESS.
