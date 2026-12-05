# Development protocol harness

`fp-harness` is a portable development diagnostic for the Rust core. It reads one JSON object from standard input and writes one deterministic JSON object followed by a newline to standard output. It does not create a window, lock a computer, contact any server, install updates, or validate an operating-system lock. A Windows build is a diagnostic executable, not the FairPlay exam app.

Run locally with `./tools/cargo.sh run -p fp-harness` or build it with `./tools/cargo.sh build -p fp-harness --release`. On Windows use `cargo build -p fp-harness --release` and run `target\release\fp-harness.exe`. Supply stdin with a pipe or redirected file and close stdin after the object. No command-line arguments are needed.

Input is limited to 256 KiB, including whitespace. Unknown command fields, malformed JSON, trailing objects, invalid values and invalid proofs fail. Exit status is 0 for success, 2 for rejected input/proof/update, and 3 for output failure. Rejections return only a fixed error code; parser diagnostics never echo submitted data. Keys are supplied only through stdin, not argv. Key strings and the raw input buffer are cleared on drop; this is not a guarantee that a diagnostic process contains no transient copies. Do not put production secrets in checked-in examples or shell history.

Successful signing returns a signature, a SHA-256 digest of the exact protocol message, and an optional beat header. It does not echo the key, challenge, device identifier or attempt token. Verified responses expose only state, reason, signed deadline/server time and sanitized allowed sites. Unknown response fields and attempt tokens are not copied to output.

## Sign a Connect request

The `request.kind` is `attempt`, `ticket`, `leave` or `beat`. All take `device_id` and a nonnegative millisecond `ts`. Attempt takes `challenge`; the others take `aid`. Leave also takes `reason: "before_answering" | "offline"`.

For example, paste this development-only vector into stdin:

```json
{"command":"sign-connect-request","key":"vector-app-key-0123456789","request":{"kind":"ticket","aid":"da_0123456789abcdef01234567","device_id":"0123456789abcdef0123456789abcdef01234567","ts":1796342405000}}
```

The returned `signature` is `0cf18b70118ef6b60de4dd19924a2308c32fd8c0d7a69b7d91324f61da69bcb8`. Process tests compare all four request kinds against `fixtures/connect-v2-vectors.json` byte for byte.

For a ticket, the message ends in literal `locked`; for a beat it ends in `1`. The harness signing either message proves possession of the supplied key only. It does not prove lockdown. A real app must obtain the lock before it requests a ticket or sends locked beats.

## Verify signed state or creation

```json
{"command":"verify-connect-state","aid":"da_0123456789abcdef01234567","nonce":"state-nonce-0002","key":"vector-app-key-0123456789","response":{"state":"ended","reason":"time_limit","deadline":1796353200,"server_time":1796353201,"nonce":"state-nonce-0002","allowed":[],"proofs":["fb9029f6f7a90ede9411c80073fe6dba587b2df09c94b7f9786366d4f83c717a"]}}
```

For creation, use `command: "verify-connect-attempt"` and `ts` instead of `nonce`. Supply the complete creation response; it must contain matching `attempt_id`, `nonce` equal to decimal request milliseconds, and a valid proof. The placeholder attempt token in the shared vector is not authenticated by this command: it verifies the signed state portion only, and future transport must separately validate the returned token. Any state verification failure exits nonzero with `invalid_proof`.

## Inspect update policy

```json
{"command":"inspect-update","server":"https://exam.example.edu/","current":"0.8.0","response":{"latest_version":"0.9.0","min_version":"0.8.5","feed_url":"/updates/windows/","setup_url":"/updates/windows/FairPlay-Setup.exe"}}
```

The output contains parsed versions, accepted URLs/hashes, `mandatory`, and `newer_available`. Rejected individual URLs/hashes become null or disappear from the package map, matching core policy. This command does not fetch the manifest, verify TLS, download or inspect an installer, or authorize installing it during an exam.

## Evaluate Exit using monotonic test times

```json
{"command":"evaluate-exit","locked_at_ms":0,"now_ms":60000}
```

This returns `leave_offline` because no signed state or busy contact was supplied for 60 seconds. Add `busy_at_ms: 59000` and it refuses instead. An optional `signed` object takes `aid`, `nonce`, `response`, `key`, and `received_at_ms`; proof verification is required before its state can influence the decision. `now_ms` must not precede lock/received/busy timestamps. The output is a policy result, not an unlock action. Offline eligibility still requires recording the pending leave durably before a real native unlock.

## Using this with a future local server test

A local test driver can start a copied/read-only-source FairPlay server with all database, cache, upload and bytecode files redirected inside the Rust workspace, send its locally configured app key to this harness through a pipe, and use returned signatures in HTTP requests. Keep the request timestamp, nonce, method, URL and attempt identity in the driver; never reuse a signature where the server requires freshness. Feed each received state/creation response back into the verifier with the original request nonce/timestamp. The driver must separately prove server replay handling, progress/leave races, HTTP/HTTPS site compatibility and native lock sequencing.

No server driver or full end-to-end flow is implemented by this harness. Its process tests cover stdin/stdout contracts, vector signatures, tampered proofs, redaction, update policy, Exit decisions, malformed input and the input-size bound.
