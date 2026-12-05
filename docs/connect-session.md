# Connect attempt orchestration, round 2

`fp-core::connect::session` adds a portable coordinator around the verified Connect wire and Exit policies. Sources read for this slice are the current C# `src/FairPlay.Core/Connect/DeviceExam.cs` and `PendingLeave.cs`, Mac `mac/Sources/Proctora/DeviceExam.swift`, `PendingLeave.swift`, `ExamLock.swift`, `mac/Sources/LockCore/ExamExit.swift`, and server `server/app/connect/device.py`. The C# tree now contains the incoming Connect implementation; the round-1 absence must not be treated as current source evidence.

## Implemented boundary

- A controller owns one creation/attempt generation. Private controller identity and request sequence bind each callback, including unsuccessful and HTTP 429 callbacks. A successful creation verifies raw bounded JSON, attempt/token shape, echoed request timestamp and the existing state HMAC before offering `AwaitingLock`. The app key and active/outgoing bearer buffers are zeroizing; requests and releases have no Debug or Serialize implementation.
- `lock_established` is an explicit native-adapter acknowledgment. No ticket or state request is offered before it. It does not itself lock any Windows resource. Initial signed state retains its original receipt time across native preparation, so a reused deadline is not extended by preparation delay.
- Native-adapter acknowledgment is followed by ticket creation with `locked=true`, an attempt bearer and device header, and existing app-key proof. Accepted tickets preserve the exact exam query and origin for either HTTP or HTTPS. Retryable failures are bounded to three attempts separated by two seconds; other failures keep the lock. Explicit reopen starts a new retry budget.
- Poll requests contain a random 128-bit nonce and freshly signed beat. Only one poll is in flight and the next begins no earlier than five seconds after completion. Poll/leave timeout is eight seconds, ticket/pending-delivery timeout ten seconds. A response arriving at or after its timeout counts as unreachable, even if its proof or HTTP 429 is otherwise valid. Responses are checked against the active controller, attempt generation and exact request before any state/contact change.
- A coordinator state/leave response must echo the nonce as well as authenticate it in the HMAC. Parsing is bounded to 64 KiB before constructing JSON. Invalid/oversized/unsigned responses do not refresh contact or allowed sites. Host transport must enforce the same byte limit while reading; receiving a bounded slice is not a network allocation bound.
- Confirmation has a controller/generation identity and monotonic earliest time. Started state requires ten seconds; offline eligibility requires explicit confirmation with no countdown. Cancel invalidates the token. Sending re-evaluates the current state, so fresh progress refuses, and a fresh started answer cannot reuse a no-countdown offline confirmation. Sending leave invalidates an older in-flight poll, avoiding state regression from an old callback while leave is pending.
- Release is an opaque controller/generation-bound action issued once. The controller remains `Releasing` until the native adapter confirms release, blocking creation and ticket/poll actions during native cleanup. A native adapter must check `is_current_release` immediately before effect and own the matching OS lock. The core cannot prove that a caller actually installed or removed lockdown.
- An attempt whose native lock preparation fails can only be abandoned from `AwaitingLock`; it first durably records a before-answering leave. There is no general forced-unlock API in this coordinator.

## Pending-leave storage contract

`PendingLeaveStore` defines the injected storage contract. Round 2 also supplies `fp-windows::pending_store::WindowsPendingLeaveStore`; its Windows runtime tests are only cross-compiled here. `load` must return absent storage as an empty list and report unreadable/corrupt/authentication-failed data as an error. `compare_and_store` must serialize across processes, compare the complete prior record set, and return success only after atomically replacing and durably flushing an owner-only protected store. The portable module itself performs no filesystem operations; the Windows adapter remains unintegrated with an actual shell.

The queue rereads after every successful replacement. A write failure, compare conflict, false success, unreadable readback or mismatched readback prevents offline release. Callers can retry the offline action. Release is only offered after the exact pending record has been observed in durable readback. An acknowledged terminal leave needs no pending record.

Replay uses a captured batch and only one active request. Concurrent replay requests return Busy, and new creation remains blocked while a batch or request exists, even if a separate writer removed its current record. Each request gets a fresh nonce, increasing timestamp and signature at delivery, never the stored departure time. Only HTTP 200/409 can delete; network errors, 429, other HTTP statuses and timeout retain the record. Removal compares the complete record including token, reason and departure time: a late acknowledgment for an old token cannot delete a newer replacement for the same attempt. Removal itself must be durably confirmed before creation can pass the queue gate. Standalone `PendingQueue` users must share or synchronize the signing timestamp with other live API senders; its local counter alone only orders that queue instance. Across restart or multiple processes, a runtime must preserve or coordinate the last signed timestamp and authenticated clock while respecting the server skew window; random nonce alone does not make a leave signature unique.

Two deliberate stronger rules differ from the reviewed C#/Swift stores: damaged/unreadable/duplicate records fail closed instead of counting as empty, and reaching the 20-record cap refuses another record instead of dropping the oldest undelivered exit. Deduplication by attempt remains. This avoids silent loss of an offline exit; native UI must offer a clear recovery path for a damaged store.

## Review correction

A focused peer review found that the inherited portable `ExamRun::receive_leave`, like the inspected C#/Swift clients, treated every signed state except Progress as a successful recorded leave. A signed Started answer is not a terminal receipt. Server `attempt_leave` only successfully returns Ended/Submitted; it rejects a before-answering request that still remains Started. The Rust policy now updates contact/state but refuses both Started and Progress, and only Submitted/Ended sets `leave_recorded`. Regression coverage exercises signed Started for both leave reasons, ensuring no bypass of durable pending persistence or immediate release.

Self-review also found a timestamp-continuity issue between live leave and pending replay. Their wire signatures omit the random nonce, so independent request clocks could repeat the same signature when the wall millisecond repeats. The server rejects a repeated signature with HTTP 409, which pending delivery treats as acknowledgment even when an earlier request failed before its database commit. The coordinator now advances its shared request clock before pending signing. A regression repeats the exact live-leave wall time and proves both timestamp and signature change. Restart-time clock continuity still depends on authenticated clock initialization in the future runtime; the in-memory clock is not a durable server clock.

## Tests and limits

`crates/fp-core/tests/connect_session.rs` exercises HTTP/HTTPS creation→lock acknowledgment→ticket→progress→submission, stale controller/generation/nonce callbacks, stale busy contact, delayed deadline, confirmation cancellation and recheck, offline write failure and false-success readback, serial replay, fresh replay signatures under wall-clock rollback, 200/409 acknowledgment, replaced-token acknowledgment races, corrupted/capacity/CAS stores, ticket retry/failure, bounded/expired responses and failed native preparation.

These tests use a fault-injected in-memory store and synthetic signed responses. They do not demonstrate disk crash consistency, ACL/DPAPI behavior, an actual WebView2 frame, Windows lockdown, proxy/certificate/pin verification, OS callback scheduling, network-change notifications, or Windows restart recovery. `max_minutes` is deliberately absent from verified status because it is unsigned; UI display metadata remains a separate task. Request expiry is enforced on completion, but the host must complete each timed-out/canceled request with unreachable and continue driving timers; no async executor or OS timer lives in this crate. The UI must implement consent, visible Exit, countdown presentation, retry messages and reentry notice.

## Persistent development driver

`fp-harness` also builds `connect-driver`, a bounded JSON-lines process around the actual coordinator. It uses **simulated in-memory storage and simulated lockdown acknowledgment**, never an OS lock or production durable store. The parent local-server E2E driver can supply real HTTP/HTTPS answers through this process without reimplementing state policy in Python.

Input has a 128 KiB per-line limit, at most 4096 commands and 64 outstanding retained requests. Unknown/malformed commands produce short error codes without echoing input. The driver intentionally returns transport request fields, including bearer credentials, to its local caller; do not publish its raw output or use production credentials.

| Command | Fields beyond `command` | Result |
|---|---|---|
| `init` | `device_id`, `key`, optional `pending` array | Memory-only disclosure; initialize once |
| `create` | `page`, `challenge`, `wall_ms`, `now_ms` | Signed request |
| `lock` | `now_ms` | Simulated native acknowledgment; possible immediate release |
| `poll`, `ticket`, `pending` | `wall_ms`, `now_ms` | Request, or null after empty pending delivery |
| `reply` | `id`, nullable `status`, optional `body`, optional `wall_seconds`, `now_ms` | Consume saved request and verify against its exact context |
| `confirm` | `now_ms` | `earliest_ms` |
| `cancel` | none | Invalidate confirmation |
| `leave` | `wall_ms`, `now_ms` | Signed leave using saved confirmation |
| `evaluate` | `now_ms` | Possible one-shot release |
| `released` | none | Simulated native release acknowledgment |
| `reopen` | none | Reset ticket retry budget |
| `inspect` | `now_ms` | Phase, generation, Exit decision, allowed sites, reentry and pending count |
| `store-failure` | `enabled` | Inject memory-store write failure |
| `abandon` | `wall_seconds`, `now_ms` | Record failed native preparation before abandoning |

Every offered request has `{id, kind, method, path, bearer, device_id, beat, body, nonce, timeout_ms}`. The local transport chooses its loopback server base, attaches `Authorization: Bearer`, `X-FairPlay-Device`, and optional `X-FairPlay-Beat`, and sends the method/body. A release answer contains attempt id, generation and reason; it is followed by `released` only after the test has observed the pending record or terminal authority as appropriate. `now_ms` is a monotonic test clock; `wall_ms`/`wall_seconds` are Unix time and only feed request signatures or departure metadata.

A subsequent driver review corrected two test-harness liveness errors: capacity is now checked before any coordinator request mutation, and a reply rejected for reversed monotonic time retains its saved request so the caller can retry with the correct clock. The capacity invariant has a direct unit test; the persistent-process flow tests reversed reply recovery as well as confirmation, offline failed save, durable-gate simulation, replay, malformed input and line-size bounds. These corrections grant no new release authority.
