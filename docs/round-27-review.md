# Round 27 independent review

## Scope and evidence

Read the current progress and coordinator CI report, inherited round-26 shell/updater/packaging changes, prior review, App contract and legacy component handoffs. The inherited changes were externally checkpointed while review was running; this reviewer performed no Git mutations, remote requests or source-sibling writes. No prohibited directories were read. Cargo execution is owned by the coordinator.

At review start the supplied native report covers `cece710`, checked December 7 at 16:21:19 CST: native validation fails, package succeeds. It does not execute the inherited round-26 fixes or this round. Successful cross-compilation cannot establish actual WebView2, PowerShell or physical-machine acceptance.

## Inherited shell fixes

Reviewed clear-only reentrant completion against `finish`, `poll`, ledger ownership and delete acknowledgement. The absent close closure during a reentrant callback now means its outer invocation is pending, not failed. First acknowledgement, initiating request acceptance, actual Close result, deadline and terminal cancellation still determine the result. Clear-only never removes the ledger. No blocker found.

Reviewed native fixture apartment/server/per-launch ownership and unwind behavior. The persistent outer profile is marked browser-requested before browser use, so uncertain shutdown retains it. Start-page readiness uses the actual production Start path and INIT handler; the negative case preserves missing-Start failure. No deadline extension or startup bypass was introduced. SelfTest-only visibility leaves the isolated desktop admission and unchanged input-desktop assertions intact. These are justified corrections but still require fresh Windows execution to establish they resolve the reported errors.

Navigation tracing is test-only; production handler-error diagnostics expose IDs and HRESULT, not page URLs. Existing failure propagation and cancellation-first behavior remain intact. No new blocker found.

## Inherited updater fixture

The active descendant-termination regression invokes exact ignored helper entrypoints deliberately; the parent test remains active. It still requires two actual job processes before production kill, confirmed termination, zero remaining job processes and host exit. The bounded Rust helpers remove the external cmd/ping dependency without relaxing acceptance. No blocker found; native execution remains pending.

## Installed-App cleanup race

Found a remaining race in the installed-App health fixture: its last child observation occurred before confirmed supervisor exit. The supervisor can still be in startup and create its desktop child after that observation. The fixture then waits for or forcibly stops the supervisor without another observation, leaving an untracked child while uninstall authority can remain true. The ordinary supervision loop adopts watchdog relaunches rather than directly restarting a child; that is distinct from this startup creation window.

Reported to the updater owner and coordinator. Required repair: establish a retained-handle, confirmed no-more-child-spawns boundary before the final observation, then clean every retained child with the existing identity proof and sticky uncertainty. Any supervisor stop, enumeration, identity or child-termination failure must refuse uninstall. Production-extracted regressions must cover a child created between earlier observation and supervisor stop, as well as stop/observation/cleanup failure. Final implementation review follows below when available.

## Source drift gates

Rechecked current read-only Mac consent/controller and challenged-response code against Rust core/guard/pane behavior. The documented conflicts remain: Mac session-wide explicit close consent includes later apps and empty-list entry, while current Rust retains the older listed-process contract; Mac cancels challenged responses before commit, while Rust observes a completed response notification. These cannot be marked complete from old-contract portable tests.

A safe consent migration must coordinate pre-lock copy/callback validation, session consent, per-effect process identity, refusal blocking, a separately authorized explicit force action and reset/generation rules. A blanket `may_act` change or automatic force escalation would not preserve source behavior. The precommit browser change needs an actual supported interception design and native HTTP/HTTPS tests; Stop/GoBack cannot prove that response content never ran or that the exact previous document survived. Current response filtering uses URI equality as a main-document approximation; new interception must distinguish actual frame/resource provenance, including same-URL subresource requests. This observation is an acceptance/design gap, not a claim of signature bypass.

## Round 27 fixes reviewed

Reviewed `Stop-AppHealthProcesses` and production-extracted PowerShell fixtures. The retained supervisor is stopped without descendant PID enumeration and must be confirmed exited before the final child scan. Failure is sticky and preserves the installation; already-retained children are still processed. Parent identity matching, retained child handles and observer uncertainty rules remain in force. Suggested an additional regression with a pre-existing retained child during stop/observation failures, because the first version's failure cases started with an empty child table. Actual PowerShell execution remains Windows-only.

Reviewed shell fixture changes moving JSON parse/assertions outside WebView2 callbacks. Callback bodies now record their result; the message-pump test thread parses/asserts after completion. Profile-cleanup acceptance additionally requires an observed true callback and removal of the owned ledger name, so moving the assertion does not weaken the test. No blocker found.

Reviewed the App E2E orchestration fix: a fixture-stop exception no longer prevents report persistence or the other transport's attempt. `cleanup_error` is recorded separately, the existing primary error remains visible, and cleanup failure still fails the overall run. The regression covers both successful and failed primary runs, two attempted transports, retained assertion counts and an overall nonzero result. No blocker found.

Found a separate adjacent cleanup gap in the shared E2E `Driver.stop`: `stdin.close()` occurs before its wait/kill cleanup. A buffered pipe-close failure can bypass driver termination and output-thread cleanup. Reported to the coordinator for a bounded fix/regression; the App report-preservation repair alone does not resolve that resource leak.

The coordinator repaired the shared driver cleanup gap. Input-close errors are retained while bounded wait/kill/reap and reader cleanup still run; failed kill still attempts final wait. A reader that remains alive makes cleanup fail and avoids a potentially blocking buffered output close. Reviewed five regressions, including a real local subprocess whose input-close wrapper raises after closure and whose exit, reader termination and output closure are then required. No blocker found; coordinator owns execution results.

Reviewed the shell owner's local-binding feasibility note for response interception. It identifies the available JSON event/method interfaces without claiming support for an untested Fetch method or navigation correlation. Readiness, main-frame identity, exact pause ownership, generation races and close/park settlement remain explicit prerequisites. No speculative interception code was introduced.

The updater added the suggested retained-child failure cases and deny-only process inventory checks. The precheck rejects an unexpected recovery helper; the postcheck rejects any remaining shell/helper or failed enumeration. Neither check grants process termination authority from a name match, and foreign same-name or incomplete rows still deny uninstall. Reviewed nine cleanup ordering/failure scenarios and eight inventory cases. No blocker found. These are fixture acceptance checks, not proof of arbitrary descendant containment or installed update/recovery success; PowerShell execution remains required.
