# Round 23 shell review

The startup Windows report remains `973e308`, native run `47765530956` and package run `47765530958`, checked December 7 at 14:50:24 CST. It predates the inherited round-21 and round-22 repairs. No current Windows pass or causal explanation for the old browser timeouts is claimed.

## Failed pane closure cannot authorize deletion

`Pane::close` removed its controller reference before calling native Close. When Close failed, a subsequent close returned success because the reference was absent. `close_everything` closes panes before passing private owners to `wipe_pane`, so that second call could authorize profile clearing/deletion without successful controller closure. Other repeated close/wipe paths had the same problem.

The pane now remembers the native closure HRESULT. A failed close remains failed for the life of that pane. Reentry during native Close also returns failure, preventing deletion before closure completes. Successful closure remains idempotent. Asset and script completion callbacks run after the actual result is recorded, so a callback observes the settled closure result. As before, closed panes release controller references; failed cleanup leaves the durable private-profile ledger for the next startup sweep.

The existing real WebView2 popup integration fixture now creates a separate private pane, injects a failed close while retaining the actual controller, and verifies:

- Reentrant and repeated close calls refuse success.
- Repeated wipes and view removal queue no deletion and preserve the ledger.
- The retained controller remains usable, demonstrating that failed closure is not proof of page shutdown.
- Fixture cleanup closes the real controller before explicitly requesting profile deletion.

The injection models a COM Close failure; it does not claim Windows actually produced that failure. Existing successful close, asset completion reentry and pending-script cancellation fixtures remain in place. `/root/review` independently reviewed the pane change, integration fixture, and wipe/remove/shutdown call paths and found no blocker. Native execution remains required; coordinator validation records the full host and cross-target checks.

## New Windows evidence and valid cleanup-controller lifetime

During the round the supplied report advanced to `738aac2`, checked December 7 at 15:06:07 CST. The browser failures now include `private profile identity query failed: HRESULT 0x8007139f`, followed by refusal because the profile interface or owned ledger identity is unavailable. This is evidence that querying the original profile after closing its controller is invalid on the runner. Cached identity alone would leave subsequent clear/Delete calls using the same invalid interface.

Each pane now captures its actual WebView2 profile name during creation. After original panes close successfully and pending controller creation settles, cleanup validates that name against the durable ledger and creates an independent hidden, blank controller with the same profile name and InPrivate setting. Orphan sweeping uses this same creation helper. The helper uses `HWND_MESSAGE` because the ordinary window can be destroyed while shutdown cleanup creation is pending; this API usage still requires execution on Windows. It performs no navigation and uses no exam page or opener. Controller callbacks retain per-request completion ownership and the original ten-second cleanup deadline.

The helper queries/subscribes/clears the profile while its controller is alive. After native Delete accepts the request, it closes that controller. Ledger retirement requires both successful controller Close and a Deleted acknowledgement before the deadline. A synchronous Deleted callback during Delete or Close records acknowledgement but cannot retire evidence before closure succeeds. Failed closure, late callbacks, cancellation and deadline expiry preserve the ledger. All refusal paths attempt to close the retained helper controller. Original untrusted pane close failure continues to prevent even starting this cleanup helper.

The native integration fixture covers ordinary owner cleanup, orphan cleanup, exact request-completion ownership, helper-close failure retaining the ledger through actual controller close, and original-pane failed closure refusing cleanup. Direct Windows tests cover acknowledgement before and during successful/failed/cancelled Close, and expired acknowledgement closing the helper exactly once without retiring evidence. They compile on macOS for Windows but require Windows execution. Existing pending-controller, reentry and expired-wipe retry fixtures are retained.

Both `/root/review` and `/root/update` reviewed the final state transitions and found no blocker. Their requested acknowledgement-gate and expiry regressions were added. The diagnostic helper computes the native process snapshot before borrowing lifecycle state, avoiding a RefCell borrow across a reentrant COM call. Browser shutdown timing and success rules are unchanged. The coordinator owns the corresponding host and production timeout diagnostics and the final workspace checks.

Final report reread advanced again to `a14b9f5`, native `47768910437` and package `47768910471`, checked 15:16:04 CST. It still reports the invalid closed-profile identity in production and popup cleanup, and additionally timed out during native persistent-profile navigation. That navigation fixture now emits its existing bounded browser state detail (launch, view, stage, pending creation and source/title HRESULTs) instead of an empty timeout suffix. No current-tree Windows execution is claimed.

The helper-close failure fixture intentionally leaves its ledger entry until bounded fixture shutdown and root teardown. It does not require immediately reopening a profile whose native Delete may still be pending; the persisted-orphan fixture separately tests cleanup on the next startup.
