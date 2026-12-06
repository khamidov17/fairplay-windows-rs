# Round 6 accessibility hotkey recovery

`fp_core::accessibility` and `fp_windows::accessibility` port the Sticky Keys, Filter Keys and Toggle Keys hotkey behavior from C# `AccessibilityKeys`. They remain disconnected from shell lockdown activation; the native watchdog recovery path now restores the accessibility journal alongside its registry-policy journal. No shared-user accessibility setting was changed while developing or testing this slice.

## Preserved behavior

Only `HOTKEYACTIVE` (`0x00000004`) changes. A feature that was already enabled stays enabled. Each native setter obtains a fresh full structure, merges that single bit and calls `SystemParametersInfoW` with flags zero, without `SPIF_UPDATEINIFILE`. Filter Keys wait/delay/repeat/bounce values are preserved from the fresh getter. Every successful effect requires a subsequent getter confirming the intended hotkey bit.

The portable journal contains the three original hotkey booleans, exact owner PID/creation FILETIME, nonzero generation and three pending-restoration bits. A new disable first reads all originals, persists the snapshot and reads it back before any setter. Repeating a lock with the same binding preserves the first originals and durably rearms all restoration bits before disabling again. A different owner or generation is refused until the prior work is recovered.

Restore changes only the original hotkey bit, preserving the user's currently observed other flags. Each confirmed restored feature clears its own pending bit in the durable journal. Other failed effects remain pending and are retried later. A failed or uncertain persistence result stops further effects; reopening reads the actual committed state and retries idempotently. The journal becomes a durable protected `null` tombstone only after every pending bit is clear. A failed cleanup never deletes unfinished recovery information. This intentionally fixes the C# behavior that deletes its journal after attempted restoration even when Windows refuses a setter.

## Native ownership boundary

The Windows adapter borrows `ApplicationLease`, canonicalizes the requested directory and requires it to equal the directory owned by that lease. An exclusive `FileGate` covers each full journal/effect transaction. The dedicated `accessibility-state` record uses current-user DPAPI with entropy `fairplay-accessibility-hotkeys|v1`, the existing protected owner/SYSTEM DACL and atomic publication/readback primitives. Malformed, wrong-domain or unavailable records fail closed and are retained.

Normal restore requires the same live application owner's generation. Recovery additionally accepts a retained `ProcessWatch` proving the journal owner has exited; that held process identity supplies the expected PID/creation binding. A live owner cannot be restored through this path. PID absence, lookup failure or guessed owner data does not manufacture permission. The watchdog passes its retained dead-parent witness and generation into this path after the release-drain grace and application lease acquisition. Both journals restore independently, and either failure prevents a successful recovery exit. Subsequent-launch recovery without a retained witness remains unfinished, as does importing the old C# JSON journal.

The primitive SPI API cannot atomically update just one bit. The adapter minimizes the race by fetching the current full structure immediately before setting it and verifying afterward. Concurrent changes by another same-user process between those calls can still race. The existing protected-file helpers also retain their documented trusted canonical directory/ancestor-replacement limits. These boundaries must remain explicit in the integrated native owner transaction.

## Validation

Eight portable tests cover durable-before-effect ordering, failed/lying/uncertain journal publication, initial getter failure, partial disable and restore, per-feature retry, crash serialization/reopen, repeated lock after partial restore, owner/generation mismatch, dishonest effect readback, final tombstone failure, malformed records and preservation of unrelated flag bits.

Three Windows tests are authored. They exercise real DPAPI/file locking and directory ownership with an injected fake effect backend, including restart/relock/partial restoration and corruption/live-owner refusal. The native getter test checks real read-only SPI calls, structure ABI sizes and preservation of Filter Keys timing fields in an in-memory modification. No test calls a real SPI setter. Actual setter acceptance, crash recovery on a dedicated Windows account and full helper lifecycle integration remain pending. Primary parity rows are W26/W34; watchdog recovery also supports the still-incomplete W35/W36.
