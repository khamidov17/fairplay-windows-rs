# Round 5 keyboard hook adapter

`fp_windows::keyboard::KeyboardHook` installs a real `WH_KEYBOARD_LL` hook on a dedicated message-pump thread. The development shell does not call it. This supplies a Windows effect adapter and portable event-ordering tests; it does not complete W25/W26 or make the app an exam browser.

## Baseline and portable decisions

Compared the read-only C# `src/FairPlay.Guard/KeyboardHook.cs`, `InputLanguage.cs`, `AccessibilityLauncher.cs`, and `src/FairPlay.Core/KeyPolicy.cs` with the existing Rust `input` policy. The new `fp_core::input_session::InputSession` implements their hook ordering: tracked Windows modifiers, swallowed repeats and release, AltGr text exceptions, invigilator emergency shortcut, language-switch requests, accessibility requests, native reload and clipboard/escape blocking.

The two Windows keys are tracked independently, correcting the source's shared boolean that cleared when either key was released. Each side expires after one second without a key-down refresh, matching the source's lost-release recovery window. A swallowed chord remains swallowed through repeat and release even when its modifiers are released first. The existing 1.5-second stale-repeat rule recovers missing releases. AltGr suppresses Ctrl/Alt only for character-producing keys and never triggers emergency exit; navigation/function-key chords retain their blocking policy. Invalid virtual-key values cannot index the fixed 256-key state.

The adapter emits typed events rather than invoking caller code. Language and accessibility requests are swallowed and delivered once per press. Allowed native reloads pass through with a typed soft/hard event, throttled to more than 400 ms between events. A denied native reload remains swallowed until release even if policy changes while held. The first eligible reload is allowed immediately, avoiding a dependency on OS uptime. No UI, layout switching, process creation, storage or network work runs in the hook callback.

## Native ownership and failure handling

The worker creates its message queue before publishing its thread ID, installs a 50-ms wake timer and then installs the hook. Startup acknowledges only a successful installation; entropy, thread, timer or hook failure returns an error. Startup has a three-second deadline. Stop sets a shared cancellation flag, posts a private thread message, waits up to two seconds for cleanup and joins the completed thread. The timer makes stop independent of successful posting. Stop does not claim confirmed cleanup when the deadline expires; it returns `StopTimeout`. A delayed worker still owns its callback state and checks cancellation before accepting work. Its RAII guard unhooks and removes the timer before dropping thread-local state.

The callback forwards non-action codes and unsupported messages with `CallNextHookEx`, and reads the `KBDLLHOOKSTRUCT` only for an actionable non-null pointer supplied by Windows. Passed keys also use `CallNextHookEx`; swallowed keys return one. Modifier queries use Windows state with independent tracking for Windows keys because their swallowed presses never update the normal OS async state. External injected key-down events increment an atomic counter and otherwise follow the same policy as physical input, preserving accessibility input behavior.

Callback panics are contained at the FFI boundary and cause a health fault rather than unwinding into Windows. The steady callback path uses fixed state and atomic operations, with no allocations or caller-provided closures. Its bounded 128-event single-producer/single-consumer queue never overwrites unread events. Overflow latches an unhealthy fault. Emergency exit has its own atomic latch, so a full telemetry queue cannot discard it. Consumers must drain events promptly and handle health faults; the adapter does not invent release authority in response to a fault.

## Health and probes

Health starts false, including after a new installation, and becomes true only after an actual injected liveness sentinel traverses this hook. This is deliberately stricter than the C# initial nine-second grace. `start` success means installed, not proven healthy or safe to acknowledge an exam lock. `pulse_probe` sends a down/up pair for unmapped virtual key `0xFF` with scan code zero and a per-instance OS-random marker. Only that key with both injected status and the matching marker counts as the private probe. The adapter swallows both probe transitions without increasing external synthetic-input telemetry. Reusing the marker on another key provides no policy bypass.

`pulse_probe` reports insertion errors separately from `is_healthy`; successful insertion alone is not evidence that the hook saw the event. Health requires an active non-stopping worker, no latched fault and a probe observed within nine seconds. There is no general fixed-marker self-injection bypass. A controller can stop and create a fresh hook after a fault, but automatic retry and exam lock/watchdog decisions remain integration work. The marker prevents accidental cross-instance and constant-marker bypasses; it is not authentication against another process able to inspect or intercept the same desktop.

## Tests and limits

Six native-platform portable tests cover repeat/release ordering, both Windows keys and stale tracking, AltGr versus emergency exit, accessibility/reverse language requests, reload timing/policy changes, stale swallowed state and invalid input. These tests run on macOS as part of `fp-core`.

Eight Windows tests cover private-desktop installation/stop/reinstallation, refused invalid desktop, owner-drop cleanup, all event encoding/queue-capacity cases, concurrent ordered queue delivery and overflow/emergency behavior, exact probe recognition/external injection counting, reentrant callback fault reporting, and atomic policy/probe-pair construction. Installation tests create an owned non-input desktop with no switch-desktop access; they never switch the user's desktop or inject input. Event tests invoke the production dispatcher with owned structs on the test thread; they do not call `CallNextHookEx` outside a genuine hook callback. These establish real hook lifetime and deterministic adapter behavior when executed by Windows CI, not physical keyboard interception across an exam session.

Independent shell-agent review found that reentrant callback failure could be swallowed without marking health bad because the fault-reporting path also borrowed the already-borrowed policy cell. A separate thread-local shared-state reference now reports that failure without borrowing the policy state; the new regression holds that mutable borrow while invoking the callback and confirms the fault latches.

Windows runtime results are pending the coordinator's next CI run; cross-compilation on macOS cannot establish hook installation or desktop behavior. Full modifier/AltGr/IME/accessibility/hardware tests, active desktop selection, real probe delivery under UIPI, native layout switching, allowed accessibility launch/carry-over, hook health orchestration, desktop/guard/watchdog ownership, release-channel integration and actual exam acknowledgment remain open. User-mode hooks do not claim to block Ctrl+Alt+Del or Win+L.

The root round validation report records exact commands and results after peer review and integration.
