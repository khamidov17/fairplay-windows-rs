# C# policy journal restoration

The C# `PolicyJournal.cs` writes `policy-journal.json`; the prior Rust implementation only restored its DPAPI `policy-journal.dat`. The missing compatibility path could leave source-app policy values applied after migrating a crashed installation.

A bounded portable decoder now accepts the source PascalCase records, matches only the 15 known policy subkey/value pairs (case-insensitive), refuses duplicates and unexpected targets, and reconstructs REG_SZ, REG_EXPAND_SZ, REG_BINARY, signed DWORD/QWORD bit patterns, REG_MULTI_SZ and prior absence. It preserves the values actually recorded by C#; that source uses expanded registry reads, so an original expansion expression absent from its journal cannot be reconstructed.

The Windows journal restores the modern owner-authorized record first, then the legacy record under the existing application lease and file gates. It flushes and reads back every restored registry value; failures retain the complete legacy record for idempotent retry. Only an exact matching file identity and bytes can be deleted. No-follow ancestors, hardlink rejection and private state ACLs apply. Malformed, oversized or unreadable legacy records remain pending without guessing the original registry values or deleting evidence.

Normal startup, restore-before-apply, clean restoration, the standalone restore-only path and watchdog recovery now use this compatibility path. A live modern journal refuses legacy restoration. The shell single-instance and recovery operation/owner gates remain responsible for excluding a live exam; this method does not grant release authority.

Portable tests cover all supported kinds, signed extremes, absence, whitelist/duplicate refusal, malformed values and bounds. Isolated Windows registry tests cover restoration before a fresh Rust snapshot, corrupted-record preservation without registry changes, modern active-journal refusal and redirected-file preservation. Windows execution and cross-process C#/Rust crash migration acceptance still require CI and a disposable Windows fixture.

Machine-policy journals now read signed source DWORDs and the prior Rust unsigned representation with identical bit preservation, and write source-compatible signed values. Out-of-range numbers retain the journal without applying or restoring a policy.

Machine-policy effects are read back before success and before discarding recovery. Windows machine/window journals now use the shared private, bounded, no-follow file adapter; machine restoration removes only matching bytes and file identity. A reported successful registry call that made no observed change keeps its journal. Accessibility legacy reads are bounded to4096 bytes, reject hardlinks/redirects, hold the existing gate and remove only the exact restored record. Portable fault-injection tests and isolated Windows file tests cover these paths.
