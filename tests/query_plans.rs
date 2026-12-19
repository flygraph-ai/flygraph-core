use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use flygraph_core::{EventId, GraphStore, Uuid};
use rusqlite::Connection;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

const SELECT_VERSION: &str = "SELECT version FROM vocabulary_version";
const SELECT_CLOCK: &str = "SELECT recorded_at FROM event_clock";
const SELECT_NODE: &str = "SELECT event_id, node_id, kind, value FROM active_nodes \
     WHERE node_id = ?1 ORDER BY event_id DESC, kind ASC";
const SELECT_EDGE: &str = "SELECT event_id, edge_id, src_node_id, dst_node_id, kind \
     FROM active_edges WHERE edge_id = ?1";
const SELECT_LEASE: &str = "SELECT event_id, claim_id, node_id, holder, kind, expires_at \
     FROM unretired_leases \
     WHERE node_id = ?1 AND expires_at > MAX((SELECT recorded_at FROM event_clock), ?2) \
     ORDER BY event_id DESC, claim_id ASC LIMIT 1";
const SELECT_EDGES_FROM: &str = "SELECT event_id, edge_id, src_node_id, dst_node_id, kind \
     FROM active_edges WHERE src_node_id = ?1 ORDER BY event_id DESC, edge_id ASC";
const SELECT_EDGES_TO: &str = "SELECT event_id, edge_id, src_node_id, dst_node_id, kind \
     FROM active_edges WHERE dst_node_id = ?1 ORDER BY event_id DESC, edge_id ASC";
const SELECT_NODE_HISTORY: &str = "SELECT n.event_id, n.node_id, n.kind, n.value, x.recorded_at \
     FROM nodes n JOIN events x ON x.event_id = n.event_id \
     WHERE n.node_id = ?1 ORDER BY n.event_id DESC, n.kind ASC";
const SELECT_CLAIM_HISTORY: &str = "SELECT c.event_id, c.claim_id, c.node_id, c.holder, c.kind, c.expires_at, x.recorded_at \
     FROM claims c JOIN events x ON x.event_id = c.event_id \
     WHERE c.node_id = ?1 ORDER BY c.event_id DESC, c.kind ASC, c.claim_id ASC";
const SELECT_CLAIM: &str = "SELECT event_id, claim_id, node_id, holder, kind, expires_at \
     FROM claims WHERE claim_id = ?1 AND kind = 'flygraph:lease'";
const SELECT_EVENTS_AFTER: &str = "WITH page AS (SELECT event_id, recorded_at FROM events \
     WHERE event_id > ?1 ORDER BY event_id ASC LIMIT ?2) \
     SELECT * FROM (\
     SELECT p.event_id AS event_id, p.recorded_at AS recorded_at, 'vocabulary' AS source, \
     r.kind AS kind, r.action AS detail, NULL AS extra, NULL AS more, r.version AS version \
     FROM page p JOIN vocabulary r ON r.event_id = p.event_id \
     UNION ALL SELECT p.event_id, p.recorded_at, 'nodes', r.kind, r.node_id, r.value, NULL, NULL \
     FROM page p JOIN nodes r ON r.event_id = p.event_id \
     UNION ALL SELECT p.event_id, p.recorded_at, 'edges', r.kind, r.edge_id, r.src_node_id, r.dst_node_id, NULL \
     FROM page p JOIN edges r ON r.event_id = p.event_id \
     UNION ALL SELECT p.event_id, p.recorded_at, 'claims', r.kind, r.claim_id, r.node_id, r.holder, r.expires_at \
     FROM page p JOIN claims r ON r.event_id = p.event_id) \
     ORDER BY event_id ASC, \
     CASE kind WHEN 'flygraph:retired' THEN 0 WHEN 'flygraph:lease' THEN 1 ELSE 2 END ASC, \
     kind ASC, detail ASC";
const SELECT_NODES_BY_KINDS: &str = "WITH matched AS (SELECT node_id, MIN(event_id) AS first, MAX(event_id) AS newest \
     FROM nodes GROUP BY node_id HAVING SUM(kind = 'flygraph:retired') = 0 \
     AND (SELECT COUNT(*) FROM (SELECT DISTINCT value FROM json_each(?1)) \
          WHERE value IN (SELECT kind FROM nodes AS carried WHERE carried.node_id = nodes.node_id)) \
         = (SELECT COUNT(DISTINCT value) FROM json_each(?1)) \
     AND NOT EXISTS (SELECT 1 FROM json_each(?2) \
          WHERE value IN (SELECT kind FROM nodes AS carried WHERE carried.node_id = nodes.node_id)) \
     ORDER BY newest DESC, node_id ASC LIMIT ?3) \
     SELECT n.event_id, n.node_id, n.kind, n.value \
     FROM matched m JOIN active_nodes n ON n.node_id = m.node_id \
     ORDER BY n.event_id DESC, n.node_id ASC, n.kind ASC";
const SELECT_UNCLAIMED_NODES: &str = "WITH matched AS (SELECT node_id, MIN(event_id) AS first, MAX(event_id) AS newest \
     FROM nodes GROUP BY node_id HAVING SUM(kind = 'flygraph:retired') = 0 \
     AND (SELECT COUNT(*) FROM (SELECT DISTINCT value FROM json_each(?1)) \
          WHERE value IN (SELECT kind FROM nodes AS carried WHERE carried.node_id = nodes.node_id)) \
         = (SELECT COUNT(DISTINCT value) FROM json_each(?1)) \
     AND NOT EXISTS (SELECT 1 FROM json_each(?2) \
          WHERE value IN (SELECT kind FROM nodes AS carried WHERE carried.node_id = nodes.node_id)) \
     AND NOT EXISTS (SELECT 1 FROM unretired_leases \
          WHERE node_id = nodes.node_id \
          AND expires_at > MAX((SELECT recorded_at FROM event_clock), ?3)) \
     ORDER BY first ASC, node_id ASC LIMIT ?4) \
     SELECT n.event_id, n.node_id, n.kind, n.value \
     FROM matched m JOIN active_nodes n ON n.node_id = m.node_id \
     ORDER BY m.first ASC, n.event_id DESC, n.kind ASC";

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!("flygraph-s2a-qp-{}-{n}", std::process::id()));
        fs::create_dir_all(&dir).expect("temp dir");
        TempDir(dir)
    }

    fn db(&self) -> PathBuf {
        self.0.join("graph.db")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn seed_plan_db(path: &Path) {
    let mut store = GraphStore::open(path).expect("open");
    store.add_kind(1, "node").expect("node");
    store.add_kind(1, "link").expect("link");
    store.add_kind(1, "task").expect("task");
    for i in 0..120 {
        let node = format!("n{i}");
        store
            .record_node(2, &node, "node", Some("v"))
            .expect("node row");
        store.record_node(2, &node, "task", None).expect("task row");
    }
    for i in 0..120 {
        let edge = format!("e{i}");
        let src = format!("n{i}");
        let dst = format!("n{}", (i + 1) % 120);
        store
            .record_edge(3, &edge, &src, &dst, "link")
            .expect("edge");
    }
    for i in 0..110 {
        let node = format!("n{i}");
        store
            .acquire_claim(4, &node, "alice", 10_000, Uuid::from_u128(i as u128 + 1))
            .expect("claim");
    }
}

fn raw(path: &Path) -> Connection {
    let conn = Connection::open(path).expect("raw");
    conn.execute_batch("ANALYZE").expect("analyze");
    conn
}

fn plan_lines(conn: &Connection, sql: &str, params: &[&dyn rusqlite::types::ToSql]) -> Vec<String> {
    let wrapped = format!("EXPLAIN QUERY PLAN {sql}");
    let mut statement = conn.prepare(&wrapped).expect("explain");
    let rows = statement
        .query_map(params, |row| row.get::<_, String>(3))
        .expect("plan rows");
    rows.map(|row| row.expect("detail")).collect()
}

fn plan_text(lines: &[String]) -> String {
    lines.join("\n")
}

fn assert_no_table_scan(plan: &str) {
    for table in ["nodes", "edges", "claims", "vocabulary", "events"] {
        let needle = format!("SCAN {table}");
        assert!(
            !plan
                .lines()
                .any(|line| line == needle || line.starts_with(&format!("{needle} "))),
            "unexpected {needle} in\n{plan}"
        );
    }
}

fn scan_ident(line: &str) -> Option<&str> {
    let rest = line.trim().strip_prefix("SCAN ")?;
    rest.split_whitespace().next()
}

fn assert_keyed(plan: &str) {
    assert!(
        plan.contains("SEARCH") || plan.contains("PRIMARY KEY"),
        "keyed read missing SEARCH/PRIMARY KEY:\n{plan}"
    );
    for line in plan.lines() {
        if let Some(ident) = scan_ident(line) {
            assert!(
                ident == "events" || ident == "event_clock",
                "unexpected SCAN {ident} in\n{plan}"
            );
        }
    }
}

fn assert_clock_plan(plan: &str) {
    assert!(
        plan.contains("events") || plan.contains("event_clock"),
        "{plan}"
    );
    for table in ["nodes", "edges", "claims", "vocabulary"] {
        assert!(!plan.contains(&format!("SCAN {table}")), "{plan}");
    }
}

fn assert_version_plan(plan: &str) {
    assert!(
        plan.contains("vocabulary_by_event")
            || plan.contains("SEARCH")
            || plan.contains("PRIMARY KEY")
            || plan.contains("vocabulary"),
        "{plan}"
    );
    for table in ["nodes", "edges", "claims", "events"] {
        assert!(!plan.contains(&format!("SCAN {table}")), "{plan}");
    }
}

fn assert_filter_plan(plan: &str) {
    assert!(
        plan.contains("SEARCH carried USING") || plan.contains("SEARCH carried"),
        "correlated kind lookup is not indexed:\n{plan}"
    );
    assert!(
        !plan.contains("SCAN carried"),
        "correlated kind lookup scanned:\n{plan}"
    );
}

#[test]
fn hot_reads_use_keyed_query_plans() {
    let dir = TempDir::new();
    let path = dir.db();
    seed_plan_db(&path);
    let conn = raw(&path);
    let node = "n7";
    let edge = "e7";
    let claim = Uuid::from_u128(8).to_string();
    let now = 4i64;
    let after = 0i64;
    let limit = 16i64;
    let all = "[\"node\"]";
    let none = "[\"missing\"]";

    assert_keyed(&plan_text(&plan_lines(&conn, SELECT_NODE, &[&node])));
    assert_keyed(&plan_text(&plan_lines(
        &conn,
        SELECT_NODE_HISTORY,
        &[&node],
    )));
    assert_keyed(&plan_text(&plan_lines(&conn, SELECT_EDGE, &[&edge])));
    assert_keyed(&plan_text(&plan_lines(&conn, SELECT_EDGES_FROM, &[&node])));
    assert_keyed(&plan_text(&plan_lines(&conn, SELECT_EDGES_TO, &[&node])));
    assert_keyed(&plan_text(&plan_lines(&conn, SELECT_CLAIM, &[&claim])));
    assert_keyed(&plan_text(&plan_lines(&conn, SELECT_LEASE, &[&node, &now])));
    assert_keyed(&plan_text(&plan_lines(
        &conn,
        SELECT_CLAIM_HISTORY,
        &[&node],
    )));
    let events = plan_text(&plan_lines(&conn, SELECT_EVENTS_AFTER, &[&after, &limit]));
    assert!(
        events.contains("SEARCH events USING INTEGER PRIMARY KEY")
            || events.contains("SEARCH events USING PRIMARY KEY")
            || events.contains("PRIMARY KEY"),
        "{events}"
    );
    assert_no_table_scan(&events);
    assert_clock_plan(&plan_text(&plan_lines(&conn, SELECT_CLOCK, &[])));
    assert_version_plan(&plan_text(&plan_lines(&conn, SELECT_VERSION, &[])));
    assert_filter_plan(&plan_text(&plan_lines(
        &conn,
        SELECT_NODES_BY_KINDS,
        &[&all, &none, &limit],
    )));
    let unclaimed = plan_text(&plan_lines(
        &conn,
        SELECT_UNCLAIMED_NODES,
        &[&all, &none, &now, &limit],
    ));
    assert_filter_plan(&unclaimed);
    assert!(
        unclaimed.contains("SEARCH c USING INDEX claims_by_node")
            || unclaimed.contains("SEARCH") && unclaimed.contains("claims_by_node"),
        "{unclaimed}"
    );
}

fn wide_kinds(prefix: &str, n: usize) -> Vec<String> {
    (0..n).map(|i| format!("{prefix}{i}")).collect()
}

fn refs(values: &[String]) -> Vec<&str> {
    values.iter().map(String::as_str).collect()
}

fn seed_scale(store: &mut GraphStore) {
    store.add_kind(1, "node").expect("node");
    store.add_kind(1, "link").expect("link");
    store.add_kind(1, "task").expect("task");
    store.add_kind(1, "note").expect("note");
    for i in 0..2000 {
        record_scale_node(store, i);
    }
    for i in 0..2000 {
        let edge = format!("e{i}");
        let src = format!("n{i}");
        let dst = format!("n{}", (i + 7) % 2000);
        store
            .record_edge(3, &edge, &src, &dst, "link")
            .expect("edge");
    }
    for i in 0..220 {
        let node = format!("n{i}");
        store
            .acquire_claim(4, &node, "alice", 50, Uuid::from_u128(i as u128 + 1))
            .expect("claim");
    }
    for i in 0..80 {
        store
            .retire_claim(5, Uuid::from_u128(i as u128 + 1))
            .expect("retire");
    }
}

fn record_scale_node(store: &mut GraphStore, i: usize) {
    let node = format!("n{i}");
    store
        .record_node(2, &node, "node", Some("v"))
        .expect("node");
    if i.is_multiple_of(2) {
        store.record_node(2, &node, "task", None).expect("task");
    }
    if i.is_multiple_of(5) {
        store.record_node(2, &node, "note", None).expect("note");
    }
}

fn wide_filters() -> (Vec<String>, Vec<String>) {
    let mut all_of = Vec::new();
    for i in 0..1001usize {
        all_of.push(if i.is_multiple_of(2) { "node" } else { "task" }.to_string());
    }
    all_of.push("node".into());
    all_of.push("task".into());
    let mut none_of = vec!["note".to_string(), "note".to_string()];
    none_of.extend(wide_kinds("absent-", 1001));
    (all_of, none_of)
}

fn distinct_nodes(rows: &[flygraph_core::NodeRow]) -> usize {
    let mut ids: Vec<_> = rows.iter().map(|row| row.node_id.clone()).collect();
    ids.sort();
    ids.dedup();
    ids.len()
}

fn assert_wide_filters(store: &GraphStore) {
    let (all_of, none_of) = wide_filters();
    let matched = store
        .nodes_by_kinds(&refs(&all_of), &refs(&none_of), u32::MAX)
        .expect("wide kinds");
    assert_eq!(distinct_nodes(&matched), 800);
    assert_eq!(matched.len(), 1600);
    let overlap = store
        .nodes_by_kinds(&["node", "task", "node"], &["task", "task"], u32::MAX)
        .expect("overlap");
    assert!(overlap.is_empty());
    let unclaimed = store
        .unclaimed_nodes(&refs(&all_of), &refs(&none_of), 5, u32::MAX)
        .expect("unclaimed");
    assert_eq!(distinct_nodes(&unclaimed), 744);
    assert_eq!(unclaimed.len(), 1488);
}

fn page_event_count(store: &GraphStore) -> usize {
    let mut seen = 0usize;
    let mut after = EventId(0);
    let mut last = 0i64;
    loop {
        let page = store.events_after(after, 64).expect("page");
        if page.is_empty() {
            return seen;
        }
        for row in &page {
            assert!(row.event_id.0 >= last);
            last = row.event_id.0;
            after = row.event_id;
        }
        let mut ids: Vec<_> = page.iter().map(|row| row.event_id.0).collect();
        ids.dedup();
        seen += ids.len();
    }
}

fn assert_full_event_walk(store: &GraphStore) {
    let seen = page_event_count(store);
    let mut event_ids: Vec<_> = store
        .events_after(EventId(0), u32::MAX)
        .expect("all")
        .iter()
        .map(|row| row.event_id.0)
        .collect();
    event_ids.dedup();
    assert_eq!(seen, event_ids.len());
}

#[test]
fn scale_filters_and_event_pages_stay_exact() {
    let dir = TempDir::new();
    let path = dir.db();
    let mut store = GraphStore::open(&path).expect("open");
    seed_scale(&mut store);
    assert_wide_filters(&store);
    assert_full_event_walk(&store);
    assert_eq!(store.active_nodes().expect("nodes").len(), 3400);
    assert_eq!(store.active_edges().expect("edges").len(), 2000);
    assert_eq!(store.active_claims(5).expect("claims").len(), 140);
    assert_eq!(store.active_claims(50).expect("claims").len(), 0);
}
