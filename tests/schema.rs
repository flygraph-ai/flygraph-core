//! Schema enforcement and re-open tests, on a real database file.
//!
//! `GraphStore` builds a small history on disk. A second, raw connection to the same file then
//! tries what the store never does (UPDATE, DELETE, hand-written inserts) and must be stopped by
//! the schema itself with SQLite's constraint ABORT.

use std::path::{Path, PathBuf};

use flygraph_core::{GraphStore, StoreError};
use rusqlite::{Connection, ErrorCode};
use uuid::Uuid;

const TABLES: [&str; 6] = [
    "events",
    "vocabulary",
    "vocabulary_retirements",
    "nodes",
    "edges",
    "claims",
];

/// A private directory under the system temp dir, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("flygraph-core-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        TempDir(dir)
    }

    fn db(&self) -> PathBuf {
        self.0.join("graph.db")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Seven events after the seed, leaving at least one row in every table and a live lease on `a`.
fn populate(path: &Path) {
    let mut store = GraphStore::open(path).expect("open");
    store.set_now(Some(100));
    store.add_kind("task").expect("add_kind");
    store.add_kind("draft").expect("add_kind");
    store.retire_kind("draft").expect("retire_kind");
    store.record_node("a", "node", Some("alpha")).expect("node");
    store.record_node("b", "task", None).expect("node");
    store.record_edge("e", "a", "b", "link").expect("edge");
    store.acquire_claim("a", "alice", 500, None).expect("claim");
}

fn raw(path: &Path) -> Connection {
    let conn = Connection::open(path).expect("raw open");
    conn.pragma_update(None, "foreign_keys", "ON").expect("fk");
    conn
}

fn scalar(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |row| row.get(0)).expect(sql)
}

/// Every row of every table as text, to compare a database with itself over time.
fn dump(conn: &Connection) -> Vec<String> {
    let mut out = Vec::new();
    for table in TABLES {
        let sql = format!("SELECT * FROM {table} ORDER BY event_id, 1, 2");
        let mut statement = conn.prepare(&sql).expect("prepare dump");
        let columns = statement.column_count();
        let mut rows = statement.query([]).expect("dump");
        while let Some(row) = rows.next().expect("row") {
            let cells: Vec<String> = (0..columns)
                .map(|i| format!("{:?}", row.get_ref(i).expect("cell")))
                .collect();
            out.push(format!("{table}: {}", cells.join(" | ")));
        }
    }
    out
}

/// Runs `sql`, which must fail with a constraint ABORT, and returns the guard's message.
fn aborted(conn: &Connection, sql: &str) -> String {
    match conn.execute_batch(sql) {
        Err(rusqlite::Error::SqliteFailure(code, Some(message))) => {
            assert_eq!(code.code, ErrorCode::ConstraintViolation, "{sql}");
            message
        }
        other => panic!("expected ABORT from `{sql}`, got {other:?}"),
    }
}

/// Appends a bare event at the current clock inside an open transaction and returns its id.
fn next_event(conn: &Connection) -> i64 {
    conn.query_row(
        "INSERT INTO events (event_id, recorded_at) \
         SELECT MAX(event_id) + 1, MAX(recorded_at) FROM events RETURNING event_id",
        [],
        |row| row.get(0),
    )
    .expect("append event")
}

#[test]
fn update_and_delete_abort_on_every_table() {
    let dir = TempDir::new();
    populate(&dir.db());
    let conn = raw(&dir.db());
    let before = dump(&conn);
    for table in TABLES {
        assert!(scalar(&conn, &format!("SELECT COUNT(*) FROM {table}")) > 0);
        let expected = format!("INVARIANT: {table} is append-only");
        let update = format!("UPDATE {table} SET event_id = event_id");
        assert_eq!(aborted(&conn, &update), expected);
        assert_eq!(aborted(&conn, &format!("DELETE FROM {table}")), expected);
    }
    assert_eq!(dump(&conn), before);
}

#[test]
fn seed_kinds_cannot_be_retired() {
    let dir = TempDir::new();
    populate(&dir.db());
    let conn = raw(&dir.db());
    let tx = conn.unchecked_transaction().expect("begin");
    let event_id = next_event(&tx);
    for kind in ["retired", "node", "link", "lease"] {
        let sql = format!(
            "INSERT INTO vocabulary_retirements (kind, event_id, version) \
             VALUES ('{kind}', {event_id}, 1 + (SELECT version FROM vocabulary_version))"
        );
        assert_eq!(
            aborted(&tx, &sql),
            "INVARIANT: seed kind is permanently locked"
        );
    }
}

#[test]
fn event_clock_cannot_rewind_and_ids_cannot_skip() {
    let dir = TempDir::new();
    populate(&dir.db());
    let conn = raw(&dir.db());
    let rewind = "INSERT INTO events (event_id, recorded_at) \
                  SELECT MAX(event_id) + 1, MAX(recorded_at) - 1 FROM events";
    assert_eq!(
        aborted(&conn, rewind),
        "INVARIANT: recorded_at must not move backward"
    );
    for sql in [
        "INSERT INTO events (recorded_at) VALUES (1000)",
        "INSERT INTO events (event_id, recorded_at) SELECT MAX(event_id) + 2, 1000 FROM events",
    ] {
        assert_eq!(aborted(&conn, sql), "INVARIANT: event_id must be last + 1");
    }
}

#[test]
fn second_lease_on_a_node_aborts() {
    let dir = TempDir::new();
    populate(&dir.db());
    let conn = raw(&dir.db());
    let tx = conn.unchecked_transaction().expect("begin");
    let sql = format!(
        "INSERT INTO claims (event_id, claim_id, node_id, holder, kind, expires_at) \
         VALUES ({}, '{}', 'a', 'bob', 'lease', 900)",
        next_event(&tx),
        Uuid::new_v4()
    );
    assert_eq!(
        aborted(&tx, &sql),
        "CONFLICT: node already holds an active lease"
    );
}

#[test]
fn rows_cannot_use_a_kind_outside_the_vocabulary() {
    let dir = TempDir::new();
    populate(&dir.db());
    let conn = raw(&dir.db());
    let tx = conn.unchecked_transaction().expect("begin");
    let event_id = next_event(&tx);
    for kind in ["ghost", "draft"] {
        let sql = format!(
            "INSERT INTO nodes (event_id, node_id, kind, value) VALUES ({event_id}, 'a', '{kind}', NULL)"
        );
        assert_eq!(aborted(&tx, &sql), "INVARIANT: kind unknown or retired");
    }
    assert_eq!(
        scalar(&conn, "SELECT COUNT(*) FROM pragma_foreign_key_check"),
        0
    );
}

/// Vocabulary version, event clock, and the number of active nodes, edges and claims.
fn snapshot(store: &GraphStore) -> (i64, i64, usize, usize, usize) {
    let vocabulary = store.vocabulary().expect("vocabulary");
    assert_eq!(
        vocabulary.kinds,
        ["task", "lease", "link", "node", "retired"]
    );
    (
        vocabulary.version,
        store.last_recorded_at().expect("clock"),
        store.active_nodes().expect("nodes").len(),
        store.active_edges().expect("edges").len(),
        store.active_claims().expect("claims").len(),
    )
}

#[test]
fn reopening_preserves_history_exactly() {
    let dir = TempDir::new();
    populate(&dir.db());
    let conn = raw(&dir.db());
    let before = dump(&conn);
    assert_eq!(scalar(&conn, "SELECT COUNT(*) FROM events"), 8);

    let first = GraphStore::open(dir.db()).expect("re-open");
    let second = GraphStore::open(dir.db()).expect("re-open while open");
    assert_eq!(snapshot(&first), snapshot(&second));
    assert_eq!(snapshot(&first), (4, 100, 2, 1, 1));
    drop((first, second));

    assert_eq!(dump(&conn), before);
    assert_eq!(scalar(&conn, "SELECT COUNT(*) FROM events"), 8);
    assert_eq!(
        scalar(&conn, "SELECT COUNT(*) FROM events WHERE event_id = 1"),
        1
    );
    assert_eq!(scalar(&conn, "SELECT version FROM vocabulary_version"), 4);
}

#[test]
fn store_file_is_stamped_and_in_wal_mode() {
    let dir = TempDir::new();
    populate(&dir.db());
    let conn = raw(&dir.db());
    let mode: String = conn
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .expect("journal_mode");
    assert_eq!(mode, "wal");
    assert_eq!(scalar(&conn, "PRAGMA application_id"), 0x464C_5947);
    assert_eq!(scalar(&conn, "PRAGMA user_version"), 1);
}

#[test]
fn open_rejects_files_it_did_not_stamp() {
    let dir = TempDir::new();
    let foreign = dir.0.join("foreign.db");
    raw(&foreign)
        .execute_batch("CREATE TABLE t (x)")
        .expect("foreign schema");
    let future = dir.0.join("future.db");
    raw(&future)
        .execute_batch("PRAGMA application_id = 0x464C5947; PRAGMA user_version = 2")
        .expect("future stamp");
    let junk = dir.0.join("junk.db");
    std::fs::write(&junk, [0x5A_u8; 4096]).expect("junk file");
    let missing = dir.0.join("no-such-dir").join("graph.db");
    for path in [&foreign, &future, &junk, &missing] {
        let error = GraphStore::open(path).expect_err("must not open");
        assert!(
            matches!(error, StoreError::Storage(_)),
            "{path:?}: {error:?}"
        );
    }
    assert_eq!(
        scalar(&raw(&foreign), "SELECT COUNT(*) FROM sqlite_schema"),
        1
    );
    assert!(!dir.0.join("foreign.db-wal").exists());
}

#[test]
fn wall_clock_is_recorded_and_clamped() {
    let mut store = GraphStore::open_in_memory().expect("open");
    assert_eq!(store.last_recorded_at().expect("clock"), 0);
    store.record_node("a", "node", None).expect("node");
    let wall = store.last_recorded_at().expect("clock");
    assert!(wall > 1_700_000_000, "wall clock was not read: {wall}");
    store.set_now(Some(5));
    store.record_node("a", "node", Some("later")).expect("node");
    assert_eq!(store.last_recorded_at().expect("clock"), wall);
}

#[test]
fn omitted_claim_ids_are_fresh_v4_uuids() {
    let mut store = GraphStore::open_in_memory().expect("open");
    store.set_now(Some(10));
    store.record_node("a", "node", None).expect("node");
    let acquired = store.acquire_claim("a", "alice", 50, None).expect("claim");
    let first = store.active_claims().expect("claims").remove(0);
    assert_eq!(
        (first.event_id, first.claim_id.get_version_num()),
        (acquired, 4)
    );

    let moved = store
        .transfer_claim(first.claim_id, "bob", 90, None)
        .expect("transfer");
    let claims = store.active_claims().expect("claims");
    assert_eq!(claims.len(), 1);
    assert_eq!(
        (claims[0].event_id, claims[0].holder.as_str()),
        (moved, "bob")
    );
    assert_eq!(claims[0].claim_id.get_version_num(), 4);
    assert_ne!(claims[0].claim_id, first.claim_id);
}
