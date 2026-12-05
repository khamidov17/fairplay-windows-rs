# Windows native lock persistence

Round 2 implements `fp-windows::native_store`. The C# sources are `src/FairPlay.Shell/NativeLockStores.cs` and `src/FairPlay.Core/NativeLockState.cs`; policy reconciliation remains in `fp-core::native_lock`. The bounded C# JSON codec is portable `fp-core::native_lock_json`. DPAPI, file-lock, ACL and atomic-file operations are shared internally in `fp-windows::protected_file` with the Connect pending-leave adapter.

The adapter is infrastructure, not an exam release path. Windows shell, authenticated context integration, actual boot/session clock acquisition, watchdog recovery, migration and end-to-end release remain unimplemented.

## Stored representation

The protected file uses Windows current-user DPAPI with the exact C# entropy `fairplay-native-lock|v1`, UI forbidden, and PascalCase version-1 JSON. Dates use Unix seconds with millisecond precision, byte arrays use base64, and optional older C# fields have defaults. A bounded decoder validates lock identity, versions, numbers, verifier lengths/iterations and the guess-log bound before returning state. Exact semantic round-trip is required before any write; serialization cannot silently discard precision.

The secondary copy is the C# `state` REG_SZ value under a caller-supplied HKCU key. It always strips the verifier, verifier signature, verifier creation time and boot identity, including when reading a hand-edited value. DPAPI protection does not establish server authority: another program under the same account can use DPAPI. The signed-verifier/context trust policy must still authenticate any proposed release.

Plaintext bytes and DPAPI output buffers are cleared after use where explicitly wrapped. The owned state and serializer's intermediate strings are ordinary Rust allocations; this module does not claim complete memory erasure of all verifier copies.

## Transactions and durability

Only a `NativeLockTransaction` implements `NativeLockStore`. Its lifetime holds an exclusive one-byte Windows file lock on the sibling `.gate` file. An engine must live inside that transaction for its complete read/count/compare/recheck operation. Use a fresh transaction and clock snapshot for each operation; the supplied reconciliation time is fixed for that transaction. Merely locking individual `load` and `save` calls would allow a second process to overwrite a guess count. Lock acquisition fails immediately on contention; thread-bound guards prevent moving native ownership across threads. Process termination lets Windows release the lock. The coordination file is retained, and opened without delete-sharing so a cooperating process cannot replace the lock while held.

All participants must use the same configured protected-file and registry paths. The old C# binary does not participate in this Rust gate: upgrade/install orchestration must stop the old process before migration. This module does not coordinate arbitrary callers intentionally choosing different paths for the same registry key.

The protected copy is written first to an exclusive random temporary file, flushed, moved with replacement and write-through requested, then decrypted and compared on readback. The new file and coordination file receive a protected DACL granting the owner and SYSTEM full access, set on their open handles using explicit WRITE_DAC access. Existing parent and file paths containing reparse points are refused. Parent directories remain caller-configured and retain their existing ACLs; the runtime must place the store in its trusted local application-data directory. The adapter does not yet compare an existing file's owner with the current token user; Owner Rights refers to the object's owner. Path inspection is defense in depth, not a complete race-proof filesystem namespace against a hostile same-user process.

The registry write is flushed with `RegFlushKey`, reread, stripped and compared. Both copies must succeed before an ordinary `save` reports success. If primary persistence fails, the secondary write is still attempted to retain the guess evidence. A `secret_lost` state is written only to secondary storage. Interrupted primary-first writes reconcile with the existing core generation and counter-maximum rules. Repair writes also require flush/readback success before the reconciled state can be used.

A missing or unreadable protected file with a readable secondary receives the existing loss penalty and loses verifier authority. A corrupt protected file with no secondary is an error, never evidence that no lock exists. An unreadable/malformed secondary is also an error. This is deliberately stricter than C#'s catch-and-return-null reads and best-effort repairs.

`clear` deletes the protected copy first, then deletes and flushes the secondary value, then verifies absence. It performs no OS unlock and accepts no proof; the future release coordinator must call it only after authenticated release and coordinate lock-marker/watchdog ordering. An interrupted clear retains a secondary lock and recovers conservatively. Hardware power-loss semantics, kill points during either write, and registry/DPAPI service failure still require real Windows fault testing.

## Anti-rollback correction

The portable merge now preserves `secret_lost` for the same lock ID and strips verifier/signature/boot when that loss is present. Otherwise restoring an older protected file could resurrect code authority after a prior load recorded secret loss. A different, higher-generation protected lock with a verifier can still complete interrupted fresh registration and keeps accumulated guess counters. This intentionally strengthens the C# source's same-ID merge behavior. A portable regression test covers both the refused same-ID restoration and the allowed fresh-ID transition.

`NativeExitEngine` retains the baseline behavior where a failed final counter-reset save does not reject a correct code after its attempt was durably counted. `Accepted` is a code-check result, not durable permission to release OS lockdown. The future release coordinator must perform its own live identity, trust, pending-leave and durable-release checks.

## Validation

Two portable codec tests exercise C#-shaped serialization and malformed/oversized records. Twelve Windows-only tests (including one subprocess helper) exercise DPAPI tampering, full dual-store readback, verifier stripping, missing/corrupt-primary penalty, rollback restoration, interrupted fresh registration, primary/secondary write failures, secondary corruption/type/size checks, protected readback without repair side effects, interprocess exclusion and forced owner termination. They use unique temporary folders and HKCU test keys and clean their own artifacts. The child process test helper does nothing unless its explicit test environment is set.

These tests are authored for the Windows workflow. Cross-compilation on macOS does not execute DPAPI, registry, ACL, rename, file-lock or process-termination behavior. Real Windows execution and review remain required before any runtime parity checkbox is ticked.

Observed local checks: all 26 portable native-lock tests and both codec tests passed. Windows all-targets `check` and `clippy -- -D warnings` passed after the shared-helper extraction and pending-leave adapter. Independent review then added one shared-helper DACL inspection test: the ciphertext and gate must have a protected, non-null ACL containing exactly owner-rights and SYSTEM full-access allow entries. There are 18 new Windows test functions including the subprocess helper; none has executed on this macOS host.
