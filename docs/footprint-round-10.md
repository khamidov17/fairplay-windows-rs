# Round 10 footprint status

The exact-byte asset checkout fix preserves all 195 shipped assets and the manifest. Packaging continues to enforce each Setup/ZIP/full-update download strictly below 20,000,000 bytes and validates binary resources, native imports and embedded versions. Three asset checkout regressions and thirteen portable PE parser tests pass. No assets or package hash checks were removed to reduce size.

No Windows linking, installer/package generation, installed size or production host-process RAM measurement was performed on this Mac. The latest supplied release-candidate report stopped before packaging at the asset hash mismatch; the local repair needs new Windows CI artifacts. Existing workflow package-budget and development-memory steps remain enabled. Development/offline host measurements alone will not establish comparable C# versus Rust production memory.

Local development disk stayed above the 2 GiB floor. Observed start free space was 5.9 GiB; final checks report approximately 5.9 GiB free (space fluctuated while other workspace activity continued). Local target output was about 2.2 GiB, evidence about 374 MiB before final server reruns, and Cargo cache about 253 MiB. These are development workspace sizes, not product footprint measurements. One target directory and debug-free dev/test profiles were used; no SDK or toolchain was downloaded.

Next acceptance: coordinator Windows builds the configured production app and installer/feed; measure download and installed sizes including WebView2 prerequisite behavior, then collect equivalent C# and Rust idle production host RAM excluding their separate WebView2 processes and disclose the method.
