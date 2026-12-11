# Round 6 watchdog process foundation

This slice adds the `fairplay-watchdog-development` executable, a creation-bound Windows parent monitor, inherited-pipe release handling and post-crash policy and accessibility journal restoration. It is deliberately outside the development shell and is not a production watchdog or a complete W35/W36 implementation. It does not relaunch the offline shell, send kill events, start at login, promote a prelock, or declare an exam unlocked.

## Source contract and behavior

The read-only baseline is `FairPlay.Core/NativeWatchdogPolicy.cs`, `FairPlay.Watchdog/Program.cs`, `FairPlay.Core/PreLock.cs` and the existing Rust protected policy journal. The native wire release byte remains `0x52`. No marker, journal deletion, pipe EOF or arbitrary command-line release flag authorizes a clean exit.

The helper accepts exactly `--monitor-policy-recovery <pid> <creation-filetime> <generation> <absolute-state-directory>`. It opens a live parent process, compares its creation timestamp with the supplied timestamp, and retains that process handle throughout supervision. PID reuse cannot substitute a different process after attachment. The shell must wait for readiness before applying effects; a parent already gone during startup is refused.

The input must be a readable connected Windows pipe. The helper clears inheritability of its owned duplicate and checks `PeekNamedPipe` before admitting the channel. Stdout must also be a pipe. A fixed 40-byte versioned readiness frame binds the parent PID, parent creation time, lock generation, helper PID and helper creation time. The launcher's expected identities must all match. Tests exercise these bindings and reject every truncated frame, extra bytes, invalid identities and corrupted magic/version bytes.

These helper-side checks alone do **not** authenticate the helper binary or prove an anonymous pipe's parent-only ownership: `GetFileType` also admits named pipes. The new [trusted launcher component](helper-launch-round-6.md) verifies a supplied exact release SHA256, holds the executable against mutation/rename, creates private anonymous pipes with an explicit inherited handle list, and binds readiness to its owned child handle. It remains outside the development shell; immutable release-pin embedding and production controller integration are still required.

The monitor reads at most 4096 control bytes per poll, with fixed 64-byte stack buffers and no reader thread. The ordinary loop polls every 25 ms. Wrong bytes are ignored, preserving the C# release-byte wire rule. An observed release latches clean exit. A disconnected pipe while the parent is live remains supervised and never triggers restoration. After actual parent death, the helper allows a 200 ms drain interval for a release byte already in flight before treating the death as an unclean exit.

On unclean death it acquires the same application ownership lease and restores `policy-journal.dat` and the separate `accessibility-state` beneath its canonical state directory. The existing DPAPI journal, transaction gate, owner/generation check, repeated owner-death authorization, exact registry restoration and durable remaining-work persistence remain in force. A live shell/new owner holding the application lease prevents recovery. A different generation is refused. Accessibility recovery additionally consumes the retained dead-parent witness and checks the same generation. Both stores are attempted independently: one failure does not prevent best-effort restoration of the other, and combined success is never reported while either remains failed or unavailable. Missing accessibility state performs no SPI setters; corrupted or foreign state yields recovery-pending. Native-lock and pending-leave state are never erased.

## Exit status and remaining integration

| Code | Meaning |
| --- | --- |
| 0 | Release byte received; helper exited without touching the journal |
| 2 | Invalid invocation |
| 3 | Non-Windows platform |
| 4 | Attachment, channel, readiness or monitoring failed; recovery unconfirmed |
| 10 | Parent died; policy and accessibility recovery completed; a trusted locked-shell restart is still required |
| 11 | Parent died; recovery incomplete or unavailable; journal retained for retry |

There is no automatic retry for a temporarily held application lease. (Superseded for the installed development build by the verified crash behaviour at the end of this file: the helper does relaunch the app.) Code 10 is not an exam-release result. A production controller must retain native-lock evidence, restart through a pinned trusted shell with explicit relock admission, and supervise/restart the watchdog itself. Legacy signed clean sentinels, prelock retirement/promotion, event outbox delivery, session shutdown and RunOnce recovery remain open.

## Tests and review

Four portable tests cover native watch decisions and exact readiness parsing/binding. The helper's portable argument-parser test covers missing/extra arguments, invalid mode, nonpositive/overflow identities and relative paths. They pass on macOS.

Eight Windows-only library tests include the inert subprocess fixture and cover real anonymous-pipe read/close/release behavior, rejection of files/write ends/disconnected pipes, creation-time mismatch, absence of recovery while the parent lives or after release, killed-parent observation, lease exclusion, stale generation refusal and restoration of fifteen actual registry values under an isolated `Software\FairPlayRustTests\Watchdog` test key. The subprocess fixture creates only those test registry values and a protected accessibility journal using fake effects. A combined recovery test injects policy corruption and partial accessibility failures, proving independent restoration, durable retry and no false combined success. Accessibility recovery tests never invoke actual shared-user SPI setters. The test-only registry override is absent from production builds.

Three executable integration tests launch the actual helper and verify readiness against the observed child process lifetime, clean release with no state-directory writes, continued supervision after pipe closure while the parent lives, and substituted-parent refusal before readiness. The full real helper crash/relock journey is not established by these tests; the library tests cover the crash-to-journal restoration boundary.

Root review identified and fixed the initial pipe-validation gap: a write-only pipe handle had passed the file-type check. Constructor validation now confirms readable connected input before readiness and has a negative regression. Root also confirmed that pipe type is not launcher authentication and that exit 11 needs explicit retry semantics. Keyboard hook lifecycle, queue ordering, modifier bookkeeping, probe isolation and panic containment were reviewed without a new concrete defect; physical/input-desktop acceptance remains pending Windows execution.

Windows tests are cross-compiled, not run, on this Mac. The coordinator's next Windows workflow must establish runtime results. The final round validation report records combined check/clippy/test results.

Peer transport review found that the public recovery method could originally skip the drain grace. Recovery now requires a readiness latch set only by a completed grace poll and performs a fresh pipe drain before touching the journal. A regression covers direct early calls and a release arriving between the last ready poll and recovery.

## Verified crash behaviour on a real Windows machine (end-to-end exam, `.github/workflows/e2e.yml`)

The installed development-feature build was driven as a standard user on windows-latest (runs 48735402362, 48738208911). When only the exam-desktop app process is killed mid-exam (the host and the watchdog helper live):

1. the watchdog helper restores the per-user policy values at once (they are back exactly as before within a second) and the accessibility hotkeys;
2. the helper relaunches the app on the exam desktop (`--exam-desktop`, parent = the helper) and the host adopts it (`[desktop] adopted relaunched app`); the screen stays on the exam desktop and the host process stays;
3. the relaunched app is NOT locked: no lock is retaken without its exam, the keyboard hook is gone and the clipboard is no longer wiped; the attempt stays open on the server (a crash is not a leave);
4. closing the relaunched (idle) app ends the host, the screen returns to the original desktop and no FairPlay process remains;
5. the next start with the same link resumes the same open attempt for the same device.

When every FairPlay process is killed at once, nothing relaunches; the next start of the app finishes the recovery (journal restored, accessibility restored) and opens unlocked.

This replaces the earlier statement that a killed app is not relaunched. The relaunch is the trusted-helper path; an exam is only locked again through a fresh, signed start.
