# Managed exam driver and local-server scenarios

`managed-driver` is a bounded development JSON-lines process around `fp_core::managed_session::ManagedSession`. It has no network, browser, process lockdown, persistent store or physical device adapter. The Python scenario runner transmits the exact Rust-produced JSON body and equivalent bearer/session/version/platform headers to a copied local FairPlay server. This boundary is deliberate: it tests managed protocol and state, not a finished Windows exam application.

The driver constructs a validated configuration with signed verdicts required. Its fixed synthetic `https://127.0.0.1` address and public zero test pin are unused by transport; they provide no TLS evidence. Attestations identify the build as `dev`. The fixture server explicitly enables development mode with newly generated, fixture-only application credentials. Both the initialization reply and release acknowledgment identify native lockdown as simulated.

## Driver contract

Commands are `init`, `attest`, `bind`, `lock`, `beat`, `offline-key`, `hand-in`, `exit-code`, `reply`, `expire`, `release`, `inspect`, `seal`, `seal-upload`, `seal-reply`, `event`, `event-next`, `event-reply` and `clear`. Requests expose a development request ID, method, relative endpoint, exact serialized body and the headers needed by the transport fixture. Replies route by a retained opaque core request ID; callers cannot construct core request or release capabilities. A release intent does not itself unlock the simulation: `release` must consume a still-current permit and succeeds once. `clear` is explicit harness reset, not a production release path.

Input is limited to 128 KiB per line, 4,096 commands per process and 64 retained undelivered request generations. Unknown commands/fields and malformed JSON return fixed errors without echoing input. Backwards monotonic samples are refused. Expiry removes timed-out pending records in both the driver and core. Output includes credentials only in the explicit request object on the private harness pipe; it never reports the application key or accepted offline key. Input lines, serialized output, configured keys, bound-token input and parsed reply strings receive best-effort zeroization; no complete process-memory erasure is claimed.

Eight process tests cover exact attestation/heartbeat HMAC and request-header mapping, signed hand-in with one-shot release, stale binding/permit and request expiry, unsigned offline-key/exit refusal, malformed/oversized input and bounded retained generations with recovery, exact sealed payload/HMAC bytes plus replacement-safe acknowledgment across a harness reset, and event coalescing, credential refresh, in-flight retention, clear/retry and duplicate acknowledgments. These are process-level protocol tests using controlled fixtures; they are separate from the real-server scenarios below.

The sealed adapter uses the existing `fp_core::crypto::sealed::SealedAnswers` wire codec and a deliberately simulated memory queue, bounded to eight attempts with 32 KiB answer strings and sixty-four outstanding upload snapshots. Sealing requires a current simulated lock and a verified offline key; older client sequences cannot replace newer ones. Failed or missing transport acknowledgments retain the exact serialized body and original bearer/session binding. A successful status `200` removes only the generation actually uploaded, so a delayed older acknowledgment cannot delete a replacement even with the same client sequence. This follows `FairPlay.Shell/MainWindow.xaml.cs:UploadSealedAsync` and its sequence/proof identity check conservatively. Queued records survive `clear` within the process; they do not survive process exit and are not evidence of durable native storage. There is no simulated deadline expiry or fourteen-day archive policy in this adapter.

The event adapter executes the actual `fp_core::outbox` with an explicitly simulated in-memory CAS store. It retains the core 500-event/20-batch bounds, ten-second shortcut coalescing, captured credentials, request identities, 401 refresh, permanent-batch splitting and retry schedule. Event requests survive active-exam `clear`, and replies remove only their own retained opaque request. This verifies the wire/queue boundary; the separate Windows DPAPI outbox adapter is not exercised by this driver.

## Real copied-server bootstrap

`tools/managed-server-e2e.py` imports the existing `Fixture` and `Driver` helpers from `tools/server-e2e.py`. The only shared constructor extension is optional `students=()`, whose default preserves prior behavior. At most sixteen ASCII usernames of 3–32 alphanumeric/underscore/hyphen characters are accepted, with case-insensitive duplicate and `owner` collisions refused before any folder or process is created. Accounts are created by the server's existing `FAIRPLAY_INITIAL_USERS` mechanism using the same fresh fixture password. A Python constructor test covers eighteen invalid inputs and verifies no files/processes are created.

The runner uses actual login, teacher class creation, student class join, teacher exam creation/open, student challenge/start, answer save/submit, invigilator exit and teacher device-release APIs. It does not seed or mutate the database directly. Each HTTP/HTTPS run gets a separate copied server, SQLite database, upload/static directories, random app/server secrets, accounts and ephemeral loopback port. The existing minimal server environment, disabled GitHub update lookup, no proxy, no redirects, response bounds, process cleanup and loopback socket/DNS audit remain in force. The managed runner also installs the loopback audit in its own process. No sibling source file is modified or executed in place.

HTTPS uses the existing generated short-lived loopback certificate and certificate-verifying Python SSL context. It is genuine HTTPS to the actual server, but does not execute Windows Schannel/Crypt32 pinning. HTTP tests managed API protocol in the development fixture; this does not permit plaintext release API credentials or establish exam-browser HTTP parity.

## Scenarios

- Actual managed start accepts a Rust app attestation and refuses unsigned browser starts and nonce replay. The core refuses changing the locked attempt.
- A Rust-signed heartbeat is accepted by the server. The physical lock/check facts are explicitly simulated and include `simulated=1`; there is no claim that the PC is locked.
- An actual offline-key response with its proof deliberately altered is rejected. A fresh actual signed response is accepted; refreshed bearer credentials preserve the accepted key and do not trigger another request.
- Actual in-progress hand-in and an actual foreign student's unsigned 404 preserve the simulated lock. Real answer-save and submit APIs complete the attempt. Removing the proof from the actual submitted response cannot release; a fresh nonce-bound signed server receipt produces a current release permit that can be consumed once.
- Actual Rust sealed uploads preserve answer whitespace byte for byte. Changed proofs and changed answer hashes are refused by the actual server while the original queue survives. The unmodified upload submits the attempt, and teacher results confirm its grade, receipt and one sealed audit event. Identical retries return the same receipt; a successful older upload acknowledgment cannot remove a newer queued copy. Missing acknowledgment and harness exam reset preserve the queue; acknowledgment of the current copy removes it once. These cases follow `server/tests/test_s5_sealed_submit.py`; no database mutation is required.
- Actual event batches reach the server with the exact Rust body and session header. Teacher event APIs confirm coalesced detail and original timestamp. Events added during a request survive its acknowledgment. An actual 401 refreshes captured credentials from the same current attempt and the retry succeeds. A foreign student's actual 404 splits a batch; individual permanent refusals discard only their own entries.
- An actual wrong invigilator code returns a refusal without release; an actual correct code returns the Windows nonce-bound proof that the Rust core verifies before the simulated release.
- The teacher releases the actual device binding and a second Rust driver attests from a different device. The old session's real 409 heartbeat requests a signed hand-in check while retaining the lock. The actual signed `moved` receipt permits the old simulation to release.

Mutated-response cases are explicitly adversarial delivery injections against real server answers. They are not described as server-generated malformed answers. No fake API responses substitute for successful flow assertions.

## Running and evidence

Build `managed-driver` with the repository toolchain wrapper, then run:

```sh
python3 -B tools/test-managed-server-e2e.py
out/e2e-venv/bin/python -B tools/managed-server-e2e.py --source ../fairplay --driver target/debug/managed-driver
```

Use Cargo's actual binary path if its artifact layout differs. The runner stops below 2 GiB free and writes named assertion results plus per-copy source SHA-256 manifests under `out/managed-e2e-*`. Output reports no fixture passwords, bearer/session credentials, invigilator codes or offline keys. Round 6 verification completed:

- `cargo test -p fp-harness --test managed_driver`: eight process tests passed.
- `python3 -B tools/test-managed-server-e2e.py`: one standard-library test passed, covering eighteen invalid constructor cases. Cryptography imports are deferred until TLS certificate generation, so this isolation test requires no Python package installation.
- Initial real-server scenarios: 45 HTTP assertions and 45 HTTPS assertions passed in `out/managed-e2e-wexag6db/report.json`.
- Extended scenarios including sealed submission: 62 HTTP assertions and 62 HTTPS assertions passed in `out/managed-e2e-gs6db00l/report.json`.

- Extended scenarios including the event outbox: 76 HTTP assertions and 76 HTTPS assertions passed in `out/managed-e2e-yn7o766l/report.json`; current log `out/round-6-managed-server-e2e.log`.

Open boundaries include durable native lock/store integration, real Windows transport/desktop/keyboard effects, browser bridge provenance, restart/power-loss flows, native event worker integration, durable sealed submission/restart recovery and complete managed UI. This slice does not complete the whole managed-exam or end-to-end parity checklist.
