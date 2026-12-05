# Round 3 source refresh

The incoming original, round-2 additions and round-2 final drift inventories together describe 810 known paths. The round-3 read-only refresh records 913 current source/config/docs/test/asset paths in `source-snapshot-round-3.tsv`. Twenty known files changed from their last recorded hashes; 103 previously unlisted paths were added to the inventory. An unlisted path is an inventory expansion, not evidence that a file was newly created. Exact changes are in `source-drift-round-3.tsv`.

No source tree was edited, built in place, committed or pushed. Files under prohibited `agents`, `.agents`, `.claude` and generated directories were excluded. The copied-server test fixtures record their own source hashes and write only repository-local output.

## Latest Windows behavior to preserve

The C# application remains version 0.9.0. The latest source makes Connect's per-process consent relevant to more than termination: `Lockdown`, `ShellGuard` and `WindowHider` consult polite policy before closing or hiding apps. `PoliteLock` binds consent to PID plus creation ticks; Connect never forces a process closed. The new Rust portable consent policy covers these decisions, but native process enumeration, hiding, closing, logging and complete consent UI remain unimplemented.

The source includes `Connect/GenericExamFlow.cs`, which was not in the previous manifest. Alongside changes to `GenericExam`, the native bridge and `MainWindow` wiring, it adds another lifecycle that the eventual shell must preserve. The current development-only Rust host does not claim generic, managed, OJ, Canvas, Box or connected-exam integration.

`ExamNavigationAdapter` still relies on genuine main/frame/source/navigation-ID/method evidence. Internal frames, proven redirects, SAML POSTs and popups have separate rules. The new Rust host deliberately loads only its bundled offline development page; it does not reuse its `about:blank` smoke admission as a production bridge policy. Full production browser restrictions and WebView2 provenance remain required.

Changes to `App.xaml.cs`, university/homework entry points and shell XAML are inventoried. They require comparison during actual native mode integration; this round does not claim a complete audit of every WPF behavior. The detailed W01–W61 and Connect A–P inventories remain the acceptance baseline.

## Server refresh and real-server evidence

The previous snapshot imported the teacher exam router without mounting it. The current `server/app/connect/routes.py` includes it in `routers()`. The copied-source real-server run now lists all seven fixture exams and enables protection through the actual teacher API, rather than the fixture database fallback.

The current `connect/v2.py` and associated tests retain per-exam protection and discovery/time behavior. Against these sources, the Rust coordinator/protocol harness passed 76 assertions over HTTP and 76 over certificate-verified HTTPS, including the teacher API calls. No production host was contacted. Native locking, persistent Windows storage, browser SSO and exam pages remain simulated or outside the harness boundary exactly as described in `server-e2e.md`.

The source trees remain active. Rehash `source-snapshot-round-3.tsv` before using these observations in another round, and inspect any final-round drift record before implementing dependent behavior.

## Changes during the round

`source-drift-round-3-final.tsv` records eleven known paths whose hashes changed after the starting snapshot: binding Connect docs and E2E, Mac SiteBrowser/MainWindow/ExamLock tests, server v2/exam-switch tests and three C# shell files. The docs now add section Q for per-exam protection/times. The final local-server run expands coverage to default-off creation refusal, configured end-time capping, survival/reuse after switching off, refusal for another device, unchanged existing deadlines and signed hand-in. Both final copied server app trees were rehashed against the current source after testing and matched exactly.

These changes extend the Connect checklist to A–Q. Connector disk-cache persistence, page time extraction and real website challenge/window behavior still require actual connector/browser tests. The current development shell implements none of those modes yet.
