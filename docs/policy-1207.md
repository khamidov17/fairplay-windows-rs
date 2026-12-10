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

## 4. Challenged responses

C# does not cancel the response either: `SiteBrowserView` reads `X-FairPlay-Exam` from `WebResourceResponseReceived`
for the main-frame document, marks the page in flight (never recorded as a visit), hands the header to the signed
challenge gate, and the lock hides the unlocked view. The Rust shell already did the same; this change adds the
missing equivalent in the app: any page that carried the header (accepted or refused) is never counted as a visit
until the next navigation starts.

Gap, stated honestly: the challenged response body is still rendered in the unlocked browser until the lock covers
it, and the browser does not "stay on the page the student came from" (Mac cancels with `decisionHandler(.cancel)`).
WebView2's response notification cannot cancel or defer, and no Stop/GoBack/CDP workaround is claimed. The CDP
Fetch route in `docs/round-27-shell.md` remains the only candidate and is not implemented or proven.
