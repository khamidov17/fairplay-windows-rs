# Round 10 validation

Final native workspace tests passed **1,394 tests, zero failures and zero ignored**, across 87 summaries. Native and x86_64-pc-windows-msvc all-target checks and Clippy pass with warnings denied. The optional actual-App driver also passes host/Windows Clippy and builds under the small dev profile. Formatting passes. `out/round-10-validation.json` records commands, timings, exit codes and pre-build disk headroom; check logs use `out/round-10-*.log`.

## Executed checks

| Check | Evidence | Result |
| --- | --- | --- |
| Native workspace tests | `out/round-10-host-tests.log` | 1,394 pass |
| Formatting/native all-target check and Clippy | `out/round-10-{format-check,host-check,host-clippy}.log` | Pass |
| Windows all-target check and Clippy | `out/round-10-{windows-check,windows-clippy}.log` | Pass; compilation only |
| Optional App driver | `out/round-10-driver-{host-clippy,windows-clippy,build}.log` | Pass |
| Asset byte preservation | `out/round-10-asset-checkout.log` | 3 tests; 195 assets plus manifest projected through Windows Git checkout |
| PE dependency parser | `out/round-10-python-tests.log` | 13 tests pass |
| TLS fixture identity | `out/round-10-{tls,transport}-fixtures.log` | 16 DER fixtures and 3 PKCS12 identities verify |
| Source snapshot | `out/round-10-source-verification-final.json` | 943 inventoried paths match after late Mac/C# refresh |

Copied-real-server suites pass **701 assertions**: 493 coordinator/managed (HTTP 168+76; HTTPS 173+76), plus 208 actual-App (104 per transport). Commands and results are in `out/round-10-server-validation.json`; complete reports are `out/e2e-all-posw7a8e/report.json` and `out/app-server-e2e-jccwsqlq/report.json`. Both suites use copied real server sources, loopback-only communication and verified HTTPS certificates. App browser/protected-storage/OS effects remain simulated, and DKU OJ remains a local stand-in.

Python fixture/isolation tests pass **41 cases**, including 19 source-guard and 10 App-driver observation tests. With 13 PE and 3 asset checks, the final Python batch passes 57 tests (`out/round-10-python-final.log` and JSON). The source guard's first stricter version rejected subprocess stdin; verified FIFO/socket descriptor opens now work while regular-file writes remain refused. The failed run is preserved in `out/round-10-server-coordinator-pipe-guard-failure.log`.

The App fixture initially treated command-only browser simulation as completed navigation, then expected duke.box.com despite the real server expanding Box hosts and the source policy selecting duke.app.box.com. It now retains emitted navigation targets by live view, retires them on close, and checks the canonical Box reference. A unit test verifies retained, updated and removed navigation evidence without claiming browser completion. Failed observation runs remain in `out/round-10-server-app-{navigation-observation-failure,reference-failure}.log` and `out/round-10-app-reference-debug.log`. Production behavior was not changed to satisfy those fixture observations.

## Review and intermediate failures

Three agents worked in parallel within four total runtime slots, with separate App, shell/native and packaging/tooling ownership and independent review rotation. The coordinator serialized Cargo and expensive real-server cryptography. See `round-10-app.md`, `round-10-native-review.md`, `round-10-updater-review.md`, `round-10-packaging.md` and `round-10-fixture-review.md` for exact scope and limits.

The confirmation-during-child-termination regression exposed missing saved lines during concurrent edits. Exact patching plus independent reread restored journal delete-sharing and healthy-child relaunch. The failed test log is retained as `out/round-10-host-tests-race-regression.log`; the final full native suite passes that test. An invalid ViewFailed test field and a Clippy nested-if finding were corrected. Formatting attempts overlapping active edits were superseded by the final frozen-source pass. No cryptographic work factor, timeout, hash check or security assertion was weakened.

## Windows acceptance remains open

The coordinator report still describes run `47677551868`, checkpoint `7d64253eed566d482b56601972150a207bb4b81f`: release-candidate packaging fails because Git converted a manifest-covered license file to CRLF. Byte-preserving asset attributes and regression checks now cover both workflows. No fresh Windows result was supplied, and the separate validation workflow's outcome cannot be inferred from this report.

New link-pipe, shared-private-profile/WebView2 clipboard, update-journal concurrency and junction tests cross-compile but need real Windows execution. Physical lockdown/restoration, crash/relaunch, C#/Rust migration, actual Box/NetID/Canvas/OJ SSO, configured production installer/update/feed/rollback, package download size and comparable host RAM remain acceptance gates. No Windows binary, installer, production server, GitHub API or remote host was run or changed here. Sources and Git metadata remained read-only; no commit or push was attempted.

The final post-Mac-refresh pass includes 1,394 native tests and repeats both server suites against the rebuilt drivers. Late changes include default sign-in companion filtering, canonical Box/tab ordering, active reference loading/Stop and native history, synchronous switch clipboard clearing, stronger DOM clipboard protection, and the Connect-only upload/print/picker script distinction. All final Cargo steps and both final server commands exited zero. Final observed free disk space was approximately 5.9 GiB; no build crossed the 2 GiB floor.
