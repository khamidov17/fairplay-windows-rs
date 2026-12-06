# Round 6 footprint and measurement

No production Windows download size or comparable idle RAM result is available yet. The user's baseline is approximately 192 MB installed and 79 MB downloaded for the .NET/WPF application; those numbers were not remeasured in this round. The target remains a complete production download strictly below 20,000,000 bytes (decimal 20 MB) and substantially lower idle host-process memory with equivalent behavior.

The Rust shell uses native Win32 controls and the shared Evergreen WebView2 runtime, with the WebView2 loader linked statically. It has no bundled .NET/WPF runtime. Release settings are size optimization, LTO, one codegen unit and stripped symbols. These implementation choices are not measurements and do not prove the target has been met. WebView2 child processes and runtime prerequisites still matter when comparing total installation and memory.

## Windows artifact evidence

`tools/package-development.ps1` packages five executables: the protocol harness, Connect driver, managed driver, offline development shell and development watchdog. It verifies x64 PE identity, records each executable's byte length, recursively includes fixtures/docs and verifies ZIP contents against SHA-256 hashes. The artifact explicitly says it is not a production exam application or installer. Development tools and test fixtures are not a proposed production distribution.

`tools/measure-development.ps1` starts the release shell with `--measure-idle`. The shell emits its marker only after matching offline navigation completion and a matching ready message, then remains alive for fifteen seconds and performs normal browser-exit/profile cleanup. The script samples after three seconds of warmup at half-second intervals, requires at least ten samples and records private/working-set bytes with medians, plus raw handle/thread counts. It requires exit success and the cleanup marker; bounded failure cleanup targets only its own child. Diagnostic logs and JSON are uploaded even when the measurement fails.

This measurement excludes exam pages, real exam protection, helper work and WebView2 child memory. It provides a reproducible development-host baseline, not a production comparison. The script was reviewed on macOS; PowerShell/Windows runtime execution awaits the coordinator's CI. No numeric Windows result is invented from cross-compilation or macOS binary sizes.

## Local disk discipline

Dev/test profiles set `debug = 0` and `incremental = false`. All workers share one `target` directory and the supplied compiler; no SDK, browser runtime or new toolchain was downloaded. Initial free space was about 9.0 GiB and the final validation check was about 4.8 GiB, with fluctuations from other host activity. The current build output is roughly 1.2 GiB, the crate cache 243 MiB and local fixture/output data 242 MiB. No large build began below the required 2 GiB floor. These are local build-space observations, not product sizes.

Before production acceptance, build the final installer/update package on Windows, record compressed and installed bytes including prerequisite policy, measure equivalent C#/Rust idle states on the same machine, separate host/helpers/WebView2 totals, and document hardware/runtime versions and repeated samples. Full feature parity must precede the final comparison.
