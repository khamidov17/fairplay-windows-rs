# Round 8 updater integration and CI

The updater now recognizes the protected universal `exam-active.marker` alongside the legacy managed/prelock markers. Every Windows exam lock writes this marker before OS effects. An unreadable marker, directory at the marker path, or remaining restoration evidence blocks update installation.

Windows lock entry, installer/uninstaller mutations, app-side apply/rollback launch, helper replacement/rollback, and stale-swap startup recovery share `fp_windows::lock_marker::OperationGuard`. The guard uses a protected byte-range file lock in the canonical data directory and fails immediately under another owner. An exam retains it through its active lifetime and incomplete cleanup. The helper waits for its parent to exit before acquiring it, then retains it through the health/rollback transaction. Background downloading does not hold this gate and therefore does not prevent exam entry. The cancellation monitor also checks current markers, so an exam interrupts a blocked package read.

Portable apply and installation code rechecks live activity after expensive staging/verification/helper-copy work. Tests create a lock during staging and between checks, then verify that current executables, installed version, and the uninstaller stay unchanged. Windows tests additionally cover a held operation guard preventing setup/uninstall and stale-swap recovery. These tests are compiled on macOS; their Windows execution awaits CI.

Failed rollback launch remains retry-gated. A rollback first permits physical recovery and source-required native/managed recovery, then waits until an active native exam has been released and durable native state can be read as absent. An unreadable native store keeps replacement blocked; retries never run startup restoration on an already resumed lock. Health confirmation requires the shell's trusted local start-page readiness or successful navigation in an existing ready view. Controller creation and initial empty about:blank navigation are insufficient. Browser crashes, failed view creation, and failed navigation prevent health confirmation. The shell's start-page event requires both a trusted local message and successful load, in either callback order.

The process launcher starts both update helpers and their app children explicitly on `winsta0\Default`, with non-inherited handles and bounded CRT-compatible UTF-16 arguments. This prevents a replacement app from being attached to the old exam desktop. The production desktop host waits boundedly for its predecessor to leave. Portable quoting tests and a Windows child launched from a separate, unswitched test desktop cover the handoff; actual Windows execution remains pending.

## Validation added to Windows CI

After release compilation and the existing packaged installer test, `packaging/test-update-path.ps1 -BuildProfile release -SkipBinaryBuild` now runs the updater probe through real Windows process handoff, replacement, first-start confirmation, failed-start rollback, bad advertised hashes, tampered downloads, exam-lock refusal and reinstall/uninstall preservation checks. It reuses the built binaries and signed bootstrapper. No additional Cargo profile or Velopack toolchain is downloaded for the probe fixtures.

The fixture feed generator creates bounded test inputs in the format consumed by the Rust updater, with exact package size/hash/version and `lib/app` contents. This is not evidence of C# Velopack accepting a genuine migration package. The production installer remains an unconfigured validation artifact in this workflow; no secrets, publishing or GitHub calls were added.

The destructive Windows script refuses execution outside disposable GitHub Windows runners and refuses pre-existing installation/registration/lock/cache data. Its reports and probe/server logs are uploaded even if a later check fails. The loopback feed is a contract fixture, not the real FastAPI server; the separate real-server harness suites provide the HTTP/HTTPS API evidence.

## Remaining acceptance gates

- Run all new adapter and updater-process tests on Windows; PowerShell and Windows executables cannot run on this Mac.
- Genuine Velopack migration, release trust/configuration, production install/update feeds, WebView2 prerequisite installation on a machine lacking the runtime, and final size/RAM measurements remain open.
- A corrupt marker or failed physical recovery keeps updates blocked. Source parity does not require persisting a live Connect attempt for relock; pending offline leave remains durable. Dead-owner cleanup after confirmed physical recovery is part of the reviewed recovery slice.
- The operation gate serializes cooperating Rust app/updater/installer processes. The older C# app does not participate; legacy coexistence/migration remains a separate gate.

## Final review refinements

Native saved-lock files (production and development) and any values in their corresponding NativeLock registry keys block apply, repair and uninstall. Read errors also block replacement. A stale swapping journal now returns RecoveryRequired to the app; it first restores physical effects and honors saved native state, then starts the external recovery helper. The helper waits for both the parent process and the previous desktop host mutex before taking the operation gate and moving installation directories. No running application performs its own executable-directory recovery.

Update-launched app children start suspended, enter a Windows job, and resume only after assignment succeeds. Failed health terminates the entire job, including the separate desktop host and browser descendants. The job deliberately omits kill-on-close so a confirmed healthy app survives helper exit. Windows tests exercise descendant termination and desktop-host waiting; their runtime results remain pending.

Configured packaging now builds the watchdog first, injects its actual SHA256 into the shell configuration, builds the shell/updater without rebuilding the helper, and verifies the helper remained unchanged. Environment overrides are restored in finally. Configured SkipBuild is refused. ExtraFiles cannot overwrite packaged executable names, and a final staged helper hash must match the embedded pin. This two-pass PowerShell path was reviewed but cannot execute on this Mac; a configured Windows build remains required.

The inherited packaging/test-migration.ps1 was not executed or treated as acceptance evidence. Its old active-native fixture and remote download assumptions require revision before a genuine C# Velopack migration run. CI's local synthetic feed does not replace that gate.
