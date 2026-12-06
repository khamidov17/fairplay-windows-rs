# fp-lockdown: Windows exam lockdown (port of `src/FairPlay.Guard`)

Crate: `crates/fp-lockdown`. Branch: `claude/lockdown`. The low-level keyboard hook is NOT here: the
crate drives `fp_windows::keyboard` through the `KeyboardPort` trait (see "Open glue").

## What is ported

| C# (FairPlay.Guard) | Rust module | Notes |
|---|---|---|
| Lockdown.cs, Guards.cs (orchestration) | `lockdown.rs` | One `Lockdown` API. Ordered lock, exact unlock. |
| ProcessGuard.cs | `process_guard.rs` | Polite: ask once, never kill, "kept open by the student". DKU unchanged. Grace 3 s polite, 2 s overlay, 10 s relaunch. |
| PoliteLock.cs | `polite.rs` | Thread-safe wrapper over `fp_core::process_consent`. |
| WindowHider.cs | `hider.rs` | Journal (`hidden-windows.json`) written BEFORE hiding; restore checks pid and class. |
| ShellGuard.cs | `shell_guard.rs` | 120 ms loop, taskbar flag file, overlay Esc (400 ms), refit, virtual-desktop follow, sweep every 8 turns or `sweep_soon`. |
| ForegroundGuard (Guards.cs) | `foreground.rs` | 300 ms tick, report throttled to 5 s, reclaim failure triggers `sweep_soon`. |
| ClipboardGuard (Guards.cs) | `clipboard.rs` | Sequence-number polling, wipe on change only, retry limited to 5 s, `allow_copy_paste` leaves it alone. |
| ScreenRects.cs, ScreenGeometry.cs | `geometry.rs`, `win/screen.rs` | All ScreenGeometry tests ported. |
| ExamDesktop.cs | `exam_desktop.rs`, `win/exam_desktop.rs` | Separate desktop, supervise loop, crash restoration, RAII switch-back. |
| SessionMonitor.cs | `session.rs`, `win/session.rs` | lock, logoff, session switch, remote session. |
| MachinePolicy.cs | `machine_policy.rs`, `win/settings.rs` | HKLM `HideFastUserSwitching`, elevated only, journal first. |
| PolicyJournal.cs | `restore.rs`, `win/registry_policy.rs` | Registry journal reuses `fp_windows::recovery`. Only the corrupt-journal fallback is new. |
| AccessibilityKeys.cs | `settings.rs`, `win/settings.rs` | SPI get/set of Sticky/Filter/Toggle, session only. |
| AccessibilityLauncher.cs | `accessibility.rs`, `win/accessibility.rs` | |
| InputLanguage.cs | `input_language.rs`, `win/input_language.rs` | |
| Windows adapters | `win/{desktop_host,clipboard,capture,mouse,keyboard}.rs` | Behind the traits in `ports.rs`. |

Additions beyond C#: session end (`WM_ENDSESSION`) maps to `win_session_ending` and WTS remote-connect to
`remote_session`. Say so to the server team before relying on them.

## Public API (what the shell calls)

```rust
let ports = fp_lockdown::win::ports::windows_ports(External { surface, procs, rules, probe, checks },
                                                    WindowsSetup { state_dir, policy_journal, lease, log });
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

The registry adapter needs the process-lifetime `ApplicationLease` as `&'static` (the lease itself is
thread-bound in fp-windows; only its immutable identity is read).

## Open glue (Codex modules not yet committed on main when this was written)

`External.procs`, `rules`, `probe` and `checks` must be implemented over:
`fp_windows::process_observation` (ProcessHost: processes, start ticks, ask-to-close, terminate),
`fp_core::process_policy` (ProcessRules: `decide`, `is_denied`, `friendly_name`),
`fp_windows::system_checks` (SystemProbe) and `fp_core::checks::evaluate` (CheckEngine, mirror of
`CheckFacts` / `CheckOutcome` in `ports.rs`). The `KeyboardPort` adapter in `win/keyboard.rs` wraps
`fp_windows::keyboard`; if its API changes only that file changes. The self-sent Escape of the shell guard is
counted by the hook as injected; `Lockdown` subtracts `self_keys`.

## Tests

- Mac: `cargo test -p fp-lockdown`: 134 portable tests pass. `cargo clippy -p fp-lockdown --all-targets -- -D warnings` clean.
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

## Should move into fp-core later

- Process grace constants and `grace_start` / `past_overlay_grace` (`process_guard.rs`).
- The `PoliteLock` wrapper and its texts (`polite.rs`).
- `PxRect` and the cover geometry (`geometry.rs`).
- The lockdown journals (`hidden-windows.json`, `taskbar-hidden.flag`, accessibility and machine journals, C#-compatible JSON).
- The `CheckFacts` / `CheckOutcome` mirrors in `ports.rs` (replace by the fp-core types).
- `session::interpret` texts and `REMOTE_SESSION_EVENT`.
- fp-windows: make `ApplicationLease` (or just its identity) `Send + Sync`, so the registry adapter does not need `&'static`.
