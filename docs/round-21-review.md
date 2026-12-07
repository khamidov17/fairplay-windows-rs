# Round 21 independent review

Reviewed the supplied Windows report at `962815c`, the inherited round-20 changes now checkpointed externally as `973e308`, current desktop/preview behavior, and the round-21 updater and shell changes. The coordinator owns serialized validation. No Git mutations, remote calls, prohibited-directory reads or source-sibling writes were performed by this reviewer.

## Windows failures and inherited work

The initial installer, profile/browser and preview failures predate the inherited repairs. At startup the readiness failure line ended before the keyboard/mouse facts, so it could not identify which probe failed; the later report below supersedes this limitation. Inspection of preview startup, exact tagged hook probes, coverage/readback and deadlines found no evidence supporting a causal code change. No timeout, hook-health requirement, native test or security policy was relaxed.

The inherited event-observation correction retains live-marker fallback when native wait observation is unavailable, and treats only WAIT_TIMEOUT as explicit unlocked evidence. The inherited launch error distinction preserves a Swapped transaction when child termination is unconfirmed. No blocker found in those changes; native execution remains required.

## Rollback source validation

Reviewed both new production checks and the portable regressions in `fp-update/src/apply.rs`. `swap_back` validates the previous executable before mutating current or failed directories. Interrupted RollingBack recovery validates an already-restored current executable before recording the old version, retiring transaction evidence or deleting failed/staged payloads. The existing single-file validation rejects nonregular files and linked files.

The new tests cover missing and directory-shaped executable paths, three interrupted rename states, repeated refusal with unchanged journal authority and retained payloads, and successful recovery after the executable is restored. The shared setup-recovery use of `swap_back` also refuses an incomplete prior application instead of discarding the newer files. No blocker found. Passing test evidence is recorded by the coordinator in the round validation document.

## Orphan-profile callback ownership

Reviewed the updated sweep creation/completion paths and native controller fixture in `fp-shell`. Each request has a single completion slot; callback and immediate-error paths must own that slot before settling pending-controller accounting or advancing the sweep. Pre-request errors do not consume another request's accounting. Late, repeated or stopping callbacks close supplied controllers without deleting profiles or consuming the next queued sweep. Slot borrows end before lifecycle changes and COM calls.

The actual-controller fixture exercises already-consumed and stopping completions, checks controller closure, preserves a second outstanding request and confirms queued/deletion state remains unchanged. No blocker found. This fixture needs Windows execution; cross-compilation alone does not prove WebView2 behavior.

## Acceptance limits

Fresh Windows workspace/package CI, installed-app health/recovery/rollback, physical lockdown/restoration/device behavior, crash relaunch, institutional browser acceptance and comparable production host RAM remain open. This review does not establish those outcomes or full application parity.

## Follow-up native fixtures

Reviewed the extracted `assign_job` production helper and its new native fixture. Assignment failure captures the native error before cleanup, confirms termination through the same typed failure path used by production, and never installs an unassigned job as process ownership. Successful assignment transfers the job before resume, preserving the existing descendant cleanup behavior. The fixture creates a suspended native child and opens its test job with query-only rights, forcing the real assignment call to fail for access denial; it then requires confirmed child exit, absent job ownership and an empty job. No blocker found. The fixture still requires Windows execution; ResumeThread failure remains a source-reviewed path rather than a fault-injected native case.

The profile-sweep fixture now also exercises an owned completion with a failed HRESULT and a real supplied controller. It checks closure, unchanged deletion count and preserved unrelated callback accounting. Reviewed this extension with no blocker. Adjacent rollback mutation, interrupted recovery and relaunch branches were inspected; no additional evidence-backed defect was identified in this pass.

## Fresh Windows report and follow-up fixes

The coordinator-supplied report advanced to checkpoint `cbfaf344` (native run `47764336280`, package run `47764336297`). It supersedes the earlier missing preview details: keyboard health is true with no keyboard fault, while mouse health is false despite an installed, nonfailed hook. Package installation advances past ACL protection and fails with error 33 while inspecting prior installation/payload.

Independently reviewed the updater owner's migration inventory correction. The operation gate exclusively locks part of `exam-update.lock`; hashing that same file while setup owns the gate conflicts with the lock. Inventory now omits only that exact root coordination filename, preserving the lock itself and continuing to inventory nested same-name files, markers and offline data. The native regression keeps the real gate held during inventory, requires competing acquisition to fail, and verifies the inventory remains stable after release. No blocker found.

This reviewer implemented a candidate mouse-probe repair in `fp-windows/src/mouse.rs`. The previous probe injected zero relative movement, which could be elided without a low-level mouse callback; SendInput acceptance alone did not establish hook health. The probe now sends one unit of tagged relative movement with MOVE_NOCOALESCE. The existing exact-marker/injected/mouse-message checks consume that probe in the hook before cursor delivery and still require a real callback to establish health. Deadlines and failure rules are unchanged. The updated callback regression verifies the input shape and exact-tag acceptance; a new native test requires actual hook acknowledgement, unchanged cursor coordinates, unchanged input counts and confirmed shutdown. This is a candidate causal repair pending Windows execution, not proof that the reported failure is resolved. Both updater and shell agents independently reviewed this change without a blocker; native execution remains required.

Reviewed the profile-owner fixture correction after the fresh Windows run exposed its stale write-access assertion. Directory write sharing was deliberately enabled in round 19 for legitimate browser child/ledger operations; root deletion and renaming remain forbidden. The corrected fixture accepts a directory write handle and normal child writes/renames while explicitly refusing DELETE access and root rename. No production policy changes are involved and no blocker was found.

## Diagnostic follow-up review

Reviewed the coordinator's bounded pre-panic native diagnostic capture. Each failure retains at most three short native lines; the digest adds at most twelve such lines globally while retaining the existing 56-case selection and twelve-target error bound. The maximum 150-line digest still fits a 200-line coordinator tail with fifty trailing cleanup lines. The new tests cover pre-panic profile HRESULT preservation after line truncation and the full-tail bound. No blocker found.

Reviewed the dedicated SelfTest startup-timeout code 24 and existing Engine code 20 mapping; normal runs retain exit code 1. Review identified one incidental change: removing the explicit result assignment before `finish` would suppress late errors once stopping was already true, because `finish` immediately returns in that state. The coordinator was asked to retain the explicit mapped-code assignment so the diagnostic change preserves existing failure behavior. Final resolution is recorded below once inspected.

The browser fixture details and private-profile test-only state accessor retain existing deadlines and success conditions. Diagnostic reads occur only on failed assertions; they add stage/pending/profile state without granting cleanup authority. No blocker found in those additions.

Follow-up confirmed the coordinator restored `result.set(code)` before `finish(code)` in both failure and initialization-timeout paths. Added a native fixture that starts with a successful exit result and stopping already true, calls `fail`, requires the mapped nonzero exit result, then restores fixture state. No close is posted because `finish` takes its existing stopping guard. This resolves the incidental behavior change; no remaining blocker found in the diagnostic patch.

## Latest supplied CI checkpoint

A later report covers `973e308` (round 20): native `47765530956` and package `47765530958`, both failed, checked December 7 at 14:50:24 CST. It repeats setup error 33, the stale profile write-handle assertion, mouse probe readiness failure and hidden-screen failure. Browser restart now times out waiting for orphan-profile Deleted acknowledgement; Connect-owner wipe still times out. This report does not execute round-21 fixes.

## Pending-controller and profile-wipe ordering review

Reviewed the final profile-wipe queue and controller completion lifetime changes. Owned controller callbacks retain their pending count through Pane initialization and callback handoff, or through closing a refused controller. Late unowned controllers receive a separate transient callback reservation while Close runs, so COM reentry cannot drain queued wipes before closure. The transient lifecycle reservation preserves already-observed browser exit; a portable regression covers this distinction from a new controller request.

Wipes reserve lifecycle work before Pane::close, wait while controller callbacks remain pending, and preserve the ten-second deadline measured from the original wipe request. Draining releases queue borrows before COM work and rechecks pending callbacks for each item. Queue expiry retains ledger authority and does not start deletion; actual Deletion receives the remaining deadline and refuses expired work before subscription and again before data clearing. The existing shutdown budget is unchanged.

Review found and resolved a duplicate-work gap in queue-only deduplication: Pane::close can synchronously invoke a scripts-ready completion that requests the same wipe before it has entered the queue, and COM reentry can occur after a queued item is removed for dispatch. The final active-pane-ID reservation covers close, queued work and deletion completion, and is released on close failure, expiry or terminal completion. The native fixture reenters wipe_pane from the actual close completion, requires one queued wipe, then verifies expiry preserves the ledger and releases reservation/accounting so an explicit retry can succeed.

Additional native fixtures require a genuinely pending shared-profile reference before owner closure, validate queued ownership while the reference finishes, and check that an already-expired deletion start preserves live localStorage and ledger data without requesting Delete. No remaining blocker found in the final source and fixture review. These Windows-specific regressions still require native execution; the supplied round-20 report cannot establish round-21 success.
