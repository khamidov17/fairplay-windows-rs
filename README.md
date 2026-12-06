# FairPlay native Windows rewrite

This repository is an unfinished Rust port of the C# Windows FairPlay application plus Mac 0.9.0 Connect v2 behavior. It is not ready to administer exams.

Implemented components include portable protocol, native-context trust, Connect lifecycle, configuration/pin policy, deadline, generic leave and process-consent logic; Windows CNG, DPAPI/registry, clock/process, ownership, pinned Schannel transport, system proxy/PAC discovery, keyboard hook and policy-journal adapters; two development harnesses; and a Win32/WebView2 offline development shell. Production browser/exam integration, authenticated proxy tunnels, complete OS lockdown, integrated recovery, runtime updater and installer remain unfinished. Read [PROGRESS.md](PROGRESS.md) before continuing work.

## Local validation on the supplied macOS host

The supplied `$CARGO_HOME/bin` toolchain contains the Windows standard library. The default shell PATH also contains a different Homebrew compiler. The wrapper selects the supplied compiler, rustdoc and tools, and uses this repository's ignored `.cargo-cache` because the original package cache is read-only in this sandbox.

```sh
./tools/cargo.sh test --locked --workspace
./tools/cargo.sh check --locked --workspace --all-targets --target x86_64-pc-windows-msvc
./tools/cargo.sh clippy --locked --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings
./tools/cargo.sh fmt --all -- --check
```

On a standard writable Rust setup, use `cargo` directly. Dev/test builds omit debug symbols and incremental output to conserve disk. Windows adapter and shell tests are compiled on macOS but execute only on Windows. The coordinator's round-4 CI confirms the WebView2 load smoke and all 48 Windows adapter tests pass, but early-close shutdown fails. Round 5 corrects its controller lifetime and adds transport, proxy and keyboard tests; those changes await the next Windows run. They use temporary software-provider keys, files and HKCU test keys and clean up their own artifacts. TPM hardware fallback, ACL/DPAPI and crash recovery still need real Windows validation.

[Local real-server tests](docs/server-e2e.md) exercise protocol and the stateful Rust coordinator over HTTP and certificate-verified HTTPS. The driver uses simulated lockdown and in-memory pending persistence; it is not a desktop end-to-end test.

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

The Windows workflow builds and tests all crates, requires the WebView2 runtime for its browser smoke tests, and packages a **development shell and harness ZIP** with x64 PE and SHA-256 verification. It does not publish releases or create an exam installer. Installer/Velopack compatibility, full download size, actual idle host RAM and Windows end-to-end behavior remain required acceptance gates. Public test keys in fixtures are never production configuration.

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

- [Round 5 validation](docs/validation-round-5.md) and [review](docs/review-round-5.md)
- [Native API transport](docs/transport-round-5.md) and [system proxy resolution](docs/proxy-round-5.md)
- [Keyboard hook component](docs/keyboard-round-5.md)
- [Early-close correction](docs/shell-round-5.md)
