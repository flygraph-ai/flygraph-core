use std::path::{Path, PathBuf};
use std::sync::Barrier;

use flygraph_core::{GraphStore, StoreError, Uuid};
use rusqlite::{Connection, ErrorCode};

const TABLES: [&str; 6] = [
    "events",
    "vocabulary",
    "vocabulary_retirements",
    "nodes",
    "edges",
    "claims",
];

const RACING_OPENS: usize = 8;
const RACED_FILES: usize = 25;
const WRITERS: usize = 8;
const WRITES_EACH: usize = 100;
const CONTESTED_NODES: usize = 40;
const LOCK_WAITS: usize = 20;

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

fn populate(path: &Path) {
    let mut store = GraphStore::open(path).expect("open");
    store.add_kind(100, "task").expect("add_kind");
    store.add_kind(100, "draft").expect("add_kind");
    store.retire_kind(100, "draft").expect("retire_kind");
    store
        .record_node(100, "a", "node", Some("alpha"))
        .expect("node");
    store.record_node(100, "b", "task", None).expect("node");
    store.record_edge(100, "e", "a", "b", "link").expect("edge");
    store
        .acquire_claim(100, "a", "alice", 500, Uuid::new_v4())
        .expect("claim");
}

fn raw(path: &Path) -> Connection {
    let conn = Connection::open(path).expect("raw open");
    conn.pragma_update(None, "foreign_keys", "ON").expect("fk");
    conn
}

fn scalar(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |row| row.get(0)).expect(sql)
}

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

fn aborted(conn: &Connection, sql: &str) -> String {
    match conn.execute_batch(sql) {
        Err(rusqlite::Error::SqliteFailure(code, Some(message))) => {
            assert_eq!(code.code, ErrorCode::ConstraintViolation, "{sql}");
            message
        }
        other => panic!("expected ABORT from `{sql}`, got {other:?}"),
    }
}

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

fn snapshot(store: &GraphStore) -> (i64, i64, usize, usize, usize) {
    let vocabulary = store.vocabulary().expect("vocabulary");
    assert_eq!(
        vocabulary.kinds,
        ["task", "lease", "link", "node", "retired"]
    );
    let clock = store.last_recorded_at().expect("clock");
    (
        vocabulary.version,
        clock,
        store.active_nodes().expect("nodes").len(),
        store.active_edges().expect("edges").len(),
        store.active_claims(clock).expect("claims").len(),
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
    assert_eq!(scalar(&conn, "PRAGMA user_version"), 4);
}

#[test]
fn open_rejects_files_it_did_not_stamp() {
    let dir = TempDir::new();
    let foreign = dir.0.join("foreign.db");
    raw(&foreign)
        .execute_batch("CREATE TABLE t (x)")
        .expect("foreign schema");
    let past = dir.0.join("past.db");
    raw(&past)
        .execute_batch("PRAGMA application_id = 0x464C5947; PRAGMA user_version = 3")
        .expect("past stamp");
    let future = dir.0.join("future.db");
    raw(&future)
        .execute_batch("PRAGMA application_id = 0x464C5947; PRAGMA user_version = 5")
        .expect("future stamp");
    let junk = dir.0.join("junk.db");
    std::fs::write(&junk, [0x5A_u8; 4096]).expect("junk file");
    let missing = dir.0.join("no-such-dir").join("graph.db");
    for path in [&foreign, &past, &future, &junk, &missing] {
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
fn clock_starts_at_zero_and_is_clamped() {
    let mut store = GraphStore::open_in_memory().expect("open");
    assert_eq!(store.last_recorded_at().expect("clock"), 0);
    store.record_node(50, "a", "node", None).expect("node");
    assert_eq!(store.last_recorded_at().expect("clock"), 50);
    store
        .record_node(5, "a", "node", Some("later"))
        .expect("node");
    assert_eq!(store.last_recorded_at().expect("clock"), 50);
}

fn race_first_open(path: &Path) -> Vec<GraphStore> {
    let barrier = Barrier::new(RACING_OPENS);
    std::thread::scope(|scope| {
        let opens: Vec<_> = (0..RACING_OPENS)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    GraphStore::open(path)
                })
            })
            .collect();
        opens
            .into_iter()
            .map(|open| open.join().expect("open thread").expect("racing open"))
            .collect()
    })
}

#[test]
fn concurrent_first_opens_create_one_store() {
    for _ in 0..RACED_FILES {
        let dir = TempDir::new();
        let stores = race_first_open(&dir.db());
        for store in &stores {
            let vocabulary = store.vocabulary().expect("vocabulary");
            assert_eq!(vocabulary.version, 1);
            assert_eq!(vocabulary.kinds, ["lease", "link", "node", "retired"]);
            assert_eq!(store.last_recorded_at().expect("clock"), 0);
        }
        let conn = raw(&dir.db());
        assert_eq!(scalar(&conn, "SELECT COUNT(*) FROM events"), 1);
        assert_eq!(scalar(&conn, "SELECT COUNT(*) FROM vocabulary"), 4);
        assert_eq!(scalar(&conn, "PRAGMA application_id"), 0x464C_5947);
        assert_eq!(scalar(&conn, "PRAGMA user_version"), 4);
    }
}

fn waiting_for_lock<T>(mut write: impl FnMut() -> Result<T, StoreError>) -> Result<T, StoreError> {
    let mut result = write();
    for _ in 0..LOCK_WAITS {
        match &result {
            Err(StoreError::Storage(message)) if message == "STORAGE: database is locked" => {
                result = write();
            }
            _ => break,
        }
    }
    result
}

fn write_and_contend(path: &Path, writer: usize, start: &Barrier) -> (Vec<i64>, usize) {
    let mut store = GraphStore::open(path).expect("open");
    let mut event_ids = Vec::new();
    let mut won = 0;
    start.wait();
    for i in 0..WRITES_EACH {
        let node = format!("w{writer}-{i}");
        let written = waiting_for_lock(|| store.record_node(2, &node, "node", Some("v")));
        event_ids.push(written.expect("concurrent write").0);
        if i >= CONTESTED_NODES {
            continue;
        }
        let job = format!("job{i}");
        let claimed =
            waiting_for_lock(|| store.acquire_claim(2, &job, "worker", 1000, Uuid::new_v4()));
        match claimed {
            Ok(event_id) => {
                event_ids.push(event_id.0);
                won += 1;
            }
            Err(StoreError::ClaimConflict(message)) => {
                assert_eq!(message, "CONFLICT: node already holds an active lease");
            }
            Err(other) => panic!("contested claim: {other:?}"),
        }
    }
    (event_ids, won)
}

#[test]
fn concurrent_writers_are_serialized() {
    let dir = TempDir::new();
    let path = dir.db();
    let mut setup = GraphStore::open(&path).expect("open");
    for job in 0..CONTESTED_NODES {
        let node = format!("job{job}");
        setup.record_node(1, &node, "node", None).expect("node");
    }
    drop(setup);
    let seeded = 1 + CONTESTED_NODES as i64;
    let start = Barrier::new(WRITERS);
    let results: Vec<(Vec<i64>, usize)> = std::thread::scope(|scope| {
        let writers: Vec<_> = (0..WRITERS)
            .map(|writer| {
                let (path, start) = (&path, &start);
                scope.spawn(move || write_and_contend(path, writer, start))
            })
            .collect();
        writers
            .into_iter()
            .map(|writer| writer.join().expect("writer thread"))
            .collect()
    });
    let won: usize = results.iter().map(|(_, won)| won).sum();
    assert_eq!(won, CONTESTED_NODES, "one winner per contested node");
    let mut event_ids: Vec<i64> = results.into_iter().flat_map(|(ids, _)| ids).collect();
    event_ids.sort();
    let appended = (WRITERS * WRITES_EACH + CONTESTED_NODES) as i64;
    let expected: Vec<i64> = (seeded + 1..=seeded + appended).collect();
    assert_eq!(event_ids, expected, "event ids are contiguous and unique");

    let store = GraphStore::open(&path).expect("re-open");
    let claims = store.active_claims(2).expect("claims");
    let mut claimed: Vec<&String> = claims.iter().map(|claim| &claim.node_id).collect();
    claimed.sort();
    claimed.dedup();
    assert_eq!(claims.len(), CONTESTED_NODES);
    assert_eq!(claimed.len(), CONTESTED_NODES);
    let conn = raw(&path);
    assert_eq!(
        scalar(&conn, "SELECT COUNT(*) FROM events"),
        seeded + appended
    );
}
