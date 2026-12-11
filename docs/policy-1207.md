# Owner decisions of 2026-12-07 in the Rust app

Reference: C# `0bf990b` (and earlier same-day changes), Mac `a4da82a4c` and `709c9c852`.

## 1. Apps in the way are closed, never kept (resolves the Mac-consent vs C#-listed-process item)

- `PreLockChoice` is `CloseListed` or `NothingInTheWay`. `KeepOpen` is gone; there is no "lock without
  closing" in `fp-core`, `fp-app` (Connect, generic external exams, DKU OJ), `fp-shell` sheets or the About text.
- Explicit action authority (`fp_core::process_consent::ProcessConsent::record`): consent exists only after
  `CloseListed` with a non-empty list or `NothingInTheWay` with an empty one. `NothingInTheWay` with a listed app
  and `CloseListed` with none are refusals (hands-off). Under the polite policy `may_act` needs consent AND a
  readable process identity (pid and start time); the answer covers every app the lock itself classifies as
  blocked, also one that starts while the lock is on (Mac `watchLaunches`). Nothing is ever force-killed under
  the polite policy.
- With apps listed the question offers only "Close them and lock" and Cancel (default). With none, no question.
- The running lock's guard sweep and window hider apply the same authority, so a blocked app that starts during
  the lock is asked to quit at the next sweep (`process_guard` and `lockdown` tests).
- Not ported from the Mac: the lock-screen "Quit these apps now" blocking screen and force-quit after the answer.
  The Rust polite policy keeps its existing rule that an app which ignores the request is reported to the teacher
  and left running, never blocked or forced. Whether the owner wants the Mac blocking screen on Windows is open.

## 2. Opening a connected site's exam locks at once

With no app in the way `connect_begin` records `NothingInTheWay` and goes straight to attempt, lock and ticket;
no dialog is created.

## 3. One WebView2 profile for the site browser and the exam lock

- `ProfileKind::Connect`: the site browser, the exam view and its allowed-site tabs use the named profile
  `fpconnect` (normal, not InPrivate) inside the persistent main environment, so the HTTP disk cache survives runs.
- Portable rule in `fp_session::connect_profile`: personal data = all site data, service workers, download
  history, autofill, saved passwords, browsing history, settings (explicit kinds, never the disk cache). It is
  cleared before the first page of a run (first view to open) and when the last view closes. `close_action`
  ignores the caller's `wipe` flag: the exam lock never clears the profile; the exam view's close with the site
  browser alive clears nothing.
- The site browser is no longer wiped when an exam starts. It is parked (blank, muted, hidden, nothing running)
  while the lock is on and keeps the profile alive; Home's 15-minute park/reuse is unchanged.
- C# note: C# clears `AllProfile & ~DiskCache`. `AllProfile` (1 << 14) is a bit of its own, so that expression is
  `AllProfile`; whether WebView2 then keeps the disk cache is unproven. The Rust code lists the kinds explicitly.
  Whether the disk cache really survives a WebView2 clear of these kinds has not been run on Windows here.
- Gaps: at app exit the shell closes views without the async clear (the next run clears before its first page,
  as C# does after a crash). The native sequence (clear before first page, last close clears, sign-in carried into
  the lock, cache kept) is compile-checked only; it has not been executed on Windows by this change.

## 4. Challenged responses (Decision 4)

Mac `SiteBrowser.swift` cancels a final main-frame HTTP(S) document response that carries a challenge-shaped
`X-FairPlay-Exam` header (`decisionHandler(.cancel)`), whether its signed origin matches (lock question) or not
(refusal message); the browser stays on the page the student came from. The Rust app now does the same:

- The unlocked site browser pane (`ViewKind::Site`) enables CDP `Fetch` interception at the response stage for
  documents only (`fp_session::challenge_gate::enable_params`), after reading the main frame id; the pane's queued
  first navigation is held until that succeeded. Ordinary responses are continued untouched; frames, subresources,
  redirect hops (3xx with Location), non-http(s) URLs and malformed header values are never a page challenge.
- A challenged response is failed (`Fetch.failRequest`, Aborted), so its body never reaches a renderer and the
  previous document, form state and history survive. Only after the failure succeeded is the header handed to the
  signed challenge policy (once), and only if the navigation is still the live one and the pane is not parked.
  The cancelled navigation's failed completion is swallowed (no error page, no failure notice); the app ends the
  loading bar on the challenge itself.
- Fail closed: an unreadable pause event, a failed `Fetch.enable`/frame lookup, or a challenged pause that cannot be
  failed closes the pane through the ordinary failed-view path. The URI-equality `WebResourceResponseReceived`
  route is not used on a gated pane, so the challenge has one source.
- Cancel at the "close these apps" question leaves the site page as it was (the message bar is cleared), as C# does.

Lock-time parking (coordinator decision of 2026-12-11, Mac parity): the site pane is still parked (hidden, blank,
nothing running) while the lock is up, but it remembers the http(s) page it showed (`Pane::park_resuming`; a
cancelled challenged navigation never changed the document, so this is never the challenged URL). When the exam ends
the app shows the site view again (`site_show_after_lock`) and the pane returns to that page with
`location.replace`, so the return adds no history entry (a plain navigation is used only if the blank page is still
loading). With no prior page the start page is shown. Home's park is unchanged and remembers nothing.
