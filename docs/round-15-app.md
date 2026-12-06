# Round 15 App parked-browser authority

The source C# `Connect/SiteBrowserView.xaml.cs::Park` defines Home parking as stopping page work while retaining the warm process, cache and sign-ins. The Rust shell already fences callbacks once its pane is parked. App events already queued in the Host before the shell handles `ParkView` could nevertheless arrive after the App had switched to Home. `SiteState` retained the view identity and previously accepted those callbacks, including a Connect challenge, visit recording and popup navigation.

`fp-app/src/site.rs` now requires the visible Site screen for content/title/source/completion/challenge effects and synchronous browser policy queries. This prevents a queued response from opening consent from Home and prevents late completed pages from being added to frequently visited sites. Explicit user toolbar/deep-link actions remain available. Intentional shell parking navigation to `about:blank` is handled by the pane before the App query, so the new query fence does not block blanking. Opening the site again restores the existing browser's active policy and keeps the fifteen-minute reuse behavior.

A queued renderer exit or initialization failure while parked disposes the retained browser and resets the coordinator without showing a notice, replacing Home or restoring the failed page. Reopening then creates a fresh browser. These rules also apply if the site screen is Away; unrelated view identities still cannot dispose the site.

Portable regressions:

- `parked_site_refuses_queued_page_effects_until_reopened`: late visit and challenge, refused navigation and popup, no emitted commands, browser reuse and restored navigation authority, no late visit in Home cards.
- `queued_browser_failure_discards_a_parked_site_without_leaving_home`: real process failure and initialization failure both close/wipe quietly; reopening uses a new view.

The optional headless App driver adds `site-open`, `home` and `site-response` commands. The copied-real-server suite adds five checks per transport: park at Home, refuse a queued signed challenge without consent or a request, reuse the retained view, accept a fresh challenge after reopening, and honor the real server's disabled-exam response. Browser callbacks and native effects remain simulated. The coordinator records final Cargo and HTTP/verified HTTPS results in the round validation record.

Independent reviewer `/root/review` found no blocker in the active-screen fence. The coordinator identified the equivalent parked initialization-failure path, now included in the quiet-disposal regression.

## Updater cross-review

The exclusive first-start health probe in `fp-update/src/apply.rs` correctly leaves preexisting files, hardlinks and live/dangling symlinks untouched. It removes only after exclusive creation succeeds and closes the file before deletion. Native bootstrapper review found parent validation occurred after exclusive child-directory creation; the owning reviewer corrected this by validating and holding every ancestor before exclusive child creation, retaining those handles through cleanup. The health probe now uses the same ancestor validation on Windows. Re-review found no blocker. New Windows junction regressions require the redirected trees to retain their original sentinel and contain no created child artifacts; native execution remains a Windows acceptance gate.

## Independent shell shutdown review

Reviewed `asset_server.rs`, `Pane::close` and the final real-WebView test extension. Pending requests are extracted from the map before their destructors call COM `Complete`; the spawn-failure path likewise drops a removed request only after its mutable map borrow ends. Recursive close observes a closed server and an empty pending map. Pane closure extracts its asset owner before invoking asset shutdown, so a completion callback can reenter pane closure without a live assets borrow; taking the controller and ready callback keeps repeated closure idempotent.

The queue regression fills all 32 deferral slots, refuses the 33rd request, then invokes pane closure and reenters pane/server close and poll from each completion. It checks borrow availability without panicking through COM and verifies exactly one completion per deferral, including repeated close. The test attaches the fixture asset server to the child pane and runs after the child renderer-exit checks; the parent's remaining cookie, popup cancellation and profile cleanup checks stay live. No blocker found. These Windows-only checks still require runtime execution; the coordinator records cross-compilation evidence separately.
