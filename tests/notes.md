# Test notes

Findings from testing `src/schema.sql` that later steps need to account for.

## Unknown claim id: `INSERT ... SELECT` tombstone silently succeeds

Found 2026-12-15 by the differential run against `tests/oracle.rs`; reproduced on SQLite 3.45.1.

**Affects:** `retire_claim` and the tombstone half of `transfer_claim` in `src/store.rs` (Step 2).

**What happens.** A tombstone has to echo its lease's `node_id`, `holder` and `expires_at`. The
obvious way to write it copies them from the lease row:

```sql
INSERT INTO claims
SELECT ?event_id, claim_id, node_id, holder, 'retired', expires_at
  FROM claims WHERE claim_id = ?claim_id AND kind = 'lease';
```

When the claim id is unknown the `SELECT` yields no rows, so nothing is inserted, no row trigger
fires, and the statement succeeds with 0 rows changed. `claims_retire_guard` never gets to raise
`NOT_FOUND: unknown claim_id`. The oracle requires `StoreError::NotFound` here.

The schema is not at fault: a `BEFORE INSERT` trigger only runs when there is a row to insert.

**What the store must do.** Either:

1. Offer a row unconditionally with `INSERT ... VALUES`, taking the echoed columns from scalar
   subqueries. For an unknown id they come back `NULL`, the guard runs before the `NOT NULL`
   check, and it raises `NOT_FOUND: unknown claim_id`. Verified:

   ```sql
   INSERT INTO claims VALUES (
     ?event_id, ?claim_id,
     (SELECT node_id    FROM claims WHERE claim_id = ?claim_id AND kind = 'lease'),
     (SELECT holder     FROM claims WHERE claim_id = ?claim_id AND kind = 'lease'),
     'retired',
     (SELECT expires_at FROM claims WHERE claim_id = ?claim_id AND kind = 'lease'));
   ```

2. Or keep `INSERT ... SELECT` and treat 0 rows changed as `NotFound`. This puts the check in
   Rust instead of the schema, and the message has to be written there too.

Option 1 keeps the schema as the only place that decides.

**Test to keep.** The Step 3 suite needs a case for `retire_claim` and `transfer_claim` with an
unknown id expecting `NotFound`; a store using the `INSERT ... SELECT` form would return `Ok`.

## Differential run: schema agrees with the oracle on the seven ops

Run 2026-12-15 on rusqlite 0.44.0 bundled SQLite, in memory. No disagreement found.

- 30,000 random op sequences (about 1.43 million steps, seeds 1–3), each op issued as the raw
  INSERTs a store would issue, inside a transaction rolled back on error.
- Compared after every step: Ok/Err, exact message, event id, all five views (contents and row
  order), and all six tables.
- All 27 oracle error messages were reached. Six deliberately broken schema copies were each
  caught within 300 sequences.
- Only the two tombstone-half transfer messages were treated as equal (see below).

Not covered by this run: raw SQL outside the seven ops, on-disk re-open, WAL, concurrency.

## Transfer: two messages the schema cannot word like the oracle

**Affects:** `transfer_claim` in `src/store.rs`.

The tombstone insert of a transfer fires `claims_retire_guard`, which cannot tell a transfer from a
plain `retire_claim`, so it raises `NOT_FOUND: unknown claim_id` and
`INVARIANT: claim already retired` where the oracle says `NOT_FOUND: unknown old_claim_id` and
`INVARIANT: old claim already retired`. The variants match. If the Step 3 suite compares full
messages, `transfer_claim` must rewrite these two.

## Raw SQL can reach states the oracle cannot

Found 2026-12-15 by the adversarial run (485 scripted attacks, 1.2 million fuzzed statements);
the three cases below reproduced on SQLite 3.45.1. None is reachable through the seven ops issued
correctly. No attack broke mutual exclusion, no-dangling-edges, +1 versioning, the clock, or
append-only at default settings.

### 1. An event is not tied to one operation

Every payload guard checks that the row attaches to the latest event, never that the event is
still unused. The only per-event limits are the `nodes` and `edges` primary keys. All accepted:

```sql
INSERT INTO events VALUES (2, 2000000000);
INSERT INTO nodes VALUES (2, 'a', 'node', NULL);
INSERT INTO edges VALUES (2, 'e1', 'a', 'a', 'link');
INSERT INTO vocabulary VALUES ('k1', 2, 2);
INSERT INTO vocabulary_retirements VALUES ('k1', 2, 3);
```

A transfer-shaped pair for an expired claim is also accepted when the lease is inserted before
the tombstone (`claims_retire_guard` does not look at sibling rows on the event):

```sql
INSERT INTO events VALUES (3, 2000000000);
INSERT INTO claims VALUES (3, 'x1', 'a', 'alice', 'lease', 2000000010);
INSERT INTO events VALUES (4, 2000000010);          -- x1 expires exactly here
INSERT INTO claims VALUES (4, 'x2', 'a', 'bob', 'lease', 2000000099);
INSERT INTO claims VALUES (4, 'x1', 'a', 'alice', 'retired', 2000000010);
```

The oracle reaches the same rows only as two events (acquire, then retire); as one op it is a
transfer and fails with `CONFLICT: old claim expired at recorded_at`.

**Closed 2026-12-15.** Every payload guard now also raises
`INVARIANT: event already carries an operation` when the event has any payload row, looked up
through the new `event_payload` view. Two exceptions, both needed by the oracle:

- the four seed kinds share Event #1 (and only Event #1);
- a `'lease'` row may follow a claim tombstone on the same event for the same node, which is a
  transfer. Nothing may follow that lease.

Both repros above are now rejected at the second payload row, in either insert order, and
`INSERT OR REPLACE` cannot get round it. Payload can no longer be attached to Event #1 after the
seed. The differential harness still shows zero mismatches (10,000 sequences, two new seeds).

The check replaced the per-table `nodes is append-only` / `edges is append-only` insert checks,
which it subsumes; a second node or edge row on one event now gets the new message.

Cost: a new index `claims_by_event`, and `vocabulary` / `vocabulary_retirements` are scanned on
every write (no index on their `event_id`; both tables are small). Transfer cost measured flat
from 1,000 to 20,000 claims (about 18 µs).

### 2. Events with no payload are accepted

`events_guard` checks only id contiguity and the clock.

```sql
INSERT INTO events (recorded_at) VALUES (2000000000);
INSERT INTO events VALUES (3, 9223372036854775807);
```

An empty event still advances the clock; the second one expires every lease and makes any future
lease impossible. The schema cannot close this: the event row must exist before its payload and
SQLite has no deferred triggers. The store must always write event and payload in one
transaction and roll back both on error.

### 3. `PRAGMA ignore_check_constraints = ON` removes the only guard on `claims.kind`

Both claim triggers are gated on `NEW.kind` being `'lease'` or `'retired'`; any other kind is
stopped only by the `CHECK`. With the pragma on, such a row skips every guard:

```sql
PRAGMA ignore_check_constraints = ON;
INSERT INTO claims VALUES (1, 'c9', 'ghost', 'mallory', 'link', -1);
```

Accepted: attached to the seed event, naming a node that does not exist. With `foreign_keys` also
off, the kind need not be in the vocabulary (breaks Invariant 4). `active_claims` is unaffected,
but the junk claim id is permanently unusable.

**Closed 2026-12-15** by `claims_kind_guard`, a `BEFORE INSERT` trigger on `claims` that aborts
with `INVARIANT: claim kind must be lease or retired` for any other kind. Verified with
`foreign_keys` and `ignore_check_constraints` each on and off. It fires before the `CHECK`, so a
bad claim kind now gets a prefixed message in every configuration. A `NULL` kind still fails
with the bare `NOT NULL constraint failed: claims.kind`.

### Notes for `store.rs` from the same run

- NULLs, wrong types and bad claim kinds are rejected by SQLite itself, with messages that carry
  no `INVARIANT:` / `CONFLICT:` / `NOT_FOUND:` prefix (`NOT NULL constraint failed: ...`,
  `CHECK constraint failed: ...`, `cannot store BLOB value in TEXT column ...`,
  `datatype mismatch`). The error mapping needs a fallback for these.
- `INSERT OR IGNORE` turns those bare failures into silent no-ops (0 rows, no error), and
  `INSERT OR ROLLBACK` rolls back the whole open transaction. A trigger's `RAISE(ABORT)` is not
  swallowed by any conflict clause. Use plain `INSERT` for all writes.
- `foreign_keys = OFF` alone enables nothing: every foreign key is also enforced by a trigger.
- Accepted and oracle-legal, but worth knowing: empty-string ids and kinds; kinds differing only
  by case or whitespace are distinct; `claim_id` is not checked to be a UUID.

Not covered by this run: concurrent writers, rusqlite's bundled SQLite, DDL attacks
(`DROP TRIGGER`, `writable_schema`).

## Re-open, compatibility, views and plans run

Run 2026-12-15 against the 210-line schema (after `claims_kind_guard` and `event_payload`), on
SQLite 3.38.0 (built from the sqlite.org amalgamation), 3.45.1 and 3.55.0 (what rusqlite 0.44
bundles). Results identical on all three. No correctness defect: seed, re-open and views match
the oracle. The five problems below were re-run and reproduced on 3.45.1.

### 1. Every write scans the whole vocabulary (introduced by `event_payload`)

`vocabulary` and `vocabulary_retirements` have no index on `event_id`, so the `event_payload`
probe in every guard scans both. Recording one node, by number of kinds: 500 → 17 µs,
2,000 → 48 µs, 8,000 → 174 µs. It was flat at about 5 µs before the view was added.

**Fixed 2026-12-15** by `vocabulary_by_event` and `vocabulary_retirements_by_event`. The probe
now searches all five tables by index (0.9 µs at any size) and recording a node is flat again:
5.8 µs at 500 kinds, 6.0 µs at 8,000. The `add_kind` figure in item 2 is unaffected by this fix
in kind: `vocabulary_version` still scans.

### 2. Insert cost grows with the history of one entity

Linear in m, the number of past rows for that one id (total table size does not matter: inserts
stay at 6–19 µs from 1,000 to 100,000 rows per table).

| Operation | m=500 | m=2,000 | m=8,000 | Cause |
|---|---|---|---|---|
| Renew a lease on a node with m past leases | 199 µs | 770 µs | 3,431 µs | `claims_lease_guard` probes `active_claims WHERE node_id = ?`, which walks every past lease of the node |
| Re-record an edge with m past rows | 68 µs | 265 µs | 1,114 µs | `edges_by_id` is `(edge_id, event_id)`; the "edge is retired" lookup needs `kind` and visits every row |
| `add_kind` with m kinds | 37 µs | 121 µs | 462 µs | `vocabulary_version` is `MAX` over both tables with no index on `version` (figure includes item 1) |

The lease case is the one that matters in use: a worker renewing one node's lease in a loop is
quadratic overall (4,000 renewals took 5.2 s).

**Lease case fixed 2026-12-15.** The conflict check in `claims_lease_guard` now looks only at the
node's newest lease (`event_id = MAX(event_id)` over the node's leases, one index seek). That is
equivalent: each lease is admitted only when every earlier lease on the node is retired or
expired, and the clock never moves back, so no older lease can become active again. Renewal is
now flat: 16.4 µs at m=500, 16.9 µs at m=8,000. Checked with 30,000 differential sequences
(zero mismatches) and 400,000 fuzzed raw statements (no invariant violation).

**Edge case fixed 2026-12-15.** The "edge is permanently retired" check in `edges_guard` now reads
only the edge's newest row (`ORDER BY event_id DESC LIMIT 1`, one seek on `edges_by_id`).
Equivalent because the guard lets nothing follow a tombstone, so only the newest row can be one.
Re-recording an edge is now flat: 7.9 µs at m=500, 8.1 µs at m=8,000. Checked with 30,000
differential sequences (zero mismatches) and 300,000 fuzzed raw statements (no invariant
violation).

**Vocabulary case fixed 2026-12-15.** `vocabulary_version` no longer takes `MAX` over a union of
both tables. It reads the version on each table's newest change (`ORDER BY event_id DESC,
version DESC LIMIT 1`) and takes the larger. Equivalent because every change must carry the
current version + 1 and attach to the latest event, so versions rise with event order. The two
`by_event` indexes were widened to `(event_id, version)` so this is one index row per table; no
index was added. An empty vocabulary still yields `NULL`. `add_kind` is now flat: 7.2 µs at 500
and at 8,000 kinds. Checked with 30,000 differential sequences (zero mismatches) and 300,000
fuzzed raw statements (no invariant violation).

Still open: `active_claims WHERE node_id = ?` as a read, which still walks the node's whole
lease history. That is a query-shape decision for `store.rs`, not an index.

### 3. Re-running the schema on an initialised database needs the write lock

The two seed `INSERT`s take the write lock even when they offer no rows. So `open` on an
existing file fails with `SQLITE_BUSY` while another connection is inside `BEGIN IMMEDIATE`,
fails with `SQLITE_READONLY` on a read-only connection, and fails with `SQLITE_BUSY_SNAPSHOT`
(which a busy timeout does not retry) if the batch runs inside a plain deferred `BEGIN` and
another connection commits first.

**For `store.rs`:** run the schema batch inside `BEGIN IMMEDIATE` with a busy timeout, or skip
the batch when the database is already initialised. Never a deferred `BEGIN`.

### 4. A half-initialised database is not repaired if something writes to it first

Interruption alone is fine: cutting the run after any of the 39 statements and re-running always
recovers. But from "events seeded, vocabulary empty", raw SQL can wedge the file:

- Append one bare event: every later run fails with
  `INVARIANT: write must attach to the latest event` (the seed hardcodes event 1), and the
  vocabulary stays empty for good.
- Insert one kind (`INSERT INTO vocabulary VALUES ('ticket', 1, 42)`): accepted with version 42,
  because the version check compares against `1 + NULL` on an empty vocabulary. Re-run then
  skips the seed silently, leaving a database with no seed kinds.

**For `store.rs`:** running the batch inside one `BEGIN IMMEDIATE` makes the half-state
impossible (rollback leaves zero objects). The `1 + NULL` version check is a schema hole in its
own right and could be closed with a `COALESCE`.

### 5. Line budget

210 lines against ~150: 168 code, 18 comment-only, 24 blank. 65 lines are over 100 characters.

### Passed, and worth relying on

- **Idempotent re-open (Invariant 10):** fresh and with 26 events of history, on an on-disk WAL
  file: four close/reopen/re-run cycles, two live connections interleaved, inside each kind of
  transaction, and through rusqlite `execute_batch`. Tables, views and `sqlite_schema` identical;
  Event #1's `recorded_at` not rewritten. Four processes racing to initialise one new file ended
  correct in every trial.
- **SQLite 3.38:** `unixepoch()` is the newest construct used and arrived in 3.38.0, so "3.38+"
  is exact. The whole battery passes on a real 3.38.0 build.
- **Views:** all 15 state-building oracle unit tests reproduced as SQL, plus hand-built cases,
  match the oracle in contents and row order.
- **One operation per event:** of 80 ordered pairs of payload rows on one event, only tombstone
  then lease on the same node is accepted.
- **Header comment:** each claim checked and true, apart from the two transfer messages.

### Notes for `store.rs` from the same run

- **View order is only a default.** It holds for a direct `SELECT` and with `WHERE` or `LIMIT`,
  but is lost in any join and under `GROUP BY`. Read methods must add their own
  `ORDER BY event_id DESC` (plus `kind ASC` for `active_vocabulary`).
- **Guard errors arrive as** `ConstraintViolation`, extended code 1811
  (`SQLITE_CONSTRAINT_TRIGGER`), which distinguishes them from SQLite's own bare constraint errors.
- **`PRAGMA journal_mode = WAL` can itself fail** with "database is locked" when several
  processes open a new file at once (roughly 3–13 of 100 trials); it needs the busy timeout too.
- **`IF NOT EXISTS` means schema edits never reach an existing file.** A changed trigger or view
  is not applied to a database created by an earlier version (follows from the construct; not
  tested).
- **No index covers** `active_edges WHERE src_node_id = ?` or `active_claims WHERE holder = ?`;
  both are full scans.

Not covered: power loss mid-statement, file-backed timings (all timings are in memory),
`ANALYZE`-influenced plans.

## Lock-in pass

Run 2026-12-15 against the 217-line schema; changes below produced the 227-line file. Five
reviews: oracle differential, raw-SQL attack, re-open/compatibility, plans and cost, Lean/spec
conformance. The differential found no divergence (5.5M steps), and the changed file was re-run
through the same harness (hand cases, i64 extremes, 721k random steps, schema re-run
mid-history): 0 mismatches.

### Changed in the schema

- **`events_guard` is now `BEFORE INSERT`** and replaces `events_no_replace`. As an `AFTER`
  trigger it relied on the journal to undo a rejected row; with `PRAGMA journal_mode = OFF` the
  row stayed, so the clock could be rewound and two leases made active on one node.
- **`active_edges` asks `nodes` directly** whether an endpoint is retired. Probing `active_nodes`
  walked an endpoint's whole history per edge: 300 edges on a node rewritten 20k times read in
  1.8 s before and 0.7 ms after.
- **Vocabulary version check uses `IS NOT`**, so it no longer passes on an empty vocabulary, and
  **the seed completes a partial seed** (`kind NOT IN`) instead of skipping when any kind exists.
- **`event_clock` view** gives `last_recorded_at` a view to read, as the spec requires of reads.
- **Format stamp:** the script ends with `PRAGMA application_id = 0x464C5947` ('FLYG') and
  `PRAGMA user_version = 1`.
- Comments corrected; dead `c.kind ASC` tie-break dropped from `active_claims`.

### Notes for `store.rs` from this pass

- **Pass `event_id` explicitly** (`last + 1`). An auto-assigned id is not visible to a `BEFORE`
  trigger, so `INSERT INTO events (recorded_at) ...` is rejected.
- **Gate `open` on the stamp.** Both pragmas are transactional, and setting one takes the write
  lock even when the value is unchanged; reading does not. Read them first: on an empty unstamped
  file run the script inside one `BEGIN IMMEDIATE`; on a file stamped with this version skip the
  script; anything else is `StoreError::Storage`. Re-running the script unconditionally would
  relabel an older file without changing its trigger or view bodies.
- **Skipping the script also matters for read-only opens:** on the bundled 3.55.0 the DDL fails
  on a read-only connection even with `IF NOT EXISTS`.
- **Transfer:** tombstone first, then lease, and roll back the whole transaction if the lease
  half fails, or a failed transfer becomes a retire.
- **Event #1 is stamped with `unixepoch()`**, before `set_now` can apply. Tests must seed the
  oracle from `last_recorded_at()` and pin times at or above it.
- **Row mapping needs an error path** for a `claim_id` that is not a lowercase UUID and for TEXT
  that is not valid UTF-8; raw SQL can store both.

### Left as is

- `active_claims` is linear in claim history (one lease renewed 1M times: 1.4 s for one row). A
  loose scan per node is far faster for renewal-heavy stores but slower for many claimed nodes.
- `claim_id` shape is not enforced in the schema (a GLOB trigger would do it).
- `nodes_by_id` and `edges_by_id` name `event_id`, which the rowid already supplies; dropping it
  saves 16-21% of index size, no time. Checked on 3.45.1 only.
- Not re-verified on SQLite 3.38.0 in this pass.
