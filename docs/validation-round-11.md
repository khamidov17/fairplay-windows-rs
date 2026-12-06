# Round 11 validation

Final combined native workspace run: **1,404 passed, zero failed, zero ignored**. The initial inherited baseline passed 1,394 tests. The focused final updater/lockdown rerun passed 329 tests after the late staging/version ancestor checks; those additions extend existing regression cases without changing the workspace test count. New Windows-only tests compile here, but were not executed on macOS.

| Check | Evidence | Result |
| --- | --- | --- |
| Native workspace tests | `out/round-11-host-tests-final.log` | 1,404 pass |
| Final updater/lockdown tests | `out/round-11-focused-final.log` | 329 pass |
| Host all-target Clippy | `out/round-11-host-clippy-final.log` | Pass, warnings denied |
| Windows all-target check | `out/round-11-windows-check-final.log` | Pass |
| Windows all-target Clippy | `out/round-11-windows-clippy.log` | Pass, warnings denied |
| Final shell Windows Clippy | `out/round-11-shell-windows-clippy-final.log` | Pass after pending-readiness fixture addition |
| Formatting and whitespace | `out/round-11-format-final.log`, `git diff --check` | Pass |
| Optional App driver | `out/round-11-driver-{host-clippy,windows-clippy,build}.log` | Pass; dev build |
| Python fixture, asset and PE checks | `out/round-11-python-tests.{log,json}` | 57 pass |
| TLS fixtures | `out/round-11-{tls,transport}-fixtures.log` | 16 DER and 3 PKCS12 verify |
| Source snapshot | `out/round-11-source-verification-final.json` | All 943 inventoried paths match |

Cargo used the supplied `$CARGO_HOME/bin/cargo`, locked dependencies, debug-free dev/test profiles and one shared target directory. `out/round-11-validation.json` records the final serial focused-tests/Clippy/driver commands, timings and pre-build free bytes. Earlier and final compilation/test logs are retained separately. Formatting initially failed on the App changes before rustfmt; the original diagnostic remains in `out/round-11-format.log`. No test, timeout, hash requirement or package budget was weakened.

The late Windows pending-readiness fixture injects an outstanding script-registration count into a real WebView pane, checks exactly-once error completion and recursive close, then continues the existing profile-wipe fixture. It deterministically covers closure state rather than claiming naturally timed async registration execution. The last shell Windows Clippy and workspace Windows check include it. See round-11-shell.md and round-11-app.md for independent review scope.

Copied-real-server suites passed **701 assertions**: coordinator/managed HTTP 168+76 and HTTPS 173+76, plus actual-App 104 per transport. Commands and exit codes are recorded in `out/round-11-server-validation.json`; reports are `out/e2e-all-il8tu007/report.json` and `out/app-server-e2e-_imtt71l/report.json`. Both use copied real server source, loopback-only communication and certificate-verified HTTPS. App browser, storage and lockdown effects remain simulated, and DKU OJ is a local stand-in. These tests do not establish real institutional SSO or Windows desktop acceptance.

Four available runtime slots covered App, shell, updater/packaging and coordinator recovery/integration work, followed by independent cross-review. Review found and fixed updater ancestor redirects and dangling-journal false-clean reporting in addition to the first-pass defects. Component review records are round-11-app.md, round-11-shell.md, round-11-review.md and round-11-recovery.md. Whole-feature parity remains unchecked where runtime evidence is missing.

The latest supplied Windows report was unchanged at start and handoff: run `47677551868`, checkpoint `7d64253eed566d482b56601972150a207bb4b81f`, failed asset verification after Windows Git line-ending conversion. The inherited repair passes all three local checkout regressions, including all 195 shipped assets and manifest. No new Windows success or package artifact was supplied. Coordinator checkpoint `764f0c4` appeared during this run; this team did not commit, push or call GitHub.

Sources stayed read-only. The 943-path snapshot matches at both initial and final verification; this is not an exhaustive claim about unlisted files. Disk remained above the 2 GiB floor; final observed free space was approximately 6.0 GiB. Physical lockdown/display/device behavior, cross-process crash/relaunch, legacy migration, real WebView/SSO/clipboard flows, trusted configured installer/feed/apply/rollback, under-20,000,000-byte downloads and equivalent production host RAM remain acceptance gates. STATUS remains IN PROGRESS.
