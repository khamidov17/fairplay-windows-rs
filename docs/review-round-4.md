# Round 4 focused review

Scope: interrupted work recovery, the reported WebView2 startup failure, profile cleanup, Windows certificate verification, policy journals/registry restoration, generic leave policy and CI test progression. This is component review, not whole-application acceptance. Windows execution is still pending for these changes.

## Findings corrected

| Finding | Correction and coverage |
|---|---|
| The shell admitted only `about:blank` navigation, whereas host `NavigateToString` uses an HTML data navigation before its final about:blank source. | One host-armed initial navigation, no redirects, captured navigation ID and unchanged completed/message source checks. Two portable regression tests; required real WebView2 smoke remains mandatory. This addresses a concrete startup defect; the reported Windows failure is not confirmed resolved until CI executes it. |
| Held directory handles denied rename but allowed writes; an empty directory could be changed into a reparse point during cleanup. | Parent/profile/traversal handles now deny write and delete sharing. Reparse checks and handle deletion remain; Windows tests check denied writer/rename, junction refusal and sibling preservation. Runtime compatibility of these stricter sharing rules remains a CI gate. |
| Closing before environment completion discarded the late environment without observing browser exit, while cleanup could still see a default successful state. | Cleanup is disarmed when environment creation starts. Late callbacks retain/register environment exit observation, never create a new controller after stop, and require an empty process collection or browser-exit acknowledgment. Unknown state fails closed and retains the directory. |
| A failed root deletion could discard its handle and make a subsequent cleanup appear successful. | Retain the root handle until checked handle deletion succeeds. Budget failure remains retryable and bounded. |
| A restored empty policy journal allowed the same process generation to be reused, allowing an old restore request to match a subsequent lock. | Apply requires a strictly increasing generation within the same PID/creation identity. A fault regression restores one lock, applies its successor and verifies the old owner's restore is refused. |
| A panic in a real-process Windows test could leak its child. | RAII child guard kills/reaps on unwind; the test child is a direct PowerShell sleep rather than a shell with an orphanable ping descendant. |
| Workspace tests aborted after a shell failure, hiding later Windows adapter results. | CI now uses `--no-fail-fast`; test failures still fail the step and block packaging, while all test executables can supply evidence. |

## Review allocation

The shell agent reviewed all shell/profile/navigation paths and independently reviewed Crypt32 ownership, bounds, exclusive roots and source parity. The TLS agent reviewed its native verifier and generated fixtures, then independently found the profile reparse race and reviewed its correction. The recovery agent reviewed policy mapping, native persistence and fault paths, then independently compared the generic leave table/routing with current C#/Mac code. The coordinator reviewed integration and the added code, found the early-close observation and generation-reuse issues, reproduced independent fixture validation and inspected final test/check/lint outputs.

## Trust and concurrency limits

- Certificate bytes must eventually come from the live TLS handshake and be verified before transmitting credentials. The standalone verifier is not a network client. It cannot make decoded JSON or a page-supplied certificate trustworthy. Windows chain policy does not request revocation, matching the current source contract; see `tls-round-4.md`.
- The policy journal is durable before effects, and restore drops entries only after exact write/readback. It is not an exam-release authority. A real host must use a canonical single journal path, retain application ownership, verify live lock generation/authority at release, integrate a watchdog and exclude old C# during migration. No registry policy is automatically activated by the shell.
- Recovery refuses corrupt data instead of guessing and deleting default settings. That is safe for this non-activating development host; a production emergency restoration path remains a required design and test gate.
- Generic proof triggers are trusted caller assertions, not cryptographic proof objects. Setup decoding does not authenticate a persisted self-start classification. Protected storage and verified matching authority must precede those APIs in actual integration. The current shell does not call them.
- Browser cleanup is bounded and refuses uncertain ownership/process state. Crash-left profile sweeping, migration and complete same-user filesystem adversary resistance remain open. The stricter sharing mode must pass the real browser smoke; a compile result is insufficient.
- Current C# UI sources changed during the round. Their unlocked-browser parking/15-minute lifetime additions are recorded as open parity requirements, not silently ignored or claimed implemented.

## Remaining gates

Live transport with proxy/PAC/authentication and cancellation, immutable release embedding, all exam/browser integration, keyboard/desktop/process enforcement, guard/watchdog/recovery, migration, managed outbox, updater/installer/feed, complete Windows/server end-to-end tests and measured production download/RAM remain unfinished. No installer or signed production package is produced by this checkpoint. There are no added TODO/stub bodies in the implemented paths, but absence of stubs does not imply missing features exist.
