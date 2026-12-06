# Round 12 hidden-window recovery

A visible foreign window whose HWND had been reused for a different PID or class could be hidden using the previous window's journal record. Normal and crash restoration then correctly refused the mismatched identity, leaving the newly hidden window invisible. The hider now replaces the record and persists it before hiding the replacement. A failed write retains the earlier in-memory record and leaves the replacement visible.

Review also found that a later sweep could overwrite recovery evidence changed since the last successful write. The hider now tracks its exact last-persisted bytes. Initial writes require absence; subsequent writes require matching bytes. Every hide, including an already-recorded window becoming visible again, checks journal ownership. Changed, deleted or unowned evidence is preserved or left absent, and another hide is refused. Partial restoration continues to retain the remaining records only while the evidence is still owned.

Four portable regressions cover reused handles through normal/crash restoration, failed re-journaling and retry, changed/unowned evidence, and a same-identity window reappearing after evidence changes or deletion. Independent review identified and verified the same-identity refinement. Consolidated executed checks are in validation-round-12.md.

This retains the source journal's HWND/PID/class identity granularity. Path comparisons do not prove protection against a hostile same-user process replacing paths between calls. Physical window hiding/restoration and Windows storage effects still require Windows acceptance.
