# Round 6 focused review

The coordinator and three available subagents worked in separate file scopes, then rotated reviews across completed slices. The runtime permits four concurrent agents total. Reviews covered the additions below and their source mapping, error paths, bounds and tests; this is not a completed line-by-line review of a production application.

## Reviewed boundaries and corrections

| Boundary | Review and resulting safeguards |
| --- | --- |
| Windows CI fixtures and shell shutdown | Preserved production profile sharing while moving hard-link fixture setup; retained original startup deadline plus a separate browser-exit allowance; no deletion without browser exit; added controller-creation cancellation regression |
| Native dialogs and browser parking | Safe default Cancel/Keep working, monotonic countdown enforcement at action time, duplicate initialization rejection, no release authority in dialog results; blank-navigation ID/generation binding and distinct ready token on reuse |
| Managed sessions and driver | Private owner/binding/lock/request identity; immutable locked attempt; stale reply rejection; one-time request lifetimes; signed release evidence; original beat/offline-key request preservation across lock transition; secret wiping also on preflight error paths |
| Outbox and actual server scenarios | Durable CAS/readback before acknowledgment, immutable in-flight snapshots, captured credentials, bounded retry/auth refresh, permanent batch splitting and no deletion on ambiguous persistence; actual API evidence distinguishes driver simulation |
| Device identity and protected state | Canonical application-lease directory, stable migrated identity, no recreation of an established lost key, readback before success, redacted diagnostics and bounded secret records |
| Watchdog and helper creation | Retained creation-bound parent/child handles; exact inherited handle list and readiness bytes; parent death and pipe drain before recovery; EOF is not release; ordinary parent unwinding leaves recovery possible; startup failure kills only its own held child |
| Process observations and effects | Reobserve held creation/image/session/user identity; retained consent/generation; denied executable metadata cannot become allowed merely by a kept filename; polite mode never forces termination; bounded SID validation; asynchronous terminate result is reported accurately |
| Accessibility recovery | Snapshot before effects, retain original across relock, update only the hotkey bit, preserve unrelated flags, durable per-feature restore progress and no clearing failed recovery; watchdog attempts policy and accessibility recovery independently |
| Foreground, capture and Cisco trust | Own HWND/process/thread/property ownership, restoration on failure, scoped input attachment, fresh modal/VPN checks and retained verification evidence; Cisco publisher/chain/image checks preserve baseline revocation flags and do not claim positive runtime acceptance without an authentic fixture |
| Keyboard, mouse and clipboard | Tagged live probes, swallowed key/button-up bookkeeping across unlock, bounded worker stop, private-desktop tests; clipboard clear/sequence observation is atomic under its open handle, failed writes retain the original and unrecognized formats are explicit limitations |
| Screen measurement and preview | Verified PMv2 window/thread context; physical union and checked geometry; both client and outer coverage; readiness only after actual hook probes/capture/focus; safe early cancellation, late-ready cleanup, timer-only updates, bounded cleanup and final-timeout health recheck |
| Transport and update staging | TLS before credentials, deadline/cancel distinction, authenticated clock source, bounded HTTP/proxy parsing; bounded ZIP directory before allocation, duplicate/path ambiguity rejection, exact NuGet identity, held local file/ancestors and hash/gate rechecks |
| CI, package and measurement | All workspace targets remain in Windows checks/tests; recursive fixtures; x64 PE and ZIP hashes; development-only artifact metadata; idle sampling only after verified page readiness and normal cleanup; no release publication |

The preview review found and corrected a reversed coverage predicate, insufficient client-area checking, redraw-triggered repeated work, reentrant `RefCell` borrows, child-control keyboard routing, cancellation conflated with setup failure, and a timeout fast path that could otherwise accept stale health. The resulting native path remains a development preview; it does not activate an exam or imply signed release authority.

The helper-launch review corrected mutable attribute-list pointer provenance and command-line size checking before growth. Its file/hash trust requires a caller-supplied trusted build pin; production embedding is still missing. Successful launch alone does not integrate the helper into a full exam transaction.

## Explicit limits

The native effects are not yet combined into a production lock/restore transaction. Remaining work includes separate desktop ownership, complete guard supervision/relaunch/RunOnce, production config/helper pins, C# exclusion/migration, browser/frame provenance, strict sign-in routing, bridge integration, pending/offline replay, complete clipboard formats, process/UWP/relaunch behavior, durable sealed answers, event worker, installer and updater download/apply.

The Windows tests added this round have cross-target compilation evidence only. Previous passing CI tests are described in [validation](validation-round-6.md); their result must not be generalized to newly added code. Focused review found no remaining concrete defect in the reviewed final slices, but cannot establish Windows scheduling, API behavior, hardware support or whole-app security without runtime evidence.

No source sibling, deployment host, server installation, GitHub setting, git metadata or production configuration was modified. All runtime fixtures are local development artifacts. See individual component documents for source filenames and narrower remaining parity items.
