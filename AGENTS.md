# AGENTS.md — Storage-First Event-Sourced Graph (Rust Library Crate)

## 1. Mission & Core Philosophy
This repository is a reusable **Rust library crate (Edition 2024)** implementing a minimal, append-only, event-sourced graph over the **SQLite that `rusqlite` bundles**.
**Storage is the source of truth.** Never design public structs, traits, or wrappers ahead of `src/schema.sql`.

This file holds rules only. It does not describe the code: read `src/schema.sql` and `src/store.rs` for what the library does, and `tests/flygraph-core.lean` for the invariants, the definition of every read, and why they hold.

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

---

## 3. Repository Layout & Strict Build Order
Keep the layout flat (max 2 directory levels; **no** `utils.rs`, `helpers.rs`, or `common.rs`). Build and verify strictly in order—do not start Step N+1 until Step N passes Section 6:

| Step | Path | Responsibility |
|---|---|---|
| **0** | `tests/flygraph-core.lean`, then `tests/oracle/mod.rs` | Always proofs first. Before any other work, suggest to the owner the definitions and lemmas the change needs; once the files are unlocked, state and prove them in the model, bring the oracle up to the model, and compare the two |
| **1** | `src/schema.sql` | Storage and everything the database enforces |
| **2** | `src/store.rs` & `src/lib.rs` | Single `GraphStore` struct over the schema; `src/lib.rs` only re-exports and includes `docs/guide.md` as the crate documentation |
| **3** | `tests/` | `proptest-state-machine`, schema enforcement, and on-disk idempotent re-open tests |
| **4** | *(Optional)* Separate crate / Cargo feature | Any HTTP API or CLI must live in a separate binary crate or behind a non-default Cargo feature so library consumers pull zero extra deps |

| Path | EDIT | NOTE |
|---|---|---|
|`docs/guide.md`| EDITABLE | The usage guide, shown as the crate's rustdoc. State behaviour only as an asserted example, with a line or two of prose per section; `cargo test` runs the examples and requires every public item to appear in one |
|`tests/flygraph-core.lean`| READ ONLY | The Lean model: state, `step`, the definition of every read, and every theorem about them. Change it only when the owner unlocks it for the task (Step 0) |
|`tests/flygraph-core-trace.lean`| EDITABLE | Prints the model's `step` results and reads for comparison with the oracle; compiles only together with the model. Change its output format and the renderer in `tests/differential.rs` together |
|`tests/oracle/mod.rs`| READ ONLY | Rust transcription of the Lean model, writes and reads alike. Do not call it from `src/`; change it only when the owner unlocks it for the task, and only to follow the model |

---

## 4. Rules the Model and the Tests Do Not Hold
Nothing fails when one of these is broken, so this section is the only guard:

- **Closed public API.** `src/lib.rs` re-exports what `src/store.rs` already exposes and nothing else. Add, remove, or change a public item only when asked. Keep internal modules private. Public methods return `Result<_, StoreError>` and never leak a `rusqlite::Error`.
- **Strictly append-only.** Zero `UPDATE` or `DELETE` statements in `src/`. State changes append rows.
- **Serialized writes.** Every write transaction uses `TransactionBehavior::Immediate` (`BEGIN IMMEDIATE`), and `open` sets `PRAGMA foreign_keys = ON` and `PRAGMA journal_mode = WAL`. The Lean model does not cover this, and `cargo test` still passes with foreign keys off and deferred transactions.
- **Format stamp.** Raise `PRAGMA user_version` in `src/schema.sql` and `USER_VERSION` in `src/store.rs` together whenever any schema object changes.

---

## 5. Explicit Anti-Patterns (DO NOT DO)
- **DO NOT** load `schema.sql` from disk at runtime—always embed `src/schema.sql` via `include_str!("schema.sql")`.
- **DO NOT** pull HTTP, CLI, serialization, ORM (`diesel`, `sea-orm`), or async runtime (`tokio`, `sqlx`) crates into default `[dependencies]`.
- **DO NOT** pass or return `serde_json::Value`, `HashMap`, `anyhow::Error`, or `Box<dyn Error>` in `src/`.
- **DO NOT** wrap `rusqlite::Connection` in a `trait GraphRepository` or mock SQLite in `tests/`—always test against real SQLite.
- **DO NOT** use `.unwrap()` or `.expect()` anywhere in `src/`.
- **DO NOT** write comments of any kind in any file in the repo: no SQL `--` or `/* */`, no Rust `//`, `///`, or `//!`, no Lean `--` or `/- -/`, no `#` in TOML, shell, or `.gitignore`. Reasoning belongs in commit messages. The only exceptions are the header Cargo generates in each `Cargo.lock` and the `#!` line of a shell script.
- **DO NOT** hardcode runtime `V` kinds into Rust `enum`s or per-kind domain structs.
- **DO NOT** build in-memory graph caches, Rust-side indexes, or Rust event-replay loops.
- **DO NOT** put worker loops, heartbeats, retry queues, or job execution logic inside the library.

---

## 6. Verification & Definition of Done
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
| **Property-Based Suite (`proptest`)** | One generated step strategy drives three comparisons with `tests/oracle/mod.rs`, each checked at every step and covering every read the model defines: `GraphStore::open_in_memory()` (**≥200 cases**); an on-disk `GraphStore` re-opened mid-sequence, comparing stored rows as well as reads (**≥100 cases**); and the Lean model run through `tests/flygraph-core-trace.lean` (**≥50 sequences**). A failing case is appended to a file under `tests/proptest-regressions/` and replayed first on later runs; commit that file with the fix |
| **Schema & Re-Open Tests** | Direct SQL `UPDATE`/`DELETE`/seed-retirement/reserved-kind insertion/clock-rewind/lease-overlap are rejected by the schema; opening the same temp DB file twice preserves exact `events` count and `V.version` |
| **Formal Proof (`lean`)** | `lean tests/flygraph-core.lean` exits 0 with no output, on the version `lean-toolchain` pins. Core Lean only (no Mathlib, no Lake project), no `sorry`, and only the standard axioms (`propext`, `Classical.choice`, `Quot.sound`) |

---

## 7. Open Follow-Ups
- **Times before the last event.** `active_claims`, `active_lease` and `unclaimed_nodes` answer an `as_of` earlier than the last event from today's rows, not from history; decide whether to keep, clamp or refuse such times, starting with the Lean model.
