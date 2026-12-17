# AGENTS.md — Storage-First Event-Sourced Graph (Rust Library Crate)

## 1. Mission & Core Philosophy
This repository is a reusable **Rust library crate (Edition 2024)** implementing a minimal, append-only, event-sourced graph over **SQLite ≥ 3.45.1**.
**Storage is the source of truth.** Never design public structs, traits, or wrappers ahead of `src/schema.sql`.

Target core library size: **800–1,500 LOC** (hard ceiling: **2,500 LOC**).

---

## 2. The Six Formal Primitives
Every feature must map cleanly to these six elements—do not invent additional core abstractions:

| Symbol | Name | Definition |
|---|---|---|
| `x` | `Event` | Any append-only entry or modification to `n, e, k, c, V` with a timestamp |
| `n` | `Node` | An entity entry carrying defined `Kind`s, each with an optional text value |
| `e` | `Edge` | A directed connection (`src -> dst`) between two nodes with a `Kind` |
| `k` | `Kind` | An atomic semantic label belonging to `V` |
| `c` | `Claim` | A time-limited lease (work token) indicating active work on a `Node` |
| `V` | `Vocabulary` | The runtime-defined set of allowed `Kind`s with a monotonic version number |

### Immutable 4-Term Seed Vocabulary (`V` @ v1)
`V` is bootstrapped at Event `#1` as **version `1`** with four permanently locked kinds that **can never be retired**:
- `"retired"` — permanent tombstone for `n`, `e`, `c`, or user-defined `k`
- `"node"` — baseline active `Node` kind
- `"link"` — baseline active `Edge` kind
- `"lease"` — active `Claim` (work token) kind

---

## 3. Repository Layout & Strict Build Order
Keep the layout flat (max 2 directory levels; **no** `utils.rs`, `helpers.rs`, or `common.rs`). Build and verify strictly in order—do not start Step N+1 until Step N passes Section 7:

| Step | Path | LOC Budget | Responsibility |
|---|---|---|---|
| **1** | `src/schema.sql` | ~200 lines | Idempotent append-only tables (`IF NOT EXISTS`), `STRICT` mode, triggers, foreign keys, the six read views (`active_vocabulary`, `vocabulary_version`, `active_nodes`, `active_edges`, `active_claims`, `event_clock`), the internal `event_payload` view the guards use, `INSERT OR IGNORE` Event `#1` seed, closing `application_id` / `user_version` format stamp |
| **2** | `src/store.rs` & `src/lib.rs` | 300–550 LOC | Single `GraphStore` struct (`open`, `open_in_memory`) embedding `include_str!("schema.sql")`; thin `src/lib.rs` re-exporting the public API |
| **3** | `tests/` | 300–600 LOC | `proptest-state-machine`, schema enforcement, and on-disk idempotent re-open tests |
| **4** | *(Optional)* Separate crate / Cargo feature | Out of core | Any HTTP API or CLI must live in a separate binary crate or behind a non-default Cargo feature so library consumers pull zero extra deps |

| Path | EDIT | NOTE |
|---|---|---|
|`tests/flygraph-core.lean`| READ ONLY | Formal lean proof of graph algebra |
|`tests/flygraph-core-lemmas.lean`| READ ONLY | Lemmas about the model's `step`; compiles only together with the model (Section 7) |
|`tests/oracle/mod.rs`| READ ONLY | oracle implementation of lean proof, do not call from src or modify file |

---

## 4. Public Library Interface & Algebraic Return Contract
`src/lib.rs` re-exports only `GraphStore`, `EventId`, `StoreError`, `VocabState`, `NodeRow`, `EdgeRow`, and `ClaimRow`. Keep internal modules private.

### Constructors
- `GraphStore::open(path: impl AsRef<Path>) -> Result<Self, StoreError>`
- `GraphStore::open_in_memory() -> Result<Self, StoreError>`

**Format stamp.** `schema.sql` ends by setting `PRAGMA application_id = 0x464C5947` (`'FLYG'`) and `PRAGMA user_version = 1`; raise `user_version` whenever any schema object changes. `open` reads both before anything else: on an empty, unstamped file it runs the script inside one `BEGIN IMMEDIATE`; on a file stamped with the current version it skips the script; anything else is `StoreError::Storage`.

### The 7 Allowed Core Write Operations (`src/store.rs`)
All mutations run inside `TransactionBehavior::Immediate` (`BEGIN IMMEDIATE`), record an authoritative `Event` timestamp, and append to `events` with an explicit `event_id = last + 1` (the `BEFORE INSERT` guard rejects an auto-assigned id):

1. `add_kind(&mut self, kind: &str)` *(increments `V` version by +1)*
2. `retire_kind(&mut self, kind: &str)` *(increments `V` version by +1)*
3. `record_node(&mut self, node_id: &str, kind: &str, value: Option<&str>)` *(`value` must be `None` when `kind` is `"retired"`)*
4. `record_edge(&mut self, edge_id: &str, src_node_id: &str, dst_node_id: &str, kind: &str)`
5. `acquire_claim(&mut self, node_id: &str, holder: &str, expires_at: i64, claim_id: Option<Uuid>)`
6. `retire_claim(&mut self, claim_id: Uuid)`
7. `transfer_claim(&mut self, old_claim_id: Uuid, new_holder: &str, new_expires_at: i64, new_claim_id: Option<Uuid>)` *(atomic retire + acquire for both renewal and handover)*

**Event clock.** No write takes a time argument. Each write reads the wall clock (UTC epoch seconds) and records `max(latest recorded_at, now)`, so the clock is clamped rather than rejected. Event `#1` is the one exception: the schema seeds it at `recorded_at = 0` and never reads the wall clock itself. For tests only, `#[doc(hidden)] pub fn set_now(&mut self, now: Option<i64>)` pins the time source to a fixed value (`None` returns to the wall clock); the clamp still applies.

### The 5 Read Operations (`src/store.rs`)
Each reads one view and returns rows newest first (`event_id DESC`), with its own `ORDER BY`:

1. `vocabulary(&self) -> Result<VocabState, StoreError>` *(views `vocabulary_version` and `active_vocabulary`)*
2. `active_nodes(&self) -> Result<Vec<NodeRow>, StoreError>`
3. `active_edges(&self) -> Result<Vec<EdgeRow>, StoreError>`
4. `active_claims(&self) -> Result<Vec<ClaimRow>, StoreError>` *(no `as_of` argument: evaluated at the latest `recorded_at`)*
5. `last_recorded_at(&self) -> Result<i64, StoreError>` *(view `event_clock`: the event clock that claim expiry is checked against)*

### Read Row Types
Row structs mirror their view's columns, all fields `pub`:

- `VocabState { version: i64, kinds: Vec<String> }` *(`kinds` newest first, ties by `kind` ascending)*
- `NodeRow { event_id: EventId, node_id: String, kind: String, value: Option<String> }` *(one row per `(node_id, kind)`, holding its latest value)*
- `EdgeRow { event_id: EventId, edge_id: String, src_node_id: String, dst_node_id: String, kind: String }`
- `ClaimRow { event_id: EventId, claim_id: Uuid, node_id: String, holder: String, kind: String, expires_at: i64 }`

A `claim_id` is stored as lowercase hyphenated text (`Uuid`'s default `Display` form).

### Native Algebraic Data Types (ADTs) — Zero Untyped Maps or JSON
- **Sum Type for Writes:** Every write method returns `Result<EventId, StoreError>`, where `EventId(pub i64)` wraps the appended `event_id`. Never leak raw `rusqlite::Error`, `anyhow::Error`, or `Box<dyn Error>`.
- **Closed Error Enum:**
  - `StoreError::InvariantViolation(String)`
  - `StoreError::ClaimConflict(String)`
  - `StoreError::NotFound(String)`
  - `StoreError::Storage(String)` *(only for I/O or database open failures)*
- **Product Types for Reads:** All read methods query SQLite `VIEW`s (`active_vocabulary`, `vocabulary_version`, `active_nodes`, `active_edges`, `active_claims`, `event_clock`) or `WITH RECURSIVE` CTEs and return typed structs (`Vec<NodeRow>`, `Vec<EdgeRow>`, `Vec<ClaimRow>`, `VocabState`).
- **Strict Boundary:** `serde_json::Value` and `HashMap<String, ...>` are **banned** from `src/`.

---

## 5. Non-Negotiable System Invariants
These invariants must be enforced by SQLite constraints/triggers and tested by `proptest`. The Lean 4 model (`tests/flygraph-core.lean`) and its lemmas (`tests/flygraph-core-lemmas.lean`) cover them only in part, so the schema and the tests carry the rest:

- **Proved:** #1, #2, #4, and #3 (the seed lock in the model, the `+1` version step in the lemmas).
- **Proved in a weaker form:** #5 — two active leases on one node must share a `claim_id`, which is "at most one" only together with #6.
- **True of the model's `step`, with no theorem stating it:** #6, #7.
- **True by definition in the model:** #8 (a property of the `activeEdges` read) and #10 (`open_idempotent` says nothing about SQLite).
- **Not modelled:** #9.

1. **Strictly Append-Only:** Zero `UPDATE` or `DELETE` statements anywhere in the codebase. State changes append `"retired"`.
2. **Monotonic Event Clock:** Every `Event` carries an authoritative UTC epoch timestamp (`recorded_at`) that never moves backward (`prev.recorded_at <= next.recorded_at`). All `Claim` expiry checks evaluate against this clock.
3. **Seed Lock & Monotonic Vocabulary Version:** `V` starts at `version = 1` containing `"retired"`, `"node"`, `"link"`, and `"lease"`. Those 4 seed kinds can never be retired, and every `add_kind` or `retire_kind` strictly increments `V.version` by `+1`.
4. **Vocabulary Integrity:** Every `kind` on `n`, `e`, and `c` must exist in `vocabulary` (enforced via FK).
5. **Claim Mutual Exclusion:** At the current event clock and any later timestamp (`t >= ` the latest `recorded_at`), each `node_id` has **at most one** active `"lease"` claim (`kind = 'lease'`, not retired, `t < expires_at`). Nothing is claimed for timestamps before the latest event.
6. **Fresh Claim IDs:** Every new lease must use a unique `claim_id` so it never collides with a historical `"retired"` tombstone. The store generates a UUID v4 when the caller passes `None`; a supplied `Uuid` is accepted in any version as long as it is unused.
7. **Zero-Gap Transfers:** Renewal and handover execute `retire_claim` + `acquire_claim` inside a single `BEGIN IMMEDIATE` transaction.
8. **No Dangling Edges:** `active_edges` must only return edges whose `src_node_id` and `dst_node_id` are both in `active_nodes`.
9. **Serialized Writes:** All write transactions must use `BEGIN IMMEDIATE` (`TransactionBehavior::Immediate`) with `PRAGMA foreign_keys = ON` and `PRAGMA journal_mode = WAL`. An in-memory store cannot use WAL and reports `memory` instead; `open` returns `StoreError::Storage` for any other journal mode.
10. **Idempotent Initialization:** Calling `GraphStore::open(path)` on an already-initialized database file succeeds cleanly without duplicating Event `#1` or altering existing history.

---

## 6. Explicit Anti-Patterns (DO NOT DO)
- **DO NOT** load `schema.sql` from disk at runtime—always embed `src/schema.sql` via `include_str!("schema.sql")`.
- **DO NOT** pull HTTP, CLI, serialization, ORM (`diesel`, `sea-orm`), or async runtime (`tokio`, `sqlx`) crates into default `[dependencies]`.
- **DO NOT** pass or return `serde_json::Value`, `HashMap`, `anyhow::Error`, or `Box<dyn Error>` in `src/`.
- **DO NOT** wrap `rusqlite::Connection` in a `trait GraphRepository` or mock SQLite in `tests/`—always test against real SQLite.
- **DO NOT** use `.unwrap()` or `.expect()` anywhere in `src/` (only permitted inside `tests/`).
- **DO NOT** write comments of any kind in `src/`: no SQL `--` or `/* */`, no Rust `//`, `///`, or `//!`. Reasoning belongs in commit messages. `tests/` is exempt.
- **DO NOT** hardcode runtime `V` kinds into Rust `enum`s or per-kind domain structs.
- **DO NOT** build in-memory graph caches, custom indexes, or Rust event-replay loops.
- **DO NOT** put worker loops, heartbeats, retry queues, or job execution logic inside the library.

---

## 7. Verification & Definition of Done
No step or PR is complete until all `cargo` checks pass with zero errors or warnings:

```bash
cargo check --locked
cargo fmt --check
cargo clippy --all-targets -- -D warnings -W clippy::unwrap_used -W clippy::expect_used -W clippy::cognitive_complexity
cargo test
```

| Check | Requirement |
|---|---|
| **Dependencies (`Cargo.toml`)** | Default `[dependencies]` contains **only** `rusqlite` (`features = ["bundled"]`) and `uuid` (`features = ["v4"]`) |
| **Packaging** | `src/schema.sql` is embedded at compile time and included in `cargo package --list` |
| **Formatting (`cargo fmt`)** | 100% formatted with zero diff |
| **Lint & Complexity (`clippy`)** | Zero warnings; `.unwrap()` and `.expect()` banned in `src/`; `cognitive-complexity-threshold = 10` in `clippy.toml` |
| **Property-Based Suite (`proptest`)** | `proptest-state-machine` passes with **≥200 cases** against `Connection::open_in_memory()` verifying Invariants #1–#9, except the WAL clause of #9, which an in-memory store cannot exercise and `tests/schema.rs` checks on disk |
| **Schema & Re-Open Tests** | Direct SQL `UPDATE`/`DELETE`/seed-retirement/clock-rewind/lease-overlap raise SQLite `ABORT`; opening the same temp DB file twice preserves exact `events` count and `V.version` (Invariant #10) |
| **SQLite Versions** | `src/schema.sql` as locked (199 lines, `user_version = 1`) verified 2026-12-16 on SQLite 3.45.1 (init, re-open, guards) and on 3.55.0, which `rusqlite` 0.44 bundles (differential against `tests/oracle/mod.rs`). 3.45.1 is the minimum supported version; nothing older is tested |
| **Formal Proof (`lean`)** | `lean tests/flygraph-core.lean` exits 0 with no output, and so does `cat tests/flygraph-core.lean tests/flygraph-core-lemmas.lean \| lean --stdin`; the lemma file reopens the model's namespace and does not compile on its own. Verified 2026-12-17 on Lean 4.37.0: core Lean only (no Mathlib, no Lake project). The model has 4 theorems (`open_idempotent`, `init_wellFormed`, `step_is_append_only`, `step_preserves_wellFormed`) and the lemma file 6 (`step_event_id_and_clock`, `step_clock`, `step_vocab_version`, `vocab_version_addKind`, `vocab_version_retireKind`, `vocab_untouched`). No `sorry`, only the standard axioms (`propext`, `Classical.choice`, `Quot.sound`), and neither file contains comments |
| **LOC Budget** | Core library stays within **800–1,500 LOC** (hard ceiling: **2,500 LOC**) |

