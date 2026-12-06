# Mac 0.9.0 Connect parity inventory

Source read on 2026-12-06 from the sibling `fairplay` checkout. Source paths below are relative to that checkout. The binding specification is `docs/connect-v2.md` amended by **all sections A–Q** of `docs/connect-v2-security.md`; v1 continues for teacher-owned exams where v2 does not supersede it. This is an implementation checklist, not a claim that the Windows app is ready. An item is checked only for the explicitly named portable behavior implemented and tested here; all native integration and end-to-end work remains unchecked.

## Portable behavior completed in round 1

- [x] App-key request strings and signatures: `connect-attempt`, `devticket` with literal `locked`, `devbeat` with literal `1`, and `devleave` with reason. Device header and bearer transport are still outstanding. Evidence: `crates/fp-core/src/connect/wire.rs`, `connect_wire::request_messages_and_signatures_match_server_vectors`; source `mac/Sources/Proctora/DeviceExam.swift`, `docs/connect-v2-vectors.json`.
- [x] Signed state and creation-answer verification binding attempt, state, reason, deadline, server time, request nonce and allowed-list digest. Raw allowed data is verified before parsing; missing/null is empty, maximum 32, malformed types refused; creation must echo its request timestamp and attempt id. VerifiedStatus cannot be constructed outside its verifier. Evidence: `connect_wire` state/creation/malformed tests; source `DeviceExam.swift`.
- [x] Allowed-list digest: lowercase, deduplicate, byte-order sort, comma join, SHA-256 hex, including empty-list vector. Evidence: `connect_wire::sorted_lowercase_deduplicated_allowed_hash_matches_server`.
- [x] Fresh request timestamps despite duplicate or rewound wall-clock readings; overflow refuses. Evidence: `connect_wire::each_request_has_a_new_timestamp_even_when_wall_clock_rewinds`; source `RealDeviceAttemptAPI.nextTs`.
- [x] Challenge header shape/length/character checks and origin comparison before prompting; no local claim of site-signature authenticity. The server alone possesses the site's challenge verification key. Evidence: `connect_urls` header/origin tests; source `mac/Sources/LockCore/ExamHeader.swift`.
- [x] Safe fairplay custom-scheme target extraction: one URL, HTTP/HTTPS, no credentials/fragment/control/backslash/oversize target. Evidence: `connect_urls::custom_scheme_links_accept_one_clean_web_target`; source `FairPlayLink` in `ExamHeader.swift`.
- [x] Ticket target must retain exact scheme, host and effective port. Raw ticket reconstruction retains original query bytes, strips old encoded/unencoded fp_ticket names and fragment, and requires challenge origin match; fallback URL remains same-origin. Evidence: `connect_urls` ticket tests; source `DeviceExamWire.ticketAccepted/ticketAddress`.
- [x] Canonical origins handle IPv6 compression, browser IPv4 forms and default ports, preserve HTTP versus HTTPS, refuse non-IP numeric-ending hosts. Evidence: `connect_urls::canonical_origins_include_scheme_and_port_and_browser_ip_forms`; binding source security section P.
- [x] Exit decisions use only verified state and monotonic elapsed time: started → 10 second confirmation; progress → refuse; submitted/ended → immediate authority; signed deadline → time limit; 60 seconds without verified state or 429 → offline eligibility. Creation's signed deadline survives failed polls. Evidence: `connect_exit` six tests; source `mac/Sources/LockCore/ExamExit.swift`, `DeviceExamRun`.
- [x] Leave response policy: 409 refuses, 429 refreshes contact and refuses, unsigned/unreachable before_answering does not leave, offline network failure may proceed to the persistence gate; signed progress refuses. Evidence: `connect_exit::leave_conflict_and_busy_never_unlock_and_offline_requires_persistence`. **Round 2 implements the coordinator persistence gate with injected-store tests and a Windows DPAPI adapter; Windows runtime integration remains unverified.**
- [x] Pending-leave record schema/token checks, reason enum, signatures made at delivery time, removal eligibility only on 200/409. Evidence: `connect_wire::pending_leave_is_signed_at_delivery_and_only_acknowledged_on_200_or_409`; source `PendingLeave.swift`, `DeviceExam.swift`.
- [x] AllowedSites portable policy: exact/www-twin and wildcard label boundaries; public/shared-hosting/country-code/Blogger wildcard denial; plain names only, no IPs; normalized/deduplicated entries, HTTPS/default-port frames, about:blank/srcdoc helper. Evidence: `connect_scope` allowed-list tests; source `mac/Sources/LockCore/AllowedSites.swift`.
- [x] ExamSiteScope production policy: exact HTTP exam origin only, no HTTP www twin, no upgrades/downgrades or HTTP companions; HTTPS exam www twin matches source; declared companion/default sign-in hosts and signed-list replacement. Evidence: `connect_scope` HTTP and declared-site tests; source `ExamScope.swift`.
- [x] Strict SignInScope: main-frame versus frames, pending redirects tied to navigation identity and native confirmation, sources for links/forms, POST-only SAML bindings, three form-host cap, form-entered chains versus redirect-entered chains, tenant link blocking, controlled IdP-to-declared-IdP/Duo hops, reset on exam commit, navigation cleanup, wipe-host accumulation. Evidence: `connect_scope` chain/tenant/authority tests; source `SignInScope.swift`, `ConnectV2ScopeTests.swift`.

## Round 2 portable lifecycle and server evidence

- [x] Request-owner/generation binding, nonce echo, bounded response parsing, timeouts, serial polling, native-lock acknowledgment before tickets, three delayed ticket retries, confirmation recheck/cancel and one-shot release policy. Evidence: `connect/session.rs`, `connect_session` tests, `docs/connect-session.md`.
- [x] Durable-store contract and queue gates: failed writes/readback/CAS cannot authorize offline release; pending replay precedes new attempts; current record/token matching prevents stale acknowledgment deletion; corrupt/full stores fail closed. Portable fault-injection tests cover these rules. Actual Windows execution remains open.
- [x] Real copied-server HTTP and certificate-verified HTTPS flows with compiled Rust signatures, proof/Exit/update policy and the persistent coordinator. Evidence: `tools/server-e2e.py`, `docs/validation-round-2.md`. Lock acknowledgments and the coordinator store are simulated. This does not check off any actual browser/desktop flow below.
- [ ] Windows DPAPI pending adapter runtime acceptance, legacy plaintext migration, cross-process whole-app ownership and durable timestamp continuity across restart. Adapter exists and tests cross-compile; it is not connected to a shell.

## Unimplemented app requirements

### Start screen and unlocked browsing

- [ ] Native start page, URL input with Return, address validation errors, recent/frequent site cards, search/quick links, private mode, device test, About/update, and Open my FairPlay exams/back-to-start. Sources: `mac/Sources/LockApp/StartViews.swift`, `mac/Sources/LockCore/URLNormalizer.swift`, `TopSites.swift`, `mac/Sources/Proctora/MainWindowController.swift`, `ProtectedBrowser.swift`.
- [ ] Typed explicit HTTP remains HTTP; bare normal hosts default HTTPS; bare loopback defaults HTTP; IDN/punycode, intranet single-label rules, port validation. The lower-level web URL validator implemented in round 1 does not replace the typed-address normalizer.
- [ ] No FairPlay account needed for v2; connected and unconnected websites both open unlocked with address bar/Back and no unconnected-site pop-up. Source: `MainWindowController.openTypedSite/showSiteBrowser`.
- [ ] Ask public site-status only for explicitly typed/deep-linked origin, never on every navigation; 600 second per-origin cache; no paths, queries or identities sent; unknown/429 silent; stale response must not update a different origin's badge. Source: `MainWindowController.checkSiteStatus/showCachedStatus`.
- [ ] Isolated unlocked browser data store, allowed normal browsing/upload behavior, origin-only recent/frequent-site recording; no exam page/challenge visits recorded. Source: `SiteBrowser.swift`, `MainWindowController.countVisit`, `TopSites.swift`, `RecentSites.swift`.
- [ ] Operating-system fairplay:// protocol registration, single-instance dispatch, and gate that cannot replace active/prelocked/attempt-bound/recovered/native/device-test/external exam state. Source: `FairPlayLink`, `SelfStart.mayStart`, `MainWindowController.mayOpenSite`.

### Start, lock and ticket sequencing

- [ ] Read X-FairPlay-Exam from native **main-frame navigation response only**; never page JavaScript, frames, or spoofed bridge messages. Validate challenge origin before asking. Source: `mac/Sources/LockApp/SiteBrowser.swift`.
- [ ] Explicit lock consent with Cancel default, list obstructing apps, close only listed apps only after affirmative close-and-lock choice, alternate lock-without-closing; never force-close unsaved work in generic Connect. Source: `ExamLock.swift`, `LockApp/LockSession.swift`, `PreLock.swift`.
- [ ] Drain pending leaves serially before creating any new attempt; refuse start while any remain, including delivery currently in progress. Source: `ExamLock.createAttempt`, `PendingLeaveStore.deliver`.
- [ ] HTTPS/pinned FairPlay API transport, request body validation, bearer attempt token, X-FairPlay-Device header, safe nonce generation, 60-second clock skew, no secrets in logs. Source: `DeviceExam.swift`, `Net.swift`, server routes.
- [ ] Validate create token/id before use; use signed state/deadline/allowed immediately; preserve reentry indicator and max_minutes metadata; failed/unsigned creation never locks. Source: `RealDeviceAttemptAPI.create`.
- [ ] Acquire actual Windows lockdown before signed ticket request; page must not load until valid ticket; send locked=true; no usable ticket exposed to page scripts. Source: `ExamLock.startSession`, security section A.
- [ ] Start state polls/beats during lock, one in flight, 5 second intervals, 8 second state timeout, no stale callbacks after release; ticket timeout 10 seconds and at most three attempts separated by 2 seconds for unreachable/429/5xx. Ticket failure keeps lock, shows retry/reopen, Exit follows signed state. Source: `DeviceExamRun`, `ExamLock.requestTicket`.
- [ ] Reentry notice, reused-attempt progress/deadline, native window ownership, update/Quit gating throughout selecting/creating/locked state. Source: `ExamLock`, `Updater.swift`, `AppDelegate.swift`.

### Locked browser and sign-in

- [ ] WebView2 hookup of scope decisions at action, redirect, response, commit and end; trustworthy navigation id/source security origin/method/main-frame classification. A portable unit test does not prove these APIs map safely to WebView2.
- [ ] Back, Forward, Reload, site name, elapsed/remaining time, always reachable Exit; accessibility/keyboard support; refusal text “This website is not allowed during this exam.” Sources: `LockApp/BrowserScreen.swift`, `LockSession.swift`, `LockController.swift`.
- [ ] Fresh exam profile separate from unlocked browser and other attempts; sign in inside locked view; isolate cookie/data cleanup across overlapping late callbacks. Source: `ExamLock.makeDataStore`.
- [ ] Native upload picker from any folder, upload only; block downloads, navigation downloads, drag/export/printing as specified; no new unmanaged windows. Sources: `LockApp/FilePanel.swift`, `BrowserScreen.swift`, `DownloadPolicy.swift`.
- [ ] Clipboard separation during lock and restoration after generic leave; no website data/answers/names/page text collected; navigation/event logging redaction. Source: `LockApp/Clipboard.swift`, Connect privacy specification.
- [ ] Real SSO flows across Duke/SSO, Microsoft, Google, Duo, Okta, Canvas, custom Shibboleth/SAML over HTTP exam and HTTPS sign-in; including frames and redirects. Pure scope tests cover decisions only.
- [ ] Release builds have no developer safety timer, arbitrary site override or loopback sign-in escape. Source: `ExamLock.options`, build profiles.

### Exit, offline durability, release and recovery

- [ ] Ten-second confirmation timer with Cancel/Keep working, re-evaluation at confirmation, native signed leave request and response verification, immediate state-driven end exactly once. No teacher Release/exit code for v2. Source: `LockApp/BrowserScreen.swift`, `DeviceExamRun`, `ExamExitRules`.
- [ ] Owner-only atomic pending-leave storage (Windows ACL/DPAPI decision), fsync/atomic replacement, schema validation, deduplicate by attempt, maximum 20 records; write before any offline unlock and refuse offline unlock if save fails. Source: `PendingLeaveStore`, `ExamLock.examHooks`.
- [ ] Replay pending leaves on launch, every usable network change and before new attempt; fresh timestamp/signature on each send; single serial delivery; retain on network/429/5xx, delete on 200/409; waiters complete after delivery, not before.
- [ ] Pending reasons on early window/load/Exit/safety failure and early leave; omit when signed end/deadline/submitted or confirmed leave already recorded. Source: `DeviceExamRun.pendingLeave`, `ExamLock.willUnlock`.
- [ ] Genuine lockdown release without trapping user on a vanished window; no page/detection/error path invents authority; ticket/open failure does not unlock a reused progress attempt. Source: `LockSession.swift`, `ExamLock.swift`.
- [ ] Gentle release: keep exam page loaded hidden/covered for 60 seconds, then stop/close/wipe only its isolated data store; never about:blank/immediate wipe; v1 leave marker crash recovery finishes authorized leave without relock, 10 second wipe timeout. Sources: `LockApp/LockSession.swift` PageHold, `Proctora/GentleLeave.swift`.
- [ ] Windows crash/watchdog marker semantics for v2, pending leave and authorized gentle release must be reconciled with the C# native lock marker; tests must prove no stale attempt resurrects and no active attempt loses enforcement.

### Remaining v1 compatibility

- [ ] Teacher-owned generic website bridge fields kind/exam_type/site_state/sign_in_hosts with fail-closed defaults (unknown type supervised; unknown state connected), server-main-frame-only in-memory student token. Source: `docs/connect-v1.md`, `docs/connect-bridge-vectors.json`.
- [ ] V1 connect-ticket request (student/session/app key/locked beat), same scheme/host/port/**path**, nonempty fp_ticket, no fragment/userinfo; one retry with fresh timestamp. Source: `Proctora/ConnectTicket.swift`, `ConnectTicketTests.swift`.
- [ ] V1 LeavePolicy immutable setup captured once: connected/registered refuse Quit for all exam types; practice wait/home warning/supervised ask teacher; detections never exceed Quit; only signed hand-in/server end/teacher release/exit code prove release. Source: `LeavePolicy.swift`, `LeavePolicyTests.swift`.
- [ ] Prelock requires reachable teacher release or stored offline verifier where needed; crash relock only attempt-bound, not self-started; v2 start supersedes v1 typed-unconnected lock flow. Sources: same.
- [ ] V1 signed hand-in verification, finish-page merely presses Quit, unsigned connector hint/page claim never unlocks, 10-second auto-Quit/Keep working. Source: `ConnectSafetyTests.swift`, `ConnectPureTests.swift`, `LeavePolicy.swift`.

## Server and connector obligations to test locally, not rewrite

The Rust client does not implement site-owner dashboards or reverse-proxy learning. End-to-end tests must nevertheless verify compatibility with their results:

- [ ] A: ticket issued only after locked signature; beat/device headers; check expires after 30 seconds; single-use ticket.
- [ ] B/I/M: submit proof comes only from accepted kit/builtin/activated exact learned rule; progress required where specified; no unlock for generic/probable/autosave/sign-in/root/page-turn matches; candidates require two distinct devices/attempts and age over 60 seconds.
- [ ] C/K/P: offline trace, NEW reentry after early end/submission, reused stale open attempt marked reentry, unique active attempt under concurrency, cleanup of old duplicates.
- [ ] D/L: first write and WebSocket count progress; first write held until committed progress acknowledgment; leave/progress race cannot admit answers then end before_answering; late progress cannot resurrect ended attempt.
- [ ] E/N: exam key cap/expiry, owner exceptions, revision sync and pagination; client uses validated safe identifiers only.
- [ ] F/K: valid-per-device and invalid-per-IP limits, 429 treated as reachable/retry by app.
- [ ] G/J/O/P: challenge exact canonical origin, signed allowed digest, exact HTTP versus HTTPS sites, default-port/IP normalization, Moodle query-preserving ticket.
- [ ] P: ticket, beat and leave signature replay resistance for 120 seconds; pending leave signed when delivered; cross-worker replay store.
- [ ] H and privacy: app uses configured FairPlay server URL only; no Host-derived endpoint, site secret, website answers or login credentials in client logs.

- [ ] Q: new exams default OFF; refusal codes `exam_off`/`exam_ended` create no native lock; teacher end caps the signed new-attempt deadline; OFF or later configuration changes never release or rewrite a surviving attempt, and same-device reuse remains possible. Actual connector protected-key persistence and timed-window behavior need browser/connector tests.

Sources: `server/app/connect/{device,v2,service,allowed,exams}.py`, `server/tools/connect_v2_vectors.py`, `server/tests`, `e2e/connect_v2_e2e.py`, and binding docs sections A–Q. Exact local test routes/fixtures need the phase-4 inventory; no server was run in round 1.

## Deliberate hardening and evidence limits

- `web_url` rejects backslashes, empty userinfo, port zero, controls and whitespace before the URL parser normalizes them. Challenge origins additionally reject queries/fragments/credentials. Swift's origin helper is less explicit; these checks implement the binding origin/privacy rules without broadening trust.
- Signed time fields must be integer JSON, nonnegative, and reason must be string/null with no delimiter. Swift NSNumber conversion can truncate other numeric forms; strict Rust parsing fails closed.
- Production scope has no Mac loopback-to-other-loopback HTTP development exception or configurable test sign-in hosts. Use test fixtures on the exact HTTP exam origin and HTTPS SSO, or add a separately gated development policy later.
- `VerifiedStatus` deliberately omits unsigned max_minutes metadata. Deadline is the signed authority. Token/reentry/max_minutes parsing belongs to the future attempt transport model.
- The wire ticket function is a pure builder and cannot establish that Windows is actually locked. Only the future orchestration may invoke it after lockdown success; this invariant remains unchecked.
- `ExamRun::receive_leave` returns policy results and records server acknowledgment; it performs no unlock or persistence itself. An offline `Left` must pass a durable pending-record gate before native unlock.
- AllowedSites keeps the source's bounded static suffix list, not a public-suffix service. Scope tracks source-compatible redirect semantics. Windows event classification and full network/browser tests are necessary before asserting equivalent security.
- `fixtures/connect-v2-vectors.json` is an unmodified copy of the provided source vector file. Current portable tests do not independently verify the connector's challenge HMAC (the app has no site secret), server replay database or server HTTP endpoints.

## Round-1 review record

Independent review found three parity defects before integration: custom-scheme host matching needed case-insensitivity, nested deep-link query extraction needed percent decoding without HTML-form `+` conversion, and SAML form decisions needed an authoritative frame security-origin override rather than the visible frame URL. All three are fixed. `crates/fp-core/tests/review.rs` covers uppercase custom links, preserved literal `+`, about:blank SAML with authoritative exam origin, and opaque security origin refusing borrowed top-page authority. `NavigationAction.source_origin` must be populated from the WebView2 security context when available; an opaque supplied origin intentionally suppresses the source-URL fallback.

Verification in this round: 30 Connect integration tests and four independent review regressions passed on macOS. Native `cargo clippy -p fp-core --all-targets -- -D warnings` passed. Windows target checks are tracked in root PROGRESS.md; no Windows UI, server end-to-end or release acceptance was performed here.

## Round-3 source amendment

The binding docs gained section Q (per-exam protection/times) during this round. See `source-refresh-round-3.md` and `source-drift-round-3-final.tsv`. The real local-server harness now covers teacher API activation and is expanded for off/reuse/end-time cases; full browser/connector/native acceptance remains unchecked.

## Round-4 component checkpoint

- [x] Portable generic v1 leave truth table, immutable bounded saved setup, self-start admission and origin-only routing implemented and tested against the current C#/Mac semantics. Eleven tests cover every detection/setup combination, teacher authority requirements, persistence, 64 admission combinations and malformed/routing inputs. See `generic-leave-round-4.md`.
- [ ] Generic v1 runtime countdowns/Quit sheets, trusted bridge/setup persistence, gentle leave/markers, browser-host wiring and native release remain outstanding. The above component check does not complete the v1 compatibility or full-flow gates.

Round-4 local real-server checks retain simulated lock acknowledgment and in-memory pending storage; they cannot validate the newly added Windows registry journal or standalone certificate verifier.

- [ ] Latest C# unlocked browser parking: Home stops/mutes and hides the browser, refuses while an exam lock is busy, reuses its profile for less than 15 minutes, and wipes it at the 15-minute boundary; exam, preview, reset and app-exit paths also wipe parked views. Hidden pages cannot begin an exam. Loading progress and unparked audio/airspace require Windows UI tests. Sources: `SiteBrowserCoordinator.cs`, `SiteBrowserView.xaml.cs`, `SiteBrowserConnectTests.cs`, `WINDOWS-MANUAL-CHECKS.md`; see `source-drift-round-4-final.tsv`.
