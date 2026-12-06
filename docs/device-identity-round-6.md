# Round 6 device identity

`fp_core::device_identity` ports the C# `DeviceIdentity`, `DeviceKey` and `DeviceBindingProvider` identity rules. `fp_windows::device_identity` supplies the Windows persistence and CNG integration. This is an inactive library component; shell startup does not call it. Existing installation migration still requires explicit coordination with the running C# app, which uses different exclusion primitives. W04 remains incomplete until that migration and actual Windows acceptance are tested.

## Identity and wire compatibility

The machine-bound ID is the first 16 bytes of HMAC-SHA256, encoded as lowercase hex. Its key is the 32-byte persisted secret; the message is UTF-8 `fairplay-device-v2|` followed by the machine identifier. MachineGuid is read from the 64-bit HKLM Cryptography key, with the computer name as fallback. Bounded malformed registry strings, embedded terminators and invalid UTF-16 are refused before fallback.

Legacy `device-id` text accepts a UTF-8 BOM and surrounding whitespace, then validates the existing protocol token bounds. Migration happens immediately. The 2027-01-31 UTC cutoff only permits retaining an unchanged, unstamped legacy ID when migration publication fails before that date. After the cutoff, or for an already stamped identity, failed publication is an error. Successful ID publication requires exact readback. The `.bound` stamp remains best effort as in the source; a subsequent launch derives the same ID from the same secret and retries as needed.

New installations use the existing CNG P-256 public-key-derived 40-character ID when the provider is available and do not create a legacy `device-id`. Provider failure is represented by a fixed `KeyFailure` category; `UNAVAILABLE_EVENT` names the baseline `device_key_unavailable` event. Delivery of that event through the real session outbox remains integration work. A legacy or machine-bound identity keeps its existing ID when a CNG key becomes available and binds the public-key identity separately.

The raw `device-key` format uses Windows DPAPI LocalMachine, exactly 32 plaintext bytes, and the existing entropy bytes `FairPlay.deviceKey.v1`. Newly published files receive a protected owner/SYSTEM DACL. Secret buffers are zeroized. Existing files are bounded and checked for regular-file/reparse behavior before use. No established corrupt secret is deleted or regenerated.

## Deliberate safety choices

Rust adds a versioned current-user-DPAPI record, `device-identity-state`, with entropy `fairplay-device-identity|v1`. It remembers identity origin and any established public-key binding. This keeps a new CNG-derived ID stable during a later provider outage. If an established CNG key record disappears, the adapter returns the same ID with `EstablishedKeyMissing` and no key; it never creates a replacement key. A preexisting CNG record with no known identity and an unavailable provider fails rather than guessing a fallback ID.

Malformed established records, invalid legacy IDs, corrupted or incorrectly sized DPAPI secrets, changed machine binding and changed CNG public-key binding fail without replacing the established identity. These are stricter than source paths that regenerate a corrupt secret or return a newly derived ID despite failed publication. Windows also refuses unavailable machine protection instead of silently choosing a weaker new plain ID. The portable legacy resolver retains the source's optional plain-ID path for explicit callers, with mandatory durable readback.

The application lease must be held for the component's lifetime; a second identity transaction uses a separate exclusive file gate. The component canonicalizes the requested directory and requires it to match the directory retained by the lease. No directory is selected implicitly and no actual user application data is touched by tests.

Publication uses a randomly named create-new file, protected DACL, full flush, write-through atomic move and exact readback. Secret creation never replaces an existing destination. ID and stamp publication retry three times with 50 ms delays. Failure after an uncertain publication is reported rather than assumed successful. The canonical record uses the shared protected-file transaction primitives.

These paths assume a trusted, single-owner canonical directory. The raw helpers check the parent and destination for reparses, but do not retain handles for every ancestor throughout publication. Hostile concurrent ancestor replacement by the same user is not fully excluded. Existing imported file ACLs are not rewritten merely by reading. Cross-account/machine migration behavior and exclusion against a concurrently running C# installation remain unverified. Do not activate automatic import until those boundaries are resolved.

Stable device IDs, key IDs, paths and resource strings are omitted from the new identity/process `Debug` implementations. The caller receives identity strings explicitly for the protocol, never through diagnostic formatting.

## Validation

Eight portable tests pass on macOS. They cover independent HMAC fixtures including non-ASCII machine identifiers, BOM parsing, immediate migration and the exact cutoff, failed/lying/uncertain persistence, stamp failure, optional plain fallback, immutable key binding, invalid/versioned records and diagnostic redaction.

Seven Windows tests compile with all-target clippy and warnings denied. They use only fresh owned temporary directories and software CNG keys: new-key identity stability under provider outage and missing key records; machine-DPAPI fallback, DACL protection and later CNG upgrade; C#-shaped ciphertext and legacy-file import; busy gates and corrupt established data; locked-file migration retry across the cutoff; eight-way no-clobber publication races; and actual MachineGuid/computer-name observation with malformed UTF-16 cases. Owned software keys are deleted during fixture cleanup. They require the coordinator's next Windows CI run for runtime evidence; no claim of Windows execution is made here.
