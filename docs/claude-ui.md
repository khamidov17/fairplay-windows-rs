# fp-session: exam-session logic for the shell (claude/ui)

`crates/fp-session` is the pure-Rust port of the logic the C# shell (`MainWindow`) drives during an exam,
with no UI and no Win32. Everything is sans-IO: a state machine takes an input (a bridge message, a
timer tick, an answer) and returns a list of effects the shell performs. Time is passed in
(`now_ms: i64` or monotonic seconds `f64`); the only injected closures are randomness and key providers.
`#![forbid(unsafe_code)]`, Rust 2024. Source of truth: `work/fairplay-windows` (branch `feat/connect-parity`).

## C# file to Rust module

| C# (src/FairPlay.Core unless noted) | Rust module |
|---|---|
| Bridge (InMessage, State, DispatchScript, StudentBridge) | `bridge` |
| AppSession (SetExam, BeginLock, AcceptsRelock, EndLock, ClearExam) | `exam_binding` (networking/beats are not ported) |
| MainWindow.OnWebMessage, HandleLock, HandlePreLock/PreUnlock, PromotePreLock, OnGuardEvent, RouteEvent, FlushEventQueue, SettleEventQueue, Send/FlushPendingSends (Shell) | `session` |
| PreLock | `prelock` |
| CanvasMode, CanvasExamState, CanvasFinish | `canvas`, `canvas_state`, `canvas_finish`, `site_rule` |
| HomeworkLogin, HomeworkPanel, HomeworkRemember | `homework` |
| DeviceTest (+ practice round trip) | `device_test` |
| BatteryScript | `battery` |
| BlockingScreen | `blocking` |
| LoadOutcome | `load` |
| ExamRelease, IdentityRenewal, ClaimRetry | `release` |
| NativeRenewSchedule, NativeReleasePoll, NativePollDiag, NativeBackoff | `poll` |
| OfflineExit, ExitCodeInput | `exit` |
| UrlNormalizer | `address` |
| WebSearch | `web_search` |
| TopSites, RecentSites | `top_sites` |
| SiteBrowserCoordinator, StartPageModel, LoadingBarModel, SiteStatusCache, challenge/scheme/response policy | `site_browser` |
| QuitSheet, QuitCopy, GentleLeave (+ leave marker) | `leave` |
| GenericExamFlow, GenericExamConfig | `generic_flow` |
| ExamTimeLabel | `generic_flow::elapsed_label`, `TIME_UP_TEXT` |

## Public API the shell calls: `session::Session`

```rust
let mut s = Session::new(server_url, app_version);
```

Inputs, each returning `Vec<Command>` to perform in order:

* `on_page_message(json, source_url, now_ms)`: one WebView2 web message. Applies, in this order: parse,
  university-entry filter, foreign-origin rejection (scheme, host and port must equal the exam server),
  homework-panel close, box close, then the action dispatch.
* `lock_result(ok)`, `pre_lock_result(ok)`, `pre_unlock_done()`, `unlocked()`: the shell reports what the
  lock hook did. The Session sends `locked`/`lockFailed`/`unlocked` and the state itself.
* `preview_result(ok, now_ms)`, `tick(now_ms)`, `end_device_test_now(reason)`, `start_device_preview(..)`.
* `on_guard_event(kind, detail, time_iso)`: a guard event. Tagged with the current exam and lock session
  at raising time and routed by `fp_core::events::route` (page, server, drop). Held events are capped at
  `EVENT_QUEUE_MAX` (300), oldest dropped first.
* `attach_external(&InMessage)`: attach the attempt for a website exam after the generic-exam gate.
* `send_to_page(value)`: any shell-originated message; buffered (max 64) until the page says `hello`, and
  never sent while a third-party page is shown.
* State setters: `set_web_ready`, `set_page_source`, `set_external_active`, `set_canvas_active`,
  `set_exit_flow_active`, `set_university_entry`, `set_university_practice`, `set_update_version`,
  `set_homework_remember`, `box_opened`, `box_closed`, `navigation_starting/content_loading/navigation_completed`.

`Command` (shell performs): `SendToPage(Value)` (run `bridge::dispatch_script`), `PostEvent{exam,kind,detail,time}`,
`CloseBox`, `AbortHomeworkLogin`, `Forward(InMessage)` (box, homework, remember handlers),
`Attest{nonce}`, `StartPreview{seconds}`, `EndPreview`, `RestoreUniversityPractice`, `ExecuteLock`,
`ExecutePreLock{origin}`, `ExecutePreUnlock`, `RequestUnlock{start_retry}`, `OpenExternal`, `Seal`,
`PromptEmergencyExit`, `RunDeviceCheck`, `Preflight`, `QuitApps`, `InstallUpdate`,
`UpdateTeacherAllowed{apps, exam_locked}`, `AllowedSitesChanged`, `WipeSite`, `WriteMarker`,
`WritePreLockMarker`, `RemovePreLockMarker`, `ClearPreLockState`, `RestartReporting`,
`RestartWatchdogForExam`, `StartWatchdog{pre_lock}`, `ResetOfflineExit`, `SetRestoreRunOnce`, `BeatNow`, `Log`.

Other state machines follow the same pattern and are driven by the shell next to `Session`:
`GenericExamFlow<S>` (quit sheet, auto-quit and time-up timers, signed hand-in, leave), `GentleLeave<S>`,
`SiteBrowserCoordinator<S>` (typed address, FairPlay links, Home park/reuse with the 15-minute wipe, status
cache), `CanvasExamState`, `OfflineExit`, `IdentityRenewal`, `ClaimRetry`, `NativePollPlan`, `HandInCheck`.
Each returns effects (`FlowEffect`, `LeaveEffect`, `SiteEffect`, ...) and takes timers back (`timer_elapsed`).

Security rules kept (each has a test): only the exam server's origin may drive the lock; the locked attempt is
frozen and a different attempt is refused (`lock`, `session`, signed hand-in); a lock message never clears the
bound session when already locked; the pre-exam lock can only be released by the page when no attempt is bound and
no website exam runs; a pre-lock never touches an exam lock; events of an earlier lock never reach a later one
and an event always goes up under its own attempt; the website exam page never receives internal messages;
tokens never appear in `Debug` output; the student token is memory-only; teacher app lists cannot replace an
existing list once the exam lock is on; address policy refuses credentials, local/odd schemes and confusable hosts.

## Tests

Mac (`cargo test -p fp-session`): 228 tests (31 unit, address 11, canvas 24, homework 11, leave_flow 26,
session 46, session_core 46, site_browser 33). `cargo clippy -p fp-session --all-targets -- -D warnings`
is clean for the host and for `--target x86_64-pc-windows-msvc`.

Windows CI ("Windows native validation", runs `cargo test --workspace`, which includes this crate):
see the run ids at the end of this file.

## What only a real PC can confirm

* `FileLeaveMarkerStore` and `FileTopSitesStore` write with write-then-rename; atomic replace over an existing
  file on NTFS, and behaviour with antivirus holding the file, is only proven by CI on a Windows runner, not by
  a real exam machine.
* Real timers (10 s wipe limit, 60 s cover, 15 min park, auto-quit and time-up) fire in the shell; here they are
  driven by explicit calls.
* WebView2 behaviour: the `Source` of a web message, frame origins, `NavigationStarting` ordering that feeds
  `PageReadiness`, and `ExecuteScript` after navigation.
* The lock hook, desktop switch, watchdog and marker files (the commands are executed by fp-windows/fp-shell).
* Offline-exit and release polling against the live server, and clock skew between PC and server.

## Overlaps with fp-core / fp-shell (reused, not duplicated)

* `fp_core::native_trust::NativeSession` replaces NativeExamSession; `ExamRelease::decide` takes its result.
* `fp_core::connect::generic` (Setup, ExamType, SelfStartGate, waits), `connect::urls` (challenge header and
  origin, FairPlayLink), `connect::allowed` (`normalized_entry` for `allowed_sites`), `events` (route, keep,
  PageReadiness, forwards-without-asking, i.e. EventQueuePolicy), `deadline` (ExamDeadlineFailsafe),
  `crypto::signing` (safe tokens, constant-time compare, offline exit code).
* Codex-team work not in this branch (uncommitted `managed_session`, `process_policy`, `checks`, outbox,
  parking): AppSession networking and beats, AppPolicy and DenyLists, CheckEvaluator, and the event outbox are
  therefore NOT ported here. The Session takes the check verdict from the shell and emits `PostEvent` for the
  outbox; `UpdateTeacherAllowed` carries the raw `allowed_apps` value for `AllowedApps::parse`.

Not ported: ExamNavigationAdapter and the generic SignInScope adapter (fp-core has the V2 SignInScope),
BoxPolicy/BoxSpec (the `box` object is kept raw in `InMessage::box_spec`), async `ResolveAsync`.

Known small deviations: lowercasing uses Rust `to_lowercase` (C# ToLowerInvariant); `short_address` shows the
ASCII (punycode) host; regexes are linear-time.

## Moved into fp-core (round 7)

- `NativeBackoff`, `NativeRenewSchedule` and `NativePollPlan` were duplicates of `fp_core::native_schedule`
  (`RenewSchedule`, `PollPlan`, `Pace`, `Outcome`, `RetryAfter`). They are deleted; `fp_session::poll` re-exports
  the fp-core types (`Duration` based, random passed per call). Added `PollPlan::state_path/is_state_path`.
  The C# vectors are ported against the fp-core API in `tests/session_core.rs`.
- `SiteRule` is `fp_core::site_rule::SiteRule` (shared with fp-modes); `fp_session::site_rule` re-exports it.

## Stays in fp-session

UrlNormalizer (`address`, its own punycode/IP handling: no overlapping fp-core code), WebSearch, TopSites /
RecentSites, SiteStatusCache, CanvasScope rules, BoxSpec parsing, `ExamBinding`, `GenericExamConfig`,
`IdentityRenewal`, the leave marker and `GentleLeave`: nothing in fp-core implements them, only the exam session
and the app use them, so moving them would only add a crate hop.

## CI record

* Run 47623008291 (first push, commit "Add fp-session ..."): the Windows type-check and clippy steps passed
  for fp-session. All 227 fp-session tests passed on windows-latest (31 unit, address 11, canvas 24, homework 11,
  leave_flow 26, session 45, session_core 46, site_browser 33). The workflow as a whole is red because of tests in
  other crates that this branch does not touch: `fp-shell profile::tests::cleanup_unlinks_hard_link_without_overwriting_sibling_data`
  (os error 32) and four `fp-windows transport::tests::*` (`transport.rs:484` unwrap on None). The same
  workflow is red on the claude/modes, claude/lockdown and claude/update branches for the same reason.
* Run 47623404918 (second push: token-redacting `Debug`, one more test, this doc): Check formatting, Windows
  type-check and clippy passed; all 228 fp-session tests passed on windows-latest. The workflow stays red only for
  the same fp-shell / fp-windows tests named above, which are outside this crate.
