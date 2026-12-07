# Round 25 validation

Inherited round-24 edits were preserved and externally checkpointed as `b8d8db1`. Four runtime slots covered shell lifecycle, updater/companion scopes, independent review, and coordinator integration/source/server testing. No Git mutations, remote-service requests, prohibited-directory reads or source-sibling writes were performed by this team. The supplied Cargo wrapper uses one shared target directory and dev profiles; free disk remained above 2 GiB.

## Windows evidence

Startup supplied report still covers round-23 `e8c0f2c`, checked December 7 at 15:37:24 CST: release candidate `47771712573` succeeds, native `47771712487` fails. Current inherited repairs and this round need execution on Windows. Profile cleanup/Deleted ordering, hidden-screen Engine20 and installed-App health remain unproven. Existing Windows workflow still builds/tests all crates and exercises native shell and installer/health tests; no test weakening or CI bypass was added.

## Implemented slices

Clear-only cleanup now needs initiating COM request acceptance as well as first callback success, successful controller Close and original deadline. Its native fixture covers synchronous/asynchronous callback/request combinations and duplicate callbacks. Timeout diagnostics retain bounded authority state. Native environment creation no longer holds a profile borrow across COM. Hidden-screen log evidence must follow a fresh protected fixture boundary, with stale-evidence regressions. These improve correctness/observability without claiming the cause of old Engine20 or deletion failures.

Packaging maps the dev profile to Cargo's debug output directory. Existing script regression evaluates actual production assignments; new real subprocess cases exercise normal exit and bounded forced termination. PowerShell is unavailable on this Mac, so execution remains Windows-only.

Source comparison found five externally changed Mac files. Companion tabs now use per-view SignInScope with source/redirect/navigation identity, exact OJ service exception, Box aliases and opt-in Duo chain jumps, own-site reset and frame/document checks. Default main-exam scope behavior is unchanged. Portable tests and real signed-reference App-driver scenarios cover these policy decisions; native browser callbacks and SSO remain unproven. See `source-refresh-round-25.md` and the three `round-25-*` review reports.

## Validation record

Baseline host workspace passes 1,461 tests. Baseline Windows all-target check and reviewed native Clippy pass. One initial Windows check used a nonexistent feature name; rerunning with the actual `fp-app/headless-e2e` feature passed. New scope tests first exposed missing Query::Resource method fields and then a genuine frame-source guard regression; both were fixed before final validation. Intermediate reviewed workspace passes 1,468 tests, zero failed/ignored. Final frozen results are appended below.

Python tooling passes 73 cases across ten scripts (`out/round-25-python.json`); updated actual-App fixture tooling also passes. Coordinator/managed real-server suites pass 511 assertions over HTTP and verified HTTPS (`out/e2e-all-n47r0kto/report.json`, `out/round-25-server-coordinator.log`). Their Windows/browser/storage effects remain simulated. Final actual-App suites include additional reference-scope assertions and await the frozen driver build.

## Remaining acceptance

Current native CI, profile deletion/clear/browser shutdown, hidden-screen rendering and seeded installed-App health. Full genuine installed-App download/swap/recovery/rollback, physical lockdown/restoration/device/crash/relaunch, C# migration, institutional SSO/clipboard/Exit, current configured package size and comparable host RAM remain required. No whole-app parity item is marked done from cross-compilation or simulated browser effects.

## Frozen server and handoff results

Frozen host workspace with `--features fp-harness/app-driver` passes **1,469 tests**, zero failed/ignored (`out/round-25-handoff-workspace.log`). Host Clippy, Windows all-target check/Clippy with that feature and warnings denied, and formatting pass (`out/round-25-handoff-static.json`). The standalone rename probe was host-compiled and exercised for its protocol; this does not execute Windows sharing behavior. Final Python tooling totals 74 cases across ten scripts.

Correct App driver build: `tools/cargo.sh build --profile dev -p fp-harness --features app-driver --bins`. An earlier combined build enabled `fp-app/headless-e2e` without `fp-harness/app-driver`, so Cargo omitted the required-feature binary and an old app-driver remained. The first new App scenario run stopped when that binary rejected the navigation command (`out/app-server-e2e-2ao3ms4p/report.json`, 91 assertions per transport before failure). Correcting the feature and rebuilding resolves this tooling error; no App policy changed for it. Use the explicit harness feature in future rounds.

Corrected frozen actual-App suite passes **130 assertions per transport** (`out/app-server-e2e-fae5g_p1/report.json`, `out/round-25-server-app-final.log`). Rebuilt coordinator/managed suite passes **511 assertions** (`out/e2e-all-jbk81b2d/report.json`, `out/round-25-server-coordinator-final.log`). Total: **771** over HTTP and verified HTTPS. Signed server responses and App policy are real; browser callbacks, Windows effects and persistence remain simulated.

## Fresh Windows report and follow-up

During final validation the supplied report advanced to round-24 `b8d8db1`: package `47774477838` passes, native `47774477845` fails, checked December 7 at 15:57:56 CST. Persistent navigation is still about:blank at launch 0; popup fixture line 366 receives Null instead of true; hidden-screen now reports `0x80070578` at pane creation. Installed-App pre-build fixture fails .NET File.Move overwrite with access denied. No current round-25 Windows success is claimed.

Four popup triggers now schedule window.open asynchronously before returning true, separating the script response from the intentionally deferred popup. Actual pending-popup, opener/cookie, cancellation and clear/delete/close assertions remain mandatory. Persistent navigation evidence now includes pending scripts/navigation, closure/parked state and generation. Hidden-screen diagnostics distinguish controller request/completion/visibility and inner pane initialization phase, recording parent IsWindow/thread/process/desktop on failure. No invalid-parent root cause was established and no security setting or deadline was relaxed. Digest keeps the first two and last two native diagnostics so specific cause/parent evidence survives later cleanup noise; its 15 tests pass.

Installed-App observer fixture now invokes a small dependency-free Rust std::fs::rename probe, matching the production updater replacement API. It retains its reader throughout replacement, verifies old held-handle bytes plus new path bytes, and requires a no-delete-sharing negative control to preserve both files. Native result/runtime/attribute evidence is archived even on failure. It does not assert that Rust versus .NET caused the supplied failure; Windows execution still must establish the production boundary.

All follow-up changes were independently reviewed. Handoff Windows checks/Clippy include the new native diagnostics and fixture changes. Final source refresh matches all 943 inventoried paths, including external Mac version-only change to 0.9.3. Final CI reread remains the failed `b8d8db1` native run. Free disk is approximately 9.5 GiB; no build began below 2 GiB. STATUS remains IN PROGRESS.
