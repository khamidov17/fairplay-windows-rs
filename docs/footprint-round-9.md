# Round 9 footprint and package status

The requested **download under 20 MB and substantially lower host-process RAM remain unmeasured on Windows**. The C# baseline of approximately 79 MB download and 192 MB installed is user-supplied; this round did not remeasure it. Cross-target type-check output and Mac test executables cannot establish the product's Windows size or RAM.

The budget is now strictly **less than 20,000,000 bytes**, rather than 20 MiB. `fp-pack` and `packaging/size-report.ps1` reject a Setup executable, portable ZIP or full update nupkg at or above that value. Rust regressions cover exact equality and secondary downloads; the Windows PowerShell fixture covers the same boundaries with real files. A report saying a package is under budget is required from the actual Windows build.

| Locally measured input | Bytes | Scope |
| --- | ---: | --- |
| Complete bundled app assets, including manifest | 17,226,360 | 195 files; all source manifest entries are present |
| Sum of level-9 raw DEFLATE streams for those files | 7,989,122 | Compression estimate only; excludes ZIP headers, binaries, installer, bootstrapper and other payload |
| Windows icon | 23,153 | Seven source icon frames; embedded into the Windows shell |

`out/round-9-assets-footprint.json` records these inputs. No assets or required diagrams/runtimes were omitted to meet the target. Packaging verifies the full manifest before and after staging, as well as its hash embedded in the shell.

The dist profile uses size optimization, fat LTO, one codegen unit and stripped output. Panic unwinding remains enabled because native callback and restoration paths depend on catching faults. The x64 MSVC target now statically links its C runtime; WebView2's loader is already statically linked. The package import audit detects known VC redistributable, CLR/WPF and external WebView2 loader imports without running the executable. This does not replace clean-Windows installation testing. The Evergreen WebView2 runtime remains an external prerequisite, with the signed Microsoft bootstrapper included by the installer.

CI records installer/ZIP/update-feed sizes and separate development-host memory evidence. That offline development-host measurement is not a configured App or C# comparison. For acceptance, measure both products under the same Windows/WebView2 version, account/profile/cache and workload: startup, idle start page, active locked exam and post-cleanup. Report host working set and private bytes separately from WebView2 children; summed working sets double-count shared pages. Include installer bytes, installed bytes and any prerequisite downloads, and preserve raw samples.

All Mac builds used the shared small dev profile and stayed above the 2-GiB free-space floor. Final development storage and free-space measurements are recorded in `out/round-9-disk-final.json`; they are build costs rather than product footprint. No large SDK or toolchain was downloaded.
