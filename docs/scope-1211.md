# Redirects stay inside the declared set, challenge gate fails closed (owner decision 2026-12-11)

An independent review found two browser-side gaps. Both are closed here.

## 1. A redirect never widens the browsing area

Before: any redirect target of a navigation that began on an allowed page joined `scope` and
`redirect_hosts` until the exam page committed again. An open redirect on an allowed site (or a
student-controlled link to one) opened an arbitrary site for the rest of the lock.

Rule (`crates/fp-core/src/connect/scope.rs`, `SignInScope::decide_redirect_hop`):

- A redirect hop (same navigation id, started on an allowed page) is admitted only if its host is
  declared: the signed allowed list, a default sign-in host (`SIGN_IN_DEFAULTS`), Duo `api-*`, the
  tab's extra https origins, or a redirect-only tenant (`*.okta.com`, `*.instructure.com`, Google
  accounts) which are default sign-in hosts; or if it is already in this chain's scope. Anything else
  gets `Block(RedirectNotAllowed)` and never reaches `scope`, `redirect_hosts` or the wipe list.
- Bounds per navigation: at most `MAX_REDIRECT_HOPS = 12` hops and `MAX_REDIRECT_HOSTS = 8` distinct
  hosts, then `Block(RedirectLimit)`. Real chains: Duke NetID + Duo (OJ) 3 hops, Box + Duke SSO + Duo
  about 8 hops over 5 hosts (`a_real_length_duke_box_chain_fits_in_the_bounds`). The margin is deliberate.
- `did_redirect` re-checks every pending hop (declared or in scope) and keeps the `MAX_SCOPE_HOSTS`
  cap, so the scope can never grow past 16 hosts through redirects.
- A tenant reached by redirect stays usable only for the chain's sign-in pages (existing rules: no
  links to redirect-only hosts, form POST rules unchanged). Scope resets when the exam page commits.
- A redirect from an exam page or sign-in page to an undeclared host is refused, and browsing that
  host afterwards by link, script, reload or history is refused too.

Connect tabs (`fp-modes::connect_tabs`, `fp-app::connect_tabs`): the runtime path uses the same
`SignInScope` (via `Spec::sign_in_scope`), so it follows the rule above. `sign_in(url, redirected=true)`
already admits only the default sign-in list, Duke SSO and Duo (never an arbitrary host) and only from a
chain page; negative tests now pin that for generic, DKU OJ and Box tabs.

Existing tests changed because they relied on an undeclared redirect target being admitted
(`scope(&[])` + `idp.uni.example`, `duo-side.example`, `saml.school.test`, `unlisted-idp.example`): the
hosts are now declared in the fixture, or the test asserts the new refusal. No assertion about a
declared chain was weakened. One assertion (`!response_allowed(SSO)` before confirmation) cannot hold for
a declared host, which answers before confirmation by design; it now checks the undeclared host and
`in_scope`.

Not changed (observed, outside this task): a cross-site form POST from the exam page (SAML POST binding)
still follows `decide_strict`'s POST rules, which admit up to `MAX_FORM_HOSTS = 3` form hosts without
requiring them to be declared.

## 2. The challenge gate fails closed

- `crates/fp-session/src/challenge_gate.rs`: a response-stage pause of a main-frame http(s) document
  with no usable `responseStatusCode` (missing, not a number, outside 100..=599, or a network-error
  pause) is `Decision::Fail` (`Fetch.failRequest`, reason `Failed`), never continued. Sub-frames and
  non-document pauses keep the old release.
- The gate no longer holds the main-frame id learned once at install. `FrameTree` is seeded from
  `Page.getFrameTree` and updated by `Page.frameNavigated` (a frame without a parent becomes the main
  frame), `frameAttached` and `frameDetached` (`Page.enable` is called before). `decide_in` treats only a
  frame known as a child as a sub-frame; the main frame and any unknown frame id (for example a new id
  announced only at commit) are judged as the page. A changed id after a cross-site navigation can no
  longer bypass the gate. (A first attempt that called `Page.getFrameTree` inside each pause hung every
  gated navigation on Windows CI run 48738183302, so the tree is event-driven and nothing is awaited while a
  request is paused.)
- Tests: host tests in `crates/fp-session/tests/challenge_gate.rs`; native
  `native_challenge_gate_cancels_challenged_pages_and_passes_everything_else` now also navigates
  cross-site (`localhost` vs `127.0.0.1`) and checks the challenge is cancelled there and on return.

## Mac equivalent (`mac/Sources/LockCore/SignInScope.swift`, not edited)

The Mac has the same flaw: `decide` (line ~130) puts every hop of a started, allowed-started navigation
in `pending[n]` and returns `.allowPending` with no host check; `didRedirect` (~225) then inserts every
pending origin into `scope` (and `redirectHosts` unless form-entered) and `visitedHosts`, with no
`maxScopeHosts` check. The file's own comment (line ~21) says an open redirect on the exam site "IS a
redirect", i.e. it is accepted.

Equivalent change:

1. In `decide`, in the `started/startedAllowed` branch, before inserting into `pending`, require
   `isDeclared(a.url) || inScope(a.url)` (`declaredMatch` already includes the default sign-in list,
   Duo, redirect-only tenants and the signed list); otherwise return `.block(.redirectNotAllowed)` (new
   `Reason`). Exam hosts already returned `.allow` above.
2. Add `maxRedirectHops = 12` and `maxRedirectHosts = 8` and a per-navigation `chains: [Int: (hops: Int,
   hosts: Set<String>)]`; increment on each admitted hop, return `.block(.redirectLimit)` past either
   bound; clear the entry in `didEnd`.
3. In `didRedirect`, skip any pending URL that is not declared and not in scope, and respect
   `scope.count < maxScopeHosts || scope.contains(o)` before `scope.insert`.
4. Leave `didCommit` (scope reset on the exam page) and `responseAllowed` as they are.
5. Tests: open redirect exam to undeclared, redirect from a sign-in page to undeclared, a chain longer
   than the bounds, link to the undeclared host afterwards; adjust Mac tests that redirect to an
   undeclared IdP to declare it.
