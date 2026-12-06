# Round 4 shell correction and profile lifetime

The coordinator reported Windows run `47553618071` failed the required real-browser smoke with generic `E_FAIL`; the other four shell subprocess tests passed. This round corrects a concrete startup navigation defect and makes remaining failures diagnosable. The fix has not been executed on Windows in this round; the next coordinator CI run must confirm the observed failure is resolved.

## Startup correction

The original `NavigationStarting` callback accepted only `about:blank`. That confuses the final document location with the navigation URI used by `NavigateToString`. Current C# `src/FairPlay.Shell/UniversityBrowserView.cs:375` explicitly accepts its own pending `data:text/html` navigation, and `MainWindow.xaml.cs` also distinguishes host-initiated about/data loads. Microsoft documents the final location as `about:blank` in [Using local content in WebView2 apps](https://learn.microsoft.com/microsoft-edge/webview2/concepts/working-with-local-content).

`navigation.rs` now supplies a one-shot state machine. The host arms it immediately before its one `NavigateToString` call. Only the initial HTML data navigation or exact `about:blank` is allowed; redirects, network/file URLs, other MIME types, prefix lookalikes and subsequent navigations are denied. Its `NavigationId` is captured and must match the completion event. This is limited to this fresh offline development controller, which has no previously loaded or untrusted content. It must not be reused as an exam-navigation policy.

Successful completion and the smoke message still require an exact `about:blank` source. Smoke success still requires both a successful completion and the exact embedded ready message. There is no fallback that ignores a failed load or disables browser testing. Two platform-independent tests exercise host arming, data URI acceptance, one-shot behavior, ID binding, redirect denial and scheme/MIME boundaries.

Initialization failures now report a fixed stage plus HRESULT. Navigation failures include numeric WebErrorStatus and a boolean source-match result. Renderer failures include the numeric process-failure kind. Page URLs, content, profile paths and arbitrary runtime error strings are not printed. A Windows-only failure can therefore be distinguished from initialization, policy configuration, navigation or process failure on the next run.

## Profile ownership and shutdown

The interrupted round had introduced `profile.rs` without integrating it; this round finishes that integration and removes the older temporary-directory recursive-removal implementation.

Profiles live under the current user's Windows known LocalAppData folder, in `FairPlayRustDevelopment/Profiles`, with a GUID per launch. Directory ancestors and the profile are opened without write or delete sharing and checked for reparse points. The application directories/profile get protected owner/SYSTEM DACLs. Retained handles prevent renaming and write-handle acquisition for those checked path components during the profile lifetime. This also refuses in-place directory reparse mutation during cleanup; a conflicting preexisting writer makes acquisition fail. This is a development-profile boundary, not a proof against every hostile same-user filesystem operation or an upgrade migration solution.

The host subscribes to `BrowserProcessExited` before requesting its controller, including when the environment callback arrives after an early close. In that early-close case it never creates a controller and checks the environment process collection: an empty collection establishes that no browser needs stopping; otherwise it waits for the exit event. A failed environment without observable process state leaves cleanup disarmed. Closure retains the environment and pumps callbacks for at most five seconds until environment/controller creation is settled and the browser has acknowledged exit. Unexpected browser exits fail the shell. No browser process is force-killed. A missing acknowledgment refuses cleanup and causes a failure exit, leaving the profile in place rather than deleting live browser data.

Cleanup operates only on the exclusively owned profile. Every opened entry is checked against reparse points, child directories are held against renaming while traversed, and deletion uses the checked handle. Traversal is bounded by five seconds, 16,384 entries and depth 32. Failed root deletion retains the root handle so a later cleanup attempt cannot report success merely because a handle was discarded. It never recursively removes sibling profiles or follows a junction. Cleanup failure is reported and yields a nonzero shell exit.

Four Windows unit tests cover nested removal with sibling preservation, rename/write-handle refusal and browser-exit gating, budget exhaustion and retry, and junction refusal with target preservation. The junction test uses an owned sibling and `cmd.exe /d /c mklink /J`; it neither requires symlink privilege nor targets outside the test's profiles. Existing required real-browser/early-close subprocess tests now also require the profile-cleanup success marker.

## Validation and remaining work

The root coordinator records this round's native tests, Windows cross-check and lint results in the validation report. Native tests can exercise the two navigation-policy cases; they cannot execute Win32, WebView2, DACL or junction behavior. The four profile tests and five shell subprocess tests must run on the next real Windows CI checkpoint. The required browser smoke remains enabled with `FAIRPLAY_REQUIRE_WEBVIEW2=1`.

Still absent: persistent stale-profile sweeping after process death, legacy C# profile migration, actual production navigation/frame provenance, trusted transport, exam UI and lockdown integration. The executable remains an offline development host and cannot accept exam URLs or acknowledge a lock. The profile and browser tests do not establish end-to-end proctoring parity.
