# fp-lockdown: Windows exam lockdown (port of `src/FairPlay.Guard`)

Crate: `crates/fp-lockdown`. Branch: `claude/lockdown`. The low-level keyboard hook is NOT here: the
crate drives `fp_windows::keyboard` through the `KeyboardPort` trait (see "Open glue").

## What is ported

| C# (FairPlay.Guard) | Rust module | Notes |
|---|---|---|
| Lockdown.cs, Guards.cs (orchestration) | `lockdown.rs` | One `Lockdown` API. Ordered lock, exact unlock. |
| ProcessGuard.cs | `process_guard.rs` | Polite: ask once, never kill, "kept open by the student". DKU unchanged. Grace 3 s polite, 2 s overlay, 10 s relaunch. |
| PoliteLock.cs | `fp_core::polite` (re-exported as `fp_lockdown::polite`) | Thread-safe wrapper over `fp_core::process_consent`. |
| WindowHider.cs | `hider.rs` | Journal (`hidden-windows.json`) written BEFORE hiding; restore checks pid and class. |
| ShellGuard.cs | `shell_guard.rs` | 120 ms loop, taskbar flag file, overlay Esc (400 ms), refit, virtual-desktop follow, sweep every 8 turns or `sweep_soon`. |
| ForegroundGuard (Guards.cs) | `foreground.rs` | 300 ms tick on its own thread; the decision (leave, reclaim, report throttled to 5 s, reclaim failure) is `fp_core::foreground`; reclaim failure triggers `sweep_soon`. |
| ClipboardGuard (Guards.cs) | `clipboard.rs` | Drives `fp_core::clipboard::ClipboardGuard` (sequence-number polling, atomic wipe, wipe on change only, retry, failure report limited to 5 s); `allow_copy_paste` leaves it alone. |
| ScreenRects.cs, ScreenGeometry.cs | `fp_core::screen` (geometry), `win/screen.rs` (cross-thread Win32 reads) | All ScreenGeometry tests ported, now in `fp-core/tests/screen.rs`. |
| ExamDesktop.cs | `exam_desktop.rs`, `win/exam_desktop.rs` | Separate desktop, supervise loop, crash restoration, RAII switch-back. |
| SessionMonitor.cs | `fp_core::wts_session` (re-exported as `fp_lockdown::session`), `win/session.rs` | lock, logoff, session switch, remote session. |
| MachinePolicy.cs | `machine_policy.rs`, `win/settings.rs` | HKLM `HideFastUserSwitching`, elevated only, journal first. |
| PolicyJournal.cs | `restore.rs`, `win/registry_policy.rs` | Registry journal reuses `fp_windows::recovery`. Only the corrupt-journal fallback is new. |
| AccessibilityKeys.cs | `settings.rs` over `fp_core::accessibility` + `fp_windows::accessibility` | Owner-bound DPAPI journal, SPI get/set of Sticky/Filter/Toggle, session only. A C# `accessibility-keys.json` leftover is restored once and deleted. |
| AccessibilityLauncher.cs | `accessibility.rs`, `win/accessibility.rs` | |
| InputLanguage.cs | `input_language.rs`, `win/input_language.rs` | |
| Windows adapters | `win/{desktop_host,clipboard,capture,mouse,keyboard}.rs` | Behind the traits in `ports.rs`. |

Additions beyond C#: session end (`WM_ENDSESSION`) maps to `win_session_ending` and WTS remote-connect to
`remote_session`. Say so to the server team before relying on them.

## Public API (what the shell calls)

```rust
let ports = fp_lockdown::win::ports::windows_ports(External { surface, procs, rules, probe },
                                                    WindowsSetup { state_dir, policy_journal, lease: lease.identity(), log })?;
let lockdown = Lockdown::new(ports, LockdownConfig { state_dir, allow_vm_for_dev, require_separate_desktop, extra_keep },
                             Callbacks { on_event, on_emergency_exit, on_reload, log });
```

- `recover_on_start() -> Recovery`: call at every launch before anything locks. Puts the screen back
  when no desktop host runs, then restores taskbar, hidden windows, accessibility hotkeys, machine policy and
  registry policies. Raises `win_policy_restored` when something was restored. Never touches a running lock.
- `lock(LockOptions) -> Result<(), LockError>`: keyboard hook first (refused gives `tap_unavailable` and
  `Err(KeyboardHookRefused)` with nothing changed). Then `ExamDesktopLink::set_locked`, mouse hook, `lock_started`,
  registry policy, accessibility hotkeys, machine policy, lock facts, ProcessGuard, foreground guard + surface
  enter + capture exclude, shell guard, clipboard wipe, keyboard pump, check loop. A running preview is replaced.
- `unlock()`: reverse order, every step independent and panic-guarded. Restore order is taskbar, hidden
  windows, accessibility hotkeys, machine policy, registry. A step that fails stays journaled and
  `status().restore_pending` is set.
- `status() -> LockStatus`, `check_summary()` for signed beats (`pending=1,blk=1` until the first cycle ends).
- Events: `Callbacks.on_event(type, detail)`; type names are constants in `events.rs`.
- `polite()`: call `set_policy(ClosePolicy::Polite)` and `record(choice, listed)` BEFORE `lock`. Reset by `unlock`.
- `apps_in_the_way()` (the pre-lock question) and `quit_apps(duration)` (the page's quitApps; polite never forces).
- `teacher_allowed()`: fixed while locked, cleared on unlock.
- `vpn_front()`: the VPN window exception for the foreground guard and the hider.
- `restart_reporting()`: pre-exam lock becomes exam lock without unlocking.
- `request_check()`, `close_blocked_now()` (the "Close these apps now" button, DKU only), `clear_clipboard()`,
  `set_reload_allowed()`.
- `start_preview()` / `stop_preview()` / `restore_taskbar_after_crash()`: device-test preview, screen and
  keyboard only.
- `restorer()`: the same restore sequence for the watchdog and `--restore-only`.

Callback contract: cheap, non-blocking, thread-safe. `LockSurface` methods are called from any thread; post to
the UI thread inside them. Do not call back into `Lockdown` from a surface method (`unlock` holds the control
lock while calling them). `on_emergency_exit` may call `unlock()` directly: the pump thread never waits for itself.

Exam child process (separate desktop): call `win::exam_desktop::mark_as_child`, `set_locked` (done by the lock),
`signal_ready`, and `switch_back_to_default` on exit. The host side is `run_host(&HostConfig)`.

`WindowsSetup.lease` is `ApplicationLease::identity()` (`fp_windows::runtime::LeaseIdentity`: owner process identity
plus the canonical directory, plain data, `Send + Sync + Clone`). The lease itself stays on the thread that acquired it.
`state_dir` must be the lease's directory (the hotkey journal refuses any other folder). The policy journal and the
hotkey journal share one generation counter, the one the watchdog is told about.

## Open glue

`External.procs`, `rules` and `probe` must be implemented over `fp_windows::process_observation` (ProcessHost:
processes, start ticks, ask-to-close, terminate), `fp_core::process_policy` (ProcessRules: `decide`, `is_denied`,
`friendly_name`) and `fp_windows::system_checks` (SystemProbe). The check cycle's decision is `fp_core::checks::evaluate`,
called directly (the old `CheckEngine` port and its `CheckFacts` / `CheckOutcome` mirrors are gone). The `KeyboardPort`
adapter in `win/keyboard.rs` wraps `fp_windows::keyboard`; if its API changes only that file changes. The self-sent
Escape of the shell guard is counted by the hook as injected; `Lockdown` subtracts `self_keys`.

## One implementation per area (round-6 overlap)

| Area | Kept | Deleted from fp-lockdown | Why |
|---|---|---|---|
| Accessibility hotkeys | `fp_core::accessibility` + `fp_windows::accessibility` | `HotkeyFlags`, `HotkeyBackend`, the plain `accessibility-keys.json` journal, `win::settings::WindowsHotkeys` | Owner-bound (pid, creation time, generation), DPAPI-protected, compare-and-store with read-back, per-feature pending bits, dead-owner recovery for the watchdog. The lockdown version journaled plain JSON that any process could rewrite. Parity kept: only the hotkey bit is touched, the true original survives re-locks, nothing outlives the sign-in session. Added on the kept side: `recover_stale` (a lease holder proves the earlier run is gone) and `restore_legacy` (restores and deletes a C# `accessibility-keys.json`). |
| Clipboard wipe | `fp_core::clipboard::ClipboardGuard` + `fp_windows::clipboard::WindowsClipboard` | the counter/retry/rate-limit state machine, `win::clipboard` Win32 calls | Atomic `clear_and_sequence` (a copy right after the wipe is a new change, the lockdown version re-read the counter after closing), open retries, owner checks. Fixed on the kept side: the first failure is reported even when the clock is near 0. Added: `ClipboardWiper` (the three calls the guard needs) and `WindowsClipboard::unowned()` for a thread with no window. |
| Foreground decision | `fp_core::foreground::ForegroundPolicy` + `reclaim_failed` | the report throttle and reclaim-failed logic in `foreground.rs` | One decision core. The guard thread, `VpnFront` and the `DesktopHost` calls stay in fp-lockdown. |
| Foreground / capture Win32 | **both stay** | none | `fp_windows::window_protection` is bound to the window's own thread (it checks `GetWindowThreadProcessId`), and the lock's guards run on their own threads, so it cannot drive them. `win::capture` is two `SetWindowDisplayAffinity` calls. The shell should use `window_protection` on the UI thread for the window itself; the lockdown threads only act on the handle they are given. |
| Screen geometry | `fp_core::screen::Rect` and functions | `geometry.rs` (`PxRect`, all functions; `placement_line`, `clean_log_line`, `format_scale` moved to `fp_core::screen`) | Checked arithmetic (no wrap into false coverage), `Result` errors. Tests moved to `fp-core/tests/screen.rs`. `win/screen.rs` stays: it reads and places any window from any thread, `fp_windows::screen::measure` only measures windows of the calling thread. |
| Polite lock | `fp_core::polite` | `polite.rs` (moved, tests moved with it) | |
| Session mapping | `fp_core::wts_session` | `session.rs` (moved, tests moved) | `REMOTE_SESSION_EVENT` and the texts live there. |
| Check decision | `fp_core::checks` | `CheckFacts`, `CheckOutcome`, `CheckReport`, `CheckEngine` port | Lockdown tests now run the real `evaluate`. |
| Grace constants | `fp_core::checks` (`POLITE_CLOSE_GRACE_MS`, `OVERLAY_GRACE_MS`, `RELAUNCH_WINDOW_MS`, `grace_start`, `past_overlay_grace`) | `process_guard.rs` copies (re-exported) | |
| Application lease | `fp_windows::runtime::LeaseIdentity` | the `&'static ApplicationLease` + `unsafe impl Send/Sync` wrapper | `WindowsAccessibility` and `WindowsPolicyJournal` no longer borrow the lease and are `Send + Sync`. |

Not moved, on purpose: the hidden-windows journal, `taskbar-hidden.flag` and the machine-policy journal. Nothing else in
fp-core or fp-windows duplicates them (fp-lockdown is their only user), so moving them removes no code; the accessibility
journal, which did have a duplicate, is the one above.

## Tests

- Mac: `cargo test -p fp-lockdown` (portable tests; the number changed when the duplicated modules moved to fp-core). `cargo clippy -p fp-lockdown --all-targets -- -D warnings` clean.
- Windows target on Mac: `cargo check` / `cargo clippy --target x86_64-pc-windows-msvc --all-targets -- -D warnings` clean.
- Windows (CI, windows-latest): `fp_lockdown` unit tests 165 passed, 0 failed (134 portable + 31 Windows adapter tests). The same run failed in OTHER crates that this branch does not touch: `fp-shell` `profile::tests::cleanup_unlinks_hard_link_without_overwriting_sibling_data` and four `fp-windows` `transport::tests::*` (TLS / proxy). They fail identically on main (run 47618929314, plus `transport::tests::completed_requests_release_busy_gate_before_sequential_call_returns` there); they belong to the Codex team.
- Per module (portable): process_guard 24, lockdown 23, hider 12, geometry 12, exam_desktop 9, machine_policy 9,
  polite 8, shell_guard 8, foreground 7, settings 5, accessibility 4, clipboard 4, input_language 4, restore 3,
  session 2.
- CI run 47622985489 (claude/lockdown, final code; first run 47622567871 identical result): fmt, type-check and clippy for the whole workspace passed; test step red only because of the five foreign tests above.

The workflow runs `cargo test --workspace`, so it covers this crate. Not edited.

## Only a real PC can confirm

Hiding and restoring real windows across UIPI and elevated windows; the Windows taskbar on Win10 and Win11;
Task View, Alt+Tab and Start overlays closing with Esc; virtual-desktop following; the separate exam desktop
switch and crash switch-back; WTS session notifications; touchpad gestures; the HKLM machine policy under
elevation; Sticky/Filter/Toggle Keys round trip; multi-monitor and mixed-DPI cover geometry; keyboard hook
health and reinstall; a real remote-control tool injecting input.

## Moved into fp-core / fp-windows

Done in round 7, see "One implementation per area": grace constants, `PoliteLock`, `PxRect` and the cover geometry,
the `CheckFacts` / `CheckOutcome` mirrors, `session::interpret` and `REMOTE_SESSION_EVENT`, the accessibility journal,
and the `Send + Sync` lease identity. The hidden-windows, taskbar and machine-policy journals stay here (no duplicate).
