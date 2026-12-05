# Round 3 native shell foundation

`fp-shell` builds `fairplay-shell-development.exe`, an actual Win32 window hosting Microsoft Edge WebView2 through `webview2-com 0.39.1` and `windows 0.62.2`. The MSVC binding statically links the crate's supplied `WebView2LoaderStatic.lib`; a separate loader DLL and the .NET/WPF runtime are not required. The shared Microsoft Edge WebView2 Evergreen runtime is still required. This is an offline development executable, not a proctoring application or a production installer.

The window has a native Quit button and a permanent development warning. It renders an embedded local HTML page that explicitly states exam protection is unavailable. It has no URL-entry path, no network API client, and no integration with the Connect/native-lock controllers. Passing an exam URL on the command line is an error. The shell cannot create an exam or acknowledge a lock.

## Implemented behavior and source references

- Win32 window/control creation, resize handling, COM STA initialization, an asynchronous environment/controller pipeline and message loop. No GUI framework or additional web UI engine is embedded.
- Each launch creates a new exclusively opened WebView2 user-data directory and an InPrivate controller. This follows the isolation intent of C# `src/FairPlay.Shell/PrivateProfile.cs`. The temporary path is uniquely created; application data and legacy profiles are not read or migrated.
- Settings follow C# `Connect/SiteBrowserView.xaml.cs`: developer tools, context menus, host objects, browser accelerator keys, status bar, zoom controls, password saving and autofill are disabled before navigation. Script dialogs and external drop are also disabled. Scripts and web messages are disabled in the interactive development page and enabled only for the fixed embedded smoke document.
- Translation and overscroll-history arguments match C# `FairPlay.Core/WebViewArguments.cs`. The shell also requests disabled browser background networking. Every `WEBVIEW2_*` process-environment override is refused before the runtime probe/window creation. Registry/enterprise-policy overrides and WebView2's own background traffic are not claimed to be comprehensively controlled.
- Navigation is restricted to the initial `NavigateToString` document at `about:blank`. Frame navigation, popups, downloads, permission grants and external URI launch are refused. All intercepted resource requests receive an empty 403 response. An embedded CSP prevents external resources/forms/base-URI changes. These are offline foundation restrictions, not the future exam/SSO navigation policy.
- All required interface/settings/event registrations must succeed before the page is navigated. Missing runtime produces an explicit installation message and exit code 3. Other initialization failures, process failures and a 30-second startup/smoke timeout produce failure status. No older-runtime fallback silently removes required policies.

## Lifetime and error-path review

The host and all COM objects remain on one STA thread. Callback closures hold weak host references. The host owns the controller and environment; callbacks cannot keep it alive in a reference cycle. The window callback uses thread-local weak ownership rather than a raw pointer to Rust state. Cell fields carry small lifecycle flags; cloned COM handles are taken out of RefCell borrows before COM operations that may reenter. Closing marks the host stopped before destroying its controller/window. An environment callback arriving after closure cannot create a controller; a late controller callback explicitly closes the returned controller.

A temporary window guard destroys the parent and any created child controls if partial window construction fails. The transferred host tracks `WM_DESTROY` and never destroys an already destroyed/reused handle. Controller Close is idempotent through take-before-close ownership. Window/control destruction follows controller closure. COM uninitialization follows host/COM destruction.

After the main window closes, a bounded five-second message drain gives outstanding initialization callbacks an opportunity to finish while stopped host state remains alive. Each pump batch is bounded. Expiry reports failure; weak callback references remain safe if the runtime never calls back. The `--close-during-init` test exercises this actual stop-and-drain path. This does not prove every shutdown/renderer-crash race or cancellation point.

The temporary profile is removed with up to two seconds of bounded retries after dropping COM ownership. Failure is reported, and a leftover directory may remain if a runtime process still holds files. BrowserProcessExited-based cleanup, persistent stale-profile sweeping, reparse-resistant production profile roots, process-crash/power-loss cleanup and actual C# profile migration remain open. No browser process is force-killed. The profile contains only the fixed offline development document; no exam, identity or sign-in data is accepted.

## Windows tests and CI contract

Five Windows-only subprocess integration tests are in `crates/fp-shell/tests/windows_smoke.rs`. Each subprocess has an outer 45-second deadline and is killed/reaped on a hang.

| Test | Runtime behavior checked |
|---|---|
| Native window Quit | Creates the real HWND and Quit child, sends the native button command, processes closure and exits successfully; does not require WebView2. |
| Private WebView2 smoke | Creates the real environment/InPrivate controller, loads the fixed document, requires successful navigation and an exact ready message from `about:blank`, then closes. |
| Close during initialization | Starts asynchronous creation, immediately closes the HWND, drains pending callbacks and exits without reviving the view. |
| Environment override refusal | Injects remote-debugging arguments into the subprocess environment and verifies startup refusal before creating a window, without echoing the arguments. |
| URL/option refusal | Passes a loopback exam URL as an argument and verifies an error; no navigation is attempted. |

Set `FAIRPLAY_REQUIRE_WEBVIEW2=1` in Windows CI. Missing WebView2 then fails both browser-dependent tests. Without that environment variable, local Windows diagnostics explicitly report runtime absence and skip only those browser-dependent tests; other failures are never skipped. Tests remove inherited `WEBVIEW2_*` variables only in their subprocess environment to keep the normal path reproducible, and test rejection separately. The executable itself always refuses these overrides.

Commands authored for CI:

```powershell
$env:FAIRPLAY_REQUIRE_WEBVIEW2 = '1'
cargo test --locked -p fp-shell --target x86_64-pc-windows-msvc
cargo build --locked --release -p fp-shell --target x86_64-pc-windows-msvc
```

Observed on macOS: Windows all-target type-check and Windows all-target clippy with warnings denied passed. The five runtime tests were compiled, not executed on this host. The earlier successful CI report predates this crate and does not validate this shell. The next coordinator Windows run must execute these tests before any shell runtime acceptance claim. No physical lockdown is activated by the test executable.

## Remaining shell work

The complete C#/Mac union remains open: start-page/address/sign-in flows, real top-frame provenance and Connect discovery, persistent identity/pending migration, trusted network transport, actual desktop/keyboard/process enforcement, native recovery/watchdog ordering, all managed/OJ/Canvas/Box/homework modes, dialogs, references, asset/download handling, update UI and installer. None of those are represented by a stub or a simulated lock in this executable; they are absent, and the entire executable is marked as development-only. No Windows size/RAM figures or full-application acceptance results have been measured here.
