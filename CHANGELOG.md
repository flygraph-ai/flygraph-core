# Changelog

All notable changes to `flygraph-core` are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this crate adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [1.1.0] - 2026-12-20

### Added
- **`GraphStore::open_existing(path)`:** Opens an existing Format 7 store without creating a database file. A missing path returns `StoreError::NotFound`. An empty, truncated, corrupt, or non-Format-7 file returns `StoreError::Storage` and leaves the file unchanged, with no `-wal` or `-shm` sidecar files.
- **Reserved kind constants and retirement helpers:** Exports `RETIRED_KIND` (`flygraph:retired`) and `LEASE_KIND` (`flygraph:lease`). Adds `GraphStore::retire_node` and `GraphStore::retire_edge` as thin wrappers over `record_node` and `record_edge`.

### Compatibility
- `GraphStore::open` and `GraphStore::open_in_memory` keep the `1.0.0` create-or-open behavior.
- Store format stamp remains `7`.

## [1.0.0] - 2026-12-19

First stable release of `flygraph-core` on SQLite store format 7 (`PRAGMA application_id = 0x464C5947`, `PRAGMA user_version = 7`).

### Added
- **Advisory leases (Option B, Format 7):** Retiring a node hides any live lease on that node from `active_lease` and `active_claims`, rejects `transfer_claim` on the retired node, and still allows `retire_claim` to record a tombstone.
- **Immutable edge endpoints (Format 7):** Later writes to an existing `edge_id` must use the original `(src_node_id, dst_node_id)` pair.
- **Forward-compatible public enums & formatting:** Marked `StoreError` and `Change` as `#[non_exhaustive]`, implemented `Display` for `EventId`, and enabled the `v4` feature on the re-exported `uuid::Uuid`.
- **Compiled Lean differential verification:** Compiled the Lean 4 (`v4.37.1`) trace driver once with hex-encoded tokens and compared it directly against both `tests/oracle/mod.rs` and `GraphStore`.
- **WAL concurrency, recovery, and query-plan gates:** Added explicit `PRAGMA busy_timeout = 5000`, `PRAGMA synchronous = FULL`, `PRAGMA foreign_keys = ON`, 35-object schema validation on open, truncated-header rejection (`< 100` bytes), peer-open retry, and dedicated `tests/concurrency.rs`, `tests/recovery.rs`, and `tests/query_plans.rs` suites.
- **Packaging, supply-chain, and multi-OS CI:** Added crates.io metadata and strict `include` list in `Cargo.toml`, GitHub Actions CI across `ubuntu-latest` (`1.89` MSRV and `stable`) and `macos-latest` (`stable`), `cargo-deny` (`deny.toml`), `cargo-semver-checks`, `cargo-fuzz` smoke runs, zero-comment enforcement (`.github/zero_comments.py`), and a packaged downstream consumer smoke test.
- **User-facing documentation:** Added an ultra-minimal ASD-STE100 `README.md` and a 3-tier `Guarantees and limits` section in `docs/guide.md` anchored to runnable public-API doctests.

### Changed
- **Unified vocabulary & lease label guard (Format 6):** Unified `vocabulary` into a single append-only table matching the Lean model, rejected `flygraph:lease` as a node or edge label, and closed the same-event lease-guard bypass.
- **Public-API fuzzer:** Rebuilt `fuzzer/` on the public `GraphStore` API rather than raw SQL.

### Compatibility
- Store format stamp is `7`. `GraphStore::open` rejects stores written with earlier format stamps (`1`–`6`) without modifying them.
- Minimum Supported Rust Version (MSRV) is `1.89` (Rust Edition 2024).
