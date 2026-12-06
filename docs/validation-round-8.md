# Round 8 validation

Final native workspace run: **1,217 passed, zero failed, zero ignored**, aggregated across 86 Rust test summaries. This includes 172 app tests and 151 updater tests. Windows-only test binaries are type-checked here; their empty non-Windows entrypoints provide no runtime evidence.

| Check | Command / evidence | Result |
| --- | --- | --- |
| Formatting | `./tools/cargo.sh fmt --all -- --check` | Pass |
| Native tests | `./tools/cargo.sh test --locked --workspace`; `out/round-8-native-tests-handoff.log` | 1,217 pass |
| Windows all-target check | `./tools/cargo.sh check --locked --workspace --all-targets --target x86_64-pc-windows-msvc`; `out/round-8-windows-check-handoff.log` | Pass |
| Windows clippy | `./tools/cargo.sh clippy --locked --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings`; `out/round-8-windows-clippy-latest.log` | Pass |
| Native clippy | `./tools/cargo.sh clippy --locked --workspace --all-targets -- -D warnings`; `out/round-8-native-clippy-handoff.log` | Pass |
| Python isolation | local-server 4, server-e2e 1, managed 1, update-feed 2, e2e-all 13 | 21 pass |
| Fixture checks | `out/e2e-venv/bin/python -B tools/generate-tls-fixtures.py --check` and `generate-transport-fixtures.py --check` | 16 DER fixtures, 3 transport identities |
| Real server Connect | `out/round-8-connect-e2e.log`; `out/server-e2e-sircvhch/report.json` | 76 HTTP + 76 HTTPS assertions |
| Real server managed | `out/round-8-managed-e2e.log`; `out/managed-e2e-dvgh9c1i/report.json` | 76 HTTP + 76 HTTPS assertions |
| Full flow runner | `out/e2e-venv/bin/python -B tools/e2e-all.py --source ../fairplay --no-build`; `out/round-8-all-server-e2e-serialized.log`, `out/e2e-all-_th6qvdj/report.json` | 453 assertions |
| Source read-only audit | `out/round-8-source-verification.json` | 934 inventoried paths unchanged |

The full flow runner used a freshly built fp-harness, copied local real FastAPI server and fake DKUOJ. HTTPS certificates were verified by the Python socket driver; native TLS policy decisions are checked, but this does not run the actual Schannel wire adapter. Lock effects and harness persistence are simulated. The initial concurrent run timed out during HTTPS crypto work; the serialized run passed without changing assertions or timeout. Later additions to private-profile cleanup and native helper/storage recovery require their Windows tests, not a simulated-server success inference.

Windows CI remained the same failed formatting run 47643563298 at final reread. New CI coverage includes Host/WebView2 lifecycle, persistent Default storage, private orphan sweep, real watchdog process death/relaunch modes, protected migration faults, updater desktop/job behavior and a real-process synthetic-feed update/rollback probe. These tests compile; they have not run on Windows in this round. PowerShell configured packaging, genuine Velopack migration, prerequisite installation, institutional SSO and full hardware lockdown/restoration remain acceptance gates. No releases were published or GitHub requests made.

Independent review addressed recovery intent races, marker retirement durability, popup/COM cleanup ownership, private-profile acknowledgments, update/native-lock exclusion, updater process-tree termination and final staged watchdog pin integrity. Review documents retain unresolved limits rather than equating compilation with completed parity.
