# Round 22 shell review

The supplied startup Windows report still covers `973e308`, native run `47765530956` and package run `47765530958`, checked December 7 at 14:50:24 CST. It predates the inherited round-21 repairs. The orphan-profile Deleted acknowledgment, Connect-owner cleanup and hidden-screen failures cannot yet be attributed to an additional proven cause. The prior repairs, strict acknowledgment/deadline rules and native diagnostic coverage are preserved.

## Sweep controller close failure

Review found that `Shell::complete_profile_sweep` discarded `ICoreWebView2Controller::Close` failure and immediately began clearing/deleting the profile. The owned pane path already refuses to start cleanup when close fails. The sweep now applies the same requirement: successful controller closure is required before clearing/deletion starts. Failure logs the HRESULT, leaves durable ledger evidence intact, settles its controller request once and advances to the next bounded sweep entry. No successful cleanup is reported.

The completion path accepts a closure for the native close operation, permitting failure injection without a global override. Production supplies the actual COM Close call. The Windows browser fixture creates a real controller sharing an existing owned private profile, injects a failing close, and checks that the controller is still navigable, no deletion was queued, the ledger is unchanged and lifecycle accounting has settled. It then closes the fixture controller normally. This demonstrates refusal while the profile can still have live page code; it does not claim actual runtime Close failure was reproduced.

Rustfmt passed for the changed files. Workspace test, cross-check and independent review evidence will be recorded by the coordinator. The native fixture needs Windows execution before its acceptance item can be checked. No current Windows success is claimed.

## Startup and message-loop error cleanup

Review of the hidden-screen path found two concrete cleanup bypasses in `prod::execute_mode`, without establishing either as the stale native selftest's cause. A GetMessageW failure returned before closing controllers/window, waiting for browser exit, stopping the link server or explicitly cleaning the profile. An application-platform initialization failure returned after creating the native window and timers.

The native message-read helper captures GetLastError immediately. A failed read records the original failure, closes controllers and destroys the window synchronously, then returns to the existing bounded shutdown/server/profile epilogue. Synchronous destruction is necessary because an already-settled lifecycle can skip the shutdown pump. Platform initialization errors now enter the ordinary startup-failure route; no browser request or partial-context profile-error event is issued. The posted close is processed by the ordinary message loop before the common cleanup epilogue.

Two Windows tests use real native windows without requiring WebView2: an injected message-read error must request exactly one read, leave a failure result, destroy the HWND and settle the empty lifecycle; a pre-browser startup failure must close the HWND through bounded polling of the real Windows message queue and preserve its failure. The bounded fixture fails explicitly if closure takes over five seconds. The latter models the pre-browser failure route and does not inject a failure into the actual platform installer. Browser-bearing cleanup still uses the existing integration coverage and needs Windows execution.

Independent reviewer `/root/review` found no blocker in the sweep gate or startup/pump changes and checked error capture, synchronous HWND destruction, partial-platform event suppression and lifecycle/status preservation. Rustfmt and diff checks passed. Coordinator validation records cross-check/Clippy results. The inherited selftest phase codes and native runtime diagnostics are retained; no success conditions were relaxed.
