# Round 1 validation record

Date: 2026-12-06. Host: macOS aarch64. Supplied stable toolchain: cargo 1.100.1 and rustc 1.100.1. The supplied Windows standard library is installed; the unrelated Homebrew compiler on the inherited PATH lacks it. All final commands below use `tools/cargo.sh` to select the supplied compiler and the workspace-local cache.

## Completed checks

| Check | Result |
|---|---|
| `./tools/cargo.sh test --locked --workspace` | 99 tests passed, zero failed/ignored; no Windows-only tests executed |
| `./tools/cargo.sh check --locked --workspace --all-targets --target x86_64-pc-windows-msvc` | Passed, including eight Windows CNG tests and harness process-test compilation |
| `./tools/cargo.sh clippy --locked --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings` | Passed |
| `./tools/cargo.sh clippy --locked --workspace --all-targets -- -D warnings` | Passed |
| `./tools/cargo.sh fmt --all -- --check` | Passed after final formatting |
| `./tools/cargo.sh build --locked --release -p fp-harness` | Passed for the native macOS aarch64 host |
| Release harness subprocess smoke | Passed: parsed a local update response, reported mandatory/newer version, emitted no stderr |
| `bash -n tools/cargo.sh` | Passed |
| Workflow YAML parse and Windows job assertion | Passed using Ruby's YAML parser; this is syntax validation, not an Actions run |
| Four copied vector files versus their original source bytes | Identical; fixture hashes recorded in parity documents |
| 385 initial inventory entries versus current source bytes | One changed file: `fairplay-windows/Directory.Build.props`; original snapshot hash retained |

Raw local logs are in the ignored `out/validation/` folder. This record is retained in source; logs are reproducible and are not required by the test suite.

The native development harness binary is 683,408 bytes in this build. This is a macOS diagnostic executable without a browser host or bundled exam assets, so it is **not** a Windows application-size result or evidence that the final download target is met.

## Native test breakdown

| Test group | Passed |
|---|---:|
| Connect Exit, scope, URLs and wire | 30 |
| Crypto/protocol/escrow/sealed payloads | 15 |
| Native exit accounting, reconciliation and relaunch | 25 |
| Keyboard policy | 6 |
| Update policy | 6 |
| Clock/events/readiness | 3 |
| Independent URL/origin regressions | 4 |
| Harness subprocess contract | 10 |
| Total | 99 |

Native-exit policy tests use fast test-only PBKDF2 work factors to exercise concurrency and failures. Separate protocol tests verify the exact production 600,000-iteration server vector. The real server reply parser accepts only that production work factor.

## Checks still required

- Execute all eight CNG tests on Windows, then test TPM creation, provider readiness failure/fallback, crashes, power loss and legacy device-id migration. Cross-checking proves types compile; it does not prove Windows behavior.
- Run `.github/workflows/windows.yml` on Windows. It builds/tests/packages only development artifacts and does not publish releases. It has not been dispatched in this mission.
- Execute `tools/package-development.ps1` on Windows and inspect its ZIP/hash/size report. PowerShell is not available on this host. No Windows executable, production installer or Velopack feed was built locally.
- Implement and test the actual Win32/WebView2 shell, OS enforcement, durable recovery/pending leave, transport/pins, exam orchestration, updater and all remaining source parity requirements.
- Start an isolated local copy of the real server and drive HTTP and HTTPS full flows. System Python currently lacks the required server packages; no server was run here.
- Measure installed/download size of the whole app with its required asset pack, and host-process RAM separately from WebView2 child processes. The 192 MB installed and 79 MB download figures are user-supplied baseline values, not measurements made in this round.
- Finish the whole-app review and end-to-end gates before setting `STATUS: DONE` in PROGRESS.md.

## Repository write limitation

The supplied sandbox explicitly makes `.git` read-only. `git add` and `git commit` failed with `Unable to create .../.git/index.lock: Operation not permitted`. No commits were created, and nothing was pushed. All implementation and documentation files remain in the working tree. No source sibling or remote service was modified.
