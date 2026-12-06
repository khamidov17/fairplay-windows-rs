# Trusted development watchdog launch, round 6

This component launches and verifies the existing native development watchdog. It does not activate lockdown, restart the app, supervise other helpers, produce an installer, or connect the development shell to recovery. Immutable release configuration still needs to embed the final helper SHA256 before production use.

## Source and identity

Read-only C# references: `FairPlay.Shell/VpnLauncher.cs` (`WatchdogCheck`) and `MainWindow.xaml.cs` (`StartWatchdog`). Production C# checks pinned EXE/DLL SHA256, assembly name/version and, when applicable, matching Authenticode signer. Native Rust has one executable rather than the C# DLL/runtime pair. Its component takes an explicit `HelperPin` containing exactly 32 SHA256 bytes; no filename-only, missing-pin or development fallback exists in this launcher. The caller is responsible for supplying the immutable approved release pin, not a hash learned from an untrusted file.

`VerifiedHelper::open` accepts an absolute `.exe` path, holds every ancestor directory without delete sharing, refuses reparses, opens the image without write/delete sharing, hashes a bounded regular file (64 MiB maximum), and checks MZ/PE/x64/PE32+/executable/non-DLL headers. The same file and directory handles remain alive through launch and the returned controller lifetime. No Authenticode signer equivalence or release-version resource policy is implemented here; the exact release SHA256 is the identity.

`ApplicationLease` now retains its canonical state directory and exposes it read-only. The launcher uses that directory directly, retains the lease lifetime and checks the lease owner is this process. A caller cannot substitute an unrelated recovery directory in the launch API. Existing lease acquisition still uses the protected ownership gate.

## Launch and protocol

`CreateProcessW` receives the exact absolute application path and a separately built bounded Windows command line for the fixed `--monitor-policy-recovery` mode, parent PID/creation time, generation and lease directory. The helper starts suspended and without a console window. `STARTUPINFOEX` supplies an explicit three-handle inheritance list: read-only control stdin, write-only readiness stdout and write-only NUL stderr. Parent pipe endpoints remain non-inheritable. The temporary inheritable child endpoints are closed immediately after process creation; neither general handle inheritance nor shell execution selects the executable.

Before resume the launcher reads PID and creation FILETIME from the process handle returned by `CreateProcessW`. Within five seconds it requires exactly the existing 40-byte `FPWD` readiness record, bound to the parent identity, nonzero lock generation and the actual held child identity. Malformed, mismatched, trailing, closed or premature-exit readiness is refused. Startup failures terminate only that newly created process through its retained handle and wait a bounded interval for cleanup. Process creation itself is synchronous; the readiness bound begins after creation/resume and is not a promise that Windows image loading can never stall.

Explicit consuming `release()` writes the existing `0x52` byte once, closes its control endpoint, waits up to two seconds and requires exit code zero. Failed authorized release attempts may terminate only the held owned helper, return an error and never claim clean release. Successful launch followed by ordinary Rust Drop **does not send release or kill the helper**: it closes the channel and leaves the helper watching the parent. This preserves crash recovery through parent panic unwinding. Losing the controller therefore loses the release channel; retain it for the entire lock lifetime. Parent exit remains the authority for journal restoration. No exam unlock is implied by dropping a Rust value or by this API alone.

## Validation

Five Windows integration tests launch only owned test executables: actual helper readiness/clean release; held image/directory mutation and rename exclusion; wrong hash, x86 header, relative path and junction refusal; pinned test executable exiting without readiness; and a separate owned parent subprocess that drops its controller, proves the helper remains alive, then exits and allows only empty-journal recovery. The subprocess has no production state or journal and cannot affect an unrelated process. Paths include spaces and Unicode.

Two additional Windows unit tests cover argument escaping/bounds and non-inheritable parent endpoints with the exact inherited handle list. Existing core watchdog tests cover the readiness wire format and parent identity/generation matching. All new Windows tests require coordinator CI execution; macOS checks only establish type/lint correctness. The launcher is not an end-to-end production recovery acceptance test.

Remaining work: immutable release-pin embedding, trusted package installation, launch integration before OS effects, complete helper liveness policy, lock/session controller ownership, resume/relaunch rules, installer/update paths and full crash/reboot Windows tests. No parity checklist item is marked complete solely from this component.
