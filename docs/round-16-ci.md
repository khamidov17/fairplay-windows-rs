# Round 16 CI and packaging

The supplied Windows report initially remained failed release-candidate run `47684701676`, checkpoint `d7e1ccae61679be424c5a0b9424f57e2ddf62cab`, where native Setup exceeded five minutes. The report contains no underlying setup error. The current `--quiet --no-launch` repair is preserved; no fresh Windows success or timeout cause is claimed.

Reviewed both Windows workflows and the installation/update acceptance scripts against the native setup control flow. Found a diagnostic sequencing defect: `Invoke-Setup` returned nonzero to a nonfatal `Check`, after which the test continued inspecting and uninstalling the failed installation. This could replace the useful final setup-log entries before the exception handler printed its bounded tail. Setup invocation now throws immediately for every nonzero exit, routing the original code and setup log to the existing failure handler before further scenarios or uninstall. The process wrapper is disposed on success, failure and timeout. Quiet arguments remain unchanged.

The existing PowerShell AST regression now extracts the real `Invoke-Setup` function and the install script's `Run-Setup` function and exercises mocked successful completion, exit 1, exit 2 and timeout for both wrappers. It checks the exact returned failure, timeout kill and disposal for each case, without launching real processes. The release-candidate workflow now runs this regression before its toolchain/build steps, as the main Windows workflow already does. No checks, artifact retention, dependency audit or download-size limits were weakened.

Local checks:

- `python3 -B packaging/test-pe-imports.py`: 15 tests pass.
- `python3 -B tools/test-summarize-windows-tests.py`: 9 tests pass.
- `git diff --check`: pass.

PowerShell is unavailable on this Mac, so the new mock cases await Windows execution. These Python checks cover adjacent packaging and diagnostic infrastructure; they do not execute the PowerShell changes. Native install/update/apply/rollback, separate workspace tests, actual WebView2/lockdown behavior and comparable production RAM remain open. No Cargo command, remote call, Git mutation or source-sibling write was performed by this workstream.

## Follow-up independent updater review

Independently reviewed the setup-log repair in `setup.rs` and shared handle validation in `secure_dir.rs`: parent handles remain held, append opens never truncate, the leaf is opened without following a reparse point, and the opened handle is checked for a regular single-link file before writing. No additional defect found in that change. The Windows append/hardlink/junction tests await native execution.

Review of the prerequisite path identified a concrete deadline mismatch: native setup permits ten minutes for the WebView2 bootstrapper, but update acceptance killed setup after five minutes and installer acceptance after two minutes. Both wrappers now allow a bounded twelve minutes, leaving two minutes beyond the prerequisite deadline for install overhead and cleanup. Their timeout cleanup requests termination of the spawned process tree, and the install wrapper no longer follows kill with an unbounded wait. Eight mocked wrapper cases verify the twelve-minute timeout, tree kill and disposal. This mismatch is not proven to be the historical timeout cause; fresh setup logs remain necessary.

Also reported native bootstrapper cleanup defects to its owning reviewer: a `try_wait` error dropped a potentially live child, and timeout ignored kill failure before an unbounded wait. The reviewer owns that production correction and its test evidence. The reviewer owns those production Rust edits.

## Fresh Windows failures and profile directory guards

A later reread supplied workspace run `47685538600` at `ad1f48972b8ec6d01cb6f32d08f696aaa53083c6`, with five failed targets and a usable diagnostic digest. The coordinator split those failures across the team. This workstream owns the profile directory failures in `profile.rs` and the corresponding state-file parent guards in `fp-windows/src/state_files.rs`.

The reported profile assertions showed that held live roots could still be renamed. Their handles requested only metadata/ACL access (`FILE_READ_ATTRIBUTES` and optionally `WRITE_DAC`), which does not participate in data-access sharing checks. Merely omitting `FILE_SHARE_DELETE` on such a handle did not enforce the intended rename exclusion. Directory guards now also request `FILE_LIST_DIRECTORY`, retaining the existing sharing restrictions, reparse refusal and cleanup identity checks. The strict failing profile assertions remain unchanged. New Windows regressions require a held profile ancestor and both state root/ancestor to refuse rename until the guard is dropped; ordinary child file writes and saved contents must remain usable. These require actual Windows execution; a cross-check is not proof of their runtime behavior.

The App reviewer independently reviewed the PowerShell wrapper changes and mocks without finding a blocker. Independently reviewed `child_wait.rs` and its setup integration after the updater reviewer implemented the bounded termination fix: timeout/query failure attempts termination, post-kill polling is bounded, unconfirmed child exit preserves its temporary files, and only natural completion checks runtime presence. No additional defect found. The coordinator owns final Cargo evidence and a fresh CI report reread.

## Further independent integration review

Reviewed the coordinator's watchdog fixture correction: accepted sockets are explicitly returned to blocking mode before read/write deadlines, avoiding inherited nonblocking behavior on Windows. Production watchdog delivery is unchanged. Reviewed the compact failure digest: round-robin selection across targets, at most 56 failure blocks with one bounded detail line, and retained final errors. The ten Python digest tests pass, including coverage for all 39 failures and the coordinator tail limit.

Reviewed the updater's exclusive uninstaller copy and parent wait changes. Existing destinations are refused before copying; source handles reject linked/nonregular files; parent directories remain held through launch; failed copies or spawn clean only the newly created copy. The finish helper refuses an unconfirmed live parent before install mutation. No blocker found in these changes. The preexisting same-user namespace threat limitations still apply.

A further install review found a deterministic independent Windows classification defect: acquiring the install root created an absent directory before `detect_install`, making a fresh installation look broken. This was reported to the updater owner for correction. The supplied `Access is denied` failures occur during the initial install but lack a phase; no specific operation is proven from that log. The new phase labels make the next Windows run actionable without removing filesystem protections or changing expected outcomes.

Reviewed the later deferred uninstaller cleanup command. Its command text is fixed; the executable path is transported in an explicit environment value and used inside quotes. `/D` disables AutoRun, `/V:OFF` disables delayed exclamation expansion, and no `CALL` or second command expansion is used. For valid Windows executable paths, percent tokens inside the substituted value are not recursively expanded and ampersands remain within the quoted operand. The Windows regression creates both a literal-percent target and an expanded-name sibling, runs the actual command and asserts only the target is removed. No blocker found by source review; the test still needs Windows execution.
