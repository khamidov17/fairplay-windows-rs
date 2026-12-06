# fp-update handoff (updater, installer, packaging)

Crate: `crates/fp-update`; packaging: `packaging/` (see `packaging/README.md`).

## Ported (C# -> Rust)

| C# | Rust |
|---|---|
| FairPlay.Core/UpdateFeed.cs | `feed.rs` (releases.win.json, nupkg selection, hash rules) |
| FairPlay.Core/UpdatePolicy.cs | `decision.rs` (decide, exam_entry, schedule), plus fp-core `update.rs` gates |
| FairPlay.Shell/Updater.cs | `check.rs`, `download.rs`, `extract.rs`, `stage.rs`, `apply.rs`, `helper.rs`, `cache.rs` |
| Velopack hooks / Update.exe behaviour | `hooks.rs`, `migration.rs` |
| Velopack install/uninstall | `install.rs`, `registry_plan.rs`, `payload.rs`, `webview2.rs`, `setup_args.rs`, `win/*` |
| Release scripts | `pack.rs`, `bin/fp-pack.rs`, `bin/fp-setup.rs`, `packaging/build.ps1` |

## Tests

- Mac: `cargo test -p fp-update` -> 135 passed (portable modules). `cargo check` and `cargo clippy -D warnings`
  for `x86_64-pc-windows-msvc` are clean.
- Windows CI: NOT confirmed. The push to the private repo failed ("Invalid username or token"), so there is no run
  id. Windows-only tests (`win/{known,registry,secure_dir,shortcuts,process,transport,setup}.rs`) are type-checked
  and linted but have never been executed. They use an isolated registry prefix and temp folders only.

## Only a real PC can confirm

- Windows tests above; real .lnk, HKCU writes, DACL on `staging\`, schannel pinned download against the real server.
- `vpk pack` output being accepted by the old C# Velopack updater (migration path 1) end to end.
- WebView2 bootstrapper install on a machine without the runtime; SmartScreen/AV behaviour (unsigned).
- The helper swap while the app exits (`--apply-update --wait-pid`) and health rollback in real timing.

## Shell integration (public API)

- Early in `main`: `win::run_helper_if_requested(args)` and `win::run_velopack_hook_if_requested(args)`.
- Startup: `apply::startup_check` (Proceed / ProceedFirstStart / RollbackNow / UpdaterBusy); after the first screen is
  healthy call `apply::confirm_healthy`; `apply::first_start_failures` for diagnostics.
- Checking: `check::check_for_update` with a `PinnedApi` (win::transport); download and stage with
  `stage::download_and_stage` (uses `PinnedSource`, `StopHandle` to cancel).
- Applying: `apply::begin_apply` / `apply::begin_rollback`, only when `ExamActivity` (use `MarkerActivity`) says no
  exam lock; on the exam desktop host exit with code 76 (`APPLY_ON_HOST_EXIT_CODE`).
- Exam entry: `decision::exam_entry` returns MustUpdate below `min_version`.
- The app folder must be copyable as top-level files (the helper copies `current\` top level into `updater\`).
- The main exe must be named `FairPlay.Shell.exe`, watchdog `FairPlay.Watchdog.exe`.

## Should move into fp-core later

- The streaming pinned download transport (`win::transport::PinnedSource`): fp-windows' transport caps bodies at 1 MiB.
- The lock-marker probe (`MarkerActivity`, `locked.marker` / `prelock.marker` assumed from the C# app); should use
  the Rust lock state from rs-lockdown.
- Schedule jitter/wiring (`decision.rs`) and the update-state cache format.
