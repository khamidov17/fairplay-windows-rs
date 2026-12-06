# Round 12 shell parking review

Reviewed the inherited round-11 closure changes and the production pane callbacks, popup deferrals, Home parking, draft reads and profile cleanup. Existing edits are preserved. No source sibling, Git metadata, remote host or forbidden directory was changed or accessed by this workstream.

## Parking invalidates pending document work

`Pane::park` previously kept its document generation unchanged. Popup deferrals capture that generation and accept attachment while their opener still has a native WebView. Consequently, a popup requested immediately before Home could attach while its opener was parked, or after an immediate park/resume. Draft script completions already checked generation, live handles, parked state and URL, but a park/resume before completion could restore those checks without invalidating the captured generation. Parking also retained navigation deferred behind document-script registration.

The production pane now advances its generation with checked arithmetic and clears deferred navigation before native parking. A prior document's popup or draft callback therefore remains stale after immediate reuse. Generation exhaustion returns an error through the existing parking-failure path; it cannot wrap into old authority. The 15-minute reuse contract and profile persistence are unchanged.

The existing real-WebView popup fixture now captures a real deferred popup, parks its opener, and checks that binding fails both before and immediately after resume. A test-only helper injects pending script registration to prove parking clears deferred navigation, while using the real controller's park operation. The draft fixture now resumes before waiting for its outstanding script callback and requires an error result. This closes the prior test gap where merely remaining parked made the callback fail regardless of generation.

## Validation boundary

No concurrent Cargo build was launched by this workstream. The coordinator runs formatting, native workspace tests, Windows all-target check and Windows Clippy against the combined changes. The changed regressions live in Windows-only real-WebView tests and require coordinator CI execution; compilation on macOS does not establish runtime success. Full institutional SSO, physical clipboard/input enforcement and profile-cleanup timing still need Windows acceptance. The supplied report remains the older asset-hash packaging failure; this slice does not claim fresh Windows CI success.

## Native process-failure classification and App cross-review

Cross-review of the App crash recovery exposed a production adapter mismatch: the WebView handler discarded `ProcessFailedKind`, and the shell treated GPU loss, unresponsive renderers, actual browser exits and document-script initialization failure as the same crash. The handler now admits recovery only for browser-process and main-renderer exits, matching C# `MainWindow.xaml.cs` `OnProcessFailed`. All other SDK kinds, including frame/helper exits, are ignored. A distinct `PaneEvent::ProcessExited` routes to App `Crashed`; ordinary pane setup/navigation failures route to `ViewFailed`, avoiding attempts to recover an already-closed pane as a live crashed browser. Dialogs retain terminal handling for either failure. A Windows unit regression enumerates the SDK failure kinds and an unknown value.

The App owner independently reviewed these changes and the parking generation fix without finding a further defect. This workstream independently reviewed App generic/Canvas recovery, the within-exam ticket-generation fence, whole-exam HTTP callback fencing and corresponding tests. Recovery checks logical and physical lock ownership plus leaving/released/finishing state before starting, and old ticket callbacks cannot navigate after a later recovery request. No further defect was identified in that slice.

A newer coordinator report arrived during the round: Windows run `47681197705`, checkpoint `764f0c41d4c104aa43ea4c167452393321aa9d72`, failed six test targets, including the shell library and both smoke targets. The supplied tail contains no shell test name, assertion or child stderr. Those three failures cannot be diagnosed from target names alone; full failure sections are requested through the coordinator. No Windows success claim is made, and no assertion or timeout was weakened.

## CI subprocess diagnostics

The failed smoke targets had incomplete diagnostics: several failure assertions printed only child stderr, marker assertions printed no captured output, and the resource-check timeout discarded both streams. Both smoke suites now attach the exact `ExitStatus` representation and captured stdout/stderr to failed assertions and timeout failures. A shared test-only formatter caps each stream at 16 KiB, retaining its beginning and end and reporting omitted byte count. Successful runs produce no additional output. The existing success conditions, required marker counts, runtime requirement and timeout values are unchanged. This improves the next coordinator-provided failure report; it does not diagnose the missing failures from run `47681197705`.
