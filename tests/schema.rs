use std::path::{Path, PathBuf};
use std::sync::Barrier;

use flygraph_core::{GraphStore, NodeRow, StoreError, Uuid};
use rusqlite::{Connection, ErrorCode};

const TABLES: [&str; 5] = ["events", "vocabulary", "nodes", "edges", "claims"];

const RACING_OPENS: usize = 8;
const RACED_FILES: usize = 25;
const WRITERS: usize = 8;
const WRITES_EACH: usize = 100;
const CONTESTED_NODES: usize = 40;
const REQUIRED_OBJECTS: [&str; 35] = [
    "events",
    "vocabulary",
    "nodes",
    "edges",
    "claims",
    "nodes_by_id",
    "edges_by_id",
    "edges_by_src",
    "edges_by_dst",
    "claims_by_node",
    "claims_by_event",
    "vocabulary_by_event",
    "vocabulary_version",
    "active_vocabulary",
    "active_nodes",
    "active_edges",
    "event_clock",
    "unretired_leases",
    "events_no_update",
    "events_no_delete",
    "vocabulary_no_update",
    "vocabulary_no_delete",
    "nodes_no_update",
    "nodes_no_delete",
    "edges_no_update",
    "edges_no_delete",
    "claims_no_update",
    "claims_no_delete",
    "events_guard",
    "vocabulary_guard",
    "nodes_guard",
    "edges_guard",
    "claims_lease_guard",
    "claims_successor_guard",
    "claims_retire_guard",
];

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
    store.add_kind(100, "node").expect("add_kind");
    store.add_kind(100, "link").expect("add_kind");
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

fn abort_message(sql: &str, outcome: rusqlite::Result<()>) -> String {
    match outcome {
        Err(rusqlite::Error::SqliteFailure(code, Some(message))) => {
            assert_eq!(code.code, ErrorCode::ConstraintViolation, "{sql}");
            message
        }
        other => panic!("expected ABORT from `{sql}`, got {other:?}"),
    }
}

fn aborted(conn: &Connection, sql: &str) -> String {
    abort_message(sql, conn.execute_batch(sql))
}

fn refused(conn: &Connection, attempts: &[String]) -> Vec<String> {
    let before = dump(conn);
    let outcomes: Vec<rusqlite::Result<()>> =
        attempts.iter().map(|sql| conn.execute_batch(sql)).collect();
    assert_eq!(dump(conn), before, "a statement left a row behind");
    let messages = attempts.iter().zip(outcomes);
    messages
        .map(|(sql, outcome)| abort_message(sql, outcome))
        .collect()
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

fn add_kind_sql(verb: &str, kind: &str, event_id: i64) -> String {
    format!(
        "{verb} INTO vocabulary (event_id, kind, action, version) \
         VALUES ({event_id}, '{kind}', 'add', 1 + (SELECT version FROM vocabulary_version))"
    )
}

fn retire_kind_sql(kind: &str, event_id: i64) -> String {
    format!(
        "INSERT INTO vocabulary (event_id, kind, action, version) \
         VALUES ({event_id}, '{kind}', 'retire', 1 + (SELECT version FROM vocabulary_version))"
    )
}

const RESERVED_NAMES: [&str; 9] = [
    "flygraph:",
    "flygraph:x",
    "flygraph:retired",
    "flygraph:lease",
    "flygraph:node",
    "flygraph::",
    "flygraph: x",
    "flygraph:Flygraph:",
    "flygraph:%",
];

fn last_event(conn: &Connection) -> i64 {
    scalar(conn, "SELECT MAX(event_id) FROM events")
}

#[test]
fn seed_kinds_cannot_be_retired() {
    let dir = TempDir::new();
    populate(&dir.db());
    let conn = raw(&dir.db());
    let locked = "INVARIANT: seed kind is permanently locked";
    let unknown = "NOT_FOUND: unknown kind";
    let cases = [
        ("flygraph:retired", locked),
        ("flygraph:lease", locked),
        ("flygraph:", unknown),
        ("flygraph:x", unknown),
        ("retired", unknown),
        ("lease", unknown),
    ];
    let attempts = |event_id: i64| -> Vec<String> {
        let sql = cases
            .iter()
            .map(|(kind, _)| retire_kind_sql(kind, event_id));
        sql.collect()
    };
    for event_id in [1, last_event(&conn)] {
        let messages = refused(&conn, &attempts(event_id));
        for ((kind, expected), message) in cases.iter().zip(messages) {
            assert_eq!(message, *expected, "{kind} at event {event_id}");
        }
    }
    let tx = conn.unchecked_transaction().expect("begin");
    let messages = refused(&tx, &attempts(next_event(&tx)));
    for ((kind, expected), message) in cases.iter().zip(messages) {
        assert_eq!(message, *expected, "{kind} at a new event");
    }
    assert_eq!(
        scalar(
            &tx,
            "SELECT COUNT(*) FROM vocabulary WHERE action = 'retire'"
        ),
        1
    );
    for kind in ["node", "link"] {
        let event_id = next_event(&tx);
        tx.execute_batch(&retire_kind_sql(kind, event_id))
            .expect(kind);
    }
    assert_eq!(
        scalar(
            &tx,
            "SELECT COUNT(*) FROM vocabulary WHERE action = 'retire'"
        ),
        3
    );
    assert_eq!(
        scalar(&tx, "SELECT COUNT(*) FROM active_vocabulary"),
        scalar(&tx, "SELECT COUNT(*) FROM vocabulary WHERE action = 'add'") - 3
    );
}

fn reserved_inserts(event_ids: &[i64]) -> Vec<String> {
    let mut attempts = Vec::new();
    for kind in RESERVED_NAMES {
        for event_id in event_ids {
            for verb in ["INSERT", "INSERT OR REPLACE", "INSERT OR IGNORE"] {
                attempts.push(add_kind_sql(verb, kind, *event_id));
            }
        }
    }
    attempts
}

fn reserved_rows(conn: &Connection) -> i64 {
    scalar(
        conn,
        "SELECT COUNT(*) FROM vocabulary WHERE kind GLOB 'flygraph:*'",
    )
}

#[test]
fn reserved_kind_names_cannot_be_inserted() {
    let dir = TempDir::new();
    populate(&dir.db());
    let conn = raw(&dir.db());
    let existing = reserved_inserts(&[1, 2, last_event(&conn)]);
    for (sql, message) in existing.iter().zip(refused(&conn, &existing)) {
        assert_eq!(message, "INVARIANT: kind name is reserved", "{sql}");
    }
    assert_eq!(reserved_rows(&conn), 2);
    let tx = conn.unchecked_transaction().expect("begin");
    let appended = reserved_inserts(&[next_event(&tx)]);
    for (sql, message) in appended.iter().zip(refused(&tx, &appended)) {
        assert_eq!(message, "INVARIANT: kind name is reserved", "{sql}");
    }
    assert_eq!(reserved_rows(&tx), 2);
}

const NEAR_MISSES: [&str; 13] = [
    "flygraph",
    "Flygraph:x",
    "FLYGRAPH:x",
    "xflygraph:y",
    " flygraph:x",
    "flygraph :x",
    "flygrap:h",
    "retired",
    "lease",
    "Flygraph:retired",
    "FLYGRAPH:RETIRED",
    "Flygraph:lease",
    "FLYGRAPH:LEASE",
];

fn insert_near_misses(path: &Path) {
    let conn = raw(path);
    let known = scalar(&conn, "SELECT COUNT(*) FROM vocabulary");
    let tx = conn.unchecked_transaction().expect("begin");
    for kind in NEAR_MISSES {
        let event_id = next_event(&tx);
        tx.execute_batch(&add_kind_sql("INSERT", kind, event_id))
            .expect(kind);
    }
    tx.commit().expect("commit");
    assert_eq!(
        scalar(&conn, "SELECT COUNT(*) FROM vocabulary"),
        known + NEAR_MISSES.len() as i64
    );
}

#[test]
fn near_miss_kind_names_are_not_reserved() {
    let dir = TempDir::new();
    populate(&dir.db());
    insert_near_misses(&dir.db());
    let mut store = GraphStore::open(dir.db()).expect("re-open");
    let kinds = store.vocabulary().expect("vocabulary").kinds;
    for kind in NEAR_MISSES {
        assert!(kinds.iter().any(|known| known == kind), "{kind}");
        store.retire_kind(100, kind).expect(kind);
    }
}

#[test]
fn near_miss_kinds_neither_retire_nor_lease() {
    let dir = TempDir::new();
    populate(&dir.db());
    insert_near_misses(&dir.db());
    let mut store = GraphStore::open(dir.db()).expect("re-open");
    for kind in NEAR_MISSES {
        store
            .record_node(100, "near", kind, Some("kept"))
            .expect(kind);
        store
            .record_edge(100, kind, "near", "near", kind)
            .expect(kind);
    }
    let all = NEAR_MISSES.len();
    assert_eq!(store.active_node("near").expect("node").len(), all);
    assert_eq!(store.edges_from("near").expect("edges").len(), all);
    let matched = store.nodes_by_kinds(&NEAR_MISSES, &[], 1);
    assert_eq!(matched.expect("nodes").len(), all);
    assert_eq!(store.active_lease("near", 100).expect("lease"), None);
    let unclaimed = store.unclaimed_nodes(&NEAR_MISSES, &[], 100, 1);
    assert_eq!(unclaimed.expect("unclaimed").len(), all);
    let conn = raw(&dir.db());
    let active = "SELECT COUNT(*) FROM active_nodes WHERE node_id = 'near'";
    assert_eq!(scalar(&conn, active), all as i64);
    let active = "SELECT COUNT(*) FROM active_edges WHERE src_node_id = 'near'";
    assert_eq!(scalar(&conn, active), all as i64);
}

#[test]
fn claim_rows_take_only_the_reserved_kinds() {
    let dir = TempDir::new();
    populate(&dir.db());
    let mut store = GraphStore::open(dir.db()).expect("re-open");
    store.add_kind(100, "lease").expect("add_kind");
    store.add_kind(100, "retired").expect("add_kind");
    drop(store);
    let conn = raw(&dir.db());
    let tx = conn.unchecked_transaction().expect("begin");
    let event_id = next_event(&tx);
    for kind in ["lease", "retired", "node"] {
        let sql = format!(
            "INSERT INTO claims (event_id, claim_id, node_id, holder, kind, expires_at) \
             VALUES ({event_id}, '{}', 'b', 'bob', '{kind}', 900)",
            Uuid::new_v4()
        );
        let message = aborted(&tx, &sql);
        assert!(message.starts_with("CHECK constraint failed"), "{message}");
    }
    let sql = format!(
        "INSERT INTO claims (event_id, claim_id, node_id, holder, kind, expires_at) \
         VALUES ({event_id}, '{}', 'b', 'bob', 'flygraph:lease', 900)",
        Uuid::new_v4()
    );
    tx.execute_batch(&sql).expect("lease");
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
         VALUES ({}, '{}', 'a', 'bob', 'flygraph:lease', 900)",
        next_event(&tx),
        Uuid::new_v4()
    );
    assert_eq!(
        aborted(&tx, &sql),
        "CONFLICT: node already holds an active lease"
    );
}

#[test]
fn same_event_retire_does_not_bypass_lease_guards_on_other_nodes() {
    let dir = TempDir::new();
    let mut store = GraphStore::open(dir.db()).expect("open");
    store.add_kind(100, "node").expect("kind");
    store.record_node(100, "a", "node", None).expect("a");
    store.record_node(100, "b", "node", None).expect("b");
    let claim_a = Uuid::new_v4();
    let claim_b = Uuid::new_v4();
    store
        .acquire_claim(100, "a", "alice", 500, claim_a)
        .expect("lease a");
    store
        .acquire_claim(100, "b", "bob", 500, claim_b)
        .expect("lease b");
    drop(store);

    let conn = raw(&dir.db());
    let tx = conn.unchecked_transaction().expect("begin");
    let event_id = next_event(&tx);
    tx.execute_batch(&format!(
        "INSERT INTO claims (event_id, claim_id, node_id, holder, kind, expires_at) \
         VALUES ({event_id}, '{claim_a}', 'a', 'alice', 'flygraph:retired', 500)"
    ))
    .expect("retire a");

    let missing = format!(
        "INSERT INTO claims (event_id, claim_id, node_id, holder, kind, expires_at) \
         VALUES ({event_id}, '{}', 'c', 'carol', 'flygraph:lease', 900)",
        Uuid::new_v4()
    );
    assert_eq!(
        aborted(&tx, &missing),
        "NOT_FOUND: claim target node does not exist"
    );

    let overlap_b = format!(
        "INSERT INTO claims (event_id, claim_id, node_id, holder, kind, expires_at) \
         VALUES ({event_id}, '{}', 'b', 'carol', 'flygraph:lease', 900)",
        Uuid::new_v4()
    );
    assert_eq!(
        aborted(&tx, &overlap_b),
        "CONFLICT: node already holds an active lease"
    );

    let successor = Uuid::new_v4();
    tx.execute_batch(&format!(
        "INSERT INTO claims (event_id, claim_id, node_id, holder, kind, expires_at) \
         VALUES ({event_id}, '{successor}', 'a', 'carol', 'flygraph:lease', 900)"
    ))
    .expect("successor on a");

    let second_on_a = format!(
        "INSERT INTO claims (event_id, claim_id, node_id, holder, kind, expires_at) \
         VALUES ({event_id}, '{}', 'a', 'dave', 'flygraph:lease', 900)",
        Uuid::new_v4()
    );
    assert_eq!(
        aborted(&tx, &second_on_a),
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
        ["task", "link", "node", "flygraph:lease", "flygraph:retired"]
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
    assert_eq!(scalar(&conn, "SELECT COUNT(*) FROM events"), 10);

    let first = GraphStore::open(dir.db()).expect("re-open");
    let second = GraphStore::open(dir.db()).expect("re-open while open");
    assert_eq!(snapshot(&first), snapshot(&second));
    assert_eq!(snapshot(&first), (6, 100, 2, 1, 1));
    drop((first, second));

    assert_eq!(dump(&conn), before);
    assert_eq!(scalar(&conn, "SELECT COUNT(*) FROM events"), 10);
    assert_eq!(
        scalar(&conn, "SELECT COUNT(*) FROM events WHERE event_id = 1"),
        1
    );
    assert_eq!(scalar(&conn, "SELECT version FROM vocabulary_version"), 6);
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
    assert_eq!(scalar(&conn, "PRAGMA user_version"), 7);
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
        .execute_batch("PRAGMA application_id = 0x464C5947; PRAGMA user_version = 6")
        .expect("past stamp");
    let future = dir.0.join("future.db");
    raw(&future)
        .execute_batch("PRAGMA application_id = 0x464C5947; PRAGMA user_version = 8")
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
fn open_refuses_a_store_of_another_format_and_leaves_it_alone() {
    let dir = TempDir::new();
    for user_version in [6, 8] {
        let path = dir.0.join(format!("format-{user_version}.db"));
        populate(&path);
        let stamp = format!("PRAGMA user_version = {user_version}");
        raw(&path).execute_batch(&stamp).expect("restamp");
        let bytes = std::fs::read(&path).expect("read store");
        assert!(bytes.len() > 4096, "a populated store");
        let error = GraphStore::open(&path).expect_err("must not open");
        let expected = format!("user_version {user_version},");
        assert!(
            matches!(&error, StoreError::Storage(message) if message.contains(&expected)),
            "{error:?}"
        );
        assert!(std::fs::read(&path).expect("read store") == bytes);
        let conn = raw(&path);
        assert_eq!(scalar(&conn, "PRAGMA user_version"), user_version);
        assert_eq!(scalar(&conn, "SELECT COUNT(*) FROM events"), 10);
        assert_eq!(scalar(&conn, "SELECT version FROM vocabulary_version"), 6);
    }
}

#[test]
fn clock_starts_at_zero_and_is_clamped() {
    let mut store = GraphStore::open_in_memory().expect("open");
    assert_eq!(store.last_recorded_at().expect("clock"), 0);
    store.add_kind(0, "node").expect("add_kind");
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
            assert_eq!(vocabulary.kinds, ["flygraph:lease", "flygraph:retired"]);
            assert_eq!(store.last_recorded_at().expect("clock"), 0);
        }
        let conn = raw(&dir.db());
        assert_eq!(scalar(&conn, "SELECT COUNT(*) FROM events"), 1);
        assert_eq!(scalar(&conn, "SELECT COUNT(*) FROM vocabulary"), 2);
        assert_eq!(scalar(&conn, "PRAGMA application_id"), 0x464C_5947);
        assert_eq!(scalar(&conn, "PRAGMA user_version"), 7);
    }
}

fn write_and_contend(path: &Path, writer: usize, start: &Barrier) -> (Vec<i64>, usize) {
    let mut store = GraphStore::open(path).expect("open");
    let mut event_ids = Vec::new();
    let mut won = 0;
    start.wait();
    for i in 0..WRITES_EACH {
        let node = format!("w{writer}-{i}");
        let written = store
            .record_node(2, &node, "node", Some("v"))
            .expect("concurrent write");
        event_ids.push(written.0);
        if i >= CONTESTED_NODES {
            continue;
        }
        let job = format!("job{i}");
        match store.acquire_claim(2, &job, "worker", 1000, Uuid::new_v4()) {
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
    setup.add_kind(1, "node").expect("add_kind");
    for job in 0..CONTESTED_NODES {
        let node = format!("job{job}");
        setup.record_node(1, &node, "node", None).expect("node");
    }
    drop(setup);
    let seeded = 2 + CONTESTED_NODES as i64;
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

fn schema_names(conn: &Connection) -> Vec<String> {
    let mut statement = conn
        .prepare("SELECT name FROM sqlite_schema ORDER BY name")
        .expect("schema names");
    let rows = statement
        .query_map([], |row| row.get(0))
        .expect("schema rows");
    rows.map(|row| row.expect("name")).collect()
}

fn stamp_format_seven(path: &Path) {
    raw(path)
        .execute_batch("PRAGMA application_id = 0x464C5947; PRAGMA user_version = 7")
        .expect("stamp format 7");
}

fn refused_intact(path: &Path) -> StoreError {
    let before_names = schema_names(&raw(path));
    let before_stamp = (
        scalar(&raw(path), "PRAGMA application_id"),
        scalar(&raw(path), "PRAGMA user_version"),
    );
    let error = GraphStore::open(path).expect_err("must not open");
    assert!(
        matches!(error, StoreError::Storage(_)),
        "{path:?}: {error:?}"
    );
    let conn = raw(path);
    assert_eq!(schema_names(&conn), before_names);
    assert_eq!(
        (
            scalar(&conn, "PRAGMA application_id"),
            scalar(&conn, "PRAGMA user_version"),
        ),
        before_stamp
    );
    error
}

#[test]
fn open_refuses_a_format_seven_stamp_with_no_schema_objects() {
    let dir = TempDir::new();
    let path = dir.db();
    stamp_format_seven(&path);
    assert_eq!(scalar(&raw(&path), "SELECT COUNT(*) FROM sqlite_schema"), 0);
    let error = refused_intact(&path);
    assert!(
        matches!(&error, StoreError::Storage(message) if message.contains("missing schema objects")),
        "{error:?}"
    );
    assert!(!path.with_extension("db-wal").exists());
}

#[test]
fn open_refuses_a_format_seven_store_missing_a_table() {
    let dir = TempDir::new();
    populate(&dir.db());
    let conn = raw(&dir.db());
    conn.pragma_update(None, "foreign_keys", "OFF")
        .expect("fk off");
    conn.execute_batch("DROP TABLE claims").expect("drop table");
    drop(conn);
    let error = refused_intact(&dir.db());
    assert!(
        matches!(&error, StoreError::Storage(message) if message.contains("missing schema objects")),
        "{error:?}"
    );
    assert!(
        !schema_names(&raw(&dir.db()))
            .iter()
            .any(|name| name == "claims")
    );
}

#[test]
fn open_refuses_a_format_seven_store_with_dropped_triggers() {
    let dir = TempDir::new();
    populate(&dir.db());
    raw(&dir.db())
        .execute_batch("DROP TRIGGER events_guard; DROP TRIGGER nodes_no_update")
        .expect("drop triggers");
    let error = refused_intact(&dir.db());
    assert!(
        matches!(&error, StoreError::Storage(message) if message.contains("missing schema objects")),
        "{error:?}"
    );
    let names = schema_names(&raw(&dir.db()));
    assert!(!names.iter().any(|name| name == "events_guard"));
    assert!(!names.iter().any(|name| name == "nodes_no_update"));
}

#[test]
fn open_accepts_a_complete_format_seven_store() {
    let dir = TempDir::new();
    populate(&dir.db());
    let names = schema_names(&raw(&dir.db()));
    for object in REQUIRED_OBJECTS {
        assert!(names.iter().any(|name| name == object), "{object}");
    }
    let store = GraphStore::open(dir.db()).expect("re-open");
    assert_eq!(store.vocabulary().expect("vocabulary").version, 6);
}

fn cells(rows: &[NodeRow]) -> Vec<(&str, &str)> {
    rows.iter()
        .map(|row| (row.node_id.as_str(), row.kind.as_str()))
        .collect()
}

#[test]
fn kind_filters_cover_duplicates_overlap_and_special_characters() {
    let mut store = GraphStore::open_in_memory().expect("open");
    let special = [
        "task",
        "done",
        "n'x",
        "a\\b",
        "say \"hi\"",
        "k\né",
        "tab\there",
        "nul\0kind",
        "back\u{0008}space",
    ];
    for kind in special {
        store.add_kind(1, kind).expect(kind);
    }
    store.record_node(2, "a", "task", None).expect("a task");
    store.record_node(3, "a", "done", None).expect("a done");
    store.record_node(4, "b", "task", None).expect("b task");
    store.record_node(5, "c", "n'x", None).expect("quote");
    store.record_node(6, "d", "a\\b", None).expect("slash");
    store
        .record_node(7, "e", "say \"hi\"", None)
        .expect("quoted");
    store.record_node(8, "f", "k\né", None).expect("unicode");
    store
        .record_node(9, "g", "tab\there", None)
        .expect("control");
    store.record_node(10, "h", "nul\0kind", None).expect("nul");
    store
        .record_node(11, "i", "back\u{0008}space", None)
        .expect("backspace");

    let duplicated = store
        .nodes_by_kinds(&["task", "task"], &[], u32::MAX)
        .expect("duplicates");
    assert_eq!(
        cells(&duplicated),
        [("b", "task"), ("a", "done"), ("a", "task")]
    );
    let duplicated_none = store
        .nodes_by_kinds(&["task"], &["done", "done"], u32::MAX)
        .expect("none duplicates");
    assert_eq!(cells(&duplicated_none), [("b", "task")]);
    assert!(
        store
            .nodes_by_kinds(&["task"], &["task"], u32::MAX)
            .expect("overlap")
            .is_empty()
    );
    assert!(
        store
            .unclaimed_nodes(&["task", "done"], &["task"], 11, u32::MAX)
            .expect("overlap unclaimed")
            .is_empty()
    );

    for (kind, node) in [
        ("n'x", "c"),
        ("a\\b", "d"),
        ("say \"hi\"", "e"),
        ("k\né", "f"),
        ("tab\there", "g"),
        ("nul\0kind", "h"),
        ("back\u{0008}space", "i"),
    ] {
        let matched = store.nodes_by_kinds(&[kind], &[], u32::MAX).expect(kind);
        assert_eq!(matched.len(), 1, "{kind:?}");
        assert_eq!(matched[0].node_id, node);
        let unclaimed = store
            .unclaimed_nodes(&[kind], &[], 11, u32::MAX)
            .expect(kind);
        assert_eq!(unclaimed[0].node_id, node);
    }
}

#[test]
fn kind_filters_accept_more_than_the_statement_cache_and_expr_depth() {
    let mut store = GraphStore::open_in_memory().expect("open");
    store.add_kind(1, "task").expect("task");
    store.record_node(2, "a", "task", None).expect("node");
    let wide: Vec<String> = (0..65).map(|i| format!("ghost-{i}")).collect();
    let deeper: Vec<String> = (0..1001).map(|i| format!("missing-{i}")).collect();
    let wide_refs: Vec<&str> = wide.iter().map(String::as_str).collect();
    let deep_refs: Vec<&str> = deeper.iter().map(String::as_str).collect();
    assert!(
        store
            .nodes_by_kinds(&wide_refs, &[], u32::MAX)
            .expect("wide all_of")
            .is_empty()
    );
    assert_eq!(
        store
            .nodes_by_kinds(&["task"], &wide_refs, u32::MAX)
            .expect("wide none_of")
            .len(),
        1
    );
    assert!(
        store
            .nodes_by_kinds(&deep_refs, &[], u32::MAX)
            .expect("deep all_of")
            .is_empty()
    );
    assert_eq!(
        store
            .unclaimed_nodes(&["task"], &deep_refs, 2, u32::MAX)
            .expect("deep none_of")
            .len(),
        1
    );
    let repeated = vec!["task"; 1001];
    assert_eq!(
        store
            .nodes_by_kinds(&repeated, &deep_refs, u32::MAX)
            .expect("deep duplicates")
            .len(),
        1
    );
}

#[test]
fn writer_waits_out_a_held_immediate_lock() {
    let dir = TempDir::new();
    let path = dir.db();
    let mut setup = GraphStore::open(&path).expect("open");
    setup.add_kind(1, "node").expect("add_kind");
    drop(setup);
    let mut store = GraphStore::open(&path).expect("open");
    let holder = raw(&path);
    holder
        .execute_batch("BEGIN IMMEDIATE")
        .expect("hold write lock");
    let start = Barrier::new(2);
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            start.wait();
            store
                .record_node(2, "a", "node", None)
                .expect("write after wait");
        });
        start.wait();
        std::thread::sleep(std::time::Duration::from_millis(150));
        holder.execute_batch("COMMIT").expect("release");
        writer.join().expect("writer thread");
    });
    let store = GraphStore::open(&path).expect("re-open");
    assert_eq!(store.active_node("a").expect("node").len(), 1);
}

fn insert_event(conn: &Connection) -> i64 {
    next_event(conn)
}

#[test]
fn vocabulary_guard_rejects_a_second_retirement() {
    let dir = TempDir::new();
    populate(&dir.db());
    let conn = raw(&dir.db());
    let tx = conn.unchecked_transaction().expect("begin");
    let event_id = insert_event(&tx);
    assert_eq!(
        aborted(&tx, &retire_kind_sql("draft", event_id)),
        "INVARIANT: kind already retired"
    );
}

#[test]
fn lease_kind_cannot_label_nodes_or_edges() {
    let mut store = GraphStore::open_in_memory().expect("open");
    store.add_kind(1, "node").expect("kind");
    store.record_node(1, "a", "node", None).expect("node");
    store.record_node(1, "b", "node", None).expect("node");
    let node = store
        .record_node(2, "a", "flygraph:lease", Some("label"))
        .unwrap_err();
    assert_eq!(
        node.to_string(),
        "INVARIANT: flygraph:lease cannot label a node or an edge"
    );
    let edge = store
        .record_edge(2, "ab", "a", "b", "flygraph:lease")
        .unwrap_err();
    assert_eq!(
        edge.to_string(),
        "INVARIANT: flygraph:lease cannot label a node or an edge"
    );
}

#[test]
fn nodes_guard_rejects_retired_nodes_and_valued_tombstones() {
    let dir = TempDir::new();
    populate(&dir.db());
    let mut store = GraphStore::open(dir.db()).expect("re-open");
    store.record_node(100, "gone", "node", None).expect("node");
    store
        .record_node(100, "gone", "flygraph:retired", None)
        .expect("retire");
    drop(store);
    let conn = raw(&dir.db());
    let tx = conn.unchecked_transaction().expect("begin");
    let event_id = insert_event(&tx);
    assert_eq!(
        aborted(
            &tx,
            &format!(
                "INSERT INTO nodes (event_id, node_id, kind, value) VALUES ({event_id}, 'gone', 'node', NULL)"
            )
        ),
        "INVARIANT: node is permanently retired"
    );
    let event_id = insert_event(&tx);
    assert_eq!(
        aborted(
            &tx,
            &format!(
                "INSERT INTO nodes (event_id, node_id, kind, value) VALUES ({event_id}, 'b', 'flygraph:retired', 'why')"
            )
        ),
        "INVARIANT: node retirement value must be None"
    );
}

#[test]
fn edges_guard_covers_each_enforced_branch() {
    let dir = TempDir::new();
    populate(&dir.db());
    let mut store = GraphStore::open(dir.db()).expect("re-open");
    store.record_node(100, "c", "node", None).expect("node");
    store
        .record_edge(100, "gone", "a", "b", "link")
        .expect("edge");
    store
        .record_edge(100, "gone", "a", "b", "flygraph:retired")
        .expect("retire");
    store.record_node(100, "dead", "node", None).expect("node");
    store
        .record_node(100, "dead", "flygraph:retired", None)
        .expect("retire");
    drop(store);
    let conn = raw(&dir.db());
    let tx = conn.unchecked_transaction().expect("begin");
    let event_id = insert_event(&tx);
    let insert = |event_id: i64, edge: &str, src: &str, dst: &str, kind: &str| {
        format!(
            "INSERT INTO edges (event_id, edge_id, src_node_id, dst_node_id, kind) \
             VALUES ({event_id}, '{edge}', '{src}', '{dst}', '{kind}')"
        )
    };
    assert_eq!(
        aborted(&tx, &insert(event_id, "e2", "a", "b", "ghost")),
        "INVARIANT: kind unknown or retired"
    );
    assert_eq!(
        aborted(&tx, &insert(event_id, "gone", "a", "b", "link")),
        "INVARIANT: edge is permanently retired"
    );
    assert_eq!(
        aborted(&tx, &insert(event_id, "e3", "a", "missing", "link")),
        "NOT_FOUND: edge endpoint node does not exist"
    );
    assert_eq!(
        aborted(&tx, &insert(event_id, "e4", "dead", "a", "link")),
        "INVARIANT: edge endpoint node is retired"
    );
    assert_eq!(
        aborted(
            &tx,
            &insert(event_id, "unknown", "a", "b", "flygraph:retired")
        ),
        "NOT_FOUND: cannot retire unknown edge"
    );
    assert_eq!(
        aborted(&tx, &insert(event_id, "e", "b", "a", "flygraph:retired")),
        "INVARIANT: edge endpoints are immutable"
    );
    assert_eq!(
        aborted(&tx, &insert(event_id, "e", "b", "a", "link")),
        "INVARIANT: edge endpoints are immutable"
    );
}

#[test]
fn claims_retire_guard_covers_each_enforced_branch() {
    let dir = TempDir::new();
    populate(&dir.db());
    let conn = raw(&dir.db());
    let live: String = conn
        .query_row(
            "SELECT claim_id FROM claims WHERE kind = 'flygraph:lease'",
            [],
            |row| row.get(0),
        )
        .expect("claim");
    let tx = conn.unchecked_transaction().expect("begin");
    let event_id = insert_event(&tx);
    let tombstone = |event_id: i64, claim_id: &str| {
        format!(
            "INSERT INTO claims (event_id, claim_id, node_id, holder, kind, expires_at) \
             VALUES ({event_id}, '{claim_id}', 'a', 'alice', 'flygraph:retired', 500)"
        )
    };
    assert_eq!(
        aborted(&tx, &tombstone(event_id, &Uuid::new_v4().to_string())),
        "NOT_FOUND: unknown claim_id"
    );
    tx.execute_batch(&tombstone(event_id, &live))
        .expect("retire");
    let event_id = insert_event(&tx);
    assert_eq!(
        aborted(&tx, &tombstone(event_id, &live)),
        "INVARIANT: claim already retired"
    );
}

#[test]
fn claims_retire_guard_rejects_a_node_id_mismatch() {
    let dir = TempDir::new();
    populate(&dir.db());
    let conn = raw(&dir.db());
    let live: String = conn
        .query_row(
            "SELECT claim_id FROM claims WHERE kind = 'flygraph:lease'",
            [],
            |row| row.get(0),
        )
        .expect("claim");
    let tx = conn.unchecked_transaction().expect("begin");
    let event_id = insert_event(&tx);
    assert_eq!(
        aborted(
            &tx,
            &format!(
                "INSERT INTO claims (event_id, claim_id, node_id, holder, kind, expires_at) \
                 VALUES ({event_id}, '{live}', 'b', 'alice', 'flygraph:retired', 500)"
            )
        ),
        "INVARIANT: claim retirement node_id mismatch"
    );
}

#[test]
fn claims_lease_guard_covers_each_enforced_branch() {
    let dir = TempDir::new();
    populate(&dir.db());
    let mut store = GraphStore::open(dir.db()).expect("re-open");
    store.record_node(100, "dead", "node", None).expect("node");
    store
        .record_node(100, "dead", "flygraph:retired", None)
        .expect("retire");
    drop(store);
    let conn = raw(&dir.db());
    let live: String = conn
        .query_row(
            "SELECT claim_id FROM claims WHERE kind = 'flygraph:lease'",
            [],
            |row| row.get(0),
        )
        .expect("claim");
    let tx = conn.unchecked_transaction().expect("begin");
    let lease = |event_id: i64, claim_id: &str, node: &str, expires: i64| {
        format!(
            "INSERT INTO claims (event_id, claim_id, node_id, holder, kind, expires_at) \
             VALUES ({event_id}, '{claim_id}', '{node}', 'bob', 'flygraph:lease', {expires})"
        )
    };
    let event_id = insert_event(&tx);
    assert_eq!(
        aborted(
            &tx,
            &lease(event_id, &Uuid::new_v4().to_string(), "missing", 900)
        ),
        "NOT_FOUND: claim target node does not exist"
    );
    assert_eq!(
        aborted(
            &tx,
            &lease(event_id, &Uuid::new_v4().to_string(), "dead", 900)
        ),
        "INVARIANT: cannot claim retired node"
    );
    assert_eq!(
        aborted(&tx, &lease(event_id, &live, "b", 900)),
        "INVARIANT: claim_id must be fresh"
    );
    assert_eq!(
        aborted(&tx, &lease(event_id, &Uuid::new_v4().to_string(), "b", 100)),
        "INVARIANT: expires_at must be > recorded_at"
    );
    tx.execute_batch(&format!(
        "INSERT INTO claims (event_id, claim_id, node_id, holder, kind, expires_at) \
         VALUES ({event_id}, '{live}', 'a', 'alice', 'flygraph:retired', 500)"
    ))
    .expect("retire for transfer");
    assert_eq!(
        aborted(&tx, &lease(event_id, &live, "a", 900)),
        "INVARIANT: new_claim_id must be fresh"
    );
    assert_eq!(
        aborted(&tx, &lease(event_id, &Uuid::new_v4().to_string(), "a", 100)),
        "INVARIANT: new_expires_at must be > recorded_at"
    );
}

#[test]
fn transfer_onto_a_retired_node_is_rejected() {
    let dir = TempDir::new();
    populate(&dir.db());
    let mut store = GraphStore::open(dir.db()).expect("re-open");
    store
        .record_node(100, "a", "flygraph:retired", None)
        .expect("retire");
    drop(store);
    let conn = raw(&dir.db());
    let live: String = conn
        .query_row(
            "SELECT claim_id FROM claims WHERE kind = 'flygraph:lease'",
            [],
            |row| row.get(0),
        )
        .expect("claim");
    let tx = conn.unchecked_transaction().expect("begin");
    let event_id = insert_event(&tx);
    tx.execute_batch(&format!(
        "INSERT INTO claims (event_id, claim_id, node_id, holder, kind, expires_at) \
         VALUES ({event_id}, '{live}', 'a', 'alice', 'flygraph:retired', 500)"
    ))
    .expect("retire claim");
    let successor = Uuid::new_v4();
    assert_eq!(
        aborted(
            &tx,
            &format!(
                "INSERT INTO claims (event_id, claim_id, node_id, holder, kind, expires_at) \
                 VALUES ({event_id}, '{successor}', 'a', 'bob', 'flygraph:lease', 900)"
            )
        ),
        "INVARIANT: target node is retired"
    );
}

#[test]
fn transfer_of_an_expired_lease_is_rejected() {
    let dir = TempDir::new();
    populate(&dir.db());
    let conn = raw(&dir.db());
    let live: String = conn
        .query_row(
            "SELECT claim_id FROM claims WHERE kind = 'flygraph:lease'",
            [],
            |row| row.get(0),
        )
        .expect("claim");
    let tx = conn.unchecked_transaction().expect("begin");
    tx.execute_batch(
        "INSERT INTO events (event_id, recorded_at) \
         SELECT MAX(event_id) + 1, 500 FROM events",
    )
    .expect("advance clock");
    let event_id = insert_event(&tx);
    tx.execute_batch(&format!(
        "INSERT INTO claims (event_id, claim_id, node_id, holder, kind, expires_at) \
         VALUES ({event_id}, '{live}', 'a', 'alice', 'flygraph:retired', 500)"
    ))
    .expect("retire expired");
    assert_eq!(
        aborted(
            &tx,
            &format!(
                "INSERT INTO claims (event_id, claim_id, node_id, holder, kind, expires_at) \
                 VALUES ({event_id}, '{}', 'a', 'bob', 'flygraph:lease', 900)",
                Uuid::new_v4()
            )
        ),
        "CONFLICT: old claim expired at recorded_at"
    );
}

fn foreign_keys(conn: &Connection, table: &str) -> Vec<(String, String, String)> {
    let sql = format!("SELECT \"table\", \"from\", \"to\" FROM pragma_foreign_key_list('{table}')");
    let mut statement = conn.prepare(&sql).expect("foreign key list");
    let rows = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .expect("foreign key rows");
    let mut keys: Vec<(String, String, String)> =
        rows.map(|row| row.expect("foreign key")).collect();
    keys.sort();
    keys
}

#[test]
fn schema_enforces_foreign_keys() {
    let dir = TempDir::new();
    populate(&dir.db());
    let conn = raw(&dir.db());
    assert_eq!(
        foreign_keys(&conn, "vocabulary"),
        [("events".into(), "event_id".into(), "event_id".into())]
    );
    let row_keys = [("events".into(), "event_id".into(), "event_id".into())];
    assert_eq!(foreign_keys(&conn, "nodes"), row_keys);
    assert_eq!(foreign_keys(&conn, "edges"), row_keys);
    assert_eq!(foreign_keys(&conn, "claims"), row_keys);
    let orphan =
        "INSERT INTO nodes (event_id, node_id, kind, value) VALUES (99, 'z', 'node', NULL)";
    match conn.execute_batch(orphan) {
        Err(rusqlite::Error::SqliteFailure(code, Some(message))) => {
            assert_eq!(code.code, ErrorCode::ConstraintViolation, "{orphan}");
            assert_eq!(message, "FOREIGN KEY constraint failed");
        }
        other => panic!("expected FOREIGN KEY failure from `{orphan}`, got {other:?}"),
    }
    conn.pragma_update(None, "foreign_keys", "OFF")
        .expect("fk off");
    conn.execute_batch(orphan)
        .expect("orphan insert succeeds with foreign keys off");
}

fn race_claim_endings(path: &Path, original: Uuid) -> Vec<Result<i64, StoreError>> {
    let start = Barrier::new(WRITERS);
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..WRITERS)
            .map(|writer| {
                let (path, start) = (path, &start);
                scope.spawn(move || {
                    let mut store = GraphStore::open(path).expect("open");
                    start.wait();
                    if writer % 2 == 0 {
                        store
                            .transfer_claim(2, original, "bob", 2000, Uuid::new_v4())
                            .map(|id| id.0)
                    } else {
                        store.retire_claim(2, original).map(|id| id.0)
                    }
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().expect("writer"))
            .collect()
    })
}

fn history_kinds(store: &GraphStore) -> Vec<String> {
    store
        .claim_history("n")
        .expect("history")
        .into_iter()
        .map(|recorded| recorded.row.kind)
        .collect()
}

fn assert_transferred_claim(store: &GraphStore, original: Uuid, successor: Uuid) {
    let history = store.claim_history("n").expect("history");
    assert_eq!(
        history_kinds(store),
        ["flygraph:lease", "flygraph:retired", "flygraph:lease"]
    );
    assert_eq!(history[0].row.claim_id, successor);
    assert_eq!(history[0].row.holder, "bob");
    assert_eq!(history[1].row.claim_id, original);
    assert_eq!(history[2].row.claim_id, original);
    assert_eq!(history[2].row.holder, "alice");
}

fn assert_retired_claim(store: &GraphStore, original: Uuid) {
    let history = store.claim_history("n").expect("history");
    assert_eq!(history_kinds(store), ["flygraph:retired", "flygraph:lease"]);
    assert_eq!(history[0].row.claim_id, original);
    assert_eq!(history[1].row.claim_id, original);
    assert_eq!(history[1].row.holder, "alice");
}

fn assert_claim_end_state(store: &GraphStore, original: Uuid) {
    match store.active_lease("n", 2).expect("lease") {
        Some(lease) => {
            assert_eq!(lease.node_id, "n");
            assert_eq!(lease.holder, "bob");
            assert_ne!(lease.claim_id, original);
            assert_transferred_claim(store, original, lease.claim_id);
        }
        None => assert_retired_claim(store, original),
    }
}

#[test]
fn concurrent_transfers_and_retirements_are_serialized() {
    let dir = TempDir::new();
    let path = dir.db();
    let mut setup = GraphStore::open(&path).expect("open");
    setup.add_kind(1, "node").expect("add_kind");
    setup.record_node(1, "n", "node", None).expect("node");
    let original = Uuid::new_v4();
    setup
        .acquire_claim(1, "n", "alice", 1000, original)
        .expect("claim");
    drop(setup);
    let results = race_claim_endings(&path, original);
    let wins = results.iter().filter(|result| result.is_ok()).count();
    assert_eq!(wins, 1, "one writer retires or transfers the live claim");
    let store = GraphStore::open(&path).expect("re-open");
    assert_claim_end_state(&store, original);
}

#[test]
fn concurrent_vocabulary_writes_are_serialized() {
    let dir = TempDir::new();
    let path = dir.db();
    GraphStore::open(&path).expect("open");
    let start = Barrier::new(WRITERS);
    let results: Vec<Result<i64, StoreError>> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..WRITERS)
            .map(|_| {
                let (path, start) = (&path, &start);
                scope.spawn(move || {
                    let mut store = GraphStore::open(path).expect("open");
                    start.wait();
                    store.add_kind(2, "shared").map(|id| id.0)
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().expect("writer"))
            .collect()
    });
    let wins = results.iter().filter(|result| result.is_ok()).count();
    assert_eq!(wins, 1);
    for result in results {
        match result {
            Ok(_) => {}
            Err(StoreError::InvariantViolation(message)) => {
                assert_eq!(message, "INVARIANT: kind already exists");
            }
            Err(other) => panic!("vocabulary write: {other:?}"),
        }
    }
    let store = GraphStore::open(&path).expect("re-open");
    assert_eq!(store.vocabulary().expect("vocabulary").version, 2);
}

#[test]
fn concurrent_readers_observe_committed_writes() {
    let dir = TempDir::new();
    let path = dir.db();
    let mut setup = GraphStore::open(&path).expect("open");
    setup.add_kind(1, "node").expect("add_kind");
    drop(setup);
    let start = Barrier::new(WRITERS + 2);
    std::thread::scope(|scope| {
        for writer in 0..WRITERS {
            let (path, start) = (&path, &start);
            scope.spawn(move || {
                let mut store = GraphStore::open(path).expect("open");
                start.wait();
                for i in 0..20 {
                    let node = format!("r{writer}-{i}");
                    store
                        .record_node(2, &node, "node", Some("v"))
                        .expect("write");
                }
            });
        }
        for _ in 0..2 {
            let (path, start) = (&path, &start);
            scope.spawn(move || {
                let store = GraphStore::open(path).expect("open");
                start.wait();
                for _ in 0..40 {
                    let clock = store.last_recorded_at().expect("clock");
                    let _ = store.vocabulary().expect("vocabulary");
                    let _ = store.active_nodes().expect("nodes");
                    let _ = store.active_edges().expect("edges");
                    let _ = store.active_claims(clock).expect("claims");
                    let _ = store.active_node("r0-0").expect("node");
                    let _ = store.active_edge("none").expect("edge");
                    let _ = store.active_lease("r0-0", clock).expect("lease");
                    let _ = store.nodes_by_kinds(&["node"], &[], 8).expect("kinds");
                    let _ = store
                        .unclaimed_nodes(&["node"], &[], clock, 8)
                        .expect("unclaimed");
                    let _ = store.edges_from("r0-0").expect("from");
                    let _ = store.edges_to("r0-0").expect("to");
                    let _ = store.node_history("r0-0").expect("history");
                    let _ = store.claim_history("r0-0").expect("claims");
                    let _ = store
                        .events_after(flygraph_core::EventId(0), 8)
                        .expect("log");
                }
            });
        }
    });
    let store = GraphStore::open(&path).expect("re-open");
    assert_eq!(store.active_nodes().expect("nodes").len(), WRITERS * 20);
}

#[test]
fn retiring_an_unknown_node_is_refused() {
    let mut store = GraphStore::open_in_memory().expect("open");
    let missing = store
        .record_node(1, "ghost", "flygraph:retired", None)
        .unwrap_err();
    assert_eq!(missing.to_string(), "NOT_FOUND: cannot retire unknown node");
    store.add_kind(1, "node").expect("kind");
    store.record_node(1, "a", "node", None).expect("node");
    let claim = Uuid::new_v4();
    store
        .acquire_claim(1, "a", "alice", 100, claim)
        .expect("claim");
    store
        .record_node(3, "a", "flygraph:retired", None)
        .expect("retire");
    store
        .retire_claim(3, claim)
        .expect("retire lease on a retired node");
    store.record_node(4, "b", "node", None).expect("node b");
    let expired = Uuid::new_v4();
    store
        .acquire_claim(4, "b", "bob", 5, expired)
        .expect("short lease");
    store
        .retire_claim(6, expired)
        .expect("retire expired lease");
}

#[test]
fn retiring_a_node_hides_its_lease_from_active_reads() {
    let mut store = GraphStore::open_in_memory().expect("open");
    store.add_kind(1, "node").expect("kind");
    store.record_node(1, "a", "node", None).expect("node");
    let claim = Uuid::new_v4();
    store
        .acquire_claim(1, "a", "alice", 100, claim)
        .expect("claim");
    assert_eq!(store.active_claims(1).expect("claims").len(), 1);
    assert_eq!(
        store
            .active_lease("a", 1)
            .expect("lease")
            .map(|row| row.claim_id),
        Some(claim)
    );
    store
        .record_node(2, "a", "flygraph:retired", None)
        .expect("retire");
    assert!(store.active_claims(2).expect("claims").is_empty());
    assert_eq!(store.active_lease("a", 2).expect("lease"), None);
    store
        .retire_claim(3, claim)
        .expect("retire lease on a retired node");
}
