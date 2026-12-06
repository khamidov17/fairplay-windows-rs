# Round 14 validation

The native workspace passes **1,430 tests, zero failures or ignored tests** in `out/round-14-workspace-final.log`. The initial inherited checkpoint passed 1,426 in `out/round-14-workspace.log`. Four added portable tests cover deferred generic consent (multiple boundary cases), reachability arithmetic and updater temporary-file collision/rename cleanup. After the late installer changes, the focused updater suite passes **195 tests** in `out/round-14-updater-final.log`. Windows-only installer tests are cross-compiled, not executed on this Mac.

All Cargo commands use the supplied `$CARGO_HOME/bin/cargo`, locked dependencies, a shared target directory and debug-free dev/test profiles. Validation commands/results:

| Command | Evidence | Result |
| --- | --- | --- |
| `cargo test --workspace --locked` | `out/round-14-workspace-final.log` | 1,430 pass |
| `cargo test -p fp-update --locked` | `out/round-14-updater-final.log` | 195 pass |
| `cargo check --workspace --all-targets --locked --target x86_64-pc-windows-msvc` | `out/round-14-windows-check.log` | pass |
| `cargo clippy --workspace --all-targets --locked --features fp-harness/app-driver -- -D warnings` | `out/round-14-host-final.log` | pass |
| Same Clippy with `--target x86_64-pc-windows-msvc` | `out/round-14-windows-final.log` | pass, includes late installer changes |
| `cargo build --locked -p fp-harness --features app-driver --bins --profile dev` | `out/round-14-driver-build.log` | pass |
| `cargo fmt --all -- --check` | `out/round-14-format-final.log` | pass |
| `git diff --check` | coordinator terminal | pass |

The initial formatting check found a newly added assertion needing wrapping; rustfmt was applied and the final check passes. The initial Python unittest discovery command discovered zero tests because of hyphenated module names; it is not counted. Running each tools/packaging test script explicitly passes **68 cases** in `out/round-14-python-results.json` (including two singular-test reports). The final changed App fixture test script passes its ten cases again in `out/round-14-app-fixture-final.log`.

Copied-real-server coordinator/managed suites pass **493 assertions**, HTTP 168+76 and verified HTTPS 173+76, in `out/round-14-server-coordinator.log` and `out/e2e-all-ewtuohns/report.json`. Actual-App suites pass **112 per transport**, or **224 assertions**, in `out/round-14-server-app.log` and `out/app-server-e2e-_ghss_dp/report.json`. Combined total is **717**. The new App cases obtain real server reachability, wait offline through consent expiry, refuse lock/browser creation, reconnect and successfully retry. Process consent, clock, browser, Windows effects and persistence are simulated; this is not native UI or physical-lock acceptance. Coordinator drivers were unchanged from the prior validated build when that suite started; the optional App driver was freshly built before its new cases.

Independent source reviews cover generic consent/release authority, updater temporary-file ownership, installer prerequisite/error/quiet ordering, inherited shell cleanup/parking/profile cursor, and CI diagnostic/memory/script changes. See `round-14-app.md`, `round-14-review.md` and `round-14-ci.md`. No additional speculative shell or updater changes were made to guess the older missing Windows diagnostics. PowerShell is unavailable here, so script execution remains a Windows gate.

The coordinator externally checkpointed inherited round-13 work as `d7e1cca` during startup. This team made no Git mutations, pushes, GitHub calls or source-sibling writes. All **943** inventoried source paths match both checks (`out/round-14-source-check.json`, `out/round-14-source-final.json`). Disk remained above 2 GiB and finished around **5.3 GiB** free; no toolchain or SDK was downloaded.

At both startup and final reread, `ci/LAST-RUN.md` still reports failed release-candidate run **47683438784** at **bed0225**, preceding the inherited explicit x64 packaging fix. Fresh workspace and package Windows outcomes are required. The previous failed artifact sizes remain historical; no corrected download, installed size, production RAM, hardware, institutional SSO, real migration or configured update/rollback result is claimed. STATUS remains IN PROGRESS.
