# Round 5 source refresh

`source-snapshot-round-5.tsv` hashes 923 paths from the read-only C# and Mac/server trees. The initial round-4 manifest had 918. Nine known paths changed relative to that initial snapshot, all already identified by the round-4 final drift report; five source paths were previously unlisted: the C# loading-bar model and four server helper scripts. Unlisted does not mean newly created upstream. This manifest retains every existing source entry and adds scoped application/test/document/tool sources, excluding generated app bundles, build trees, Python caches and generated server static distributions.

The nine changed paths cover current C# unlocked browser parking/Home/load-bar/airspace behavior, tests/manual checks and a server Connect security test. The existing next-run obligation to wipe parked browsers before locks/preview and after 15 idle minutes remains open. Transport pinning and keyboard policy sources used in this round are re-read from the current sibling. Production server app sources are unchanged relative to the initial round-4 snapshot at this check.

Start CI evidence is still coordinator run `47553618071` at round-3 checkpoint `d2f877cb`: required WebView2 smoke failure after four passing subprocess tests. No round-4 runtime result has arrived. The existing one-shot HTML data-navigation correction is reviewed and retained; this does not establish Windows execution success.

The source siblings were read only. No source build, package installation, GitHub action/API, push or remote production server request was performed. Local fixture runs, if performed, copy server sources into this repository and are reported separately.

During work the coordinator committed round 4 as `04210ded9f211390a62eca5a030d947498e6bb6d` and updated `ci/LAST-RUN.md` to run `47617603901`. The original browser-load smoke passes and all 48 Windows adapter tests pass. The early-close subprocess fails on its five-second shutdown acknowledgment, so shell work returned to that CI defect before new feature expansion. This newer result supersedes the start observation for the round-4 code only.
