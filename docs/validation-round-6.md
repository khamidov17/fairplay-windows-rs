# Round 6 validation

This checkpoint resumes the interrupted round-5 work and adds native components and a bounded development preview. It is not a production exam application. The results below distinguish portable execution, real local-server protocol execution, Windows cross-compilation and actual Windows runtime evidence.

## Local execution

The supplied Rust toolchain is selected through `tools/cargo.sh`. Dev/test profiles use no debug information or incremental output. Final results are recorded in `PROGRESS.md`; detailed local logs are ignored under `out/`.

| Check | Observed result and scope |
| --- | --- |
| Native workspace tests | 369 tests pass on macOS; Windows-only test bodies do not execute here |
| Native workspace clippy | Pass, all targets, warnings denied |
| Windows workspace check | Pass, all targets for `x86_64-pc-windows-msvc`; no linking or Windows execution |
| Windows workspace clippy | Pass, all targets, warnings denied |
| Formatting and whitespace | `cargo fmt --all -- --check` and `git diff --check` pass |
| Python fixture isolation tests | Six tests pass across `test-local-server.py`, `test-server-e2e.py` and `test-managed-server-e2e.py` |
| Deterministic TLS fixtures | Sixteen DER fixtures pass regeneration checks |
| Schannel test identities | Three public-test PKCS#12 identities and roots pass semantic fixture checks |

The three Python suites use standard-library imports for their isolation tests; TLS generation imports its cryptographic dependency only when used. Windows CI runs these tests without requiring that optional dependency. Fixture private keys and the public test password are development material, never production configuration.

Native logs: `out/round-6-native.log`, `out/round-6-native-clippy.log`, `out/round-6-windows-check.log`, `out/round-6-windows-clippy.log`. The Python and fixture commands are reproducible from the tools named above; fixture checks use `out/e2e-venv/bin/python -B tools/generate-tls-fixtures.py --check` and `tools/generate-transport-fixtures.py --check` in the same environment.

## Actual local-server runs

Both suites launch copies of the actual read-only FastAPI server in repository-local temporary work directories. They use loopback, fresh local databases and random fixture credentials; neither source siblings nor a remote service are modified. HTTPS validates its generated local CA and IP certificate. Each run directory retains source hashes in the transport-specific `source-sha256.json` files beside its report.

- Connect: 76 assertions over HTTP and 76 over certificate-verified HTTPS. Evidence: `out/server-e2e-4drjsofa/report.json`, log `out/round-6-server-e2e.log`.
- Managed: 76 assertions over HTTP and 76 over certificate-verified HTTPS. Evidence: `out/managed-e2e-yn7o766l/report.json`, log `out/round-6-managed-server-e2e.log`. Earlier 45- and 62-assertion managed runs were superseded by this expanded run.

Connect covers the existing signed ticket/state/leave, pending offline replay, default-off admission and update contract scenarios. Managed covers real teacher/API provisioning, start attestation, heartbeat, offline keys, sealed answer grading and retry, event coalescing/delivery, real authorization failure with credential refresh, permanent batch splitting, hand-in, invigilator Exit and device movement. The managed driver has eight process tests. See [managed scenarios](managed-e2e-round-6.md) and [Connect scenarios](server-e2e.md).

These runs exercise Rust protocol/state logic and actual server behavior. Their native lock effects and persistence are simulated; the HTTP transport is the fixture's Python client. They do not prove Schannel runtime behavior, real WebView2 provenance, DPAPI replay, OS release or desktop end-to-end parity.

## Coordinator Windows evidence

The round began with failure report `47617603901` for checkpoint `04210ded9f211390a62eca5a030d947498e6bb6d`. During the round, `ci/LAST-RUN.md` changed to report `47618929314` for checkpoint `976724a740a106e6db8d9157dfaec4fc75826510`. That report shows all five previous browser subprocess tests passing, including early close, plus 61 Windows adapter tests passing. One profile hard-link fixture and five Schannel tests fail.

The profile fixture now creates its link before reacquiring protected directory handles. Production cleanup sharing is unchanged. Schannel fixtures now use the required encrypted private-key bag, select the leaf distinctly from the root, retain certificate-store lifetime and avoid persisting fixture keys. Accepted loopback sockets explicitly return to blocking mode. Deadline/cancellation classification remains distinct. These changes cross-compile; the latest available report predates their runtime validation. No failure is claimed fixed on Windows until the coordinator supplies a new passing run.

The workflow builds every Windows crate, checks formatting/clippy, executes all workspace tests with `--no-fail-fast`, requires WebView2 for browser smoke, packages five development executables and records idle development-shell memory. New tests include private-desktop dialogs, held process/helper identity, protected storage/recovery, hook adapters, clipboard isolation and actual native device-preview readiness/early cancellation. The two preview subprocess tests with desktop effects serialize with each other. Preview failures are not converted into headless success. Actual capture/input/foreground availability on a hosted runner must be diagnosed from its result.

## Remaining acceptance gates

No final installer, updater application/feed, release configuration, complete exam host or production download/RAM comparison exists. Windows runtime, physical input and multi-monitor behavior, authentic Cisco acceptance, C# migration/exclusion, crash/relaunch, cross-account and power-loss tests remain required. The component tests and focused review do not complete the source-mapped parity checklists.
