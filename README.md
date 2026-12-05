# FairPlay native Windows rewrite

This repository is an unfinished Rust port of the C# Windows FairPlay application plus Mac 0.9.0 Connect v2 behavior. It is not ready to administer exams.

Implemented components include portable protocol, native-context trust and Connect lifecycle logic; Windows CNG and DPAPI/registry storage adapters; and two development harnesses. The Win32/WebView2 shell, OS lockdown, integrated recovery, runtime updater and installer are not implemented yet. Read [PROGRESS.md](PROGRESS.md) before continuing work.

## Local validation on the supplied macOS host

The supplied `$CARGO_HOME/bin` toolchain contains the Windows standard library. The default shell PATH also contains a different Homebrew compiler. The wrapper selects the supplied compiler, rustdoc and tools, and uses this repository's ignored `.cargo-cache` because the original package cache is read-only in this sandbox.

```sh
./tools/cargo.sh test --locked --workspace
./tools/cargo.sh check --locked --workspace --all-targets --target x86_64-pc-windows-msvc
./tools/cargo.sh clippy --locked --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings
./tools/cargo.sh fmt --all -- --check
```

On a standard writable Rust setup, use `cargo` directly. Dev/test builds omit debug symbols and incremental output to conserve disk. Windows adapter tests are compiled on macOS but execute only on Windows. They use temporary software-provider keys, files and HKCU test keys and clean up their own artifacts. TPM hardware fallback, ACL/DPAPI and crash recovery still need real Windows validation.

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

The Windows workflow builds, tests and packages a **development harness ZIP** with SHA-256 checksums. It does not publish releases or create an exam installer. Installer/Velopack compatibility, full download size, actual idle host RAM and Windows end-to-end behavior remain required acceptance gates. Public test keys in fixtures are never production configuration.
