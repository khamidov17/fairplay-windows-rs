# Policy journal and registry recovery, round 4

The recovery component implements the 15 HKCU policies in the current C# `src/FairPlay.Guard/PolicyJournal.cs`. It is a library foundation only. The development shell does not apply these policies; no watchdog, desktop, keyboard hook, emergency recovery UI or release integration is implied.

## Portable transaction

`fp-core::recovery` maps a closed enum to the baseline registry paths and DWORD values. Journals contain a version, PID, process creation FILETIME, generation and the exact prior type and bytes (or absence) for each selected value. No journal may name an arbitrary registry path. JSON and value lengths, duplicate policies, unknown fields, invalid owners and unknown versions are refused.

An application snapshots every selected value before its first registry effect, saves the complete journal and requires an equal readback. A pending journal refuses reapplication so already-disabled values can never replace the genuine prior state. The owner is checked before each write. Individual effect failures are counted and remain recoverable.

Restoration requires an exact PID/creation-time/generation match with the loaded journal and an authorized current or confirmed-dead owner. Unknown liveness and a different live process refuse restoration. Every original value is written and read back. Only successfully restored entries are removed; failed entries remain durable for retry. The empty journal is retained after success, avoiding a delete-before-durability ambiguity. A subsequent apply in the same process identity must use a strictly higher generation, so a delayed restore for the previous lock cannot match a new lock. Failed final persistence reports failure and leaves recovery retryable.

The thirteen portable tests cover raw registry types/bytes/absence, snapshot errors, failed persistence and readback, stale owner/generation, mid-transaction ownership loss, partial application/restoration, retry, journal bounds/corruption and the baseline policy list.

## Windows adapter

`fp-windows::recovery::WindowsPolicyJournal` borrows a held `ApplicationLease`. Every public operation obtains the protected-file byte lock; the lock spans the entire snapshot/apply/restore operation rather than just JSON writes. The adapter is private, preventing callers from invoking registry effects through an unlocked transaction.

The journal uses current-user DPAPI with the distinct `fairplay-policy-recovery|v1` entropy, owner/SYSTEM file ACL, bounded reads, flush/replace/readback and reparse checks supplied by `protected_file`. Registry operations preserve raw kinds and bytes without expanding strings, create keys only for writes of present values, and flush the key before reporting a successful effect. Reads of missing values remain distinguishable from access failures. The application process identity comes from the held lease, and other process identities are checked using a real process handle and creation time. Access-denied/unknown observations never mean dead; PID reuse does mean the historical owner is gone.

Four Windows tests are configured by the normal workspace test discovery. They exercise all 15 mapped policies beneath a unique `HKCU\Software\FairPlayRustTests\Recovery` subtree, never the actual desktop-policy keys. Tests cover exact type restoration after reopening, locking and stale generations, corrupt/wrong-domain storage and actual live/dead/PID-reused identity observations. Their Windows runtime result awaits coordinator CI.

## Differences and remaining acceptance gates

- The baseline swallows a journal write failure and may continue applying policies. This implementation refuses every policy effect unless durable snapshot readback succeeds. A failed initial snapshot aborts the operation rather than skipping that policy silently.
- The baseline clears known default values when a journal is corrupt. This library refuses corrupt journal data and does not guess prior settings. Production integration still needs a reviewed, explicit emergency restoration path for corrupt/missing recovery data; the development shell does not enable policy effects.
- The app must select a single canonical journal path in its trusted storage directory, never open alternate journals against the same policy keys, exclude the old C# app during migration, and keep the lease through all startup recovery and exam effects. File ACL/DPAPI and cooperating-process gates are not a complete defense against a hostile process running as the same user.
- This is not an authorized exam-release mechanism. The caller must validate release authority immediately before restoration and connect crash restoration to its watchdog. A policy journal cannot authorize clearing native locks, pending leave or server state. The current-process observation establishes identity only; it is not a generation capability or release proof. The caller still owns the live lock generation check.
- Accessibility flags, elevated machine policy, taskbars, hidden windows, desktop switching, input hooks, guard/watchdog inherited release channels, startup registration, old-format migration and power-loss/hardware tests remain unimplemented here.
- No new policy code runs automatically from the development shell. Native tests and Windows cross-check results are recorded by the coordinator in the round validation report; actual Windows runtime acceptance remains pending.
