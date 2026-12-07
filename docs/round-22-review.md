# Round 22 independent review

The starting supplied Windows report remains commit `973e308`, native run `47765530956` and package run `47765530958`, both failed. It predates the inherited round-21 repairs. This reviewer made no Git mutations, remote calls, prohibited-directory reads or source-sibling writes. The coordinator owns serialized validation and final CI rereading.

## Native readiness and mouse lifecycle

Reviewed the inherited nonzero/noncoalesced tagged mouse probe and the development preview readiness path. Health still requires the hook callback, not merely successful SendInput. Exact-tag probes are consumed before cursor delivery/input counting; stale health, callback faults and shutdown retain their existing failure rules. The supplied report cannot establish whether this repair resolves the actual Windows readiness failure.

Found a separate concrete lifecycle defect: the mouse worker retained its thread identifier after completion, and repeated stop/drop posted a shutdown message before checking whether the hook still owned a worker. A reused Windows thread identifier could therefore receive that private message after the original worker had already been joined. The worker now clears its identifier before publishing completion, and stop returns before posting when there is no owned worker, consistent with the keyboard implementation.

A native regression creates a fresh thread message queue, models a stopped hook with its stale identifier pointing to that thread, calls stop/drop and requires no shutdown message in the queue. Existing private-desktop shutdown/drop tests now also require the worker identifier to be cleared. These tests require Windows execution; host tests and cross-checks do not execute them.

## Updater resume failure

Reviewed the extracted native process creation and resume helpers plus the new denied-rights fixture. Production preserves CREATE_SUSPENDED before job assignment and only resumes after ownership transfer. Resume failure captures its original OS error before confirmed process/job termination, retaining the typed unconfirmed-cleanup behavior. The fixture duplicates the actual thread handle with query-only access, forces real ResumeThread access denial after successful job assignment and requires both child exit and an empty tracked job before the ordinary error returns. No blocker found. Windows execution remains required.

## Acceptance limits

Actual Windows workspace/package success, hidden-screen rendering, profile deletion acknowledgements, physical lockdown/restoration, installed-App health/recovery/rollback, institutional SSO/clipboard/Exit acceptance and comparable production host memory remain unproven. This review does not establish full parity or authorize STATUS: DONE.

## Shell sweep close failure

Reviewed the profile sweep close-result gate and native regression. A failed controller Close no longer proceeds into profile clearing/deletion; the durable ledger remains and the owned completion guard still settles callback accounting. Errors retain native HRESULT diagnostics without changing success rules. No blocker found.

The fixture's existing profile name belongs to the already-created, navigated private parent pane. It creates a second private controller with that same name, injects close failure and checks no deletion record or ledger change, then confirms the controller remains usable and closes it explicitly. This is fixture-local state; the successful implementation does not clear the parent's profile. Native execution is still required.

The updater owner independently reviewed the mouse lifecycle fix and regression with no blocker. The review does not claim elimination of every possible OS thread-identifier race; the concrete repaired case is repeated stop/drop after ownership has ended.

## Message-pump error cleanup follow-up

Reviewed the `GetMessageW == -1` correction. The original path returned from `execute_mode` before bounded browser shutdown, link-server stop and profile cleanup. The native error is now captured before cleanup calls, reported through shell failure, and the loop returns into the normal shutdown epilogue. Controllers close and the window is synchronously destroyed on this path, so an already-settled lifecycle cannot skip delivery of a merely posted WM_CLOSE and leave the native window alive.

Review prompted a fixture correction: it now asserts immediate window destruction after the injected pump failure instead of depending on a queued message for an already-destroyed window. The regression checks a single attempted message retrieval, failure status, settled no-browser lifecycle and absent HWND, then drains WM_QUIT. No blocker found. This fixture is not an end-to-end real-WebView shutdown fault injection and still requires Windows execution.

Also reviewed the adjacent platform-installation early return repair. A failed `install_application` now skips browser-request accounting, engine creation and start-page creation, records failure and proceeds through the same close loop and shutdown epilogue. A profile-fallback application event is not sent through the partially installed platform. The added native fixture models startup failure before browser work and requires window destruction, settled lifecycle and retained failure. It does not inject failure into the actual platform installer. No blocker found.
