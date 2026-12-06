# Round 14 generic pre-lock freshness

Reviewed the inherited generic authorized-release integration, including covered browser retention, late HTTP rejection, timer conversion, wipe acknowledgement and cleanup. The round-13 changes are retained.

The review found that a teacher-controlled generic exam checked its way-out availability before showing the asynchronous consent dialog. A student could leave that dialog open beyond the 30-second server-reachability window, lose connectivity and then consent to a lock with neither recent reachability nor an offline verifier. The App now repeats the same policy check immediately before session binding and native lock actions. Expired evidence reports `no_way_out`, resets polite-process consent and creates no exam browser. Starting again performs the existing real-server probe and asks for consent again. A fresh server response or the existing offline-verifier alternative still satisfies the policy; practice/unregistered exams retain their existing rules.

This is an explicit safety tightening relative to read-only C# `MainWindow.Generic.cs::GenericPreLock`, which checks before its modal dialog. No protocol, signing or configured policy changes were made. The new check uses the same monotonic clock as the existing reach observation, with the same inclusive 30-second boundary.

`ServerReach::recently` now uses checked subtraction, rejects negative elapsed time and rejects non-finite/negative windows. Previously a backward clock was accepted and extreme subtraction could overflow. The App clamps its read timestamp consistently with `note_server_reached`.

Portable regressions exercise consent at 29, 30 and 31 seconds, a fresh response after a long dialog, an unrestricted practice exam, reset consent/no lock/no browser after refusal, clock reversal, integer overflow and invalid freshness windows. The coordinator executes Cargo validation; see the round-14 validation record for results.

The actual-App real-server fixture adds a simulated process to force consent, obtains reachability from the real `/api/app/update` response, goes offline for 31 seconds, verifies refusal, reconnects, repeats the probe and consents successfully. Three assertions are added per transport. The simulated process and clock are confined to the optional headless driver; browser, OS and protected-storage effects remain simulated. Real server requests and actual App state transitions are exercised. Windows consent UI and physical lock behavior remain acceptance gates.

Independent reviewer `/root/review` checked the production call ordering and arithmetic and found no blocker. Whole-feature parity remains unchecked because current Windows runtime and physical acceptance evidence are still outstanding.

## Independent installer review

Independently reviewed the round-14 `fp-update/src/win/setup.rs` and `error.rs` changes, plus setup argument parsing, WebView2 plan selection and the installer version guard. Missing, refused, skipped and failed bootstrapper paths return failure before the launch block. Central error handling logs and returns nonzero while `--quiet` suppresses installer message boxes, including failures before the setup environment exists. A same-version retry is permitted because installation rejects only a payload older than the installed version; the new Windows fixture covers absent-runtime failure followed by detected-runtime repair. No blocker found. Prevention of app launch was established by control-flow review, not dynamic launch observation (`SetupEnv` tests disable launch). The Microsoft bootstrapper and real Windows installation remain runtime acceptance gates.
