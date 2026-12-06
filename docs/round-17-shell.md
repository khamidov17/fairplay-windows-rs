# Round 17 shell lifecycle review

The supplied CI report still describes package run `47686470114` at `1dda67d`, where native Setup exits 1 with Windows error 5. It contains no execution of the round-16 shell phase diagnostics. The reported orphan-profile Deleted timeout, hidden-desktop selftest failure and device-preview readiness failure remain unlocated; this round does not claim those failures are fixed.

## Private-profile acknowledgement ownership

Reviewed `private_profiles.rs`, controller creation/sweeping, view removal and shutdown. Found that the Deleted callback retired its durable ledger entry before checking whether the deletion had already completed or whether this operation requested deletion. A callback already queued before event unsubscription could therefore change retained cleanup evidence after a timeout or failed completion. An unsolicited event could also retire the record before the clear/delete sequence had reached its own Delete request.

The callback now delegates to `Deletion::acknowledge`, which requires both a requested deletion and an unfinished operation before touching the ledger. The request flag is still set immediately before the COM Delete call, allowing a synchronous callback. A successful acknowledgement still writes the durable ledger before reporting success. Timeout, failed ledger retirement and duplicate callbacks retain terminal ownership and exactly-once completion.

Three Windows-only regressions cover:

- Unsolicited acknowledgement before Delete and queued acknowledgement after timeout preserve the disk ledger and report failure only once.
- A live requested acknowledgement persists retirement before completion, and duplicate acknowledgements do nothing.
- A ledger-write failure retains the original record even if the path is repaired before a late callback arrives.

These tests call the acknowledgement boundary with synthetic callback timing and real protected Windows ledger storage. They do not execute real COM event delivery. Existing actual-WebView deletion/sweep tests remain enabled and unchanged. The independent reviewer inspected the change and found no blocker. The coordinator records cross-compilation and workspace checks; this workstream ran only rustfmt and `git diff --check`, both successfully.

## Readiness review and remaining evidence

Reviewed development preview worker installation, cancellation, initial and periodic keyboard/mouse probe injection, health readback, readiness deadline, message pumping, coverage/capture/foreground checks and cleanup. Readiness continues to require actual native acknowledgements from both hooks; neither timeout nor cleanup criteria were relaxed. Reviewed hidden-desktop selftest admission, live named-event checks, exact-zero signal semantics, browser rendering and bounded lifecycle/profile cleanup. No additional confirmed defect was established from source inspection.

The next native run must provide the retained per-hook readiness detail and selftest exit codes: 20 engine, 21 lifecycle wait, 22 fallback-profile cleanup and 23 private-profile cleanup. Orphan deletion must provide its clear/delete/subscription/acknowledgement/ledger phase diagnostic. Neither macOS tests nor Windows cross-compilation can establish these runtime outcomes.

## Independent installer and CI review

Reviewed the round-17 directory diagnostic wrapper and its call sites: access masks, sharing exclusions and DACL construction remain intact; wrapped errors preserve ErrorKind and the native error text while identifying operation and path. Reviewed the installer acceptance catch/log-tail additions and PowerShell mock coverage: output is bounded, missing logs do not replace the captured original failure, and setup-log capture is best effort before the original error is rethrown. No blocker found. PowerShell and native Windows execution remain outstanding.

No Git mutation, remote call, prohibited-directory access or source-sibling write was performed.

## Follow-up shutdown-order review

Traced hidden selftest from `execute_self_test` through `open_start`, `ViewState::new`, controller creation, `close_everything` and the post-window message pump. The Start view defaults to a private named profile, including in selftest; it is not a shared Default profile. Its successful render therefore can be followed by private-profile deletion as well as outer environment-folder cleanup.

All pane controllers are closed before `wipe_pane` subscribes, clears and requests profile deletion. The orphan sweep similarly closes its temporary controller before starting that sequence. The last-controller shutdown timing is a candidate for native investigation, but the available logs do not establish that it causes the Deleted timeout. No COM lifetime or success-gate change was made on that hypothesis.

After the main window is destroyed, the explicit shutdown loop continues dispatching queued thread/window messages, skips only WM_QUIT, polls deletion deadlines and retains the environment until shell drop. Pane callbacks hold weak pane/shell references; the retained profile ledger contains no persistent file handles. Outer isolated `Profile::cleanup` runs after shell drop and only with lifecycle settlement acknowledged, and drops its own old root handle before identity-checked reopening for removal. Fallback cleanup precedes shell drop, but fallback retry is disabled for isolated selftest and is therefore not part of the ordinary selftest path. Native university context is also absent from that path. No further definite cleanup-order defect was found.

The local Cargo registry's `webview2-com-sys` 0.39.1 bindings expose Profile8 Delete/Deleted and Profile2 ClearBrowsingDataAll signatures/vtables but contain no semantic comments for their controller-lifetime requirements. The cached package supplies no corresponding API header/IDL/XML documentation, and its README/example does not cover this sequence. No network documentation lookup was made; the existing ordering remains pending native evidence.
