# Round 21 shell review and repair

The startup Windows report covered commit `962815c`, native run `47762644229`, checked December 7 at 14:26:47 CST. Its private-profile sharing failures predate the inherited directory-sharing correction. Controller/navigation timeouts and production/preview failures still require a fresh native run. No current-tree Windows success or root cause for those timeouts is claimed.

## Owned orphan-profile sweep completion

Inspection found that the orphan-profile sweep had not received the round-20 regular-pane completion ownership protection. Its callback and immediate-error path both decremented the shared pending-controller count unconditionally. A late or repeated callback could settle an unrelated controller and start deletion or advance the sweep again. A callback arriving during shutdown also started fresh deletion.

`Shell::sweep_next_profile` now creates an operation-specific completion slot. Only the path consuming that slot settles its pending request or advances after a creation error. `complete_profile_sweep` closes controllers from unowned callbacks; during shutdown it settles its own request and closes the controller without creating cleanup work. Durable profile ledger entries remain available for next-start recovery. Normal successful sweep deletion retains the existing acknowledged-retirement rules.

The native popup fixture now exercises late/duplicate, shutdown and owned failed-HRESULT sweep completions with real WebView2 controllers. It checks that closed controllers reject navigation, an unrelated pending controller remains pending, and neither the sweep queue nor deletion queue is consumed by these callbacks. Existing native restart coverage continues to exercise successful orphan cleanup. The fixture shares its controller construction helper with the inherited initialization-failure regression.

Independent reviewer `/root/review` found no blocker in the production changes or fixture: completion ownership, COM borrow boundaries, immediate-error ownership and shutdown behavior were inspected. Rustfmt and `git diff --check` passed for this slice. Coordinator validation supplies Windows cross-check/Clippy and host-suite evidence; the native regression must still execute on Windows before its parity item can be checked.

## Updated native report and fixture repair

During the round the coordinator supplied `cbfaf344`, native `47764336280`, package `47764336297`, checked December 7 at 14:41:25 CST. The former private-ledger sharing failures are absent from this digest. The remaining live-profile test failure is specifically its expectation that opening a writable directory handle must fail; its root-rename assertion passed. This expectation predates the round-19 directory write-sharing correction.

The profile regression now permits a writable directory handle and checks the actual security boundary explicitly: DELETE-access opening and root renaming remain refused while the profile is held, child file writes and renames succeed, and cleanup still requires browser-shutdown acknowledgment. Production sharing and cleanup policy are unchanged. The independent reviewer approved this alignment.

Browser execution now advances to persistent-browser navigation and Connect-owner profile wipe timeouts. Their root causes are not established by the supplied digest. The fixture retains its original deadlines and success assertions and now prints targeted timeout state: launch number, shell stage/result, controller count, view/pane presence, local fixture source/title, and private deletion intent/deadline/result plus ledger count. The deletion snapshot is test-only. These observations complement existing per-phase HRESULT diagnostics; they do not treat timeouts as successful cleanup.

Also independently reviewed the reviewer's native mouse-probe correction in `fp-windows`: a tagged nonzero/no-coalescing motion reaches the existing exact-marker consumed branch before counter mutation. Native coverage requires observed hook health, no cursor movement and unchanged input counters. No blocker found; actual Windows verification remains necessary.

## Latest supplied CI checkpoint

A later report covers `973e308` (round 20): native `47765530956` and package `47765530958`, both failed, checked December 7 at 14:50:24 CST. It repeats setup error 33, the stale profile write-handle assertion, mouse probe readiness failure and hidden-screen failure. Browser restart now times out waiting for orphan-profile Deleted acknowledgement; Connect-owner wipe still times out. This report does not execute round-21 fixes.

## Pending controller versus profile wipe ordering

A further source review established an independent ordering defect: a shared-private reference requests its controller with the owner's profile name before asynchronous creation completes. Removing the owner could start deleting that profile while the requested reference controller was still being created. The late reference callback closes the controller only after initialization and its missing-view handoff. This review does not establish that this ordering caused the CI timeout.

Closed-pane wipes now wait for outstanding controller work to finish. Controller callback accounting stays active through initialization and handoff/close, including stale supplied-controller closure, so COM reentry cannot drain the wipe queue prematurely. Stale callback accounting preserves an already observed browser exit; a portable lifecycle regression covers that distinction.

Each wipe reserves lifecycle cleanup before closing the pane and retains its original ten-second deadline through queueing and deletion. Expired queued work finishes unsuccessfully and retains the durable ledger; it cannot extend its budget merely by waiting for a controller. Deletion startup checks expiry before subscribing and again before clearing data. An active pane-ID reservation prevents duplicate wipes throughout reentrant close callbacks, queue draining and asynchronous deletion. Queue borrows end before COM calls, and each drain item rechecks pending controllers. Existing shutdown bounds remain unchanged.

Native fixture coverage now includes an actual pending shared-private reference during owner removal; no early profile wipe; duplicate wipe suppression; a scripts-ready close callback reentering wipe; queued expiry retaining its ledger and releasing lifecycle/identity reservations; successful explicit retry; and already-expired deletion startup preserving localStorage and ledger without requesting Delete. These native assertions still require Windows execution.

The final supplied report advanced to `973e308`, native `47765530956`, package `47765530958`, checked December 7 at 14:50:24 CST. Its persistence test now reaches orphan-profile Deleted acknowledgement before timing out. The stale profile write-sharing assertion, Connect wipe, hidden selftest and mouse preview remain in that report, which does not include this round's repairs. No green native result is claimed.
