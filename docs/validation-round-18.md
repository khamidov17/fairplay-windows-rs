# Round 18 validation

The inherited round-17 changes were preserved and externally checkpointed by the coordinator as `eee41fb`. This team made no Git mutations, remote-service calls, source-sibling writes or prohibited-directory reads. Startup CI was failed package run `47687770906` at `7afc9af`; the report subsequently advanced to in-progress run `47688775361` at `eee41fb`. Neither an in-progress report nor cross-compilation establishes Windows runtime success.

Initial `cargo test --locked --workspace` passes 1,440 native tests, zero failed/ignored (`out/round-18-workspace-initial.log`). Initial Windows all-target check passes (`out/round-18-windows-initial.log`). Initial host and Windows all-target Clippy with optional App driver and warnings denied pass (`out/round-18-{host,windows}-clippy.log`). All builds use the supplied Cargo and shared target with debug-free profiles.

The dev driver build passes (`out/round-18-drivers.log`). Copied-real-server coordinator/managed HTTP and certificate-verified HTTPS flows pass 493 assertions (`out/round-18-server-coordinator.log`, `out/e2e-all-xi9cotxl/report.json`). Actual App flows pass 119 assertions per transport (`out/round-18-server-app.log`, `out/app-server-e2e-0ibdvdmy/report.json`), for 731 combined. These execute actual copied server and Rust protocol/App logic with simulated browser, OS and persistence ports. They do not exercise the new native updater handoff, desktop recovery timing or institutional browser flows.

Ten Python validation scripts pass 69 cases (`out/round-18-python.json`). PowerShell/native Windows acceptance cannot execute on this Mac. All 943 inventoried source paths match the initial rehash (`out/round-18-source-initial.json`). Free disk started near 3.8 GiB and remained above 2 GiB; no SDK/toolchain was downloaded.

An intermediate Windows check found the new device-check regression passed a capturing closure to an existing function-pointer API (`out/round-18-windows-fixture-error.log`). The fixture was corrected to a noncapturing panic probe, retaining direct no-worker, no-dialog and failure-exit assertions without changing the production API. Windows Clippy passed after that correction (`out/round-18-windows-clippy-final.log`). An intermediate format check found wrapping differences; rustfmt corrected them.

Before the late updater guard and watchdog report-ownership follow-ups, the full native workspace passed 1,443 tests (`out/round-18-workspace-final.log`). The initial focused recovery run passed 205 tests (`out/round-18-recovery-tests.log`). The final watchdog ownership regression subsequently passed separately (`out/round-18-watchdog-final.log`). Final late-change validation is recorded below.


## Final late-change checks

After the scoped updater guards and watchdog report-ownership fixes, `cargo test --locked --workspace` passes **1,446 tests, zero failed/ignored** (`out/round-18-workspace-complete.log`). Windows all-target check passes (`out/round-18-windows-complete.log`). Host and Windows all-target Clippy with `fp-harness/app-driver` and `-D warnings` pass (`out/round-18-host-clippy-complete.log`, `out/round-18-windows-clippy-complete.log`). The final Windows Clippy run includes the last bounded child-fixture change. Final formatting and diff checks pass (`out/round-18-format-complete.log`, `git diff --check`). No further broad suite rerun was needed after that Windows-only fixture bound.

All 943 inventoried source paths also match final rehash (`out/round-18-source-final.json`). Final observed free space is approximately 7.1 GiB. No tests ran below the 2 GiB floor.

The final supplied CI report still says **in progress: run `47688775361`, commit `eee41fb`**. This is a round-17 checkpoint and cannot validate the new round-18 changes. The last completed report available at startup was package failure `47687770906`, commit `7afc9af`, with root-protection error 5. No operation-specific native result or fix for that failure is established here.

Independent review covered updater termination authority and scoped mutation gates, shell failure handling/profile diagnostics, and watchdog relaunch/report ownership, including follow-up correction of a newly exposed duplicate-send race. See the slice documents. New native tests cover actual DACL/inheritance, guard release and child reacquisition, interactive/quiet uninstall arguments and failed device-check dialog creation. They are cross-compiled only. The ignored updater child test is invoked explicitly by its ordinary parent test; it is not a skipped acceptance scenario. Physical Windows startup/health/rollback, desktop adoption timing, COM deletion and institutional flows remain unverified.

The local real-server runs preceded the late helper changes and exercise unchanged App/protocol flows through simulated OS/browser/storage ports; they do not test native helper guard timing. Updater portable regressions use explicit guard fakes, and watchdog ordering tests use controlled callbacks. These limits prevent claiming full parity, Windows CI green, corrected installer/download sizes, production RAM targets or STATUS: DONE.
