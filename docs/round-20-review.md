# Round 20 independent review

Reviewed the supplied CI report at checkpoint `962815c`, round-19 first-start/staging/recovery changes, desktop supervision and hook paths, and the current updater and shell changes. The supplied failures predate round-19 checkpoint `cbfaf34`; no new Windows runtime success or causal explanation for preview readiness is inferred from source review. The coordinator owns serialized builds and validation. This reviewer made no Git mutations, remote calls, source-sibling writes or prohibited-directory reads.

## Desktop lock observation

The native locked-event reader previously mapped every wait result other than `WAIT_OBJECT_0` to `Some(false)`. That included `WAIT_FAILED`, incorrectly suppressing the existing live-marker fallback when the event observation was unavailable. It now maps only `WAIT_TIMEOUT` to `Some(false)` and returns `None` for failures. A new native regression observes real signaled and unsignaled events, then an invalid handle, and checks the corresponding live-marker policy decisions. This preserves explicit unlocked observations and does not make an unavailable event alone evidence of a lock.

The shell owner independently reviewed this change and found no blocker. Native execution remains required. This is an error-path correction, not a claimed resolution of preview, WebView2 or installer CI failures.

## Updater review

No blocker found in the inherited first-start update gate or stale-Staged recovery ordering. First-start confirmation runs before new update scheduling; recovery retains operation and app-exclusion guards through mutation and releases them before launching.

Reviewed the round-20 recovery correction: executable validation now applies to the common recovered-Staged result, including interrupted Swapping transactions that are restored to Staged. Previously that validation applied only when the input state was already Staged; a Swapping recovery could delete the journal before discovering that the restored app had no executable. The regression covers both sides of the current-to-previous rename, retained payload/journal authority, refusal to launch and subsequent retry. No blocker found.

The new native ACL regression creates a legacy tree with inherited Everyone access and requires reprotection to replace that inherited access on existing descendants while retaining data and directory rename protection. It changes no production ACL rule. Native execution, rather than the requested SDDL or cross-compilation, remains the evidence needed for effective inheritance.

## Shell controller ownership review

Reviewed the new initialization guard around callback status, initial visibility and Pane creation. The supplied controller is closed on initialization failure before reporting completion; success transfers it to normal pane ownership. RefCell borrows are not held across the close call. The native fixture checks early/partial initialization failures and a successful transfer using actual controllers; it does not inject every possible Pane creation failure.

Review found an adjacent unowned callback path: a supplied controller was not closed when the pending completion slot was already absent. This can occur after an immediate creation error consumed the slot or a repeated callback. The owner corrected that branch to close the controller after releasing the slot borrow. Follow-up review also found that completion accounting ran before verifying ownership of the pending slot, allowing late/duplicate callbacks to decrement another pending operation; the owner corrected both callback and immediate-error paths through a single pending-slot ownership helper. A two-outstanding-slot regression requires repeated completion to leave the other operation pending. Follow-up review found no blocker: the slot borrow ends before lifecycle changes or COM calls, and errors before a request do not decrement the count.

## Remaining acceptance

Current Windows workspace/package CI, real installed-app startup/health/rollback, physical lockdown/restoration/device behavior, crash relaunch and institutional browser acceptance remain open. Source review and portable tests do not establish these runtime outcomes.

## Native launch failure review

The updater owner identified a further termination-authority gap in `spawn_default`. After successful suspended process creation, failed job assignment or failed resume attempted termination but discarded both termination and wait outcomes before returning an ordinary launch error and dropping the process handle. `run_apply` interprets that error as a failure to create the app and rolls back with no child to terminate. Source inspection confirms the mismatch; a surviving suspended child is possible on the unconfirmed cleanup path, although no supplied CI failure proves it occurred. The correction must distinguish unconfirmed process exit and preserve the Swapped transaction instead of granting rollback authority. The owner implemented a typed unconfirmed-termination error. Assignment failure confirms root termination; resume failure confirms tracked root and job termination. Only confirmed cleanup returns the ordinary original error. The typed cause is preserved by the Launcher and makes run_apply return without rollback, retaining Swapped/current/previous/staging. Portable regressions cover classification and the full refused-rollback transaction; existing ordinary launch failure retains its rollback behavior. The native fixture proves actual suspended-child cleanup, while the Assign/Resume failure branches were source-reviewed rather than fault-injected end to end. Follow-up review found no blocker.
