# Round 9 validation

The final native workspace suite passed **1,366 tests, zero failures and zero ignored**, across 86 test summaries. This includes 251 application tests and the final strict decimal package-budget regressions. Empty non-Windows test entrypoints do not count as execution of Windows adapters. The application and protocol fixtures additionally passed **681 real-server assertions**: 485 coordinator/managed assertions and 196 actual-App assertions, each suite covering HTTP and certificate-verified HTTPS.

## Executed checks

Commands use the supplied toolchain through `./tools/cargo.sh`, one shared target directory, and the small dev profile. Cargo and the expensive real-server cryptography suites ran serially. `out/round-9-final-validation.json` contains exit codes, exact commands, timings and disk headroom; the earlier `out/round-9-combined-validation.json` remains an intermediate checkpoint.

| Check | Command / evidence | Result |
| --- | --- | --- |
| Formatting | `./tools/cargo.sh fmt --all -- --check` | Pass |
| Native all-target check | `./tools/cargo.sh check --locked --workspace --all-targets` | Pass |
| Native workspace tests | `./tools/cargo.sh test --locked --profile dev --workspace --no-fail-fast`; `out/round-9-final-host-tests.log` | 1,366 pass |
| Native clippy | `./tools/cargo.sh clippy --locked --workspace --all-targets -- -D warnings` | Pass |
| Windows all-target check | `./tools/cargo.sh check --locked --workspace --all-targets --target x86_64-pc-windows-msvc` | Pass with static CRT target configuration |
| Windows clippy | `./tools/cargo.sh clippy --locked --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings` | Pass |
| Opt-in actual-App driver | Host and Windows all-target clippy with `-p fp-harness --features app-driver`; native dev build with `--bins` | Pass |
| Python fixture isolation | `out/round-9-python-final.log`: local-server4, server1, managed1, orchestration13, App9, native-mTLS4, update-feed2 | 34 pass |
| TLS fixtures | `tools/generate-tls-fixtures.py --check`, `tools/generate-transport-fixtures.py --check` with the isolated Python environment | 16 DER fixtures and three PKCS12 identities verified |
| Real-server coordinator and managed flows | `out/e2e-venv/bin/python -B tools/e2e-all.py --source ../fairplay --no-build`; `out/round-9-server-serialized.log`, `out/e2e-all-pt9oxulz/report.json` | HTTP164+76 and HTTPS169+76: 485 assertions |
| Actual application flows | `tools/app-server-e2e.py`; `out/round-9-app-server-final-complete.log`, `out/app-server-e2e-zhh9n2ji/report.json` | HTTP98 and HTTPS98: 196 assertions |
| Refreshed source snapshot | `out/round-9-source-verification-final.json` | 935 inventoried files unchanged after refresh |
| Binary resource inputs | `out/round-9-binary-resource-static.json` | Source icon hash, seven icon frames and manifest XML verified locally; SDK/link/runtime pending |

The package dependency parser has additional portable synthetic tests in `packaging/test-pe-imports.py`. It checks bounded x64 PE import and delay-import tables, managed headers and archive members without executing binaries. The exact final count is recorded in its separate log. The PowerShell resource and strict-budget fixtures are wired into Windows CI; they have not executed on this Mac.

## What the real-server results establish

Both fixture suites copy the real FastAPI server into repository-owned temporary output and stop their processes afterward. HTTPS uses verified certificates. The broader runner exercises protocol/coordinator behavior, signed managed results, native context/verifier/escrow flows, pending leave, update contract and website-declared exam cases. The App driver executes the actual `fp_app::App`, including its request generations, consent, lock transitions, signed deadline presentation, release and sixty-second cleanup behavior. Its OS, browser, protected storage and clock ports are deliberately simulated. The DKU OJ endpoint is a local stand-in. Neither suite executes Windows Schannel, WebView2, DPAPI, hardware lockdown or institutional SSO.

Concurrent edits in the read-only source introduced website-declared Connect exams during this round. Ten changed files and one new server test are recorded in `source-drift-round-9.tsv`; the refreshed snapshot has 935 files. Rust keeps the challenge opaque and relies on signed server state. New cases cover independent return paths, personal deadlines, proof forgery refusal, signed extension, no shortening, the 24-hour cap, site submission, terminal non-resurrection, reentry and expired-window refusal. See `source-refresh-round-9.md`.

## Failures retained and resolved

The first expanded coordinator run overlapped heavy Cargo cryptography tests and hit the existing 30-second native-attempt driver timeout. Its log/report remain at `out/round-9-all-server-e2e-final.log` and `out/e2e-all-ow0ihtkc/report.json`. The serial run passed without lowering cryptographic work factors or changing timeouts.

The expanded App fixture needed three observation corrections: retain the last displayed toolbar value when identical commands are deduplicated; advance one UI tick before observing a newly accepted signed deadline; and wait for the application's existing sixty-second post-release cleanup cover before reentry. Production behavior was unchanged by these fixture corrections. All three failed logs and the final passing report remain documented in `round-9-app-e2e.md`.

Independent reviews fixed stale update-page authority across metadata/download, cancelled local-reader retry behavior, shell/App cookie ID mapping, draft execution after queued authority became stale, live legacy-owner recovery exclusion, and bounded native worker admission. Earlier round-9 records describe the shutdown, journal, migration, native identity and updater reviews. These are focused reviews with regression evidence, not a claim that all physical Windows error paths have been accepted.

## Windows acceptance remains open

The latest supplied CI report remains release-candidate run **47661946348**, checkpoint `49665a7ea64d6d265d8e6f776ef0db483994d2a3`: dist compilation succeeded, then packaging tried to locate an empty executable name. The local fix explicitly selects `fp-shell`/`fairplay`, checks Cargo metadata, embedded version/assets/resources and staged dependencies. No newer green Windows result has been supplied.

The Windows workflow checks/lints/builds the whole workspace with an explicit x64 target, executes Windows tests with required WebView2 smoke, and runs installer/uninstaller, update-probe, package-budget and artifact checks. Its package is unconfigured and skips Velopack; a configured release, genuine C# migration and actual App update UI remain separate gates. Static CRT linking, rc.exe resource compilation, imported-runtime reports and PowerShell fixtures must succeed in that next Windows run. Physical keyboard/desktop/display restoration, hardware/security checks, cross-process crash/relaunch, native browser identity/SSO and equivalent production footprint measurements are still outstanding.

No GitHub API request, push, commit, production-server request or source-repository write was performed. `PROGRESS.md` remains `STATUS: IN PROGRESS`.
