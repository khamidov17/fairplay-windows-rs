# Round 15 CI and packaging review

The initial report identified failed release-candidate run `47683438784` at `bed02255873d49c9b5b652064eb801ce0d95308c`. Its x64 audit failure follows Velopack's explicit warning that it defaulted to x86. The inherited `--runtime win-x64` selection and Rust target restriction remain in place. During this round the report advanced to run `47684701676` at `d7e1ccae61679be424c5a0b9424f57e2ddf62cab`: the package job reached install/update validation, then its first setup timed out after five minutes before any successful checks. No remote calls or Git mutations were made.

The failed checkpoint used `--silent` for native installation; the inherited round-14 repair uses `--quiet --no-launch`. This is the native setup contract: `build.ps1` removes the Velopack-generated Setup and `fp-pack` generates the published root `FairPlay-Windows-Setup.exe` from the Rust setup stub. Silent does not suppress setup failure dialogs; quiet does. The current repair therefore addresses a concrete unattended modal path consistent with the timeout. The supplied log does not reveal the installer error or conclusively prove which operation hung. The copied setup log and a fresh quiet run remain necessary. No green installer or workspace outcome is claimed.

Reviewed the Windows workflows, package metadata/version/asset/resource checks, configured watchdog pinning, bootstrapper verification, strict architecture/import audit, development memory readiness gates, native install/uninstall script, updater probe and migration script. No additional confirmed cause for the unavailable Windows test failures was inferred. The native `--quiet` prerequisite repair and dist-profile measurement changes from round 14 were preserved.

The updater acceptance script's process cleanup matched an unqualified string prefix. An unrelated executable beneath `FairPlay.ExamBackup` therefore matched the `FairPlay.Exam` installation and could be terminated. Cleanup now requires a directory separator after the normalized installation root, matching the existing migration script's boundary. Case-insensitive matching and children under `current` or `updater` remain supported.

`packaging/test-update-script.ps1` extracts the actual `Stop-App` function through the PowerShell parser and executes it with mocked process enumeration and sleep. It verifies intended children, case variation, an adjacent similarly named directory, an adjacent similarly named executable, and an inaccessible/null path, with and without an existing trailing separator. No real processes are terminated. The main Windows workflow runs this regression before Cargo validation.

The same regression inspects both native `Invoke-Setup` call sites through the AST and requires `--quiet --no-launch`, refusing `--silent`, to retain the unattended invocation repair exposed by the fresh CI timeout.

On a script exception, updater validation now prints the last 40 setup-log lines, truncated to 1,000 characters per line, after recording the original failure. Missing or unreadable logs produce a short diagnostic instead of replacing the setup failure. Copying this optional log to the artifact directory no longer raises a nonterminating copy error into the outer failure path. The PowerShell regression executes the extracted diagnostic function with mocked long logs and read errors, verifies bounded output and retained final failure detail, and checks that a missing log returns normally. Actual Windows execution remains pending.

Local validation:

- `python3 -B packaging/test-pe-imports.py`: 15 tests pass.
- `python3 -B tools/test-summarize-windows-tests.py`: 9 tests pass.
- `git diff --check`: pass at this workstream checkpoint.

PowerShell is unavailable on this Mac. The new PowerShell test, actual corrected x64 packaging, strict memory measurement, native setup prerequisite and quiet behavior, update/apply/rollback and migration execution remain Windows gates. No download or production RAM acceptance is claimed. The coordinator owns workspace Cargo validation and the final CI report reread.

## Additional shell review and asset deferral repair

Reviewed Windows profile ownership, cleanup identity checks, persistent ledger and sweep cursor, download reservation ownership, asset file verification/streams, and production smoke subprocesses. Terminal download-byte validation was explicitly outside this follow-up scope. No explanation for the historical unavailable Windows failures is inferred from this review.

Found a reentrancy hazard in `asset_server.rs`: clearing the pending request map dropped each `Pending` while the map's `RefCell` was mutably borrowed. Its destructor calls the external COM deferral `Complete`; a synchronous callback reentering close or poll would encounter that borrow and panic. Shutdown now takes the map into a local value before completing deferrals. The worker-start-failure removal likewise releases its map borrow before dropping the removed request; the existing successful worker-result path already did so. Final destruction also detaches the map before completing requests.

The existing Windows queue-bound smoke regression now gives each mock deferral a completion callback which checks that the map is available, reenters close and poll, and verifies all 32 accepted deferrals complete exactly once. It records a borrow failure without intentionally panicking across a COM boundary. The coordinator also detached `Pane::close`'s asset owner before calling it. The fixture attaches its asset server to the child pane during teardown and invokes the actual pane-close path both initially and recursively from deferral completion, checking the caller's asset borrow is available too. This exercises the actual pane and asset server with a real WebView2 environment and mocked request/deferral objects; it is Windows-only and cannot execute on this Mac. The coordinator owns cross-compilation and CI execution evidence.
