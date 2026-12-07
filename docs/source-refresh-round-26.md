# Round 26 source refresh and unresolved consent-policy drift

## Read-only source evidence

The end-of-round source audit found external uncommitted changes in the Mac sibling. Read the current source and diffs for `mac/Sources/LockApp/LaunchScreens.swift`, `mac/Sources/Proctora/ExamLock.swift` and `mac/Sources/Proctora/LockdownController.swift`, alongside the relevant Rust App/core/lockdown implementation and the current C# `src/FairPlay.Core/Connect/PoliteLock.cs`. Also read the changed `mac/Tests/ProctoraTests/ExamLockTests.swift` and `LockdownConsentTests.swift`. The separate `SiteBrowser.swift` change is reviewed by the shell workstream below. The sibling files remain untouched.

The Mac files were actively changing during the audit: `recordConsent(.lockWithoutClosing)` acquired an additional behavior change after the first diff was read. A hash refresh records only the inspected snapshot; it does not establish that the external implementation is complete or tested. The user's explicit target names Mac 0.9.1, while the current tracked source already reports a later version and these changes are uncommitted. Source comments calling a change an owner decision describe source intent; they are not independent user instructions in this session.

## Material behavior change

The new Mac launch screen removes the keep-open option whenever apps are listed. It says apps must close before the exam, describes later opened apps as covered too, and offers retry/cancel when an app refuses the ordinary quit request. Empty-list start remains possible.

The new `ExamLock` starts an application-launch observer after the session starts, asks every currently blocked app to terminate, repeats that scan when an app launches, and removes the observer on release. This path uses normal `requestTerminate`, not an automatic force operation.

The new `LockdownController` changes polite authorization from the captured list of process identities to session-wide `closeConsent`. Its empty-list `.lockWithoutClosing` path now records consent too. With consent it asks later apps to quit and may hide their windows. Refusing apps and denied processes can now contribute a blocking problem and expose the explicit quit action. Automatic normal app closure still uses the ordinary termination request; the explicit quit button adds force-quit for applications. Non-app processes use SIGTERM under polite policy, including through the explicit button, rather than the DKU SIGKILL path. No-consent locks retain hands-off behavior. These distinctions matter: merely making all polite actions DKU actions would not reproduce this source.

## Current Rust and C# behavior retained

The current C# `PoliteLock.cs` and Rust `fp-core::process_consent` still authorize only the listed `(PID, creation time)` lifetimes after `CloseListed`. `KeepOpen` records no closing/hiding authority. Unlisted/reused/unknown identities remain untouched, and polite policy never force-terminates.

`fp-app::connect_flow` currently offers cancel, keep-open start and close-listed start when apps exist. `fp-app::generic` likewise offers keep-open and uses no-consent start for an empty list. `fp-lockdown::process_guard` asks an agreed app once, reports later/refusing apps as kept open, and does not put those polite process findings on the blocking screen. The blocker suppresses the force button for polite locks, and even a direct force-sweep request does not bypass the polite branch.

Those rules match the inspected C# baseline and the earlier source contract, but conflict with the new Mac working-tree design. A union cannot simultaneously preserve a keep-open choice and require that same choice to disappear. No force authority or consent semantics were silently broadened during this source audit. This new policy is an **unchecked parity gate**, not covered by the earlier component acceptance checkmarks.

Existing regression names demonstrate the retained contract: `no_answer_or_keep_open_never_closes_kills_or_hides`, `yes_only_applies_to_listed_process_lifetimes_and_never_forces`, `missing_creation_time_or_zero_pid_cannot_be_consented`, `consent_is_forgotten_on_new_answer_policy_change_and_release`, `polite_without_consent_only_reports_once_and_never_blocks`, `polite_agreed_app_is_asked_once_and_never_forced`, `polite_never_kills_a_denied_app_even_when_agreed`, and `polite_a_reused_pid_is_not_the_agreed_program`. Existing App tests protect pre-attempt cancellation and consent lifecycle. Passing these tests proves the old behavior, not the new policy.

## Bounded implementation dependencies

1. Recheck the captured source revision and implement the new Mac policy as an explicit replacement for the contradictory older C# choice semantics, documenting that replacement in the parity ledger. Keep the new contract explicit rather than treating the old `KeepOpen` value as global consent everywhere.
2. Update connected and generic pre-lock UI and callback validation together: reject stale/forged keep-open responses when apps exist, keep cancellation effect-free, represent consent when the initial app list is empty, and handle ordinary-close refusal/retry before attempt/lock admission as required by the settled source.
3. Represent session-wide consent separately from per-effect process identity. Re-enumerate eligible own-session apps when acting, retain PID/creation-time checks and pinned/allowed/self exclusions, and reset all authority on release/cancellation/replacement. Broader consent must not authorize a stale PID handle or a previous session's command.
4. Update guard observation, launch/poll behavior, grace and blocker state: normal requests first, report actual remaining processes, show the exam blocker for refusal and clear it only after observation proves the condition gone. Define the Windows equivalent for non-windowed helpers; `WM_CLOSE` is not a generic equivalent of POSIX SIGTERM.
5. Add an explicit current-lock-bound force action for the documented user button. Keep its authority separate from automatic sweeps; do not enable automatic force on every consented app as a shortcut. Update the user-facing copy so it accurately states the action and unsaved-work consequence.
6. Test both source-compatible policies or the chosen replacement across core, App and guard: empty/nonempty lists, cancellation, refusal, later launch, known/unknown/reused identities, teacher allowlists, other sessions, generation races, direct stale button invocation, unlock/reset and crash recovery. Add native Windows tests proving actual ordinary close, refusal/blocking, explicit force only when authorized, and restoration. Current Windows CI and physical acceptance remain separate gates.

These are coordinated App/core/lockdown/native effects, not a one-line change to `may_act` or `may_force_quit`. The round records the gap without claiming implementation or native acceptance.

## New source tests: intent, not execution evidence

The changed Mac tests expressly replace the three-choice/keep-open assertions with close-or-cancel UI assertions and require cancellation to close nothing and start no lock or API attempt. The listed-app test now requires a blocked app appearing after the list was shown to receive a termination request too, while the allowed Safari fixture remains untouched.

The consent tests now expect empty-list start to retain consent, normal polite sweeps to cover every eligible app rather than just a listed subset, and non-app signals to remain SIGTERM. They explicitly reject automatic force calls without the button and preserve no-answer hands-off behavior. A launch notification after consent must request termination or hiding. The changed test files do not by themselves prove the new explicit-force-button flow on Windows; their Mac execution was not run or verified in this round.

The changed browser tests expect a challenged page never to replace the unlocked browser document, and after exam release expect the prior `/b` page with no “Open this exam in FairPlay” response content. Their helper now waits for either committed ordinary navigation, the lock question or challenge refusal, since challenge responses are cancelled before committing.

## Challenged-response cancellation gap

Read-only Swift `SiteBrowser.swift` now calls `decisionHandler(.cancel)` and returns when a parsed main-frame HTTP(S) challenge header is present, for both admitted and refused origins. It preserves the previous unlocked document to return to after release. The Rust shell observes the challenge through WebView2 `WebResourceResponseReceived`; the locally installed `webview2-com` 0.39.1 event interface exposes Request and Response but no cancellation or deferral operation. The shell workstream found no proven safe equivalent before document commit.

No speculative Stop-only or GoBack workaround was shipped: those do not establish that response content never committed or that the exact prior document survives. This is a second **unchecked parity gate**. The next implementation must choose and verify a native precommit interception/response strategy, retaining authenticated response provenance and the existing allowed-origin policy. Native regressions must cover admitted and refused challenge headers, unchanged prior document on cancel/refusal, return after unlock, and HTTP/HTTPS without granting page-script or frame headers authority. See `docs/round-26-shell.md`; no new runtime equivalence or test pass is claimed for this behavior.

The coordinator captured the refreshed six-path drift in `out/round-26-source-drift.json` and the full inventory in `docs/source-snapshot-round-26.tsv`. These source changes do not invalidate unrelated existing component tests, but neither new parity gate may be marked complete from those tests.
