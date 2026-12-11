# Packaging the Windows app (Rust)

`build.ps1` builds the release exes and produces everything the exam server serves under `/app/windows/`.
Run it on Windows (the CI image has Rust, .NET, Python 3 and PowerShell):

    pwsh packaging/build.ps1 -Version 0.9.0

The default shell is now `fairplay`, with the watchdog included. `-Target x86_64-pc-windows-msvc` selects the explicit target folder. `-SkipBuild -BuildProfile release` reuses binaries already built by CI; output must remain under the repository's `out/` folder.

The Windows validation workflow currently uses `-SkipVelopack` to exercise the native Setup and portable ZIP without claiming the legacy migration/feed gate is complete. It installs and uninstalls the packaged binaries on the disposable runner, verifies hashes, registrations and preserved data, and uploads the installer plus size/evidence reports. Those artifacts contain no production credentials; release startup refuses missing embedded configuration. They are validation artifacts, not an exam-ready release. Velopack packaging and C# updater acceptance remain a separate open gate.

The workflow also runs `test-update-path.ps1 -BuildProfile release -SkipBinaryBuild` against loopback probe feeds and preserves process-handoff, health, rollback, hash-rejection and exam-marker results. Probe feeds are generated fixtures, not `vpk pack` migration evidence. The script refuses execution outside disposable GitHub Windows runners and refuses pre-existing installation/state data. See `docs/round-8-updater.md` for the tested boundaries.

Output in `out/packaging`:

| File | Purpose |
|---|---|
| `FairPlay-Windows-Setup.exe` | Per-user installer (no admin). Carries the app and the WebView2 bootstrapper. Also installed as `Uninstall.exe`. |
| `FairPlay-Windows.zip` | Portable copy; deterministic zip. |
| `velopack/releases.win.json`, `velopack/FairPlay.Exam-<v>-full.nupkg` | Velopack-format feed made by `vpk pack`. Read by the old C# app (migration) and by the Rust updater. |
| `SHA256SUMS.txt` | `<sha256>  <name>` for every served file. |
| `package-report.json` | Sizes, MiB, SHA-256, `within_budget` (each Setup, portable ZIP and full update package must be strictly below 20,000,000 bytes, decimal 20 MB). `fp-pack` exits 3 at or above that exclusive maximum. |
| `native-app-imports.json`, `native-package-imports.json` | Read-only PE import audit of staged binaries, final Setup, portable ZIP and full update package. Normal/delay imports and CLR headers must not require .NET/WPF, WebView2Loader.dll or the Visual C++ redistributable. |
| `server-env.json` | The `FAIRPLAY_*_WINDOWS` values for the server. |

## Serving it

The server serves `FAIRPLAY_APP_FILES_DIR/windows/<name>` at `/app/windows/<name>` (Range and HEAD supported;
names match `^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$`). Copy into `<dir>/windows/`:

    FairPlay-Windows-Setup.exe
    FairPlay-Windows.zip
    FairPlay.Exam-<v>-full.nupkg
    releases.win.json
    SHA256SUMS.txt      (also at <dir>/SHA256SUMS.txt)
    VERSION             (at <dir>/VERSION)

Upload order: the nupkg first, `releases.win.json` last, so a client never sees a feed that points at a missing package.

Set the environment values from `server-env.json`:

    FAIRPLAY_LATEST_APP_VERSION_WINDOWS
    FAIRPLAY_APP_UPDATE_URL_WINDOWS            /app/windows/
    FAIRPLAY_APP_UPDATE_SETUP_URL_WINDOWS      /app/windows/FairPlay-Windows-Setup.exe
    FAIRPLAY_APP_UPDATE_SHA256_WINDOWS         Setup hash
    FAIRPLAY_APP_UPDATE_PACKAGES_WINDOWS       {"FairPlay.Exam-<v>-full.nupkg": "<sha256>"}

The updater accepts a package only when its SHA-256 comes from the feed or from `package_sha256` (both must agree
when both exist); with neither, the package is refused.

## Migration of an existing C# (Velopack) install

1. The old app asks `/api/app/update`, downloads the new `FairPlay.Exam-<v>-full.nupkg` (it contains the Rust app,
   `FairPlay.Shell.exe` as main exe) and Velopack's `Update.exe` swaps it in. The new exe then runs
   `--veloapp-updated <v>`, which registers the protocol and shortcuts and writes `migrated-to-rust.json`.
2. Alternatively run the new Setup over the old install: `current\` is replaced, `Update.exe` and `packages\` are
   removed, the uninstall entry is taken over, and a data inventory proves nothing under `%LocalAppData%\FairPlay`
   (lock file, markers, logs) or `HKCU\Software\FairPlay\NativeLock` was touched.

Code signing is not set up yet; SmartScreen will warn until the exes are signed.

Configured builds now compile the watchdog first, derive its actual SHA-256, then compile the shell with that pin (including `FAIRPLAY_BUILD_JSON` inputs). The temporary build environment is restored and the helper hash is rechecked. `-SkipBuild` refuses configured packaging because it cannot repair a stale embedded pin; it remains suitable for the unconfigured CI validation package. The configured two-pass PowerShell path still needs Windows execution with coordinator-provided build configuration; no configuration values are printed or added to the repository.

The migration test (`test-migration.ps1`, job `migration` of `release-candidate.yml`) runs on a clean GitHub Windows runner and needs no local fixture. It downloads the public C# 0.9.4 Setup, verifies its published SHA-256, installs it as students have it, and rebuilds the Rust package twice (0.10.0, 0.10.1) plus a failing probe release (0.10.2). A loopback HTTPS server (`test/migration-server.py`) plays `/api/app/update` and the Velopack feed. A release C# build pins its production server inside `FairPlay.Shell.dll`, so the test rewrites that embedded JSON resource in place (same length) to point at the loopback server and a self-signed pin; nothing else of the C# app is changed. Scenarios:

- R1: the real C# updater (forced by `min_version`, Velopack feed route) installs the Rust package.
- R2: the Rust `Setup --silent` is started while the C# app still runs, as the C# setup route does.
- R3: `Update.exe apply` with the Rust package.
- S: Rust to Rust through the real app (bad advertised hash refused, 0.10.0 to 0.10.1, a failing 0.10.2 rolled back, uninstall keeps data).

After each migration it asserts the Rust app runs, no C# file or process remains, seeded settings, recent sites and offline answers are byte-identical and every file of the C# data folder is still present, shortcuts, protocol handler and the uninstall entry point to the Rust app. Evidence (server request logs, inventories, app logs, screenshots on failure) is uploaded as `fairplay-rust-migration-evidence`. The device id is only sent in exam requests, so its carry-over is covered by unit tests, not by this job.

The x64 MSVC target statically links the CRT. The import auditor reads PE bytes without loading or executing them; malformed/unmapped import tables fail closed. Windows-provided `ucrtbase.dll`, `msvcp_win.dll` and API-set DLLs remain allowed because supported Windows versions provide them. The WebView2 loader is linked statically; the separately checked Evergreen WebView2 runtime remains an explicit application prerequisite. This import audit does not prove the absence of arbitrary runtime `LoadLibrary` calls, and actual clean-Windows startup remains required. Python is build/test tooling only and is not shipped.

Known runtime-library basenames are also rejected when bundled, even if their own imports look native. This catches an accidentally included `coreclr.dll` that would only be loaded dynamically. The separately downloaded, Microsoft-signed Evergreen bootstrapper is intentionally outside this x64 FairPlay binary audit: Microsoft may distribute it as x86, and its certificate/hash prerequisite checks still apply. The final Setup executable is audited without treating its appended bootstrapper payload as part of the Setup import table. Any helper executable inserted into the portable/full-update archives by Velopack must pass the same deliberate x64 native dependency gate; there is no helper exemption. Both Windows workflows retain the import JSON evidence even when a subsequent packaging check fails.
