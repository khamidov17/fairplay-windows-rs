# Round 15 validation

Final native workspace validation passes **1,434 tests, zero failures or ignored tests** in `out/round-15-workspace-final.log`. Initial inherited validation passed 1,430; an intermediate focused App/updater run passed 473 tests. Four new portable regressions cover parked-browser authority/quiet failure disposal and existing health-probe file/link preservation. Four new Windows-only updater regressions and the expanded real-WebView reentrant shutdown regression are cross-compiled, not executed on this Mac.

All Cargo commands use the supplied `$CARGO_HOME/bin/cargo`, locked dependencies, shared target directory and existing debug-free profiles. Final checks:

| Command | Evidence | Result |
| --- | --- | --- |
| `cargo test --workspace --locked` | `out/round-15-workspace-final.log` | 1,434 pass |
| `cargo check --workspace --all-targets --locked --target x86_64-pc-windows-msvc` | `out/round-15-windows-check-final.log` | pass |
| `cargo clippy --workspace --all-targets --locked --features fp-harness/app-driver -- -D warnings` | `out/round-15-host-final.log` | pass |
| Same Clippy with `--target x86_64-pc-windows-msvc` | `out/round-15-windows-final.log` | pass |
| `cargo build --locked -p fp-harness --features app-driver --bins --profile dev` | `out/round-15-driver-build.log` | pass |
| `cargo fmt --all -- --check` | `out/round-15-format-final.log` | pass |
| `git diff --check` | coordinator terminal | pass |

Ten Python tools/packaging test scripts pass **68 cases**. Individual logs are indexed in `out/round-15-python.json`; each was executed explicitly using the existing `out/e2e-venv/bin/python`, without downloading dependencies. A preliminary system-Python dependency probe found FastAPI unavailable; it did not start a server or count as validation. PowerShell is unavailable on this Mac. The new AST/process-cleanup/diagnostic regression must execute on Windows.

Copied-real-server coordinator/managed suites pass **493 assertions**, HTTP 168+76 and verified HTTPS 173+76, in `out/round-15-server-coordinator.log` and `out/e2e-all-ahlubz_m/report.json`. Actual-App suites pass **119 per transport**, or **238 assertions**, in `out/round-15-server-app.log` and `out/app-server-e2e-d76gfg58/report.json`. Total: **731**. The optional App driver was freshly built before its new cases. New scenarios verify Home parking, queued signed-challenge refusal, warm reuse and the real server's protection switch after reopening. OS/browser/storage effects remain simulated; DKU OJ is a local stand-in. These results do not prove physical lockdown, SSO or native UI behavior.

Independent cross-review covers App event/query authority, updater temporary-path ownership and parent validation, shell reentrant deferral completion, CI process-path matching and unattended setup invocation. The App reviewer found an initial bootstrapper ordering issue; it was corrected and a parent-junction regression added before final checks. See `round-15-app.md`, `round-15-ci.md` and `round-15-review.md`. A bounded follow-up watchdog/lockdown recovery review found no further confirmed defect; it does not close hardware or concurrency acceptance.

At startup `ci/LAST-RUN.md` reported failed package run **47683438784** at **bed0225** (x86 package audit). During the round it advanced to **47684701676** at **d7e1cca**: native setup timed out after five minutes in install/update validation. That checkpoint passed `--silent`, which permits error dialogs; inherited round-14 code uses native `--quiet --no-launch`. This addresses an unattended modal path consistent with the failure, but the supplied log does not identify the underlying installer error or prove why it hung. Current tests preserve this invocation and bound failure-log diagnostics. A fresh quiet run, full setup log, separate workspace result and corrected package/size/memory artifacts are still required. No Windows green result is claimed.

The coordinator externally checkpointed inherited round-14 work as `ad1f489` during this run. This team made no Git mutations, pushes, GitHub calls or source-sibling writes. All **943** source paths match initial/final rehash (`out/round-15-source-{initial,final}.json`). Free disk remained above 2 GiB: about 5.3 GiB initially and 6.0 GiB at final inspection. No SDK/toolchain was downloaded. STATUS remains IN PROGRESS.
