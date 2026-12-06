# Round 16 validation

Initial native workspace validation passed 1,434 tests. Final workspace run passes **1,439 tests, zero failed or ignored**, including the new Connect countdown regression and four portable child termination regressions (`out/round-16-workspace-final.log`). Source-independent App and updater focused runs also pass (`out/round-16-app.log`, `out/round-16-update.log`). Windows-only additions are cross-compiled, not executed on this Mac.

Copied-real-server suites pass **731 assertions**: coordinator/managed HTTP 168+76 and verified HTTPS 173+76 (`out/round-16-server-coordinator.log`, `out/e2e-all-v8ap01pr/report.json`); actual-App 119 per transport (`out/round-16-server-app.log`, `out/app-server-e2e-t5hpgxlc/report.json`). The optional App driver was rebuilt after the countdown change. Browser, OS and storage effects are simulated; DKU OJ is a local stand-in. These tests do not prove physical lockdown or native browser acceptance.

Ten Python scripts initially passed 68 cases (`out/round-16-python.json`). The compact Windows diagnostic regression adds one case, bringing the current suite to 69. It now retains up to 56 failures, distributes cases across targets, and compacts assertion details while fitting the coordinator tail; a 39-failure regression covers the observed omission of 27 failures. The watchdog fixture explicitly restores blocking mode after accepting a nonblocking Windows listener; existing direct-delivery/cancellation tests remain strict.

CI changed twice during this round. Startup was historical package timeout `47684701676` at `d7e1cca`. Workspace report `47685538600` at `ad1f489` exposed five failed targets: fp-shell lib/production_smoke/windows_smoke, fp-update lib, and watchdog binary tests. Current package report `47686470114` at `1dda67d` fails promptly with native Setup exit 1 and Windows error 5 (Access is denied), with 1 of 9 acceptance checks passing (`out/round-16-package-ci.md`). It predates this round's phase diagnostics. The cause of installer code 5, private profile deletion timeout, hidden-desktop selftest and device-preview readiness failures remains unconfirmed. No green Windows result is claimed, and test thresholds/assertions have not been relaxed.

Independent reviews and exact changes are in `round-16-app.md`, `round-16-ci.md`, and `round-16-review.md`. Concrete corrections include directory sharing access, protected log/uninstaller paths, bounded child termination, fresh-install classification, visible countdown metadata, smoke fixture correctness and diagnostic visibility. PowerShell is unavailable locally; the eight mocked process cases, native package flow, and literal-percent cleanup regression require Windows.

All Cargo commands use the supplied `$CARGO_HOME/bin/cargo`, locked dependencies, shared target directory and debug-free dev/test profiles. Initial 943 source hashes match. All 943 source paths also match final rehash (`out/round-16-source-final.json`). Free disk was about 6.0 GiB initially and 5.1 GiB at handoff; no build started below 2 GiB. No Git mutation, push, GitHub API call, source-sibling write, prohibited-directory access or toolchain download was performed by this team. The coordinator externally checkpointed round-15 work as `1dda67d`.


Final checks after the late CI corrections:

| Command | Evidence | Result |
| --- | --- | --- |
| `cargo test --workspace --locked` | `out/round-16-workspace-final.log` | 1,439 passed |
| `cargo test -p fp-shell -p fp-update --locked` | `out/round-16-final-slices.log` | 292 passed after final edits, including one additional portable selftest diagnostic test |
| `cargo check --workspace --all-targets --locked --target x86_64-pc-windows-msvc` | `out/round-16-windows-check-final.log` | pass |
| `cargo clippy --workspace --all-targets --locked --features fp-harness/app-driver -- -D warnings` | `out/round-16-host-final.log` | pass |
| Same Clippy with `--target x86_64-pc-windows-msvc` | `out/round-16-windows-final.log` | pass |
| `cargo build --locked -p fp-harness --features app-driver --bins --profile dev` | `out/round-16-driver-final.log` | pass, before actual-App server suite |
| `cargo fmt --all -- --check` | `out/round-16-format-final.log` | pass |
| `git diff --check` | coordinator terminal | pass |

An intermediate format check found wrapping differences; rustfmt corrected them. An intermediate Windows Clippy overlapped the readiness constructor edit and failed on the not-yet-defined injected constructor; the completed change passes final check/Clippy. Those intermediate logs remain retained. Final source-only review covers selftest error-code mapping and deferred-delete command quoting; actual Windows regressions remain necessary. Handoff reread still reports failed package run 47686470114, not a run of these changes.
