# Round 24 validation

Round-23 work was initially uncommitted, preserved and externally checkpointed by the coordinator as `e8c0f2c`. Four runtime slots covered shell cleanup, updater/installer acceptance, independent review/native mouse, and integration validation. This team made no Git mutations, remote-service calls, prohibited-directory reads or source-sibling writes. Builds used the supplied Cargo via `tools/cargo.sh`, shared target output and debug-free profiles. Disk remained above 2 GiB (about 11 GiB at final static checks).

## Supplied Windows evidence

Startup report covered failed round-22 `a14b9f5`. The later report advances to round-23 `e8c0f2c`: package `47771712573` succeeds, native `47771712487` fails, checked December 7 at 15:37:24 CST. The native digest now contains three shell failures: orphan-profile Deleted timeout, failed-close-fixture final cleanup, and hidden-screen Engine20; fp-windows reports 209 passed. Installed-App health also fails before launch because Cargo receives a single hyphen argument. Current-tree native runtime, exact package-size and production-memory acceptance are not claimed.

## Implemented and reviewed

- Full private site-data clearing uses a live hidden cleanup controller instead of a profile invalidated by original controller Close. Clear acknowledgement, successful helper closure and deadline are required. Clear-only keeps durable ledger evidence and does not Delete. Final deletion retains its separate Deleted acknowledgement requirement. Persistent/shared and borrowed private owners are protected; selective-clear behavior is unchanged. Regressions cover real cookies/storage, persistent sentinel preservation, overlap/orphan retry, clear/close failure, cancellation, expiry and repeated/reentrant callbacks.
- Mouse health matching no longer interprets undefined movement mouseData as required zero. The injected WM_MOUSEMOVE and exact nonzero random marker remain mandatory; SendInput success alone is insufficient. Windows callback regressions test arbitrary payload values without cursor delivery or synthetic-input counting. This is not a proven explanation of the old CI failure.
- Installed-App fixture evidence handles permit read/write/delete sharing, avoiding interference with atomic journal/health replacement. Reads enforce size and strict UTF-8 limits. Bounded process termination and sticky cleanup authority refuse uninstall after unconfirmed setup, version-query, child, supervisor or final child-observation failure. PowerShell regressions cover sharing/replacement and wait/authority cases; PowerShell is unavailable locally, so execution remains Windows-only.
- Bounded browser diagnostics retain native environment HRESULT/status and pane creation failures, and put process state before verbose lifecycle state. COM queries occur without RefCell borrows. Navigation/shutdown policies and deadlines are unchanged.

Independent reviews: `round-24-shell.md`, `round-24-update.md`, `round-24-review.md`. Fresh failure evidence prompted a dedicated protected screen-check log initialized only after admission. Engine HRESULT and completion are flushed before signalling readiness; native tests read a bounded tail, and Windows CI archives bounded tails of the dedicated log. This fixes the diagnostic route without inherited handles, but does not establish the cause of Engine20.

## Local validation

Baseline and final host workspace: **1,461 passed, zero failed/ignored**. Host Clippy with optional App driver passes. Final frozen Rust formatting, Windows all-target check and Windows all-target Clippy with optional App driver and warnings denied pass (`out/round-24-final-static.json`). Logs use `out/round-24-*`; final host tests are `out/round-24-final-workspace.log`. Python tooling initially passes **73 cases** across ten scripts. Diff whitespace checks pass. These checks do not execute native COM/hooks, PowerShell or real Windows restoration.

## Real-server acceptance and source refresh

Initial copied-real-server coordinator suites pass **493 assertions** over HTTP/verified HTTPS (`out/e2e-all-82zch78y/report.json`); actual-App suites pass **119 per transport** (`out/app-server-e2e-z0zr5698/report.json`), totaling **731**. Windows/browser/storage effects remain simulated.

Startup hashes match all 943 inventoried paths. The later audit detects external changes to `server/app/connect/site_api.py` and `server/app/connect/v2.py`: optional exam discovery during site-declared connector redemption. Explicit redemption and desktop signed schemas remain compatible. `source-refresh-round-24.md` documents the diff; `source-snapshot-round-24.tsv` refreshes those hashes while retaining the prior snapshot. New E2E cases preserve named redemption and cover omitted-exam resolution, returned identity/end, wrong-exam and foreign-site refusal without consumption, teacher-defined refusal, replay rejection and subsequent session use.

The first refreshed invocation started while the new fixture edit was still in flight and omitted its required driver reopen; it failed with `lifecycle ticket: NotReady` before discovery testing. Evidence is retained in `out/e2e-all-0h7yitgf/report.json` and `out/round-24-refreshed-server-coordinator.log`. The frozen fixture includes explicit reopen before requesting a second ticket. Final refreshed-server results and source audit are appended below.

## Remaining acceptance

Execute current native gate inventory, mouse probe, profile clear/delete, persistent navigation, hidden-screen and installed-App health regressions on Windows. Capture hidden-screen initialization failures without broadly enabling inherited handles. Full installed-App download/apply/recovery/rollback, physical lockdown/restoration/device/crash/relaunch, C# migration, institutional SSO/clipboard/Exit, fresh package size and comparable production RAM remain required. STATUS remains IN PROGRESS.

## Fresh Windows follow-up and final source results

The configured packaging build now declares `[string[]]$profileArgs`; PowerShell previously unwrapped the single release option and splatted it as characters. The existing health-script pre-build regression parses the production assignment and round-trips native Cargo arguments for release/dist/dev. PowerShell execution remains required on Windows.

The profile cleanup controller is retained through actual Deleted acknowledgement and then closed, instead of being closed immediately after Delete accepts. Successful Delete HRESULT, actual acknowledgement, successful Close and deadline remain separate gates; failed/synchronous/reentrant/cancelled/expired paths retain the ledger. The SDK available locally contains signatures without explanatory event-lifetime semantics, so this is explicitly a native ordering candidate pending the next Windows run, not a proven causal fix.

Refreshed frozen coordinator suites pass **511 assertions** (`out/e2e-all-3u0slqaw/report.json`, `out/round-24-refreshed-server-final.log`). Refreshed actual-App suites pass **119 assertions per transport** (`out/app-server-e2e-55dhma_i/report.json`, `out/round-24-refreshed-server-app.log`), totaling **749** over HTTP/verified HTTPS. Updated tooling test passes. All **943 refreshed source hashes match** (`out/round-24-source-refreshed-final.json`); the earlier two-file mismatch is retained separately as evidence of external drift.

Final frozen handoff formatting, Windows all-target check and Windows all-target Clippy with optional App driver and warnings denied pass (`out/round-24-handoff-static.json`, corresponding handoff logs). Late host Clippy also passes (`out/round-24-late-host-clippy.log`). Explicit shell teardown now marks stopping before controller close and preserves the prior result through expected browser exit; the persistent native fixture asserts that boundary. This corrects the spurious engine-error diagnostic separately from the unverified deletion-order candidate.

Final source verification again matches all 943 refreshed paths. Workflow YAML parses with Ruby Psych; final diff whitespace check passes. Final free disk is approximately 9.3 GiB. Final CI reread still reports `e8c0f2c`, package success and native failure; current round-24 code has not executed there. No source-sibling writes or Git mutations were performed by this team.
