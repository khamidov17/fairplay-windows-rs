# Round 8 footprint status

No production Windows download or idle-process RAM measurement is available. The requested under-20-MB download and reduction against the approximately 192-MB installed / 79-MB download C# baseline remain unproven. Cross-target check output is not a deployable Windows binary, and Mac debug/test binaries cannot establish Windows production size or memory.

CI builds Windows release executables, packages the installer and development ZIP, checks its package budget, and records process measurements. A trusted configured release and comparable C#/Rust workload still need coordinator execution. Measure host and WebView2 children separately, with equal runtime/profile/cache conditions, then repeat during startup, idle, locked exam and after cleanup.

Local handoff usage: target approximately 997 MiB, crate cache 253 MiB, out 280 MiB, approximately 12 GiB free. These are development storage costs, not product footprint. No large SDK/toolchain was downloaded and no build started below the 2-GiB floor.
