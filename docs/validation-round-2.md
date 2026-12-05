# Round 2 validation

Observed on the supplied macOS host on 2026-12-06. The complete application is still unfinished. No Windows binary, installer, watchdog or WebView2 UI was executed, and no GitHub workflow was dispatched.

## Final results

| Check | Observed result |
|---|---|
| `./tools/cargo.sh test --locked --workspace` | **144 passed**, zero failures: 131 portable core tests and 13 harness unit/subprocess tests. Windows crate has no runnable tests under macOS cfg. |
| `./tools/cargo.sh check --locked --workspace --all-targets --target x86_64-pc-windows-msvc` | Passed, including all Windows adapter test code and both harness binaries. |
| `./tools/cargo.sh clippy --locked --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings` | Passed. |
| `./tools/cargo.sh clippy --locked --workspace --all-targets -- -D warnings` | Passed. |
| `./tools/cargo.sh fmt --all -- --check` | Passed. |
| `python3 -B tools/test-local-server.py` | Four synthetic socket/DNS audit tests passed; no external connection attempts. |
| `out/e2e-venv/bin/python -B tools/test-server-e2e.py` | One cleanup-failure test passed: a driver cleanup exception still terminates the server and closes the log. |
| `out/e2e-venv/bin/python tools/server-e2e.py --source ../fairplay` | Final run passed **49 assertions over HTTP and 49 over certificate-verified HTTPS** against copied actual server sources. |
| Windows workflow YAML parse | Passed with Ruby YAML parser. |
| `git diff --check` | Passed. |

Final raw logs live under ignored `out/validation/round-2-*.log`. Final server fixture evidence is `out/server-e2e-p0rmpj5b/`, including `report.json`, source hashes, isolated SQLite data, test-only TLS material and owned server logs. Both child servers and lifecycle-driver processes exited through fixture cleanup. Do not publish the fixture directory: its contents include random local test credentials.

The full native run before the final timestamp/driver regressions passed 142 tests; the final whole-workspace run above passed 144. The first complete server/lifecycle run passed 46 assertions per transport. The final 49-per-transport run additionally records discovery/protection fixture setup required by source changes during the round.

## New component coverage

- Native trust: 20 integration tests plus one module test using unchanged captured C# OJ active/released envelopes. Covers signature/field/nonce/device/lock/binding errors, terminal clock exception, stored/live separation, acceptance-time expiry, verifier age and signed-deadline limits.
- Connect coordinator: 18 tests cover complete synthetic HTTP/HTTPS flows, request ownership/generation, stale and late responses, confirmation timing/cancel/recheck, ticket retries, persistence failures including unreadable readback, serial replay and timestamp continuity between live leave and pending replay.
- Native exit reconciliation: 26 tests, adding same-ID secret-loss rollback refusal while retaining fresh higher-generation recovery. Two codec tests exercise C# serialization/defaults and malformed/oversized/future data.
- Harnesses: original ten command-process tests plus two persistent-driver subprocess tests and one driver capacity unit test. Includes clock-error recovery, secret-redacted malformed input and bounded input.
- **26 Windows-only test functions compile but have not run**: eight CNG tests and 18 new storage/ACL tests. These cover intended DPAPI, registry, readback, malformed data, process contention/termination, pending CAS/restart and DACL behavior. Cross-compiling them is not proof of those Windows behaviors.

## Real server scenarios and source drift

The fixture copies actual `server/app` and `server/tools` without changing their code and records hashes. Each transport uses fresh local SQLite and secrets, disabled Redis/update discovery/external integrations, no inherited production configuration, proxy/redirect refusal, and loopback-only Python socket guards. HTTPS trusts its fixture certificate and validates the IP SAN. Connector-side messages are produced independently in Python; app signatures, state/Exit/update policy and the stateful lifecycle run in Rust processes.

The scenarios cover start, refusal of unlocked tickets, locked tickets and redemption, heartbeat/state, progress, refusal to leave after answers, signed submission, tamper/nonce rejection, signed before-answering leave, sixty-second offline boundary, simulated failed persistence, pending-save-before-release, serial replay before creation, reentry, server deadline expiry and update/minimum-version/hash fields.

While the round was running, the server gained per-exam `protected` settings and default-off creation refusal. A repeat test correctly received HTTP 409. The same source snapshot imports the new `/api/connect/exams` router but omits it from the mounted-router list, so the dashboard API returns 404. The fixture now uses the dashboard when available; for this incomplete source snapshot it discovers exam keys through the signed connector ping and seeds only its isolated database's `protected` fields. It records that fallback as an explicit assertion. No source file or production database was modified. **Dashboard-route integration was not validated.** See `docs/source-drift-round-2-final.tsv` and the final fixture's hashes.

The C# source also advanced to 0.9.0 with additional Connect shell/coordinator and polite-close code during the round. This late code is inventoried in the final drift file and remains a required next-round source comparison; no C# test execution was attempted.

## Exact evidence limits

The persistent Rust driver uses an explicitly in-memory store and simulated native lock/release acknowledgments. An earlier scenario writes/reloads a pending record through Python solely to exercise delayed server delivery. Offline time is injected; the unreachable reply is simulated. These do not demonstrate Windows DPAPI persistence, real network loss, browser behavior, a physical lockdown, crash/power-loss consistency or Windows restart recovery. The Node connector and actual exam website/SSO were not run. OJ envelopes are captured fixtures, not live OJ service responses.

Production Windows transport/proxy/pins, OS clock and boot identity, store/identity migration, durable cross-process request timestamp continuity, actual release/watchdog ordering, managed exams/outbox, shell and lockdown remain unimplemented or unintegrated. Final security/end-to-end review remains open.

The workflow builds and packages both development harnesses with hashes and explicit limitations; PowerShell packaging and CI did not run here. No production installer/feed was produced. No Windows download size or host RAM comparison was measured, so the under-20-MB and memory goals remain unverified.

## Disk and toolchain

Dev/test profiles now use `debug = 0` and `incremental = false`. Obsolete round-1 artifacts were cleaned with Cargo; repository build output was roughly 355 MiB mid-round instead of the initial 1.1 GiB. Available host disk fluctuated from 2.2 to 5.0 GiB during other workspace activity. No build was started below the requested 2-GiB threshold. Continue checking `df -h .` before builds.

`tools/cargo.sh` continues to select the supplied toolchain and the repository-local crate cache. Python dependencies were installed into `out/e2e-venv` using an existing Python 3.11; the exact dependency subset is in `tools/server-e2e-requirements.txt`. No new Rust/Windows/Python toolchain or Windows SDK was downloaded. Source repositories remained read-only. No commit or push was attempted; checkpoint commits belong to the coordinator.
