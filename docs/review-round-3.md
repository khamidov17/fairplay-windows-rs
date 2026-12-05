# Round 3 focused review

This review covers only this round's configuration/pin policy, native deadline and process consent, Windows runtime foundations, development shell and CI/package integration. The complete application's security, concurrency, error-path and end-to-end review is still open. Cross-compilation is not Windows runtime evidence.

## Corrections made during review

| Finding | Correction and evidence |
|---|---|
| A general URL parser could normalize empty authority, empty user-info or whitespace before configuration checks. | Configuration parsing explicitly rejects these ambiguous raw forms; strict URI regression cases pass. The typed API also refuses absolute destinations, hidden path traversal and deployment-prefix escapes. |
| C#'s finishing-without-deadline early return could retain a deadline despite an explicit signed hold. | Rust applies hold/terminal disarming before the finishing exception, matching Mac. A signed-session regression covers held finishing without deadline. |
| An identical accepted context reused on timer ticks could shift the deadline or count as a probe answer if not tracked. | The new failsafe binds the private session owner and accepted request generation, applies each generation once and re-observes before each decision. Signed-envelope tests cover duplicate and foreign-session cases. This was addressed in the initial design. |
| Partial Win32 child creation could leave the parent window alive on an error before host ownership was installed. | A temporary RAII window guard owns the HWND immediately after creation and transfers ownership only after all controls exist. The host tracks destruction so it cannot destroy a reused HWND. Windows failure-path runtime injection remains open. |
| Destroying COM values while a `RefCell` mutable borrow remained live could make reentrant callbacks panic. | Controller/webview/environment values are taken or cloned out of the borrow before any COM operation or destruction. No unsafe `Send` implementation or cross-thread COM access is introduced. |
| Closing before asynchronous WebView2 initialization finished needed explicit late-callback handling. | Stopped state precedes close; pending operations are tracked, late environments cannot create controllers and late controllers close themselves. Shutdown pumps callbacks for at most five seconds. A Windows subprocess test exercises early close. |
| An unbounded inner message-drain loop could defeat the shutdown deadline under continuous messages. | The pump processes at most 64 messages per batch and checks the deadline between batches. Independently reviewed after correction. |
| A panic/error while waiting for a shell-test subprocess could leave the owned child running. | A test-only RAII child guard kills and reaps it. Normal, timeout and error paths retain bounded cleanup. |

## Trust and concurrency conclusions

Configuration and development are separate types. Release parsing never reads runtime environment or falls back to public development defaults. Native readiness requires the configured keys and helper digest. This does not prove the eventual executable embeds private production configuration, verifies a helper file or has a compile-time release flavor; those remain integration work.

TLS decision inputs deliberately represent trusted adapter observations. They are not a cryptographic X.509 verifier. A pinned platform chain or a verified custom chain ending at a selected pinned anchor is required, with leaf consistency, hostname and bounds checks. The complete source DER roots are copied unchanged and match independent baseline digests. The future network adapter must supply actual validated chains, hostnames and server-auth evidence; page content must never supply them. Default proxies, authenticated proxy/PAC, redirects, cancellation and actual socket TLS remain absent.

Native deadline authority comes from the already accepted live session, not public JSON or writable saved records. The failsafe is runtime-local and must use the sleep-inclusive Windows interrupt clock. No deadline result or process-consent decision is an OS release/termination capability; the host must recheck live owner/generation and held process identity immediately before effects.

Windows process watches hold noninherited query/synchronize handles. Creation time is read from the same handle; waits never reopen a PID, and the numeric exit code 259 does not masquerade as liveness. WTS allocations and process handles have RAII ownership. Missing boot identity returns unavailable instead of synthesizing authority from wall time. The application lease retains the protected byte-lock across the full intended host lifetime, while per-store transactions continue to guard individual mutations. It does not exclude the older C# application or resist every hostile same-user path replacement.

The shell is a single-threaded COM STA with weak callback ownership, native Quit and a fixed offline document. It cannot connect to an exam, read native lock state, acknowledge lockdown or invoke an unlock. All required browser settings must succeed before navigation. There is no fallback that silently disables a failed policy registration. Production main/frame provenance, SSO, Connect and native state integration remain absent. Temporary-profile cleanup is bounded and can report a leftover directory; full BrowserProcessExited/crash cleanup and migration remain open.

## Independent review coverage

- Configuration agent implemented and reviewed config/pins, then independently reviewed the deadline component against both C# and Mac timing rules and the new per-exam-switch real-server scenarios. The review confirmed signed device requests, verified state/connector responses, fixture-local mutations and failure cleanup; audit-table persistence remains untested.
- Windows runtime agent implemented and reviewed clock/process/ownership adapters, then independently reviewed config/pins, process consent, deadline clock compatibility, shell lifetime/error paths, and PowerShell/workflow integration.
- Shell agent implemented and reviewed the actual Win32/WebView2 host, then corrected parent/peer findings and re-ran cross-check and clippy.
- Coordinator reviewed the added runtime and shell code, deadline and consent implementation, packaging changes, current sources, per-exam-switch server scenarios and all final validation results.

No definite acceptance defect remained in this reviewed component slice. This is not an assertion that every security rule of the final application is implemented, or that Windows runtime races, physical suspend, keyboard/desktop enforcement or power-loss restoration have been tested.

## Packaging and CI review

The workflow builds all crates, tests the workspace on Windows and requires the runtime for WebView2 smoke tests. It does not install a large browser SDK/runtime on this Mac. The package script checks MZ/PE signatures and x64 machine type for all three development executables, creates per-file hashes, verifies each compressed archive entry against the staged SHA-256 and writes a ZIP hash/size report. The loader is statically linked; Evergreen remains a prerequisite.

No installer/feed, release publication, signing secret, deployment-host access or GitHub API call was introduced. PowerShell packaging changes have been reviewed but await execution by the coordinator's next Windows run. The old successful CI report covers only the unchanged round-2 checkpoint.
