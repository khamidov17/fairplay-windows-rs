# Round 6 shell, dialogs and measurement checkpoint

## Windows CI first

The round started with coordinator report `47617603901` for checkpoint `04210ded9f211390a62eca5a030d947498e6bb6d`, failing early close during asynchronous environment creation. The inherited implementation retains the hidden parent window, creates the pending in-private controller, closes it without navigation and waits for `BrowserProcessExited`. During this round the coordinator supplied report `47618929314` for checkpoint `976724a740a106e6db8d9157dfaec4fc75826510`. All five browser subprocess tests pass in that report, including the original early-close case. This is real Windows evidence for the inherited fix.

The newer report exposed a fixture setup failure in `cleanup_unlinks_hard_link_without_overwriting_sibling_data`: Windows refused hard-link creation with sharing violation 32 while the test's two profile directory handles were held with delete access and no write/delete sharing. The fixture now stages the hard link before reacquiring both protected directory handles. Cleanup still executes with the original production ownership rules and must preserve the sibling contents. Production profile access, cleanup and deletion code are unchanged. This correction requires the next Windows run.

Transport failures from the same report are handled by the transport workstream; the shell's passing browser tests do not make the whole workflow green.

## Bounded shutdown and second cancellation stage

Independent transport review identified a remaining cold-start mismatch: startup permits thirty seconds, but an immediate close previously allowed only five seconds for environment creation, controller creation and browser exit combined. The shell now permits pending creation callbacks until the original thirty-second initialization deadline, followed by five seconds for the process-exit acknowledgment. A normal already-created browser retains the five-second exit budget. Both limits use monotonic elapsed time; neither timeout authorizes cleanup. The existing forty-five-second subprocess cap remains.

Three portable tests cover cold pending creation, separate exit allowance, never-completing initialization ordinary shutdown and refusing to restart the initialization deadline when shutdown begins after a startup timeout. An additional mandatory Windows subprocess test closes during controller creation and requires the same closed-without-navigation and private-profile cleanup markers. Failure to post the native close message now latches failure, closes an available controller and posts the thread quit signal instead of removing the initialization timer and leaving the process waiting indefinitely.

## Native prelock and Exit dialogs

`fp-shell` now exports a small `dialog` model and a Windows `native_dialog` adapter. The adapter builds real Win32 dialog templates and calls `DialogBoxIndirectParamW`; it does not host dialogs in webpage content or add a GUI framework/runtime. The public entry point requires an existing owner window on the calling thread in the same process. Windows supplies modal owner disabling/restoration and native keyboard/button accessibility.

Source mapping:

- C# `Core/Connect/QuitCopy.cs`, `Core/Connect/PoliteLock.cs`, `Shell/Connect/PreLockDialog.cs` and `Shell/Connect/QuitSheetDialog.cs` define the generic exam copy, choices, app list and default behavior.
- Existing Rust `connect::generic::Setup::quit_action()` supplies the complete practice/home/supervised and connected/registered/unregistered decision table. The dialog does not derive permission from a hostname or page text.
- Existing Rust `connect::exit::ExitDecision` and Mac `LockApp/ExitCalc.swift` supply Connect v2 before-answering, answered/refused, unreachable/offline and terminal decisions. Native terminal decisions produce no confirmation sheet. Refusals expose only Keep working. The Connect v2 text distinguishes left before answering from left while offline.

The first button is always Cancel for prelock or Keep working for Exit. It receives initial focus and is the default Enter action. Escape and the title-bar close choose that same safe action. Prelock with no apps offers Cancel and Lock and start; a nonempty list offers Cancel, Lock without closing and Close apps. The full bounded app-name list appears in a keyboard-accessible read-only scrolling control; invalid or excessive input refuses the entire sheet rather than silently omitting apps. The model has no process handles and performs no closing or hiding.

Generic practice waits three seconds; Connect before-answering uses the policy's ten-second wait. Remaining time is the ceiling of a monotonic duration, not the count of timer callbacks. A disabled Leave is checked again when its command arrives, so a programmatic click cannot bypass the delay. The timer never shifts focus and updates button text only when the displayed second changes. Teacher-required generic exams offer Enter exit code and never offer Leave. Home-graded unregistered copy keeps the recorded-leave warning. Offline Connect confirmation has no extra countdown. Every result is an intent; it is not a signed release, durable leave record, process-close consent or lock acknowledgment.

FFI callbacks contain panics and return a failed dialog result. Dialog context remains owned by the blocking modal invocation, uses interior cells and shared references across reentrant Windows calls, and is cleared from window user data on destruction. A chosen result cannot be replaced by a later queued command. Templates use aligned owned memory that remains alive for the modal call. No raw server response, app name or hostname is logged.

These components are not connected to the development home page or a production exam session. The eventual caller must bind the sheet to the current attempt/generation, revalidate server/lock state after the modal call, persist pending offline leave before releasing, and pass the original creation-bound process list into `ProcessConsent`. The generic one-minute leaving cover, automatic finish-detection countdown, exit-code entry, full native focus/IME/high-DPI and screen-reader acceptance remain separate unfinished work. No whole parity checkbox is completed here.

## Windows dialog tests

Four Windows test functions cover genuine dialogs on owned private non-input desktops. They never switch the input desktop or call `SendInput`. A real owner is disabled while each modal dialog runs and reenabled afterward. Test messages exercise default Enter, Escape, window close, explicit prelock/teacher choices, refusal-only sheets, disabled-Leave direct-command rejection, the real three-second countdown, default focus retention and tab exclusion while Leave is disabled. Each dialog has a test-only fifteen-second safety timer. A separate test refuses a missing public owner. Each live scripted dialog also rejects a duplicate initialization message before it can replace the trusted context pointer. These tests are included automatically in workspace tests and have cross-compilation evidence only until the next coordinator CI result.

Six portable model tests cover all nine generic setup combinations plus self-started practice, teacher exclusion, warning copy, Connect refusal/offline/terminal distinctions, exact countdown boundaries and bounded display input. Existing core tests continue to own cryptographic and release authorization.

## Reproducible development idle measurement

The new `--measure-idle` mode creates the same private offline document as the existing WebView2 smoke. It requires both the admitted navigation ID's successful completion with source `about:blank` and the exact ready message from `about:blank`. Only then does it print and flush `FAIRPLAY_IDLE_READY`, once. It keeps the browser alive for fifteen seconds measured monotonically, then closes normally and requires the existing browser-exit/profile-cleanup acknowledgment. Startup timeout, content/resource restrictions and WebView2 environment override refusal remain in force; early Quit is a failed measurement. A portable test covers both gates, the exact fifteen-second boundary, no restart on duplicate readiness and rejection of a backwards time sample.

The coordinator's PowerShell sampler can use the marker to capture process footprint. This measures a hidden offline development shell, not exam content, full lockdown, final asset inclusion or the C# baseline. It must not be reported as the final production memory result.

## Unlocked browser parking component

`parking::BrowserParking` ports the current C# `Core/Connect/SiteBrowserCoordinator.cs` and `Shell/Connect/SiteBrowserView.xaml.cs` Home behavior for an already-created view. Beginning Home immediately invalidates the active page generation. Only a host-requested nonredirected exact `about:blank` navigation is admitted, once, and its matching successful completion permits the parked state. Reuse before fifteen minutes creates a fresh page generation; at exactly fifteen minutes, after a backwards clock sample, on failed/pending blank navigation or after invalidation it requests discard. Discard is a decision to close and await browser exit; it is never permission to delete a running profile. The policy performs no cleanup itself.

The native adapter uses the real controller and WebView2 to Stop, mute, hide and navigate to `about:blank`. Reuse unmutes and shows the same controller. Failures are returned to the owner, which must close the browser and use its normal exit/cleanup gate. Three portable tests cover generation ownership, stale callbacks, navigation/redirect binding, exact expiry and failure paths.

The seventh browser subprocess case, `--parking-smoke`, exercises this adapter with offline documents. After the first normal smoke navigation and ready-message gates, it parks, verifies a matching completed blank navigation and the controller's hidden/muted state, reuses that same controller, verifies visible/unmuted state and requires a different ready token from a second successfully completed offline document. Only then does it print its success marker and enter normal browser-exit/profile cleanup. No website, exam URL, server or production browser mode is enabled. The timeout and override restrictions still apply.

This does not implement the full address/search UI, connected-site badge/cache, top sites, locking challenge routing, cross-profile reuse, expiry-triggered replacement or profile cleanup after an actual fifteen-minute wait. Those integrations and runtime acceptance remain open.

## Local validation and limits

`./tools/cargo.sh test -p fp-shell` passes eighteen macOS tests: six dialog-model tests, three parking-policy tests and nine lifecycle/navigation/measurement tests. `./tools/cargo.sh clippy -p fp-shell --all-targets --target x86_64-pc-windows-msvc -- -D warnings` passes after checking native dialog and browser tests. Formatting passes. About 6.4 GiB were free at the final focused validation start. No source siblings, user desktops, production browser profiles, deployment hosts, GitHub services or git metadata were modified.

Latest read of `ci/LAST-RUN.md` still reports failed run `47618929314`; the inherited five browser subprocess tests pass there, while the profile fixture correction, new dialog tests, additional cancellation stage, parking smoke and measurement mode await fresh Windows execution. Independent review and final workspace validation are recorded by the coordinator's round report.
