# Round 11 shell lifecycle review

Reviewed the inherited shared Connect profile/controller lifecycle, clipboard and file-picker script selection, child removal, private-profile deletion, named-pipe admission and shutdown, and WebView event callbacks. Existing changes were retained. No source sibling, Git metadata or remote service was modified.

## Closed WebView callback fencing

`Pane::close` previously removed the COM controller and WebView handles without marking the pane inactive or cancelling pending document-script readiness and navigation. Profile deletion deliberately retains a pane after closing it. During that interval, late script-registration callbacks could still announce readiness, and `when_scripts_ready` would report success for a closed pane once its pending count reached zero. `navigate` also accepted and stored a new navigation for a closed pane if registration was still pending. This was inconsistent with the shell's closure boundary and relied on downstream missing-view checks.

Closing now marks the pane inactive before invoking native cleanup, clears the blank-navigation allowance and deferred navigation, takes the script-readiness callback, removes native handles, then completes readiness with an error. Completion is outside RefCell borrows so popup cancellation may safely reenter closure. Repeated close remains harmless. Readiness checks reject missing native handles, and navigation checks the native handle before storing a deferred request. The existing parked checks now also fence late closed-pane events and policies. Download admission additionally rejects parked or closed panes before evaluating policy or creating a download destination; cancellation is set before that check.

The Windows shared-reference integration fixture now verifies that a closed exam owner cannot report scripts ready, accept navigation, or unpark, and that a repeated close succeeds while acknowledged profile deletion still completes. This extends the existing actual-WebView main/reference profile sharing, close ordering, clipboard/frame restrictions and upload/picker tests. It is Windows runtime coverage, not a claim of execution on macOS.

## Verification and limits

Cargo is serialized by the coordinator; this workstream did not run concurrent builds. Requested checks are native fp-shell tests, workspace formatting, Windows all-target check and Clippy. Exact executed results belong in the round validation record. The added Windows assertions need execution through coordinator CI. No checkbox for complete Windows browser parity is advanced by this review.

The supplied CI report still describes run `47677551868` failing packaged asset byte verification; this shell review does not resolve or certify that external CI result. Real Windows reference/Box/NetID behavior, physical clipboard behavior, controller-close failure paths and hardware lockdown/restoration remain runtime acceptance gates.

## Independent updater and Windows harness review

Read the round-11 diffs in `fp-update/src/apply.rs`, `extract.rs` and `testutil.rs`, plus the surrounding swap/rollback/recovery and manifest verification paths. Leaf-slot checks preserve backups when `current`, `previous`, staged `app` or `failed` is already a link. Tree enumeration now also rejects the root and Windows reparse entries even when contents match the manifest.

Reported one missing case to the updater owner and coordinator: `directory_present(staged_app)` observes only the final `app` component. A preexisting link at `staging` or `staging/<version>` can still redirect that ordinary leaf to an outside directory, so the new preflight needs bounded ancestor validation and corresponding regressions. This is distinct from concurrent same-user namespace replacement, which static metadata checks cannot fully eliminate. Follow-up disposition belongs to the updater review record.

Also read `windows.yml`, the production and development subprocess smoke tests, the shared-reference/clipboard fixture, and binary-resource validation. The new junction tests use per-test temporary paths and `mklink /J`, avoiding developer-mode symbolic-link privileges; no additional deterministic Windows runner defect was identified. The validation workflow requires WebView2 rather than silently accepting absent runtime, and its skipped-build package version matches the default embedded version. Physical desktop/input availability and actual WebView callback timing still require the real Windows run. No Windows runtime result is inferred from this review.

Follow-up reread: the updater owner added `update_directory_present`, checking every component from the installation root to the target. Swap, rollback, interrupted recovery and staged-manifest reads use it. The expanded regression includes both `staging` and version-directory links and confirms backup preservation plus manifest refusal. This resolves the reported preexisting intermediate-link case; no further defect was found in the reread. The intentionally separate concurrent namespace-replacement limitation remains.

## Pending-readiness cancellation regression

The actual-WebView shared-profile fixture now also calls a helper contained entirely in `pane.rs`'s test module. With a live owner pane, it injects an outstanding script-registration count, queues navigation, and installs a readiness callback. Closing must invoke that callback exactly once with an error, with native handles and queued navigation already cleared. The callback reenters `close` to prove cleanup is safe outside RefCell borrows; repeated closure cannot invoke it again, and new navigation remains refused even with the outstanding registration count. The fixture then continues through ordinary child removal and acknowledged profile deletion. The outstanding-registration timing is deterministically injected; the controller, window and cleanup remain real Windows WebView2 operations.
