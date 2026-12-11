# Mac parity, 2026-12-12

Owner decision (2026-12-12), for three open questions: "it should be the same as what Mac is doing right now."
Every Mac row below was read from the Swift source in `fairplay/mac/Sources` (read only), not from memory. Windows
paths are in this repository. "Connect" is the Connect v2 device exam (Mac `ExamLock`, strict lockdown since
2026-12-11); "native" is the DKU OJ native lock.

## 1. Lock settings that cannot be applied

| Situation | Mac today (file:line) | Windows now |
| --- | --- | --- |
| Keyboard tap cannot start | `LockdownController.lock()` returns false before anything changes and records `tap_unavailable` (`LockdownController.swift:255-258`). `ExamLock.startStrict` fails (`ExamLock.swift:321-331`), the attempt already made is left like any leave before answering (`ExamLock.swift:294-297`) and the student reads "FairPlay could not start its keyboard lock, so it did not lock. ... Your Mac is not locked." (`ExamLock.swift:298`, text at `:369`). No lock, no blocking screen, event goes to the teacher's stream (the exam forwards events). | The keyboard hook is mandatory, and was before this change: `Lockdown::lock_inner` returns `KeyboardHookRefused` and raises `tap_unavailable` before any policy, surface, clipboard or worker is touched (`crates/fp-lockdown/src/lockdown.rs`, `lock_inner`, test `a_refused_keyboard_hook_refuses_the_lock_and_changes_nothing`). New: `begin_lock` names it `LockRefusal::KeyboardHook` for every kind of exam (Connect, native, managed, pre-lock, generic, Canvas), the Connect start leaves the attempt (`abandon_before_lock`, pending leave `BeforeAnswering`) and the student reads "FairPlay could not start its keyboard lock, so it did not lock. Your PC is not locked." (Mac sentence, minus the Accessibility instructions that do not exist on Windows). Tests: `a_refused_keyboard_hook_never_locks_and_the_student_gets_the_mac_words`, `begin_lock_names_a_refused_keyboard_hook_for_every_kind_of_exam`. |
| Accessibility checked before anything is asked | The one-time permission screen runs before any app is asked about or closed (`ExamLock.swift:139-141`, `:146-190`). | Cannot match: Windows has no permission to turn on and a hook can only be tried by installing it. The hook is tried at lock time, after the attempt exists, the same point where Mac's `startStrict` can still fail. |
| Kiosk presentation options partly refused | `KioskLock.engage` drops options one by one until the system accepts the rest and carries on (`LockController.swift:34-45`); the result is a note in the local log (`LockSession.swift:203`). Not a refusal, no blocking screen, not sent to the teacher. | The six `HKCU\...\Policies` values are the same kind of effect. A failed apply is one local log line, "policy apply failed: ..." (`lockdown.rs:496`), the lock goes on and nothing is sent to the teacher. Unchanged behavior, now pinned by `policy_values_windows_refuses_never_refuse_the_lock_nor_reach_the_teacher`. Mapping below. |
| Check fails while locked (tap lost) | Next check cycle: blocking screen "The keyboard lock stopped working. Ask the invigilator." (`LockdownController.swift:705-711`) and `tap_lost` to the teacher; the lock stays. | `fp_core::checks` produces the same text and `tap_lost` (unchanged); the 1 s hook watch also covers the screen, reinstalls the hook and reports `client_keyboard_hook_failed` (`docs/hardening-1211.md` section 3). |
| Native relaunch cannot start its tap | The lock is held without the tap (kiosk options and watchdog on), a full-screen block stays and the tap is retried (`LockdownController.swift:408-416`; `MainWindowController.swift:129-215`). | The relock retries with "FairPlay is restoring your exam lock..." (`oj_setup.rs`, `oj_relock`); the screen stays on the exam desktop, but no kiosk effect exists to hold meanwhile. Difference, see the last section. |

### The six policy values, by the closest Mac equivalent

| Windows value | Mac presentation option it corresponds to | What carries it when Windows refuses the value |
| --- | --- | --- |
| `DisableTaskMgr` | `disableForceQuit` | The hook swallows Ctrl+Shift+Esc and Ctrl+Esc (`fp_core::input::should_swallow`, test `the_hook_covers_what_the_unwritable_policy_values_would_have`, e2e chord `ctrl-shift-esc`). Task Manager started from Ctrl+Alt+Del opens on the normal desktop, and the exam desktop supervisor pulls the screen back while locked. |
| `NoLogoff`, `NoClose` | `disableSessionTermination` | The exam desktop has no Start menu or taskbar; Alt+F4 and Alt+Tab are swallowed. |
| `DisableLockWorkstation`, `DisableChangePassword` | `disableSessionTermination` (the sign-out family) | Ctrl+Alt+Del is the secure attention sequence and cannot be hooked; the supervisor treats the secure desktop as "continue" and returns the screen when it ends. |
| `NoWinKeys` | `disableProcessSwitching`, `disableAppleMenu` (Cmd-Tab and menu escapes) | The hook swallows both Win keys and every Win chord. |

Decision, by the Mac rule: best effort. Mac never refuses a lock because a presentation option was rejected, it
refuses only without the keyboard tap. Windows therefore refuses without the hook and keeps locking when the Windows
Policies key is read only, and logs it locally only. The end-to-end run measures exactly this: the Policies key is
read only for the student account, the lock engages and the hook swallows `win` and `ctrl-shift-esc`.

## 2. Crash during an exam

| Kind | Mac today (file:line) | Windows now |
| --- | --- | --- |
| Connect exam | The watchdog runs in exam mode (`LockdownController.swift:288`; `Watchdog.swift:253-275`). The marker carries the attempt id and token from `AppSession.exam`, which a Connect exam never sets (`setExam` is only called from `MainWindowController.swift:684,747,855`), so `report()` returns without sending (`Watchdog.swift:285`) and the reopen has no `--resume-attempt` (`Watchdog.swift:305-312`). Result: the app is reopened with plain `open`, **unlocked**, on its start screen; the attempt is **left open** (no leave is written, `ExamLock.swift:270,288,295`); the teacher is **not told** by the watchdog. Re-entering the exam resumes the open attempt (the server answers with the same attempt; "This is a new attempt" notice, `ExamLock.swift:263`). | Already the same, and now asserted. `LockOwner::Connect` arms `RestartMode::Site` (`lockctl.rs`, `arm_exam_restart`): the helper restores the PC, relaunches the app unlocked, sends no `watchdog_app_killed` (that report is only for managed attempts, `fp-windows/src/watchdog_report.rs:137`) and the attempt stays open; the next start with the same link resumes it. Test `a_connect_exam_arms_the_unlocked_relaunch_and_the_native_exam_arms_lock_first`; e2e `crash1` (relaunched, unlocked, hook gone, attempt `progress`, and now: no leave and no crash report reached the server) and `resume`. Lock-first stays native only, as on Mac. |
| Native DKU OJ lock | `runNative` reopens the app with `--relock` whenever the app is gone without the released byte (`Watchdog.swift:223-250`), `NativeRelaunch.decide` marks the saved state `unclean` (`NativeLock.swift:556-571`), the app locks again before anything is shown (`main.swift:98-101`, `MainWindowController.swift:129`) and resumes the saved contest and binding (`ProtectedBrowserController.swift:649-676`); the teacher is told through the OJ: the recover request carries `unclean=1` (`ProtectedBrowserController.swift:663,1550-1554`). | Same (`docs/hardening-1211.md` section 4): lock first with `--relock`, wait up to 20 s for the relock confirmation, else restore and relaunch; `oj_relock` marks the state unclean and resumes the saved binding; the recover request reports unclean (`oj_poll.rs:211`). Unchanged by this work. |
| Managed v1 attempt (legacy) | Watchdog reports `watchdog_app_killed` with the attempt token and reopens with `--resume-attempt` (`Watchdog.swift:259-272,284-303`). | `RestartMode::Managed`: restore, relaunch, report the kill (unchanged). |

## 3. Separate exam screen unavailable

Mac has no separate desktop. Its equivalent is a lock it cannot confirm: when the Exit button cannot be reached the
session releases the lock (`LockSession.swift:226-228`, `LockEnd.exitNotReachable`), the student reads "FairPlay could
not show the Exit button, so it did not keep the lock. Your computer is not locked." (`ExamLock.swift:130`) and the
attempt is left like any leave (`willUnlock`, `LockSession.swift:427`, `ExamLock.swift:288-289`). A first page that
fails to load in an exam does not release; it shows "The exam could not open. Try again." and stays locked
(`LockSession.swift:262-275`), which Windows already does (`connect_open_failed`). Nothing silently falls back.

| Situation | Mac | Windows now |
| --- | --- | --- |
| Screen the lock needs is missing | Lock not kept, student told, attempt left (above). | Refused at once, before anything is asked, closed or created: `LockHost::exam_screen_ready` is false when the process is not on the exam desktop (always required in release; in a development build unless `FAIRPLAY_SEPARATE_DESKTOP=0` and no `FAIRPLAY_REQUIRE_SEPARATE_DESKTOP=1`). `connect_begin` shows "FairPlay could not open its secure exam screen, so it did not lock. Your PC is not locked." with no app question, no attempt, no helper, no lock; `begin_lock` refuses every other exam kind the same way (`LockRefusal::NoExamScreen`; native start shows the same sentence, the managed and pre-lock pages get it as a notice). Unlocked browsing and the start page still run on the normal desktop (`fp-shell/src/desktop.rs`, `HostResult::Unavailable`). Tests: `without_the_separate_exam_screen_the_exam_is_refused_at_once_before_anything_is_asked_or_closed`, `the_lock_itself_also_refuses_every_exam_without_the_exam_screen_and_changes_nothing`, `unlocked_browsing_does_not_need_the_exam_screen`; e2e scenario `noscreen`. The lock's own `sep` check (`client_lock_fallback`) stays as a second line of defence. |

## Where Mac and Windows cannot match

* Accessibility is checked before anything is asked (`ExamLock.swift:139`); a Windows hook can only be tried by
  installing it, so the hook check happens at lock time. The attempt is then left like any leave, as on Mac when the tap
  dies after the question.
* Mac `exitNotReachable` (an Exit button covered by another process's window) has no Windows counterpart: the Exit
  button is a native toolbar button of the shell on the exam desktop, where no other process owns a window; the
  foreground guard and the supervisor cover that. The nearest check is the exam screen above.
* A Connect crash comes back unlocked on both, but on Windows the relaunched app sits on the exam desktop (the host
  adopts it) while Mac shows its normal start screen: leaving the exam desktop for the normal one while the exam
  attempt is open would drop the screen under a live attempt. Closing the app returns the screen.
* Mac holds the kiosk options while the native relock waits for the tap; Windows has no equivalent effect to hold, it
  retries the relock and shows a notice.
* Neither platform tells the teacher about a Connect crash through the watchdog (no token in the marker); the server
  sees the missing heartbeat. If the owner wants lock-first for Connect it is a new decision (a Connect relock path
  that re-enters the attempt without the server link), not parity.
* The Windows refusal also covers the managed, pre-exam and generic locks, which Mac does not have as strict exam
  locks; the extra strictness follows the same rule.
