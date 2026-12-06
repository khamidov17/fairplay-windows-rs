# Round 5 shell review and cleanup fault coverage

The round began with the coordinator's `ci/LAST-RUN.md` still reporting round-3 checkpoint `d2f877cb`, run `47553618071`. During this round it was refreshed to round-4 checkpoint `04210ded9f211390a62eca5a030d947498e6bb6d`, run `47617603901`. That new run confirms the original real-browser load/ready-message smoke passes and all four prior profile tests pass. Its remaining shell failure is early close during environment creation: shutdown never receives its acknowledgment within five seconds, then correctly refuses profile cleanup. All 48 `fp-windows` adapter tests in that report pass. The CI step still fails; packaging is not established.

## Startup review

The existing round-4 fix addresses a concrete admission defect: `NavigateToString` may begin with an HTML data navigation before exposing its final `about:blank` source. The host now arms a one-shot initial-navigation gate immediately before the host navigation call, rejects redirects and later navigations, and binds completion to the admitted navigation ID. Both a successful matching completion and an exact ready message from `about:blank` remain required for smoke success. The fix is retained without weakening any acceptance condition.

Review covered environment/controller callbacks, COM and HWND lifetimes, callback ownership, navigation/message source checks, browser settings, resource/download/frame/new-window denial, initialization timeout, early close, browser-process exit observation, cleanup budgets and error propagation. The initial navigation correction and exclusive-profile compatibility now have the coordinator's round-4 Windows evidence. The new early-close correction below requires the next Windows run; macOS cross-checking cannot establish it.

## Early-close shutdown correction

The old close path destroyed the parent HWND immediately. When the asynchronous environment then completed, the stopped branch refused to create a controller, kept the environment alive, and waited for its browser process to exit without ever requesting controller closure. The new Windows result exposed this no-controller shutdown path. A one-time empty process-list snapshot is no longer used as permission to delete the profile.

`WM_CLOSE` now hides the native window, closes any existing controller and posts the message-loop quit signal while retaining the HWND through bounded shutdown pumping. A late environment callback completes creation of an in-private controller against that retained hidden parent. The stopped completion branch closes it immediately; it never configures browser content, navigates, accepts page messages or acknowledges an exam lock. The environment remains alive to receive `BrowserProcessExited`. Only settled environment/controller callbacks and an observed browser exit permit profile cleanup. The parent is destroyed when its host is dropped after this sequence. There are no force kills and the five-second shutdown deadline is unchanged.

Controller-close and late initialization errors now latch the nonzero process result even if stop was already requested, and the final result is collected again after shutdown callbacks. Timeout diagnostics identify environment completion, controller completion or browser-process exit without printing content or profile paths.

`BrowserLifecycle` centralizes the actual host's callback/exit gate. Three native tests cover early environment close through controller completion and exit, exit-before-callback ordering, and failed creation without observed exit remaining uncertain. The existing mandatory Windows early-close subprocess test additionally requires the “pending controller closed without navigation” marker as well as successful profile cleanup, so it must exercise the corrected path. These checks complement the real Windows test rather than substituting for it.

The lifecycle follows Microsoft's [process-related event guidance](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/process-related-events) and [process model](https://learn.microsoft.com/microsoft-edge/webview2/concepts/process-model): close controllers and observe process exit before deleting browser data. The new CI result must confirm the correction on the runtime.

## Added Windows fault tests

Two tests were added to `fp-shell`'s Windows profile module:

- An open browser-data file without delete sharing makes cleanup fail. The profile remains present and cannot be renamed while the owner retains its directory handle. Its data remains intact; closing the conflicting handle permits cleanup to succeed, followed by an idempotent retry.
- A profile file hard-linked to an owned sibling's data is unlinked without changing or deleting the sibling's contents. This checks that cleanup deletes directory entries rather than overwriting linked data.

These complement existing sibling preservation, no-write/no-delete sharing, browser-exit gating, cleanup-budget retry and junction-target preservation cases. Tests use fresh profiles under the same development profile root and do not touch production profiles or exam state. They are Windows-only and require execution in the coordinator's next CI checkpoint.

## Independent recovery review

The existing portable and Windows policy-journal modules were also inspected. Snapshot-before-effect persistence and equal readback, exact raw registry restoration, owner/process-creation/generation matching, per-effect reauthorization, process-watch liveness, byte-lock transaction lifetime, registry size/type race handling and partial retry semantics remain consistent with their documented boundary. No additional concrete defect was found. The existing limitations remain binding: production integration must use one canonical journal and application lease, verify live release authority, exclude the old application during migration and provide reviewed emergency recovery before activating lockdown.

## Validation boundary

The earlier focused native shell run executed its two portable navigation tests. The final shell now also contains three portable lifecycle tests; their final run is recorded by the coordinator. Windows-only profile tests and five subprocess tests are cross-checked, not executed, on this Mac. The coordinator records exact focused and workspace commands/results in the round-5 validation report. No Windows success, full shell parity, installer readiness or end-to-end exam acceptance is claimed.
