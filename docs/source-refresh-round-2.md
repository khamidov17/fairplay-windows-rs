# Round 2 source refresh

At the start of round 2, all 385 files in the original `source-inventory.tsv` were read and rehashed without modifying the sibling trees. At that initial refresh, the sole changed original entry was `fairplay-windows/Directory.Build.props`; exact before/after hashes are in `source-drift-round-2.tsv`. The added `docs/PACKAGE-SIZE.md` reports C# packaging reductions (171 MiB unpacked, 73.7 MiB Velopack full package, 80.9 MiB Setup.exe). These are source-reported measurements, not measurements repeated here. Keep the original user baseline separately when reporting final Rust measurements.

`source-additions-round-2.tsv` records 406 previously unlisted relevant source/docs/test files and hashes. This is an inventory expansion, not a claim that all 406 files were added since round 1. In particular, many server files were outside the original source selection. It contains 40 newly observed C# project/test files and the packaging document. None of the original C# application files changed in this refresh, so the presence of new portable Connect code does not by itself establish completed WPF integration.

The following current C# Connect sources supplement the W01-W61 baseline and Mac A-P checklist. Paths are under `src/FairPlay.Core/Connect/`; tests are under `tests/FairPlay.Tests/`. All whole-feature entries remain unchecked because native integration and runtime validation are incomplete.

| Implementing source | Corresponding C# tests | Rust parity obligation |
|---|---|---|
| `DeviceExam.cs`, `ConnectTicket.cs`, `ExamHeader.cs` | `DeviceExamConnectTests.cs`, `ConnectTicketConnectTests.cs`, `ConnectV2VectorsConnectTests.cs` | Signed create/state/leave, main-frame challenge provenance, locked tickets, timing, transport; wire primitives exist and round 2 adds lifecycle gates. |
| `ExamExit.cs`, `PendingLeave.cs` | `ExamExitConnectTests.cs`, `PendingLeaveConnectTests.cs` | Monotonic Exit decisions, confirmation, durable pending leave, serial replay; durable Windows pending store and real release remain open. |
| `SignInScope.cs`, `ExamScope.cs`, `DomainAllowlist.cs`, `ExamNavigationAdapter.cs` | `SignInScopeConnectTests.cs`, `ExamScopeConnectTests.cs`, `AllowedSitesConnectTests.cs`, `NavigationAdapterConnectTests.cs` | Existing portable scope rules must be connected to genuine WebView2 frame/navigation provenance. |
| `SiteBrowserPolicy.cs`, `SiteBrowserCoordinator.cs`, `SiteStatus.cs` | `SiteBrowserConnectTests.cs` | Unlocked navigation, public site status caching, challenge consent and stale callbacks. |
| `UrlNormalizer.cs`, `WebSearch.cs` | `AddressConnectTests.cs` | Typed input normalization, explicit HTTP preservation, bare hosts, search behavior. |
| `TopSites.cs`, `StartPageModel.cs`, `AboutText.cs` | `TopSitesConnectTests.cs`, `StartPageConnectTests.cs` | Start page, private state, origin-only history, visible About/update controls. |
| `StudentSession.cs`, `GenericExam.cs`, `AdHocNavigationPolicy.cs` | `GenericExamConnectTests.cs` | v1 student binding, bridge admission, supervised versus ad-hoc behavior. |
| `GenericLeavePolicy.cs`, `GentleLeave.cs`, `QuitCopy.cs` | `GenericLeavePolicyConnectTests.cs`, `GentleLeaveConnectTests.cs` | Exit/Quit copy, gentle hidden page lifetime, authorized leave crash markers and cleanup. |
| Shared test support | `ConnectTestFakes.cs` | Portable dependency injection evidence; does not prove Windows runtime behavior. |

Before release, rehash both snapshots and re-enumerate new source files. Another team is actively changing the C# port.

## Changes observed during implementation

The sibling trees continued changing after that initial refresh. `source-drift-round-2-final.tsv` records the changed known files and late additions observed before handoff. C# `RELEASE_VERSION` and `AppConfig.Version` now say 0.9.0. Guard `Lockdown`/`ProcessGuard` now accept `PoliteLock`, reset consent on release and avoid forced closing under the Connect policy; this supplements the existing Mac polite-close requirement.

Newly observed C# source groups require comparison before the next host implementation:

- `Shell/MainWindow.Connect.cs`, `Shell/Connect/SiteBrowserView.xaml.cs`, `ConnectSupport.cs`, `PreLockDialog.cs`, `ExamLockView.xaml.cs` and corresponding XAML: incoming native start/site/exam integration.
- `Core/Connect/NavMethod.cs`, `PoliteLock.cs`, `ExamExitController.cs`, `ExamLockCoordinator.cs`, `ClipboardKeeper.cs`: navigation provenance, per-process consent, countdown/release orchestration and clipboard restoration.
- `NavMethodConnectTests.cs`, `PoliteLockConnectTests.cs`, `ExamExitControllerConnectTests.cs`, `ExamLockConnectTests.cs`, `ExamLockTestKit.cs`, `ClipboardKeeperConnectTests.cs`: incoming portable test evidence, not executed here.
- `DeviceExam.cs` and its tests now distinguish exam-off/ended creation failures. Rust creation already refuses an unsuccessful response without offering lockdown; matching UI messages remain a host task.

The server's new `connect/exams.py` and edits to models/device/site/dev/v2/routes add explicit per-exam protection and times. The tested snapshot imported the teacher exam router but did not mount it; the local fixture therefore seeded its own protection flags after connector discovery. The server sources stayed unmodified and the full source hashes were captured for each run. Current dashboard integration remains an external source-tree issue to recheck next round.

These late observations amend the initial snapshot; they are not a claim that all newly arriving C# shell code received a complete line-by-line audit in this round. The underlying Mac/C# feature checklists remain open for native integration.
