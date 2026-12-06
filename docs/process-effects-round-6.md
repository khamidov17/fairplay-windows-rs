# Round 6 process effects

`fp_windows::process_effects` is an inactive, opt-in adapter around the portable process policy and consent rules. It does not run a global sweep, register a timer, activate in the shell, hide windows or close any app merely by being constructed. Full W30 process guard parity and native lockdown activation remain incomplete.

## Authority and execution

The controller borrows the application lease and begins inactive. An explicit lock context owns the teacher/development/extra-keep policy and `ProcessConsent`. Beginning or ending a context invalidates prepared work through a checked generation counter. Permits are opaque, non-cloneable and bound by `Arc` identity to the issuing controller; a numeric PID or a caller-supplied action cannot construct one. Applying a permit consumes it.

Preparation opens and retains the exact creation-bound process instance, reads fresh Toolhelp/image/version/window observations and evaluates the current policy. The application's own PID is excluded. Target session and token user SID must match the calling application. Unknown identity, metadata or enumeration errors refuse an effect instead of becoming permission. Policy and creation identity are checked again on application. The code intentionally treats unsigned executable resources as the baseline's classification evidence, not authenticated binary identity.

Denied DKU processes may be terminated immediately. A Close decision posts `WM_CLOSE` to bounded, freshly enumerated direct-owner application windows. Each post rechecks process policy, process liveness, window owner and app-window shape. The first successful post records a monotonic grace start. A later explicit preparation/application can force a surviving DKU target after three seconds, with another full policy/identity/session/user check. The termination handle is opened with terminate/query/synchronize rights and checked for the expected creation time before use; `TerminateProcess` uses that same retained handle. There is no PID-based kill call after validation.

Polite Connect consent is checked against PID plus the exact .NET-compatible creation ticks. Unagreed processes are reported as kept. Agreed processes receive only the polite close request and are reported as kept if still alive after the grace. Polite mode cannot reach forced termination, including for denied applications. No force-now bypass is exposed.

Each call reports an explicit outcome: kept, kept by consent, asked with successful/failed post counts, waiting with remaining grace, exited, or termination requested. `TerminationRequested` means Windows accepted `TerminateProcess`; integration must observe exit before treating a threat as gone. If revalidation fails after an earlier window received `WM_CLOSE`, an error can accompany a partial effect; the recorded grace is preserved from the first successful post. The integration must rescan rather than assume an error means no message was posted.

## Deliberately unfinished boundaries

Only direct-owner windows are closed. UWP cross-process frame attribution remains read-only in the observation module; this adapter refuses to redirect `WM_CLOSE` to a different process's frame. Hidden-window tracking/restoration requires the native transaction journal and is not implemented here. The adapter does not switch desktops; it can enumerate the current and explicitly requested existing Default desktop.

Windows exposes no atomic operation combining HWND ownership comparison with message posting. The adapter rechecks immediately before `PostMessageW`, but cannot eliminate a hostile concurrent HWND destruction/reuse race. That limitation is distinct from the creation-bound held-handle guarantee for process termination. No hidden-window restoration claim is made.

The initial adapter tracks grace per process creation identity, with at most 1,024 entries per context. C# additionally carries grace across short same-name relaunches, expires historical entries, emits once-per-lock events and drives overlay/grace timers. Those pieces, preview/report-only flow, pre-lock quit flow, helper integration and machine-enforced owner transaction authority remain open. The caller must serialize this controller with the real lock lifecycle; a standalone library context is not proof that Windows lockdown is active.

## Tests and platform limits

Six Windows tests cross-compile: an inert child fixture; actual WM_CLOSE exit plus self/inactive/foreign-permit rejection; three-second DKU force and stale-generation refusal; wrong-creation polite consent plus never-force behavior; immediate denied-policy termination; and malformed SID pointer/length/revision bounds. Test targets are only fresh child copies of the current test executable. The denied-name case copies that executable to an owned temporary `anydesk.exe`; it never launches or targets a real third-party application.

Fixture windows are nonactivating, positioned offscreen and owned by the fixture process. They self-close on a 20-second watchdog timer; parent fixture teardown also terminates and waits for its own child. Tests create no external-app effects and require real Windows CI to execute. Native Windows execution has not occurred on this Mac.
