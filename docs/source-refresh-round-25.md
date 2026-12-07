# Round 25 source refresh

Read-only startup hashing of the round-24 snapshot found five changed Mac source paths out of 943. The coordinator externally checkpointed inherited Rust changes as `b8d8db1`; this team made no Git mutations or sibling writes. `source-snapshot-round-25.tsv` retains the full inventory with refreshed hashes; `out/round-25-source-drift.json` records old/new hashes.

Changed sources: `mac/Sources/LockApp/ExamNavigator.swift`, `mac/Sources/LockApp/SiteTabs.swift`, `mac/Sources/LockCore/ExamScope.swift`, `mac/Sources/LockCore/SignInScope.swift`, and `mac/Sources/Proctora/BoxSiteTabs.swift` in the read-only FairPlay sibling.

The source adds an opt-in Box-only Duo handoff from a recorded redirect/form chain for script, link and POST actions. Ordinary exam scopes retain the prior strict behavior. A direct jump from the exam/site itself does not acquire that exception. Box reference tabs opt in; other tabs do not. The 16-origin check applies to this new jump branch; the existing Swift strict redirect/form branches have no general 16-origin cap. The Mac also names the blocked host in reference-tab notices.

The comparison exposed an older Rust integration gap: reference tabs used a stateless helper as their full policy, whereas Mac applies that helper after a per-tab SignInScope. The round-25 change adds isolated scopes, confirmed navigation identity, own-site reset, scoped frame/document checks and own-site-only popup routing. Box still has its final host/account-path ceiling. Only the exact OJ reference receives its HTTPS port-4431 service exception. Default exam and generic exam scopes do not opt into the new tab exceptions.

Coverage includes portable core/mode/App tests and actual-App policy queries against references returned in real signed server responses. Browser callbacks remain simulated in the App server fixture. Native method/source attribution, institutional SSO and physical browser behavior remain acceptance gates; no native parity is inferred from portable tests. Blocked navigation and popup notices now name only the parsed host; paths, queries and fragments are excluded. Portable notice tests cover this; visual/native acceptance remains open.

A later read-only audit found one further change: `mac/Sources/Proctora/Config.swift` now reports 0.9.3 instead of 0.9.2 in external commit `945a3e4a7`. The version-only change introduces no additional wire or policy behavior. The refreshed round-25 snapshot includes it. The intermediate mismatch evidence is retained in `out/round-25-source-final.json`.
