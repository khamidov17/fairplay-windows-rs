# Round 6 process policy and observations

`fp_core::process_policy` ports the C# `DenyLists`, `AppPolicy`, `TeacherAllowedApps` and `AppWindowOwners` rules. `fp_windows::process_observation` supplies actual read-only process, image-resource and desktop-window observations. No process is closed, killed, hidden, or launched by these modules. W30 and the full lockdown flow remain open until consent, effect ownership, timers, desktop coverage and recovery are integrated and tested.

## Portable decisions

The full C# exact-name deny families are retained: remote-control tools, recorders and meetings, AI assistants, launchers, messaging and VM guest tools. Normalization trims whitespace, lowercases and removes one `.exe` suffix. Substring collisions such as Obsidian/OBS, Outline/line and QQPinyin/QQ remain avoided. IME brokers retain the source's narrow explicit prefix rules and are informational rather than denied.

System, VPN and accessibility keep lists are preserved, including screen readers, speech tools, host-side Hyper-V pseudo-processes and WebView2. The two Rust development executable basenames are added to the application's own keep list. A denied original executable resource defeats a kept current basename, teacher permission or a development keep. An unknown background app is kept; a windowed app that is neither kept nor teacher-allowed is classified for polite close. This classification does not execute an effect. Existing `ProcessConsent` still converts non-keep actions to consent-based, never-forced closes in polite Connect mode.

Development keeps are explicit typed inputs. This library reads no environment variable, and release callers pass no development policy. Extra always-kept names are likewise explicit caller configuration, not page data. Production integration must derive these from immutable build policy.

Teacher names are parsed into a private set: a flat JSON array, at most 200 inspected items and 50 accepted names; each normalized name has at most 64 ASCII letters/digits/hyphens/underscores/spaces, with no residual leading/trailing whitespace. macOS bundle IDs, paths, wildcards, denied apps, browsers and terminals are excluded. Raw JSON is bounded to 64 KiB before parsing. The list can change before lock, or while still empty after an offline start, but a nonempty list cannot be widened or cleared by a locked update. Unlock clearing remains an explicit controller operation.

One source loophole was tightened: C# `IsTeacherAllowed` accepts a teacher-approved current basename before inspecting a never-allowed original basename. A browser renamed to `excel.exe` could therefore obtain that teacher allowance. Rust requires both names to pass the never-allowed check before either can grant teacher allowance. This preserves the source's stated rule that browsers and terminals cannot be teacher-allowed. Tests cover every never-allowed basename in both positions.

Friendly names use description, then product, then process name. Resource labels are trimmed and bounded to 80 UTF-16 code units without splitting a Unicode scalar. Close lists contain only Close decisions, are case-insensitively deduplicated and sorted. UWP application frames count the frame PID and the child CoreWindow PIDs; ordinary child windows cannot lend their PID to a top-level app owner.

## Native observation boundary

Toolhelp snapshots are bounded to 16,384 rows. Inspection opens a creation-bound `ProcessWatch` and queries the image path through that same held handle, checks the snapshot/image basename, captures session ID, reads optional version metadata, and rejects a process that exits before inspection finishes. Missing or inaccessible metadata is represented explicitly. The process handle is not retained in the returned snapshot, so future effect code must reopen with `ProcessWatch::open_matching` and revalidate policy/session/window ownership immediately before acting. Numeric PID/window ownership observations alone never authorize an effect.

Version resources use `GetFileVersionInfo`/`VerQueryValue` with a 1 MiB buffer limit, bounded translation entries and 1,024-unit string bounds. Returned pointers and lengths are checked against the allocation before dereference. Only local drive paths are read; UNC, relative and reparse paths are refused. A read handle disallows write/delete sharing while the version APIs run. OriginalFilename falls back to InternalName; description and product provide display labels.

Version strings are unsigned application-supplied metadata, not executable identity or trust. The version API accepts a path rather than the held file handle, and ancestor-directory replacement is not fully excluded. These observations must not authenticate a trusted helper or replace signature/hash checks. There is no claim of executable-substitution resistance for the baseline's friendly-name/original-name heuristic.

Window inventory enumerates the calling thread's desktop and optionally the existing `Default` desktop with read/enumerate rights. It never switches desktops. The app-window filter preserves the source's visible, non-owned, nonempty rectangle rule and tool-window/taskbar exceptions. UWP child enumeration is bounded to 512 visits per frame; total visits are bounded to 8,192. Callback panics are contained at the FFI boundary and returned as errors. Enumeration errors/bounds do not become an all-clear result. Hidden-window tracking, current consent and process actions are separate unfinished integration work.

## Validation and review

Nine portable tests exercise every deny/keep-list member, exact matching, original-name shielding, teacher/development/window/background policy, hostile teacher arrays, locked-list immutability, friendly-name bounds, UWP attribution and integration with polite consent. These pass on macOS.

Five Windows tests cross-compile: actual Toolhelp/self-process inspection and creation time, actual system `cmd.exe` version metadata, malformed pointer/UTF-16 bounds, FFI callback limits, and visible/tool/taskbar/hidden windows created on a private non-input desktop. They do not close any external app or switch the user's desktop. Windows runtime results require the coordinator's next CI checkpoint.

Focused Windows all-target clippy with warnings denied passes after this slice. Combined final checks are recorded in the round validation report.
