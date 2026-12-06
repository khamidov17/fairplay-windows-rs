# Round 14 CI and packaging review

The supplied `ci/LAST-RUN.md` still identifies release-candidate run `47683438784`, commit `bed02255873d49c9b5b652064eb801ce0d95308c`. Its failure is the x64 native audit after Velopack explicitly defaulted to x86. The inherited fix selects `--runtime win-x64` and refuses a different Rust target. The strict architecture, native dependency and exclusive 20,000,000-byte download gates remain intact. No fresh Windows result was available during this review.

The inherited failure digest had a diagnostic gap: its first twelve captured-output lines could consist entirely of ordinary initialization output, hiding the actual panic and assertion. The digest now retains the first panic and following detail in preference to that prefix. A later cleanup panic cannot replace the original failure. Existing per-target fairness and output bounds remain enforced.

The release-candidate workflow previously used the generic memory script, which could report memory after a readiness timeout without rejecting the missing marker. It now uses the same strict development-shell measurement as the main Windows workflow. That script accepts an explicit `dist` or `release` profile (default remains `release`), records the selected profile, and requires WebView2 readiness, at least ten samples, successful child exit and private-profile cleanup. Both workflows preserve its JSON/log evidence. This is offline development-host evidence only; production host RAM and an equivalent C# comparison remain unmeasured.

Validation on macOS:

- `python3 -B tools/test-summarize-windows-tests.py`: 9 tests passed, including verbose initialization before a panic and a second panic during cleanup.
- `python3 -B packaging/test-pe-imports.py`: 15 tests passed, including explicit x64 Velopack selection and named direct/archive architecture errors.

The initial attempt used `python`, which is not installed on this Mac; it performed no edits or tests. The successful commands above use `python3`. PowerShell is unavailable locally, so actual package creation, Windows process/runtime checks and PowerShell execution still require Windows CI. No Cargo builds, Git mutations, network access or source-sibling writes were performed by this workstream.

Independent review found no blocker in either the digest change or the release/dist measurement routing. The current atomic temporary-file fix in `fp-update/src/fsutil.rs` was also reviewed independently: an occupied temp fails before cleanup, write/sync errors drop the owned file before removal, and successful writes close before rename. That review did not execute Rust tests; coordinator validation supplies their result. Final CI report reread remains the same failed candidate listed above.

## Follow-up installer and migration script review

Native installation calls in `test-install-ci.ps1` and `test-update-path.ps1` used `--silent`. The actual setup parser distinguishes that flag from `--quiet`: ordinary setup errors still show a blocking message box unless quiet is set. Those three unattended native installation calls now pass `--quiet --no-launch` (and retain the no-desktop-shortcut option where present), so ordinary installation failures return an error code rather than consuming the subprocess timeout. Native uninstall and migration calls already used quiet. C# fixture invocation remains unchanged because it has a separate command-line contract.

Reviewed the probe's `--update-once`, exit codes, journal states, first-start/health behavior and package layout against the updater script. No additional confirmed mismatch was found. Migration hook names and record/version checks match the Rust implementation. Actual acceptance of Velopack's command line/package by the supplied C# fixture remains a Windows migration gate; it is not established by this source review.

A remaining setup-path finding was sent to the coordinator: `ensure_webview2` directly displays missing-runtime errors even when `--quiet` is set and reports no failure result to its caller. This is separate from the ordinary `run_with` error path corrected by the script flags. The crate owner must resolve and validate that prerequisite path; these packaging edits alone do not fix it.
