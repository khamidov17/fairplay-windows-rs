# Round 20 updater review and recovery preservation

The supplied Windows report at workstream start remains failed native run `47762644229` and package run `47762644234` at `962815c`, predating round 19. The observed installer failure is `SetSecurityInfo` returning error 5 while protecting the installation root. Round 19's protection-handle `READ_CONTROL` correction remains a candidate repair until current Windows execution. No additional ACL access or sharing changes were justified by that stale evidence.

## Changes

Review found that the new missing-current-executable refusal applied only when recovery entered in `Staged`. An interrupted `Swapping` journal can also recover to `Staged`, either by restoring `previous` to `current` or by retaining the original current directory before its rename. If that directory lacked its executable, recovery previously deleted the journal and then failed the relaunch, losing durable recovery authority.

The executable and directory validation now applies to every recovered `Staged` state immediately before journal retirement. A portable regression covers both interrupted filesystem states, retained version authority and staged manifest, no attempted launch, startup recovery detection and repeated refusal without discarding the remaining journal. Existing direct-Staged tests continue to require byte-preserved evidence on refusal. Recovery still releases mutation guards before a valid relaunch.

The native ACL regression now starts with an actual protected, inheritable Everyone-full-control directory and existing nested payload. It invokes the production guard/protection path and reads back the exact protected user/SYSTEM root ACL and inherited user/SYSTEM child/file ACLs. It also requires payload preservation and root rename refusal. Existing tests started with already-private roots, so their reprotection checks did not prove replacement of inherited legacy broad access. This fixture changes only an isolated test directory, never a production ACL.

## Validation and limits

Workstream rustfmt and `git diff --check` passed. The coordinator owns serialized Cargo validation and independent review; consult `docs/validation-round-20.md` for completed results. No Cargo build, Git mutation, remote call, prohibited-directory read or source-sibling write was performed by this workstream. No Windows runtime success is claimed. Actual ACL/installer acceptance and installed-App recovery, first-start health and rollback remain Windows evidence gates.

## Failed native startup cleanup

Follow-up review found a separate launch error-path defect. After successful suspended process creation, a job-assignment or thread-resume failure attempted termination but ignored the wait result. It returned the same ordinary launch error as a process that never existed, so the apply loop could immediately roll back without a child handle even though termination had not been established.

Both native failure paths now invoke the existing bounded, positively confirmed termination implementation. Confirmed cleanup preserves the original launch error and normal rollback behavior. Unconfirmed cleanup returns a typed IO error; the apply loop recognizes it, reports failure and retains the new/current and old/previous trees plus the Swapped journal without rollback or relaunch. This change does not assert that these rare native failures occurred in supplied CI.

Portable tests require one cleanup attempt, preserve the native original error on confirmed termination, preserve its cause on unconfirmed termination, and drive a full update through failed startup to require both versions, staging and the Swapped journal unchanged with no rejection record or relaunch. A Windows regression creates an actual suspended child and requires the cleanup path to confirm its exit. The existing ordinary-start-failure regression still requires successful rollback, and tracked-job termination regression still covers descendants.

Independent reviewer approved the recovered-Staged and legacy ACL slices. This workstream independently reviewed the desktop event wait correction: only `WAIT_OBJECT_0` and `WAIT_TIMEOUT` are authoritative lock states; an invalid/failed wait now preserves the existing live-marker fallback. Native fixture evidence remains pending.
