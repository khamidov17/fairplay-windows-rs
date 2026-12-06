# Round 7 integration review

This is a focused review of the merged lock lifecycle, helper startup and recovery adapters. It is not final whole-application sign-off. Windows runtime evidence for these changes is still required from coordinator CI.

## Corrected findings

- `Lockdown::status` acquired the checks mutex before the control mutex, while lock/unlock used the opposite order. Status now follows control then checks. A regression checks that a status reader waiting for a transition does not hold the checks mutex.
- Lock, preview, unlock and startup recovery checked ownership outside their transition mutex. They now serialize the ownership checks with their effects; preview replacement stays inside the same transition. A queued preview cannot replace the keyboard hook of a lock that started while it waited.
- Helper startup and the registry/accessibility journals generated their lock generations independently. `Lockdown::lock_with_generation` now accepts the exact generation selected for the helper, rejects zero/stale/conflicting generations, and forwards it to `RegistryPolicy::apply_generation`. The Windows registry and accessibility adapters share that chosen value. App integration must use this API and always verify a helper of the matching generation.
- `VerifiedHelper` retained a borrow of `ApplicationLease`, which contains a thread-bound file gate and cannot be placed in the app's `Send + Sync` worker ports. `launch_with_identity` accepts the opaque cloneable identity, verifies the complete current-process identity, and retains the verified executable and directory handles as before. The application must keep the original lease alive on its owning thread; the identity itself grants no exclusion. A Windows test launches and releases on different workers while the main thread retains the lease.
- Window hiding and taskbar hiding ignored journal-write failures. They now require a flushed, replaced and read-back journal before hiding. New portable tests force journal failure and verify that windows remain visible.
- Window and taskbar restoration discarded their records even when the show call did not restore visibility. They now keep recovery evidence until visibility is confirmed. Both in-process and file-based restoration have refusal/retry regressions.
- Accessibility restore failures were unobservable by `Restorer::clean`. The settings port now returns success; the combined outcome also includes accessibility and remaining shell records. A failed C# hotkey migration now refuses a fresh disable instead of overwriting the true original state.
- A panicking keyboard/mouse/shell/desktop/capture/window cleanup step could skip later release effects. These steps are independently guarded, and incomplete cleanup sets `restore_pending`. A fault test verifies a failing surface cleanup still restores keyboard, registry and window mode.
- The merged check loop emitted `tap_lost` twice: once at reinstall and once in the shared evaluator. Reinstall now logs a diagnostic; the evaluator emits the integrity event once per reporting period. The first-summary test now checks named fields in the current wire summary rather than an obsolete field order.

## Open gates and review limits

- The watchdog executable currently restores protected registry/accessibility state and exits with a restart-required code. It does not yet restore every merged shell/machine-policy journal or relaunch the production shell. The production host cannot claim full crash/relaunch parity until that is implemented and tested.
- Several worker shutdown paths retain bounded waits or can block inside OS calls. Full stale-generation cancellation and real hardware fault acceptance remain necessary; the mutex fixes do not establish cancellation of an already executing external effect.
- The Windows desktop supervisor inherits named event/mutex and child adoption behavior. Live process-image verification, actual desktop switching, remote/UIPI/elevation, and crash timing need Windows tests beyond cross compilation.
- The application keeps the lease leaked for process lifetime. This preserves current ownership across worker adapters but does not establish exclusion against the old C# application's independent lease.
- Journals for taskbars/hidden windows remain legacy compatible local files; this review fixes ordering and retry behavior, not the full same-user namespace threat model.

## Validation

Initial focused run: `tools/cargo.sh test -p fp-lockdown -p fp-watchdog` passed 119 lockdown tests and one watchdog parser test. Windows-only helper tests are not executed on this Mac. Additional restoration regressions and cross-target checks are recorded in the final round handoff after completion.
