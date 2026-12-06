# Round 12 App recovery and ticket review

Reviewed `fp-app` generic/Canvas/Connect callbacks, request generation fences and managed release against the read-only C# `MainWindow.Generic.cs`, `MainWindow.xaml.cs`, `AppSession.cs` and Mac `GenericExam.swift` sources. Preserved inherited round-11 Connect edits.

## Implemented

Actual browser or main-renderer crashes now reopen the current generic/Canvas start URL while logical and physical managed-lock ownership remains valid. A connected generic exam instead requests a fresh signed ticket after a locked beat. The consumed ticket URL is never reloaded. Leaving, released or finishing exams cannot reopen through this path. Crashes produce the existing server guard event; initialization failure remains a failure notice.

The App ignores Hung/GpuLost process reports before dispatch, matching C# `OnProcessFailed`'s explicit browser/main-renderer-exit filter. The shell workstream corrected the native WebView event mapping to preserve this distinction; its implementation and Windows-only tests are recorded in `round-12-shell.md`.

Each ticket opening increments a recovery generation. Responses for an earlier opening of the same attempt cannot navigate after a newer renderer recovery. The existing HTTP wrapper additionally rejects completions belonging to an earlier exam generation.

The first regression run revealed a real fresh-beat gap: `external_open_with_ticket` called the periodic five-second beat scheduler and proceeded straight to a ticket when the scheduler returned NotDue. C# explicitly awaits its unthrottled `BeatAsync`. `ManagedSession::begin_beat_now` now bypasses only the due-time check while retaining in-flight request exclusion, session binding, monotonically increasing signed timestamps and the next periodic deadline. The generic ticket path uses this immediate beat; an existing in-flight beat remains shared and its callback triggers the ticket request.

## Tests and review

Added App regressions:

- `connected_renderer_crash_reopens_with_a_fresh_ticket_after_a_locked_beat`
- `a_superseded_ticket_cannot_navigate_after_a_new_renderer_recovery`
- `plain_renderer_crash_reopens_start_but_a_leaving_exam_never_reopens`
- `crashed_canvas_reopens_quiz_start_but_transient_process_failures_do_not`

Added the core regression `immediate_beat_bypasses_only_schedule_and_preserves_inflight_and_signature_rules`, checking Busy, NotDue, exact fresh signature, unchanged periodic interval and NoSession refusal.

The focused App generic rerun passes **20 tests**, zero failures/ignored (`out/round-12-app-generic-focused.log`). The coordinator owns consolidated Cargo execution and records final results in the round-12 validation evidence. The first App run passed 268 tests and failed the fresh-beat assertion, prompting the production fix above; that failure was not weakened away. The subsequent superseded-ticket fixture failure was corrected by executing the first real beat callback before retaining its ticket job; the test no longer bypasses the beat-ready callback. Shell and independent review agents reviewed the crash/generation slice, and this workstream independently reviewed native process-kind mapping and deferred-navigation cancellation on parking. Real renderer crashes and institutional session recovery still need Windows runtime acceptance.

## Concrete remaining source gap

Generic abort after an authorized managed unlock is not yet wired to the existing gentle-leave state machine. C# `MainWindow.xaml.cs` calls `GenericAbortOnUnlock(wasExternal)` and `MainWindow.Generic.cs` invokes `flow.Abort()`, retaining the covered page for 60 seconds before wipe and return. Rust `server_unlock_exam` currently invokes `generic_external_released`, which immediately cleans up the generic view. A complete fix must preserve the unlocked cover, cancel pending tickets/heartbeats and dialogs, wait for wipe acknowledgement or timeout, return home exactly once, and prevent stale browser or hidden-server events from reopening controls or starting a competing exam during cleanup. It also needs coverage when unlock arrives during an already-running ordinary gentle leave. This slice was deferred when the coordinator supplied new Windows CI failures; no partial gentle-abort changes remain in this checkpoint.
