# fp-app: the runtime brain (team/app)

`crates/fp-app` is the app without a window. The shell creates one `Host` at startup, reports everything that
happens (navigation, page messages, dialog answers, timer ticks, network changes) and performs the
`UiCommand`s it gets back. All security decisions, every network call, the lock and the exam lifecycles live
here. The shell has no policy of its own.

Status of this document: the API section is the contract (written first so the shell can code against it). The
rest is filled in as the implementation lands; see "What is done" at the end.

## Round 8 verified status

This document's lifecycle descriptions are architecture contracts, not evidence that every path is complete. The normal shell now creates the real `Host`; app flows have portable fake-port tests, and Windows Host/WebView2, recovery, installer and updater tests are wired into CI. Current execution evidence and remaining blockers are in `PROGRESS.md` and `docs/round-8-{app,shell,review,updater}.md`.

The watchdog restores protected policy/accessibility plus shell/machine state after owner death and can relaunch the pinned parent image with a generation-bound restart latch. Separate-desktop supervision is connected to production entry. Both await current Windows runtime acceptance. Source recovery differs by mode: native OJ resumes durable locks, managed mode reports its interrupted attempt, and Connect/generic replay pending leave and clean retained state; the source apps do not persist a live Connect attempt for automatic relock. Source-backed component tests do not establish full application, Windows hardware or SSO acceptance. The validation installer has no production embedded configuration.

## 1. How the shell uses it

```rust
let host = fp_app::Host::start(fp_app::win::platform(surface /* Arc<dyn LockSurface> */)?, sink)?;
// sink: Arc<dyn Fn(Vec<UiCommand>) + Send + Sync>  (post to the UI thread inside it, never block)
```

* `Host` owns the `App` behind one mutex, a worker pool for network/OS jobs and a ticker thread (`Event::Tick`
  every 250 ms). The mutex is never held while waiting for the network, so the UI thread can always call the
  synchronous questions below.
* `host.send(Event)`: non-blocking, any thread. Events are handled in the order they arrive.
* The synchronous questions (WebView2 callbacks that need an answer before returning) are methods of `Host`
  and are answered immediately from the app's current state:

| WebView2 callback | `Host` method | Answer |
|---|---|---|
| `NavigationStarting` | `navigation_starting(&NavInfo)` | `NavDecision` (`Allow`, `Block{notice}`, `OpenInNewTab`) |
| `FrameNavigationStarting` | `frame_navigation_starting(view, url, source)` | `bool` (false: cancel) |
| `WebResourceRequested` | `resource_requested(view, url, ResourceKind)` | `bool` (false: answer 403) |
| `NewWindowRequested` | `new_window_requested(view, url, user_initiated)` | `NewWindowDecision` |
| `DownloadStarting` | `download_starting(view, url, suggested_name, total_bytes)` | `DownloadDecision` |
| `PermissionRequested` | `permission_requested(view, origin, kind)` | `bool` |
| `LaunchingExternalUriScheme` | `external_scheme(view, url)` | `bool` |
| `ServerCertificateErrorDetected` | `server_certificate_error(view, host, &[chain_sha256])` | `bool` (true: continue) |

* `host.take_startup()` returns the `UiCommand`s of the startup sequence (also delivered through the sink).
* `host.shutdown(kind)` on `WM_ENDSESSION`/process exit: releases threads only. It never unlocks the PC
  (see section 4).

### Commands and events

`api::Event` (shell to app) and `api::UiCommand` (app to shell) are documented in `crates/fp-app/src/api.rs`.
Ordering guarantees:

1. Commands of one `send` call arrive at the sink in order, and two calls never interleave.
2. `OpenView` always precedes the first `Navigate`/`RunScript` for that view; the shell may start navigating
   only after it answered `ViewReady`. The app waits for `ViewReady` itself and queues the navigation.
3. `ShowDialog{id}` is answered by exactly one `DialogResult{id}`, unless `CloseDialog{id}` arrives first.
4. `Quit{code}` is the last command; after it the shell exits the process with that code. Exit code 76 means
   "apply the staged update" (the shell calls `fp_update::apply::begin_apply` as for the C# host exit code).
5. While the PC is locked the app never sends `OpenSystemUrl`.

Views (`ViewKind`): `ServerPage`, `OjNative`, `Site`, `ConnectExam`, `Canvas`, `External`, `Box`, `Homework`.
`ProfileKind::Private` means a new profile folder that `CloseView{wipe:true}` deletes.

Dialogs are data (`DialogSpec`: title, body, buttons, optional input, optional check boxes, optional
countdown). The shell draws them natively and returns the pressed button id, the text and the ticked ids.

## 2. Lifecycles (what the app does, in order)

All of them are ports of the C# flows and use the real `fp-core`, `fp-session`, `fp-modes`, `fp-lockdown`
code; the network goes through `ports::ApiTransport` (the Windows adapter is `fp_windows::transport::ApiClient`,
HTTPS and pinned; plain HTTP exists only for loopback in development builds).

* Startup (`startup.rs`): release configuration (embedded at build time, `config.rs`), device identity,
  `fp_update::apply::startup_check`, `Lockdown::recover_on_start`, pending offline-leave replay, helper
  (watchdog) launch and readiness, then the start page.
* DKU OJ native exam, managed exam (v1 server pages), Connect v2 device exam, generic external exam, Canvas, Box,
  homework: sections 5 to 9 of this file, filled in as each lands.

## 3. Ports (what the platform supplies)

`ports.rs` lists the traits (`ApiTransport`, `Clock`, `LockHost`, `HelperHost`, `Store`s, `Updater`). The Windows
implementations are in `win.rs` (`cfg(windows)`); tests use the fakes in `fake.rs`.

## 4. Lock ownership

* Lockdown effects begin only after the trusted helper (watchdog) reported ready. No ready helper, no lock:
  the exam gets "FairPlay could not lock this PC. Your PC is not locked." and nothing was changed.
* An authorized release (`ReleaseAuthority`: a signed hand-in permit, a verified native exit code or release
  receipt, a recorded Connect leave, the invigilator's verified exit) is the only path that calls
  `LockHost::unlock`. Component cleanup (`Host::shutdown`, dropping the `App`, a panic) never unlocks: the real
  adapter holds `fp_lockdown::Lockdown` in `ManuallyDrop`, because `Lockdown::drop` would unlock.
* A crash while locked leaves the machine locked: the watchdog restores policy/journal state and relaunches the
  shell, which on start finds the lock evidence and re-enters the lock (native OJ: until a valid exit code or
  signed receipt; as in C#).

## 5. Tests

`cargo test -p fp-app` on any OS: full-flow tests with a fake transport (scripted HTTP answers signed with
the real `fp-core` signing code) and a fake Win32 layer. Windows CI additionally runs the adapter tests in
`tests/win_*.rs`.

## What is done

(updated at each push)
