# FairPlay native Windows rewrite

This repository is an unfinished Rust port of the C# Windows FairPlay application plus Mac 0.9.0 Connect v2 behavior. It is not ready to administer exams.

Implemented components include the signed protocol and Connect coordinator; managed exam and event-outbox logic; Windows CNG/DPAPI identity and storage; pinned Schannel transport; native checks, input, clipboard, process, window and recovery adapters; a verified watchdog launcher; bounded update-package validation; three development harnesses; and an offline Win32/WebView2 shell. Round 6 adds a separate bounded native device preview. Production exam/browser integration, separate-desktop supervision, complete recovery, installer and updater application remain unfinished. Read [PROGRESS.md](PROGRESS.md) before continuing work.

## Local validation on the supplied macOS host

The supplied `$CARGO_HOME/bin` toolchain contains the Windows standard library. The default shell PATH also contains a different Homebrew compiler. The wrapper selects the supplied compiler, rustdoc and tools, and uses this repository's ignored `.cargo-cache` because the original package cache is read-only in this sandbox.

```sh
./tools/cargo.sh test --locked --workspace
./tools/cargo.sh check --locked --workspace --all-targets --target x86_64-pc-windows-msvc
./tools/cargo.sh clippy --locked --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings
./tools/cargo.sh fmt --all -- --check
```

On a standard writable Rust setup, use `cargo` directly. Dev/test builds omit debug symbols and incremental output to conserve disk. Windows adapter and shell tests are compiled on macOS but execute only on Windows. Latest coordinator CI (`976724a`, run 47618929314) reports all five previous browser subprocess tests passing, with one profile fixture and five Schannel tests failing. Round 6 corrects those fixtures/socket behavior and adds further native tests; a new Windows run must confirm them. Hardware, physical input, TPM, cross-account and power-loss acceptance remain required.

[Connect server tests](docs/server-e2e.md) and [managed server tests](docs/managed-e2e-round-6.md) exercise real copied-server APIs over HTTP and certificate-verified HTTPS. Each suite passed 76 assertions per transport in round 6. The drivers explicitly simulate lockdown and persistence; these are not full desktop end-to-end tests.

## Evidence

- [Windows parity inventory](docs/parity-windows.md) maps every C# project file and the required tests.
- [Connect parity inventory](docs/parity-connect.md) separates portable behavior from unimplemented native integration.
- [Protocol parity inventory](docs/parity-protocol.md) records exact vectors and remaining lifecycle obligations.
- [Architecture](docs/architecture.md) defines the intended runtime and trust boundaries.
- [Round 1 review](docs/review-round-1.md) records reviewed paths, corrections and limits.
- [Development harness](docs/harness.md) documents its bounded JSON protocol and diagnostics.
- [Validation record](docs/validation-round-1.md) lists observed results and checks still required.
- [Round 2 validation](docs/validation-round-2.md) records expanded tests and actual local-server flows.
- [Round 2 review](docs/review-round-2.md) records the trust, lifecycle and protected-store review.
- [Connect coordinator and driver](docs/connect-session.md) document request lifetimes and pending replay.
- [Native store](docs/native-store.md) and [pending store](docs/pending-store.md) document Windows persistence boundaries.
- [Source refresh](docs/source-refresh-round-2.md) maps the incoming C# Connect implementation.
- [Source inventory](docs/source-inventory.tsv) records hashes of the read-only baseline.

The Windows workflow builds and tests all crates, requires the WebView2 runtime for its browser smoke tests, and packages a **development shell and harness ZIP** with x64 PE and SHA-256 verification. It does not publish releases or create an exam installer. Installer/Velopack compatibility, full download size, production idle host RAM and Windows end-to-end behavior remain required acceptance gates. The workflow separately records development-shell-only idle memory and cleanup evidence; it does not establish production RAM savings. Public test keys in fixtures are never production configuration.

## Development shell on Windows

Run `fairplay-shell-development.exe` for a native window with a visible Quit button and an offline WebView2 page. It does not connect to an exam server or activate protection. Microsoft Edge WebView2 Evergreen Runtime must already be installed; the static loader is linked into the executable.

`fairplay-shell-development.exe --smoke` performs a bounded browser initialization/navigation/message/teardown check. `--window-smoke` checks native window/Quit handling without a browser runtime. Windows CI sets `FAIRPLAY_REQUIRE_WEBVIEW2=1` so a missing browser runtime fails its tests.

- [Round 3 validation](docs/validation-round-3.md) and [review](docs/review-round-3.md)
- [Shell foundation](docs/shell-round-3.md)
- [Configuration and pins](docs/config-round-3.md)
- [Windows runtime foundations](docs/windows-runtime-round-3.md)
- [Deadline and process consent](docs/deadline-round-3.md)
- [Current source refresh](docs/source-refresh-round-3.md)

- [Round 4 validation](docs/validation-round-4.md) and [review](docs/review-round-4.md)
- [Shell correction and profiles](docs/shell-round-4.md)
- [Windows certificate verification](docs/tls-round-4.md)
- [Policy journal and registry recovery](docs/recovery-round-4.md)
- [Generic leave policy](docs/generic-leave-round-4.md)

- Interrupted round-5 validation is included in the round-6 checkpoint below.
- [Native API transport](docs/transport-round-5.md) and [system proxy resolution](docs/proxy-round-5.md)
- [Keyboard hook component](docs/keyboard-round-5.md)
- [Early-close correction](docs/shell-round-5.md)

## Round 6 components and acceptance limits

- [Validation](docs/validation-round-6.md) and [focused review](docs/review-round-6.md)
- [Managed sessions](docs/managed-session-round-6.md), [real server scenarios](docs/managed-e2e-round-6.md), [outbox](docs/outbox-round-6.md)
- [Shell dialogs/parking](docs/shell-round-6.md), [foreground/capture](docs/foreground-round-6.md), [screen geometry](docs/screen-round-6.md), [device preview](docs/device-preview-round-6.md)
- [Checks](docs/checks-round-6.md), [process policy](docs/process-policy-round-6.md), [native process effects](docs/process-effects-round-6.md)
- [Watchdog recovery](docs/watchdog-round-6.md), [trusted helper launch](docs/helper-launch-round-6.md), [accessibility restoration](docs/accessibility-round-6.md)
- [Device identity](docs/device-identity-round-6.md), [transport/network](docs/transport-round-6.md), [Cisco trust](docs/vpn-trust-round-6.md)
- [Mouse hook](docs/mouse-round-6.md), [clipboard](docs/clipboard-round-6.md), [update package validation](docs/updater-staging-round-6.md)
- [Footprint and measurement limits](docs/footprint-round-6.md), [source refresh](docs/source-refresh-round-6.md)

`--parking-smoke` tests offline browser park/reuse. `--measure-idle` waits for verified offline-page readiness, holds the shell for 15 seconds and performs normal cleanup; CI samples its host process. These commands do not connect to an exam server. Public test keys and package fixtures are never production configuration.

The development executable also offers `--device-preview=<10..90>` for a bounded native screen/input/capture preview with a visible Leave button and Ctrl+Alt+E. `--preview-smoke` and `--preview-early-leave` exercise readiness/timeout and startup cancellation. This path does not load WebView2 or start an exam. It requires actual native hook probes, foreground ownership, verified physical coverage and capture affinity, and fails if those checks or cleanup are unconfirmed. New Windows runtime acceptance is pending CI; see [device preview](docs/device-preview-round-6.md).
