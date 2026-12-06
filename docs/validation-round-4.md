# Round 4 validation

Observed on the supplied macOS host on 2026-12-06. Windows evidence is limited to the coordinator-provided failure report; no Windows runtime success is inferred from cross-compilation.

| Check | Result |
|---|---|
| `./tools/cargo.sh test --locked --workspace` | **205 passed, zero failed**: 190 core, 13 harness and two portable shell tests. Final run includes all 13 recovery regressions. |
| `./tools/cargo.sh check --locked --workspace --all-targets --target x86_64-pc-windows-msvc` | Passed with all new Windows modules/tests exported. |
| `./tools/cargo.sh clippy --locked --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings` | Passed. |
| `./tools/cargo.sh clippy --locked --workspace --all-targets -- -D warnings` | Passed. |
| `./tools/cargo.sh fmt --all -- --check` | Passed. |
| `./tools/cargo.sh build --locked --profile dev -p fp-harness` | Passed; final server run uses rebuilt harness/driver. |
| `python3 -B tools/test-local-server.py` | Four isolation tests passed. |
| `out/e2e-venv/bin/python -B tools/test-server-e2e.py` | One fixture-cleanup test passed. |
| `out/e2e-venv/bin/python -B tools/server-e2e.py --source ../fairplay` | **76 assertions over HTTP and 76 over certificate-verified HTTPS passed**. |
| `out/e2e-venv/bin/python -B tools/generate-tls-fixtures.py --check` | All 16 DER fixtures and manifest match deterministic regeneration. |
| Independent Python cryptography chain validation | Accepted ordinary/wildcard leaf chains; refused seven invalid chains (time, usage, signature, critical extension, non-CA issuer and name constraints). Confirms fixture intent, not Windows Crypt32 execution. |
| Workflow YAML parse and `git diff --check` | Passed. |

Final native/check/clippy/build logs are in ignored `out/validation/round-4-*.log`. The first native run passed 201 tests before four additional recovery tests were added; the final full run passed 205. An intermediate Windows check caught a test-child guard edit in progress, and clippy caught a redundant bool conversion; both were corrected before the final successful checks. No allowances, disabled tests or skipped mandatory browser checks were introduced.

## Windows checkpoint

At start and final reread, `ci/LAST-RUN.md` reports **failure** for round-3 checkpoint `d2f877cb`, run `47553618071`. Four shell subprocess tests passed; `private_webview_loads_offline_document_and_receives_ready_message` failed with `HRESULT 0x80004005`. The startup policy now addresses the `NavigateToString` data-URI mismatch and adds stage diagnostics. The fix is **not yet confirmed by Windows execution**.

The supplied log stops before the adapter crate and packaging; it cannot establish execution of the new runtime tests or round-3 ZIP. The next run discovers 48 Windows adapter test functions (26 prior adapters, 11 runtime, seven TLS, four recovery), four profile unit tests, two portable shell tests and five shell subprocess tests in addition to the core/harness tests. Every Windows-only test compiled, but none was executed on this Mac.

The workflow retains all-target check, warnings-denied clippy, workspace tests, release build and artifact packaging. Tests now use `--no-fail-fast` so a failed shell test does not hide later adapter results. Any failure still fails the job and blocks the build/package steps. `FAIRPLAY_REQUIRE_WEBVIEW2=1` remains mandatory. No GitHub API, dispatch, push, release, signing secret or repository-visibility change was used.

## Server fixture boundary

Final evidence is `out/server-e2e-j2xqcqn6/report.json`, with copied-server hashes and test-only files alongside it; stdout is `out/round-4-server-e2e-final.log`. The fixture copies actual sources into the repository, starts loopback-only isolated SQLite servers, uses the real teacher activation API and validates its HTTPS certificate. The test source trees are never written. Fixture credentials/private TLS material are ignored and excluded from the development package.

These flows continue to cover signed create/ticket/beat/progress/hand-in/leave, offline-save failure/replay/reentry, teacher OFF/end behavior and update contract. Native acknowledgment and pending persistence remain simulated. They do not exercise the Windows certificate verifier, policy journal, actual WebView2/SSO, real desktop enforcement or full-process crash recovery. No production/server-host calls were made.

## Source drift and disk

All 918 round-4 snapshot entries matched at resumed start. Final comparison identified nine changed known paths: eight C# browser/UI/test/doc files and one server test file. Production server app files and the mapped generic leave/policy journal/pinning sources did not change in this comparison. `source-drift-round-4-final.tsv` records exact hashes, and `source-refresh-round-4.md` records the new browser parking acceptance obligations.

Builds used dev/test profiles with debug and incremental output disabled. Free space was about 11 GiB at start and 8.8 GiB at handoff; the lowest observed build-start check was 7.9 GiB, above the 2-GiB stop threshold. `target` was about 638 MiB, crate cache 234 MiB and `out` 213 MiB at the last footprint inspection. No toolchain, SDK or browser runtime was downloaded. No native Windows executable/installer size or idle host RAM measurement is available.

## Remaining gates

Production transport/configuration embedding, all exam modes, full browser policy/provenance, keyboard/desktop/process enforcement, guard/watchdog and emergency recovery, migration, managed outbox, installer/updater feed, actual end-to-end review and the production download/RAM targets remain incomplete. The development shell still cannot administer an exam. `STATUS: DONE` is not warranted.
