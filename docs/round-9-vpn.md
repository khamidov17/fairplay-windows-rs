# Round 9 native Cisco VPN and load recovery

The parity audit found that the existing Cisco trust verifier, foreground exception policy and VPN budgets had no application call sites. The shell's Open VPN action reached an unhandled toolbar button. This round connects the native OJ application to those components. It also found no production `NetworkChanged` producer; the coordinator owns native adapter observation wiring and browser error classification.

## Source mapping and application behavior

Read-only baseline: `FairPlay.Shell/VpnLauncher.cs`, `MainWindow.University.cs`, `UniversityBrowserView.cs`, and `FairPlay.Core/LoadOutcome.cs` / `VpnPolicy.cs`.

`fp-app/src/vpn.rs` owns the native exam's VPN allowance and load recovery. Only native lock ownership can open a window. Each window reserves at most 300 seconds of the 900-second exam allowance; the saved native lock is updated and read back before foreground permission or launch is requested. Clean closure writes actual usage. A crash/shutdown keeps the entire prior reservation, and a restart reads that committed allowance. Save failures refuse new permission; a failed refund keeps the conservative reservation in memory. A missing or different saved lock cannot fund a window.

The app has one window at a time, generation and window identifiers for deferred jobs, explicit return, automatic timeout, and revocation on release/shutdown or a successful main-page load. A queued launch completion from a released exam cannot reinstate authority. Reload hotkeys and toolbar reload are refused while a VPN foreground window is active. None of these paths unlocks the exam or releases the watchdog.

Only genuine main-page connection failures use the 2/4/8/15/30-second retry ladder. TLS failures retry after 30 seconds and never suggest VPN. Any HTTP response, including 403/404/500, is a loaded site page. Cancellation and unclassified errors do not trigger the connection prompt. Secondary tabs cannot change main-page failure state. Exact navigation IDs reject stale completions. After two failures, a verified installed client can be offered once, unless a Cisco tunnel is already connected or the OJ host answered within 90 seconds. An API answer suppresses that suggestion without clearing a failed main page. Stable adapter changes, including disconnect, retry failed/loading main pages and leaves a loaded page alone. Native hold state prevents automatic page reload.

## Windows trust and concurrency

`fp-windows::vpn_trust::CiscoVerifier::installed` examines only the two fixed Cisco GUI locations below the system Program Files (x86) known folder. It uses the existing WinVerifyTrust/Cisco signer/current code-signing-chain check, rejects reparse paths, and retains file/directory handles denying replacement while spawning the exact image without a shell. Invalid candidate images are skipped; a valid alternative remains eligible. No URL, executable path or command-line argument comes from the page or toolbar.

`fp-app/src/win/vpn.rs` installs an initially empty foreground allowance. The launch worker and its bounded-life identity scanner populate it only with `TrustedVpnForeground` records: actual process handles bound to PID creation identity plus retained signature evidence. Merely sharing a Cisco filename does not qualify. Unknown, inaccessible, changed, helper/downloader, unsigned and untrusted processes remain denied. Verification runs outside the foreground guard; the guard consults cached records, process liveness and an independent monotonic deadline. Expiration and cancellation revoke permission even if the app timer or verifier worker is delayed. Old windows cannot attach verified identities to a later window.

The scanner stops after cancellation or the five-minute window, checks cancellation before each verification, and clears its cache. Shutdown does not kill the user's VPN client. The deadline excludes it from foreground instead. The scanner does not weaken exam keyboard/process policies or extend update operation authority.

The native Cisco-connected check matches the baseline brand plus virtual-adapter words and requires an up adapter with a non-loopback/non-link-local IPv4 address. Physical Cisco NICs, unrelated tunnels and IPv6-only/link-local adapters do not suppress the offer.

## Validation and limits

Seven initial application regressions passed as part of the 206-test `fp-app` library run in `out/round-9-remember-app.log`: reserve-before-launch, single window, failed persistence, failed launch, stale worker completion, restart cap, shutdown reservation, expiry, reload suppression, error categories and prompt suppression. Three additional application regressions cover network loading/loaded distinctions, stale navigation completion, and interface changes preserving an active VPN window. The latest focused `cargo test -p fp-app --lib vpn` passed 8 tests; two load-category tests have names without VPN and were covered by the earlier complete application run. Windows-only tests cover empty-cache denial/deadline, unsigned images at both approved paths, and adapter classification; existing `TrustedVpnForeground` tests use real process identities and reject a mismatched creation time.

These are portable application and cross-compilation evidence, not a successful real Cisco launch on Windows. A signed Cisco installation, singleton handoff, interactive desktop placement, actual foreground recovery, VPN connection, certificate-cache behavior and browser navigation retry still require Windows runtime acceptance. This document must not be used to check the whole VM/remote/VPN/security parity item until that evidence exists.

## Other concrete audit findings

VM registry/PCI/MAC signals, cloned displays, remote/console/input-desktop observations, IME process checks and accessibility/cursor reports are wired into native lockdown. Rust treats unavailable VM/display/desktop observations conservatively. The source's different-account elevation refusal (`App.xaml.cs`, before separate-desktop startup) was not wired in the reviewed Rust platform; the coordinator was notified and owns the fix. The cursor enumeration and hook accounting findings are now fixed; see `round-9-native-security.md`. No arbitrary redesign was undertaken for those findings.
