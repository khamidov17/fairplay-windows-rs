# Round 27 shell review

## Evidence and scope

Read the supplied `ci/LAST-RUN.md`, inherited shell diff, round-26 shell/source-refresh reports, `docs/team-app.md` and `docs/claude-ui.md`. The supplied native failure still describes `cece710`, checked December 7 at 16:21:19 CST. It predates the inherited real-Start-page fixture readiness and hidden SelfTest ancestor visibility fixes. No new native result proves or disproves those changes. During this review an external checkpoint incorporated the inherited working-tree changes; no Git mutation was performed by this workstream.

Reviewed controller creation/completion, pane navigation/response callbacks, profile cleanup callbacks, production INIT handling, hidden-desktop startup and popup/persistent fixture ownership. The existing explicit valid-HWND observation does not establish the internal cause of WebView2 `0x80070578`. No alternate controller flags, desktop switch, timeout extension, cleanup waiver or navigation-policy change was added without native evidence.

## Concrete fixture repair

`exercise_pane_close_failure` previously asserted cleanup success inside the completion closure invoked from the native COM callback path. A cleanup failure could therefore panic across the callback boundary rather than returning to the test's ordinary assertion/unwind cleanup. It now records the completion result, waits for that result plus drained pending controllers/deletions, and asserts success outside native dispatch. It additionally requires actual removal of that profile from the ledger. Missing completion cannot pass merely because the pending counts are zero.

The shared script-evaluation helper similarly retains the raw callback response and parses/asserts it only after returning to the outer test. Script-result validation is unchanged; malformed results now fail through ordinary Rust test cleanup instead of the native callback path.

These are test reliability changes, not a claim to repair the reported WebView2 runtime failure. The active popup regression exercises both helpers. Rustfmt and `git diff --check` pass; the coordinator owns combined Cargo verification. Actual Windows execution is still required.

## Challenged-response interception design boundary

Current `WebResourceResponseReceived` matching uses request-URI equality with `main_uri`. Equality does not establish native main-frame resource identity: a frame or fetch can request the same URL. The signed challenge and allowed-origin gates remain mandatory, but they do not turn that equality test into proof of a main-document response. The current notification also has no cancellation/deferral, so it cannot prove that challenged response scripts never execute or that the previous document survives.

A bounded candidate for native investigation is browser-managed DevTools Fetch interception at the response-header stage, with a native main-frame identifier and an outstanding paused-request record scoped to this pane and navigation generation. The existing WebView2 API surface already uses `CallDevToolsProtocolMethod`; this observation does not prove that every proposed Fetch method is supported by the installed runtime. A separate native prototype must establish support and event ordering before production adoption.

If supported, an actual challenged main-document response would be aborted through the paused request, before forwarding its header once to the existing signed challenge policy. Nonchallenged responses would continue as the original browser transaction. This avoids a second GET/HEAD or reconstructing POST bodies/cookies/authentication in a separate client. It must not enable a remote debugging port or page access to the DevTools channel. A passive notification, Stop/GoBack, or replacement page is not accepted as equivalent.

Required design decisions before implementation:

- Obtain authoritative main-frame/request identity from native browser events, including redirects; reject URI-only and page-script identity claims.
- Handle response failures, protocol method failures, unsupported runtime methods and malformed events without leaving an indefinite paused request or forwarding an unproven challenge.
- Retire paused-request ownership on pane close, park, renderer exit and navigation replacement; late callbacks cannot abort a newer navigation or trigger a stale lock.
- Preserve the original request method, credentials, authentication, TLS decisions, cookies, redirect behavior and body delivery for ordinary responses. Handle each pause exactly once.
- Keep frames, same-URL subresources, workers and popups outside the main-document challenge path unless independently identified and authorized.

Native HTTP and verified-HTTPS acceptance must start on a document with unsaved form/DOM state and a live identity marker, then cover GET/POST, redirects, frame/subresource same-URL collisions, valid/refused/malformed challenge headers, ordinary responses, authentication, late callbacks and unlock return. A challenged body's sentinel script must never execute; the prior document/marker and history must survive. Portable policy tests alone cannot close this gate.

## Next native run

Require the current popup/private cleanup regression and persistent restart fixture to pass with the real Start-page timer guard, and require the SelfTest to render on FairPlayCheck with the fresh visibility diagnostic, unchanged input desktop and confirmed profile cleanup. Retain the original failure evidence if these still fail; investigate the new phase/lifecycle/navigation detail rather than treating this static review as Windows acceptance.

### Local binding and integration feasibility check

Inspected the installed `webview2-com-sys 0.39.1` bindings: `ICoreWebView2::CallDevToolsProtocolMethod` (line 1455), `GetDevToolsProtocolEventReceiver` (1518), event-argument `ParameterObjectAsJson` (12682), and receiver `add_DevToolsProtocolEventReceived`/`remove_DevToolsProtocolEventReceived` (12903/12920). `webview2-com 0.39.1` supplies `DevToolsProtocolEventReceivedEventHandler` in `callback.rs` (403). These supply an asynchronous JSON channel and subscription lifetime; they do not supply a typed Fetch protocol contract, supported-method inventory, response-stage cancellation semantics or Chromium request-to-WebView2 navigation-ID correlation. No remote documentation or service was accessed.

Current integration constraints are concrete:

1. `PaneParams` carries view/filter/messages/private/clipboard values but no challenged-navigation capability. `PanePolicy` also lacks that capability. Interception must be explicitly selected for the unlocked Site document; blindly enabling it on every pane would affect hosted dialogs, managed exam requests and university authentication. `Shell::add_pane` is the appropriate source of the view-kind capability.
2. `Pane` currently releases queued navigation when document scripts finish registering. Fetch initialization and authoritative main-frame discovery would need a second readiness gate. A failure must reach the shell's existing failed-view path and close the partial controller; it cannot silently fall back to the current post-response notification while claiming suppression.
3. `navigation_generation` advances in WebView2 NavigationStarting. CDP pause events have different request identifiers. Attaching the currently observed generation alone is insufficient proof for a late response: a stale paused request can arrive after a newer generation starts. A native ordering/correlation prototype is needed before those values authorize challenge delivery.
4. `PaneEvent::Response` carries only header and URL. The production route and portable tests would need explicit single-delivery ownership tied to the admitted main-frame pause; the old URI-only callback must not remain a parallel challenge source.
5. Park, close and renderer failure must remove subscriptions and settle/cancel each owned pause before releasing its COM receiver. A fire-and-forget method callback is inadequate because failed abort/continue can leave a navigation hanging or cause a challenge to be forwarded before cancellation succeeds.

The local bindings establish that a prototype is technically expressible, not that the native behavior is valid. This workstream deliberately does not ship a protocol parser plus assumed methods as a completed interception path. A bounded Windows-only prototype and evidence of prior-document preservation are the prerequisite; its absence remains an explicit blocking parity item. The proposed test matrix above is still required before a production rollout, including unchanged NTLM/mTLS/cookie behavior and failed/unsupported protocol handling.
