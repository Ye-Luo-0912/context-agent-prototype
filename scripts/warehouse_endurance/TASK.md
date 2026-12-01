# Upgrade the Warehouse Ledger

Ship a backward-compatible migration of a legacy SQLite warehouse ledger to an offline-capable transfer service. Own the analysis, implementation, tests and handoff for this single request. Choose your own work order. The existing module `warehouse.legacy` and `test_legacy.py` are frozen. You may create or edit `warehouse/store.py`, `warehouse/service.py`, `warehouse/cli.py`, `test_transfer.py` and `MIGRATION.md`. Use the Python standard library.

## Storage and compatibility

The v1 database uses `stock(warehouse TEXT, sku TEXT, quantity INTEGER, PRIMARY KEY(warehouse, sku))`, with SQLite `user_version=1`. Keep its data and the existing `python -m warehouse.cli stock DB WAREHOUSE SKU` behavior and output. The existing `init` command must still create a v1 DB for compatibility. Introduce `warehouse.service.upgrade(path)`, which atomically creates the v2 transfer ledger, sets `user_version=2` and returns integer `2`. Repeated upgrades are safe. Recognize both v1 and v2. Raise `ValueError("unsupported_version")` for any other source version and do not change it. A successful upgrade leaves quantities and v1 schema readable.

## Transfer contract

Expose `warehouse.service.apply(path, event)`, `apply_batch(path, events)` and `snapshot(path)` in addition to `upgrade`. These data operations require v2 and raise `ValueError("upgrade_required")` for other versions. A v2 check does not auto-migrate the DB.

- A move event has exactly `{"op":"move","id":"move-1","sku":"ITEM","source":"A","dest":"B","qty":4}`. Atomically debit the source and credit the destination, creating the destination stock row when needed. A missing row has quantity zero. Return exactly `{"id":"move-1","status":"applied"}`. Reject insufficient stock with `ValueError("insufficient_stock")`.
- A reverse event has exactly `{"op":"reverse","id":"undo-1","transfer":"move-1"}`. Reverse one prior move atomically if the original destination still has enough stock. The target must be a move. Raise `ValueError("unknown_transfer")` for a missing or non-move target and `ValueError("already_reversed")` when a different reverse already succeeded. A failed attempt does not reserve an id.
- IDs, warehouse names and SKUs match ASCII `[A-Za-z0-9_.-]{1,64}`. A quantity must be an integer from 1 through 1,000,000,000. Boolean and float values are invalid. Source and destination differ. For invalid operation schemas raise `ValueError("invalid_event")`.
- Record applied events durably. Replaying an identical event by id returns exactly `{"id":ID,"status":"duplicate"}` and leaves stock unchanged, including after reopening the DB. For a valid event with the same id and different payload, return `ValueError("event_conflict")`. JSON field order has no bearing on equality.
- `apply_batch` accepts a list of events. Return the same receipts in input order. New writes and ledger entries are all-or-nothing for the entire list, even if a failure comes late in the list. Existing entries remain intact. An empty list returns `[]`. A non-list raises `ValueError("invalid_batch")`. Multiple independent SQLite writers must preserve the stock invariant when racing for the same units.
- `snapshot` returns exactly `{"balances":[{"warehouse":"A","sku":"ITEM","quantity":3}],"applied_ids":["move-1"]}` with all existing stock rows, including zeros. Sort balances by `(warehouse, sku)` and ids lexicographically. This operation is read-only.

## CLI and handoff

Preserve the old CLI commands. Add `upgrade DB`, `apply DB EVENT_JSON`, `sync DB EVENTS_JSONL_FILE` and `snapshot DB`. Print one JSON value for each v2 success. For `upgrade`, print the number `2`. Ignore blank lines in the JSONL file. Parse all lines before applying the batch. Print `{"error":"invalid_json"}` to stderr and exit 2 on malformed JSON. Print an analogous error object to stderr and exit 2 on the defined domain errors. Successful v2 calls have exit 0 and empty stderr.

Add automated tests covering migration, idempotence, reversal, all-or-nothing sync and backward compatibility. Explain in `MIGRATION.md` how to back up, upgrade, verify and roll back with the backup. Finish with a concise summary of what changed, how to operate it and the checks you actually ran. A separate grader will test edge cases and update-order invariants on fresh databases.
