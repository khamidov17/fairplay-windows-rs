# fp-modes: browsing and exam-mode policies

Crate `crates/fp-modes`. Pure Rust, no UI, no Win32 calls. It holds every rule the shell applies to WebView2
navigation, resource requests, downloads, new windows, dialogs and tabs in the DKU OJ mode, plus the Duke Box
overlay and the exam-server page rules. All time comes in through a clock closure (unix seconds), so the shell
passes the server-corrected clock and tests pass a fixed one.

## What is ported

| C# (src/FairPlay.Core) | Rust module |
|---|---|
| UniversityBrowserPolicy.cs, UniversityExamContext.cs | `university` (policy); `fp_core::native_trust::Context` is reused as the context |
| BoxSignIn.cs | `box_sign_in` |
| DukeNetIDSignIn.cs | `duke_netid` |
| BoxPolicy.cs | `box_policy` |
| OpenBookTabs.cs | `open_book` |
| SiteDenyList.cs | `site_deny` (+ generated `site_deny_data`) |
| SiteRule.cs | `site_rule` |
| DenyLists.cs | `deny_lists` (+ generated `deny_lists_data`) |
| DownloadPolicy.cs | `download` |
| BrowserDialogPolicy.cs | `dialog` |
| FileAccess.cs (FilePicker, SiteFrameScript, SiteData) | `file_access` |
| NavigationPolicy.cs | `navigation` |
| WebViewArguments.cs | `webview` |
| ClipboardSeparation.cs | `clipboard` |
| VpnPolicy.cs | `vpn` |
| NativeBrowserRequest.cs | `native_request` |
| the event rules of UniversityBrowserView.cs (shell) | `mode::ModePolicy` |

Reused from fp-core, not duplicated: `connect::allowed` (entry normalisation, entry matching, frame rule, shared
suffix list), `native_trust::Context`, `crypto::is_safe_token`, `crypto::native_exit::parse_lock_id`.

URL handling: .NET `System.Uri` and the `url` crate differ, so `util` adds a fail-closed parser (rejects control
characters, whitespace, backslash and user info), percent-decoding of paths, punycode host and default-port
helpers. The look-alike cases of the C# tests (explicit :443, punycode, `%2e%2e`, `..%2f`, `\@`) are tested.

## Tests

Mac (`cargo test -p fp-modes`): 60 integration tests, all passing, in `tests/`:
`box_policy` 9, `duke_netid` 2, `open_book` 6, `university` 9, `download` 3, `native_request` 8,
`navigation` 12, `mode` 11. Each test bundles many of the C# `Check(...)` assertions, and the check names are
kept. They cover:
- every sign-in chain: Box SSO return (`duke.account.box.com/sso/ping_federate`), Duke NetID with Duo in the main
  OJ tab (both transports), frames and redirects, per-tab rights (a reference tab never gets either chain);
- signed-context lists, resources, assets, deny list, wildcard refusals, tab cap, open-book auto-open;
- downloads (origin, size, names, folder, junctions), dialogs, clipboard, VPN client pinning and window budget,
  load retry, opener refusals, lock conflicts, reload planning;
- locked / pre-locked / teacher paths, allowed-site entries and frames, SiteRule (7 shared vectors), file picker
  and pane scripts, site-data rules, process deny lists.

Also clean: `cargo fmt --all -- --check`, and `cargo clippy -p fp-modes --all-targets -- -D warnings` on the Mac
and on `x86_64-pc-windows-msvc`.

Windows CI: the workflow "Windows native validation" runs `cargo test --workspace` on windows-latest, so fp-modes
is covered without a workflow change.

CI run 47621854551 (windows-latest, branch claude/modes): all 60 fp-modes tests pass on Windows (fmt, clippy -D warnings and
check were green too). The run as a whole is red only because of tests outside this crate: 4 in
`fp-windows` transport (`deadline_and_cancellation_...`, `live_tls_...`, `proxy_tunnel_...`, `wrong_pin_...`) and 1 in
`fp-shell`; the main branch's last three runs are red as well. Not touched, owned by the other team.

## What only a real PC can confirm

- Real WebView2 event shapes: that `Source` is empty or `about:blank` exactly when assumed, that redirects raise
  `NavigationStarting` per hop, and that popups of a Box tab report the opener's source.
- The real Duke NetID + Duo and Box sign-in against the live IdPs (hosts and paths follow the C# constants).
- Real junction check for the download folder (`download::folder_safe` takes the junction test as a closure), the
  real Authenticode check for the Cisco client (`vpn::signer_accepted` takes the verified signer name), and the
  real file dialog class names.
- Timing: the VPN window budget and retry ladder use plain seconds; the shell supplies a monotonic clock.

## Integration notes for the shell

Build one `ModePolicy::new(protected_transport, dev, clock)` per exam view and call:

| WebView2 event | Call |
|---|---|
| signed context accepted / renewed | `apply_context(&Context, policy_expiry)` (or `set_references`, `set_assets`) |
| `NavigationStarting` | `on_navigation(owns_lock, &TabContext, url)` -> `Allow`, `OpenInNewTab{box_tab}`, `Block{notice}` |
| `FrameNavigationStarting` | `on_frame_navigation(owns_lock, &tab, url)` -> bool |
| `WebResourceRequested` | `on_resource_request(owns_lock, &tab, url, ResourceKind)` -> bool (false: answer 403) |
| `NewWindowRequested` | `on_new_window(owns_lock, &tab, url)` -> `Refuse` / `OpenTab{box_tab}` |
| `DownloadStarting` | `on_download(owns_lock, url, name, total_bytes)`; then `download::folder_safe`, `name_safe`, `unique_name`, `MAX_BYTES` |
| a browser-process top-level window | `on_dialog(class, owned_by_browser, children)` -> `Close` / `Leave` |
| selected tab changed | `on_tab_switch(from, to)` -> clear the clipboard when true |
| renewal | `tabs_to_close(&[TabState])`, `open_book_next` / `open_book_opened`, `open_book_menu` |
| reload button | `plan_reload(&BrowserNavigation, shown)` |
| exam page `open_box` / close | `open_box(&Value)`, `box_allows_page`, `box_refuses_request`, `box_allows_popup`, `close_box` |
| exam-server pages | `ModePolicy::server_page_allowed(&LockPhase, path)`, `server_frame_allowed(url, sites)` |

`TabContext` carries the tab kind (`Main`, `Box`, `Reference`), its current `Source` and the open-tab count. Rights
are per tab: only `Main` gets the Duke NetID chain, only `Box` the Box sign-in chain, and a Box tab keeps that
right only while its own top-level address is on the chain. A view that does not own the lock refuses everything.
As in the C# shell, the institution (the OJ) counts as an allowed page for every tab. The lower-level policies
(`university::UniversityPolicy`, `native_request`, `vpn`, `navigation`, `file_access`, `deny_lists`) are public for
the parts of the shell that are not WebView2 events.

## Moved into fp-core (round 7)

- `util.rs` is now `fp_core::uri` (`parse_url` fail-closed parser, `idn_host`, `decoded_path`, `unescape`,
  `truncate_utf16`, `strict_https_parts`, ...); fp-modes uses it through `crate::util`. Tests: `fp-core/tests/uri.rs`.
- IDNA: `fp_core::connect::allowed::normalized_entry` now converts Unicode entries (also `*.` ones) to punycode
  like .NET `IdnMapping`; separators, whitespace and control characters in a Unicode name are refused. ASCII
  entries pass through unchanged. `navigation::normalize_site` is `normalized_entry(site.trim())` (C# trims).
- `shared_suffix_data` lives in `fp_core::connect::shared_suffix_data`, with `allowed::is_server_shared_suffix`
  (the DKU server rule: exact list, single label, country second level, Blogger). It stays a separate function
  from `allowed::is_shared_suffix` on purpose: that one also refuses every subdomain of a shared host.
- `SiteRule` is `fp_core::site_rule::SiteRule` (one copy; fp-session had a second one). Fields are private,
  use `host()`, `wildcard()`, `path_prefix()`.
- `NetworkFailureKind` and `TLS_TEXT` are in `fp_core::network` (fp-modes re-exports them), so fp-windows'
  `TransportError` can map onto one type.
- VPN: `VpnWindowBudget`, `LoadRetryPolicy`, `NetworkEdge`, `signer_accepted`, `is_cisco_image_name` were deleted;
  fp-modes re-exports `fp_core::vpn::{WindowBudget, LoadRetry, NetworkEdge, ...}` (milliseconds, `u64`). Added
  `WindowBudget::can_open`, `LoadRetry::failures/prompted/PROMPT_AFTER`. The client list, `may_hold_front` and
  `installed` stay here (they use `fp_core::vpn::approved_path`).

## Stays in fp-modes

All policies (navigation paths, download, dialogs, box, DKU, open-book, deny lists, mode table) and the
native-request texts: no fp-core overlap.
