# Round 26 validation

The inherited round-25 work was externally checkpointed as `cece710` during this run. Four available runtime slots covered shell failures, updater acceptance, independent review and integration validation. This team made no Git mutations, remote requests, prohibited-directory reads or source-sibling writes.

## Baseline evidence

`ci/LAST-RUN.md` initially and at intermediate reread still covers round-24 `b8d8db1`, checked December 7 at 15:57:56 CST. Package run `47774477838` succeeds; native run `47774477845` fails. Current round-25/26 native success is not established.

All 943 source paths match `docs/source-snapshot-round-25.tsv` (`out/round-26-source-check.json`). Host workspace with `fp-harness/app-driver` passes 1,469 tests, zero failed/ignored (`out/round-26-baseline-workspace.log`). Initial Windows all-target check with that feature and host Clippy with warnings denied pass (`out/round-26-windows-check.log`, `out/round-26-host-clippy.log`).

Python tooling passes 74 cases across ten scripts (`out/round-26-python.json`). Rebuilt drivers explicitly enable `fp-harness/app-driver` (`out/round-26-driver-build.log`). Copied-real-server coordinator/managed suites pass 511 assertions over HTTP and verified HTTPS (`out/e2e-all-grikrlfz/report.json`, `out/round-26-server-coordinator.log`); actual App suites pass 130 per transport (`out/app-server-e2e-niegroml/report.json`, `out/round-26-server-app.log`). Total: 771 assertions. The tests use real signed server replies and App policy, but simulate browser callbacks, Windows effects and persistence. Source checkouts remain read only; fixture copies and local server state stay under this workspace.

The system Python lacks the server dependencies; the existing workspace-owned `out/e2e-venv` supplies them. No environment or toolchain was downloaded. Disk began at 9.4 GiB free and remains above 2 GiB.

## Final validation and remaining acceptance

Final patch review completed. Frozen formatting, Windows all-target check/Clippy and host Clippy with `fp-harness/app-driver` and warnings denied, plus diff checks, pass (`out/round-26-frozen-static.json`). Final host workspace remains 1,469 passed, zero failed/ignored (`out/round-26-final-workspace.log`). The added navigation-handler digest test brings Python coverage to 75 passing cases; all 16 digest tests pass (`out/round-26-test-summarize-windows-tests-final.log`). Windows runtime, PowerShell execution, physical lockdown/restoration/device/crash/relaunch, C# migration, institutional SSO/clipboard/Exit, genuine installed-App download/apply/recovery/rollback, final configured download size and comparable production RAM remain acceptance gates. Do not mark whole-app parity complete from cross-compilation or fixture-only coverage.


## Late source drift

The initial 943-path source audit matched round 25. Final checks detected external edits in progress; six changed Mac source/test paths are captured in `docs/source-snapshot-round-26.tsv` and `out/round-26-source-drift.json`. The intermediate two-file mismatch remains in `out/round-26-source-final.json`. See `docs/source-refresh-round-26.md` for the broader consent policy conflict and `docs/round-26-shell.md` for the newly required precommit challenged-response suppression. Neither new feature is claimed implemented or tested by the old policy tests/server fixtures. The server sources did not change during this round's runs. Source siblings were never modified by this team.

The final supplied Windows report remains failed native `b8d8db1`; current round-25/26 Windows/PowerShell execution is unavailable. No test skip, timeout relaxation, privacy acknowledgement bypass or broader process authority was added. Free disk is approximately 9.2 GiB; no build started below 2 GiB. STATUS remains IN PROGRESS.


## Fresh Windows report and follow-up validation

Final CI reread advanced to round-25 `cece710`, checked December 7 at 16:21:19 CST: release candidate `47778142780` succeeds, native `47778142869` fails. The failure digest now identifies popup wipe-parent navigation, hidden-screen controller completion (`0x80070578`, parent valid on the same thread/FairPlayCheck) and updater descendant precondition. It no longer lists initial persistent navigation, but the limited tail does not establish individual success or installed-App job status.

Fresh repairs were independently reviewed: browser fixtures complete actual trusted Start-page readiness before the unchanged INIT timer; a negative missing-Start fixture still proves rejection and window destruction. SelfTest shows its native window on the already admitted non-input desktop, matching C#; smoke requires fresh native visibility plus unchanged input desktop. This is a source-backed candidate correction, not a proven HRESULT resolution. Updater tree validation now creates explicit Rust host/leaf processes instead of cmd/ping, preserving actual job accounting, five-second readiness and production termination assertions. Its two ignored helper entrypoints are explicitly invoked by the active regression; the acceptance test remains mandatory.

Follow-up Windows all-target check passes (`out/round-26-ci-followup-check.log`). Final handoff checks and Clippy are recorded in `out/round-26-handoff-static.json`. These Windows changes do not alter the already tested portable App/server flows; native execution still requires the next coordinator CI run. The source snapshot handoff matches all 943 paths (`out/round-26-source-handoff.json`). Disk is approximately 8.1 GiB free after the follow-up builds. No source sibling, Git metadata or remote service was modified by this team.
