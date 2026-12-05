# Windows runtime foundations, round 3

`fp-windows::runtime` supplies OS observations and cooperative application ownership. It does not activate keyboard hooks, switch desktops, install a watchdog, restore policies, or authorize release. The native application still needs to integrate these observations with its protected state, immutable configuration and live lock generation.

## Source correspondence

Read-only sources inspected for this slice:

- `../fairplay-windows/src/FairPlay.Shell/NativeLockStores.cs`: `WindowsClock`, `WindowsBootSession`, `WindowsMonotonic`.
- `../fairplay-windows/src/FairPlay.Core/LockMarker.cs`: `(OwnerPid, OwnerStartTicks)` and live-owner checks.
- `../fairplay-windows/src/FairPlay.Core/NativeWatchdogPolicy.cs` and `../fairplay-windows/src/FairPlay.Watchdog/Program.cs`: parent liveness and native release boundary.
- `../fairplay-windows/src/FairPlay.Guard/ExamDesktop.cs`: host lifetime, child adoption and separate-desktop acceptance obligations.

The source's desktop host, inherited release pipe, restore journal and relaunch implementation are not included in this slice.

## Clocks and restart identity

`uptime_millis` calls `GetTickCount64`, preserving the source native-exit guess clock's millisecond units. `interrupt_time` and `interrupt_millis` call `QueryInterruptTime`, preserving the latest C# deadline clock's sleep/hibernation-inclusive interrupt time, independent of wall-clock edits. Deadline consumers should use `interrupt_millis`; they must not mix those values with `Instant`, wall-clock milliseconds or another epoch. `QueryInterruptTime` is a static import for the intended Windows 10/11 platform; no legacy-Windows fallback is claimed.

`boot_id` reads only the DWORD `BootId` from the existing HKLM prefetch settings. It rejects unavailable or differently typed values. `session_logon_filetime` queries `WTSSessionInfo` for the current session, verifies the returned buffer size, reads the native `WTSINFOW` layout and frees the WTS allocation through RAII. Unknown or nonpositive logon times are unavailable. `boot_session` returns the source-compatible `boot/logon-filetime` string only when both parts exist. The protected native-lock store can pass this value to the existing relaunch policy; `None` must never be turned into evidence of a reboot.

`native_guess_clock` returns `None` when the registry boot counter is unavailable. This deliberately differs from C#'s wall-derived approximate boot fallback. An unavailable authoritative boot clock must make the future host refuse local code checking rather than substitute a wall-derived value that weakens the rolling-hour limit. Signed server release remains a separate route. Hardware/OS coverage for missing BootId needs explicit product acceptance before shipping.

## Process identity and lifetime

`ProcessWatch` opens a noninherited handle with query-limited-information and synchronization rights only. It reads process creation `FILETIME` from that handle, verifies the process is initially live, and owns the handle until drop. Liveness waits never reopen a PID, so another process reusing that numeric PID cannot become the observed process. `open_matching` additionally requires the expected creation time. Access errors are returned; callers must not interpret them as permission to restore or release.

`ProcessIdentity` translates C# UTC `DateTime.Ticks` with the exact 1601-to-year-1 offset `504911232000000000`. Invalid PID zero, negative ticks and missing creation times cannot create an identity. No compatibility fallback trusts a legacy PID without a creation time.

Waits round fractional milliseconds upward and reject values at or above Win32's infinite-wait sentinel rather than truncate them. Exit state comes from the synchronization object. Exit code 259 is a legitimate completed process code and is never used alone as proof that a process is still alive. Handles are closed by Rust `OwnedHandle` on every success/error path. The adapter does not request terminate, write-memory or debugging rights.

## Application ownership

`ApplicationLease::acquire` holds the existing protected-file byte-lock for the entire lease lifetime, with the current process identity attached. This closes the gap between separate per-store transactions for cooperating Rust hosts, provided every host retains one lease at the same trusted application directory before reading, replaying, creating or releasing exam state. Drop and process termination release ownership without deleting any saved lock or pending-leave evidence. All unavailable, busy or unsafe-path cases are errors; callers must refuse a second active host.

The lease is thread-bound through `FileGate`. Its fixed `application-owner.gate` filename is not a release marker. It inherits the protected-file helper's absolute-path, reparse rejection and owner/SYSTEM DACL checks and limitations. It is not hardened namespace isolation against a malicious same-user process. The old C# app does not acquire this Rust gate, so migration still requires separate old/new process exclusion. No production default directory is selected by this module.

## Authored Windows tests and validation

Eleven Windows-only test functions, including the subprocess entry test, compile in this slice. They cover native clock units/order and boot/session observations; exact C# creation-tick round trips; noninheritable handles; wrong creation-time refusal; bounded wait conversion; a held handle observing its own child termination; exit code 259; ownership contention across instances and child processes; owner termination recovery; unchanged saved lock evidence; and relative/non-directory path refusal.

Tests only launch the test executable, use private temporary directories and terminate their own children. Child cleanup is RAII-protected on test failure. They never change registry values, kill unrelated programs, install hooks, switch desktops, suspend the machine or alter its clock. Registry and WTS availability tests accept unavailable observations explicitly and do not claim that all runner configurations supply them.

Observed on macOS: `./tools/cargo.sh check --locked -p fp-windows --all-targets --target x86_64-pc-windows-msvc` passed; `./tools/cargo.sh clippy --locked -p fp-windows --all-targets --target x86_64-pc-windows-msvc -- -D warnings` passed. These new tests cannot execute on macOS. The coordinator-reported successful previous CI run predates this module and supplies no runtime evidence for it. The next Windows CI run must execute them. Physical suspend/resume, Fast Startup, cross-account behavior, real watchdog parent death and full lockdown restoration remain acceptance gates.

## Focused review

Every added runtime line was reviewed for native allocation lifetime, handle ownership, bounded casts, default access rights, unavailable observations, PID reuse and test cleanup. No release capability is exposed. WTS buffers are freed even when a successful result is too short; failed results with an allocated buffer are also freed. Process handles are wrapped immediately after successful `OpenProcess`, so all subsequent failures close them. The ownership gate drops if opening the current process identity fails. Process identity serialization is data only and never establishes that an executable is trusted.
