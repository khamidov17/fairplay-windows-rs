# Round 24 source refresh

Startup hashes matched all 943 paths in `source-snapshot-round-10.tsv`. A later read-only audit found external working-tree edits to `fairplay/server/app/connect/site_api.py` and `fairplay/server/app/connect/v2.py`. This team did not write either source checkout. The previous snapshot remains unchanged; `source-snapshot-round-24.tsv` records the refreshed hashes of the same inventoried paths.

The server now accepts omitted/null `exam` in connector ticket redemption only for a site-declared exam belonging to the authenticated site. Successful discovery returns the ticket's real exam reference plus the site's key and optional declared end. Explicit named-exam redemption retains exact matching and its existing response shape. Ticket expiry, cancellation, one-use spending and active-attempt checks remain. These are connector responses; the desktop's signed attempt/ticket schemas are unchanged.

Round 24 adds copied-real-server coverage for discovery redemption and retains named redemption coverage. Final results and source verification are recorded in `validation-round-24.md`. This snapshot inventories existing paths; it is not a claim that external work stopped or that all future source changes are covered.
