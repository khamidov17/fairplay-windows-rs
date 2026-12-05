# Round 3 validation

Observed on the supplied macOS host on 2026-12-06, plus explicitly attributed coordinator-reported Windows CI evidence. The complete exam application remains unfinished.

## Results

| Check | Result |
|---|---|
| `./tools/cargo.sh test --locked --workspace` | **179 tests passed**, zero failed: 166 portable core tests and 13 harness tests. Windows-only runtime and shell tests do not execute on macOS. |
| `./tools/cargo.sh check --locked --workspace --all-targets --target x86_64-pc-windows-msvc` | Passed, including the new real Win32/WebView2 shell and all Windows test code. |
| `./tools/cargo.sh clippy --locked --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings` | Passed. |
| `./tools/cargo.sh clippy --locked --workspace --all-targets -- -D warnings` | Passed. |
| `./tools/cargo.sh fmt --all -- --check` | Passed after applying rustfmt. |
| `python3 -B tools/test-local-server.py` | Four fixture isolation tests passed. |
| `out/e2e-venv/bin/python -B tools/test-server-e2e.py` | One fixture cleanup-failure test passed. |
| `out/e2e-venv/bin/python -B tools/server-e2e.py --source ../fairplay` | **76 assertions over HTTP and 76 over certificate-verified HTTPS passed**, against copied current server sources. |
| Windows workflow YAML parse | Passed using Ruby YAML parser. |
| `git diff --check` | Passed. |
| New PowerShell package script | Independently reviewed; requires the coordinator's next Windows run for execution evidence. |

Raw native/cross/lint logs are under ignored `out/validation/round-3-*.log`. Server fixture output is `out/round-3-server-e2e-final.log`; detailed evidence is `out/server-e2e-00ogpoa8/report.json` and its source hashes. The fixture directory also contains test-only credentials and TLS material: do not include it in distributable artifacts. Both transport server processes and owned lifecycle drivers exited through fixture cleanup.

## Windows CI evidence and limits

At round start, `ci/LAST-RUN.md` reported success for `b2d3aa1f8fd6d11f6f6b51be1f8f741c4e27c697`. During the round it advanced to **success** for round-2 checkpoint `1cc2bf96822e5d0969c2ebfcf13b2bcefd53df58`, run `47551811457`, reported at Sun Dec 6 02:11:31 CST 2026. The final read retained that success. No failing Windows log was supplied.

Read-only local Git inspection confirms that the successful checkpoint's workflow runs all workspace tests, Windows check/clippy, harness release builds and development packaging. Its existing CNG/protected/native/pending storage source files are unchanged in this round. This provides **coordinator-reported Windows execution evidence for the incoming 26 adapter test functions and old development package**, superseding the original round-2 macOS-only handoff caveat. It does not imply TPM hardware, cross-account DPAPI, physical suspend, power-loss behavior or full application validation.

The successful checkpoint contains neither `fp-windows/src/runtime.rs` nor `fp-shell`. Therefore **eleven new Windows runtime test functions and five shell subprocess tests remain cross-compiled but unexecuted**. The next Windows workflow must execute them with `FAIRPLAY_REQUIRE_WEBVIEW2=1`; a missing browser runtime will fail rather than silently skip CI acceptance. No GitHub API, remote dispatch, push or manual Windows execution was performed here.

## Added coverage

- Seventeen configuration/pin tests exercise source-compatible config, release/dev separation, strict raw URI/authority/path boundaries, secret redaction, native readiness, all six exact public root hashes and trusted-adapter TLS decisions.
- Thirteen deadline tests use signed envelopes through the actual native session and verify grace/probe/hard limits, extensions, holds, terminal/finishing states, duplicate/foreign observations, reversed/full-width clocks and restored-session refusal.
- Five process-consent tests cover no consent, exact process lifetimes, PID reuse, never-forced polite behavior and state reset.
- Eleven new Windows test functions cover OS clock/restart observations, creation-bound process handles, noninheritance, exit code 259, bounded waits, cross-process ownership and owned-child termination.
- Five shell subprocess tests cover actual native Quit, real private WebView2 offline load/message, close during asynchronous initialization, environment override refusal and invalid URL argument refusal.

The last two groups await Windows execution. They do not activate lockdown or change global desktop/registry settings.

## Real-server refresh

The current server mounts the teacher exam router. The fixture used the real dashboard API to list seven discovered exams and enable protection, so the round-2 database-protection fallback was not used. The expanded tests exercise newly discovered exams defaulting off; teacher activation; creation before the configured start with a teacher-end-capped signed deadline; active progress surviving OFF; different-device `exam_off` refusal; same-device active-attempt reuse; `exam_ended` refusal for new devices; unchanged signed deadlines for existing attempts after settings change; and normal signed hand-in afterward. Other scenarios cover heartbeat, locked ticket redemption, Exit confirmation/rules, offline-save failure/replay/reentry and the update contract.

The fixture assertion named “through audited API” checks successful teacher API behavior and `times_source`; it does not inspect audit table persistence. The legacy catalog-404 compatibility branch would skip the new switch scenarios, so future reports must check the named dashboard/switch assertions and counts. This final run took the real catalog branch.

The initial run passed 54 assertions per transport. New binding section Q and changing source inventories justified the final expanded rerun. All Python app files in both final fixture copies matched the live read-only server sources after the test. No additional server drift was observed in that comparison.

The driver still uses simulated native acknowledgments and in-memory pending storage. The new Windows shell is independent of this driver. These passing server tests do not establish actual browser/SSO, native-lock persistence, process restart or desktop end-to-end behavior.

## Disk and footprint

All local Cargo builds used dev/test profiles with debug symbols and incremental output disabled. Disk was checked before large builds and stayed above the 2-GiB stop threshold; available space fluctuated with other host activity. The handoff check reported about 2.9 GiB free, with approximately 591 MiB in `target`, 234 MiB in the repository-local crate cache and 204 MiB in `out`. No toolchain, Windows SDK, .NET runtime or full WebView2 browser runtime was downloaded.

Windows dependencies came from crates.io. The WebView2 MSVC loader is statically linked by the crate. The updated package reports each executable and ZIP size when CI executes it. There is still **no measured production installer/download size or idle host RAM figure**, no installer/updater feed and no evidence yet that the complete application meets the under-20-MB target. No size or memory improvement is inferred from cross-compilation.

## Remaining acceptance gates

Trusted production transport and configuration embedding, all exam-mode integration, real browser provenance/SSO, keyboard/desktop/process enforcement, watchdog/recovery journals, migration, managed exam state/outbox, update download/apply, compatible installer/feed, full end-to-end review and size/RAM measurements remain incomplete. `STATUS: DONE` is intentionally absent.
