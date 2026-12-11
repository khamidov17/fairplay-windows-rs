# Lockdown hardening, 2026-12-11

These rules go beyond the C# app on purpose (owner-approved after an independent review).

## 1. Process identity, not names

`fp_core::process_trust` (pure) decides trust from evidence, never from a name alone.

* A system-name Keep (svchost, dllhost, explorer, ctfmon, runtimebroker, conhost, osk, consent, sethc, the Microsoft accessibility tools) is granted only when the image is a `.exe` directly in `%SystemRoot%`, or under `System32`, `SysWOW64`, `SystemApps` or `WinSxS` of the real Windows directory (compared case-insensitively; UNC, `\\?\`, `..`, 8.3 `~1`, trailing dots/spaces, `:` and wildcards are rejected), AND the file passes Authenticode (WinVerifyTrust, embedded signature, then catalog) with a signer chaining to the Microsoft root (`CERT_CHAIN_POLICY_MICROSOFT_ROOT`; a user-added root cannot fake it). Results are cached by lowercase path + size + last-write time (4096 entries).
* Folders trusted in addition to the spec, to avoid false positives on real Windows components (the same signature test still applies): `Program Files\Common Files\Microsoft Shared` (touch keyboard / ink), `Program Files\Windows Defender`, `Program Files\Windows Defender Advanced Threat Protection`, `Program Files\WindowsApps`, `ProgramData\Microsoft\Windows Defender`.
* `msedgewebview2.exe` is kept only from the WebView2 runtime folder and only when its parent chain reaches our process (PID and creation time).
* FairPlay's own processes: the exact install path, and only as our process or a descendant of it (PID + creation time). Replacing or renaming a file gains nothing.
* Parent-PID trust always checks the parent's creation time (a reused PID is not a parent).
* Unknown or unverifiable means not trusted (fail closed), but never "kill the system process": an untrusted system name is treated like any other app (window -> polite close; hide -> hidden). It is never killed for its name.
* The hider's never-hide list uses the same identity rules.

## 2. Injected input and windowless helpers

* While locked, the keyboard hook swallows keystrokes with `LLKHF_INJECTED` or `LLKHF_LOWER_IL_INJECTED`, except FairPlay's own marker. Key-downs are still counted and reported through the existing `SYNTHETIC_INPUT` event ("injected input events: N"). Not locked (and the device preview) leaves input alone.
* Side effect to know: injected input from the on-screen keyboard, touch keyboard or some IMEs is dropped while the lock is on.
* A windowless process in the user session that was not in the baseline taken at the first sweep of a lock, and is not a verified system/FairPlay/WebView2 process, is reported once per name (`PROCESS_BLOCKED`, "unverified background process: <name>") and then handled like an app in the way, following the existing polite policy (asked and closed with consent, never forced in polite mode).

## 3. Keyboard hook health

* The hook thread runs at `THREAD_PRIORITY_TIME_CRITICAL`.
* While locked a probe is sent every second. A probe not answered within 400 ms of the next tick, or a hook silent for 2.5 s, is unhealthy (preview/unlocked keeps the old 9 s rule).
* On an unhealthy probe the lockdown covers the screen immediately (existing blocking surface), reinstalls the hook and reports `client_keyboard_hook_failed` once per outage. The cover is lifted only by a healthy probe; the 3-second check cycle also reports `tap=0` while covered.

## 4. Kill = lock first (watchdog)

With the native restart armed, when the app dies during an exam the watchdog:

1. persists the crash report (lease only, nothing restored),
2. relaunches the app first (`--relock` for Native, as before) with a one-time confirmation token,
3. waits at most 20 s for the relaunched app to confirm that it holds the lock (`fp_windows::relock_confirm`, named event, signalled from `fp-app` after `lock_with_generation` succeeds); on confirmation it exits with code 14 and does NOT recover physically (the new app owns the lock and its own recovery),
4. if there is no confirmation (app died, or timeout), it ends the unconfirmed child, restores the PC exactly as before, relaunches again and reports. A PC is never left locked waiting.

Managed (Connect) restart: unchanged (restore first, then relaunch). A managed app comes back unlocked and locks again only when the student re-enters the exam through the server, so it can never confirm; waiting for it cost a 20 s wait and then the end of the app that had just come back (end-to-end exam, run 48838077286). Not armed or released: unchanged (restore as today). Site mode: unchanged recovery path.

## 5. Process hardening (`fp_windows::process_hardening`, applied first thing in `fp_shell::prod::run`)

* Protected process DACL: SYSTEM full access; everyone else is denied TERMINATE, CREATE_THREAD, VM_OPERATION, VM_READ, VM_WRITE, DUP_HANDLE, CREATE_PROCESS, SET_QUOTA, SET_INFORMATION, SUSPEND_RESUME. Query, wait (SYNCHRONIZE) and READ_CONTROL stay, so the watchdog and monitors work. The owner keeps only READ_CONTROL (so it cannot rewrite the DACL). Handles opened before (the parent's `CreateProcess` handle) keep their rights.
* `ProcessExtensionPointDisablePolicy`; `ProcessImageLoadPolicy` (NoRemoteImages, NoLowMandatoryLabelImages, PreferSystem32Images); `SetDefaultDllDirectories(SYSTEM32 | APPLICATION_DIR)`.
* Dynamic-code prohibition is not applied (shell dialogs and IMEs inject executable memory). Binary-signature `MicrosoftSignedOnly` is impossible for this binary. Nothing is applied to WebView2 child processes; the separate exam desktop default is unchanged.
* Consequence: a same-user process (including an installer or Task Manager) can no longer terminate the app by handle; the updater must ask the app to close.

## Tests

Host: `process_trust`, `process_policy`, `process_guard`, `hider`, lockdown hook cover, watchdog exit-code tests. Native (Windows CI): real System32 svchost kept / renamed copy not kept, our own tree trusted by PID + creation time, injected keys dropped and hook recovery, same-user `OpenProcess` with VM_READ/WRITE/OPERATION, CREATE_THREAD, TERMINATE, DUP_HANDLE refused while query+wait work, relaunch confirmed (exit 14) and unconfirmed (exit 10) watchdog scenarios, production smoke (app + WebView2 still work while hardened).

## Fixes after the merge with the end-to-end exam (2026-12-12)

* The API transport shared its socket with the aborting thread through `TcpStream::try_clone`. Winsock duplicates a socket by opening the process with `PROCESS_DUP_HANDLE`, which the protected DACL refuses, so every native request failed ("FairPlay could not be reached"). One `Arc<TcpStream>` is shared instead; `process_hardening` tests run the real API client in a fully hardened process. Do not use `try_clone` on sockets in a hardened process (`fp-update`'s download transport still does).
* The command line of the app is unreadable by other processes (no VM_READ), so the end-to-end test tells the exam-desktop app by its window, and asks its administrator side to end processes (a standard user cannot terminate the app, by design).
