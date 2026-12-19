#[allow(clippy::cognitive_complexity)]
mod oracle;

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use flygraph_core::{
    Change, ClaimRow, EdgeRow, EventId, GraphStore, NodeRow, Recorded, StoreError, Uuid,
};
use oracle::{GraphState, VocabAction, WriteOp};
use proptest::prelude::*;
use rusqlite::Connection;

const NODES: [&str; 6] = ["n1", "n2", "n3", "n4", "n5", "n6"];
const EDGES: [&str; 4] = ["e1", "e2", "e3", "e4"];
const KINDS: [&str; 4] = ["node", "link", "task", "note"];
const HOLDERS: [&str; 3] = ["alice", "bob", "carol"];
const WORKER_ENV: &str = "FLYGRAPH_S2A_WAL_WORKER";

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!("flygraph-s2a-{}-{n}", std::process::id()));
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

#[derive(Clone, Debug)]
enum Op {
    AddKind {
        kind: String,
    },
    RetireKind {
        kind: String,
    },
    RecordNode {
        node_id: String,
        kind: String,
        value: Option<String>,
    },
    RecordEdge {
        edge_id: String,
        src: String,
        dst: String,
        kind: String,
    },
    AcquireClaim {
        node_id: String,
        holder: String,
        ttl: i64,
        claim: u128,
    },
    RetireClaim {
        claim: u128,
    },
    TransferClaim {
        old_claim: u128,
        holder: String,
        ttl: i64,
        new_claim: u128,
    },
}

fn uuid_of(n: u128) -> Uuid {
    Uuid::from_u128(n.max(1))
}

fn apply_op(store: &mut GraphStore, now: i64, op: &Op) -> Result<EventId, StoreError> {
    match op {
        Op::AddKind { kind } => store.add_kind(now, kind),
        Op::RetireKind { kind } => store.retire_kind(now, kind),
        Op::RecordNode {
            node_id,
            kind,
            value,
        } => store.record_node(now, node_id, kind, value.as_deref()),
        Op::RecordEdge {
            edge_id,
            src,
            dst,
            kind,
        } => store.record_edge(now, edge_id, src, dst, kind),
        Op::AcquireClaim {
            node_id,
            holder,
            ttl,
            claim,
        } => store.acquire_claim(now, node_id, holder, now + (*ttl).max(1), uuid_of(*claim)),
        Op::RetireClaim { claim } => store.retire_claim(now, uuid_of(*claim)),
        Op::TransferClaim {
            old_claim,
            holder,
            ttl,
            new_claim,
        } => store.transfer_claim(
            now,
            uuid_of(*old_claim),
            holder,
            now + (*ttl).max(1),
            uuid_of(*new_claim),
        ),
    }
}

fn seed_store(path: &Path) {
    let mut store = GraphStore::open(path).expect("open");
    for kind in KINDS {
        store.add_kind(1, kind).expect("kind");
    }
    for node in NODES {
        store.record_node(1, node, "node", None).expect("node");
    }
}

fn as_oracle_node(row: &NodeRow) -> oracle::NodeRow {
    oracle::NodeRow {
        event_id: row.event_id.0,
        node_id: row.node_id.clone(),
        kind: row.kind.clone(),
        value: row.value.clone(),
    }
}

fn as_oracle_edge(row: &EdgeRow) -> oracle::EdgeRow {
    oracle::EdgeRow {
        event_id: row.event_id.0,
        edge_id: row.edge_id.clone(),
        src_node_id: row.src_node_id.clone(),
        dst_node_id: row.dst_node_id.clone(),
        kind: row.kind.clone(),
    }
}

fn as_oracle_claim(row: &ClaimRow) -> oracle::ClaimRow {
    oracle::ClaimRow {
        event_id: row.event_id.0,
        claim_id: row.claim_id.to_string(),
        node_id: row.node_id.clone(),
        holder: row.holder.clone(),
        kind: row.kind.clone(),
        expires_at: row.expires_at,
    }
}

fn as_oracle_change(change: &Change) -> oracle::Change {
    match change {
        Change::Kind(row) => oracle::Change::Vocab(oracle::VocabRow {
            event_id: row.event_id.0,
            kind: row.kind.clone(),
            action: if row.retired {
                VocabAction::Retire
            } else {
                VocabAction::Add
            },
            version: row.version as u64,
        }),
        Change::Node(row) => oracle::Change::Node(as_oracle_node(row)),
        Change::Edge(row) => oracle::Change::Edge(as_oracle_edge(row)),
        Change::Claim(row) => oracle::Change::Claim(as_oracle_claim(row)),
        _ => panic!("unknown change"),
    }
}

fn timed<T, R>(rows: &[Recorded<T>], convert: impl Fn(&T) -> R) -> Vec<(i64, R)> {
    rows.iter()
        .map(|recorded| (recorded.recorded_at, convert(&recorded.row)))
        .collect()
}

fn group_log(store: &GraphStore) -> Vec<(i64, i64, Vec<Change>)> {
    let log = store
        .events_after(EventId(0), u32::MAX)
        .expect("events_after");
    let mut grouped: BTreeMap<i64, (i64, Vec<Change>)> = BTreeMap::new();
    for recorded in log {
        grouped
            .entry(recorded.event_id.0)
            .or_insert_with(|| (recorded.recorded_at, Vec::new()))
            .1
            .push(recorded.row);
    }
    grouped
        .into_iter()
        .map(|(event_id, (recorded_at, changes))| (event_id, recorded_at, changes))
        .collect()
}

fn claim_pair(changes: &[Change]) -> (Option<&ClaimRow>, Option<&ClaimRow>) {
    let mut retired = None;
    let mut lease = None;
    for change in changes {
        if let Change::Claim(row) = change {
            if row.kind == "flygraph:retired" {
                retired = Some(row);
            } else {
                lease = Some(row);
            }
        }
    }
    (retired, lease)
}

fn op_from_changes(changes: &[Change]) -> WriteOp {
    if let Some(Change::Kind(row)) = changes.first() {
        return if row.retired {
            WriteOp::RetireKind {
                kind: row.kind.clone(),
            }
        } else {
            WriteOp::AddKind {
                kind: row.kind.clone(),
            }
        };
    }
    if let Some(Change::Node(row)) = changes.first() {
        return WriteOp::RecordNode {
            node_id: row.node_id.clone(),
            kind: row.kind.clone(),
            value: row.value.clone(),
        };
    }
    if let Some(Change::Edge(row)) = changes.first() {
        return WriteOp::RecordEdge {
            edge_id: row.edge_id.clone(),
            src: row.src_node_id.clone(),
            dst: row.dst_node_id.clone(),
            kind: row.kind.clone(),
        };
    }
    let (retired, lease) = claim_pair(changes);
    match (retired, lease) {
        (Some(old), Some(new)) => WriteOp::TransferClaim {
            old_claim_id: old.claim_id.to_string(),
            new_holder: new.holder.clone(),
            new_expires_at: new.expires_at,
            new_claim_id: new.claim_id.to_string(),
        },
        (Some(old), None) => WriteOp::RetireClaim {
            claim_id: old.claim_id.to_string(),
        },
        (None, Some(new)) => WriteOp::AcquireClaim {
            node_id: new.node_id.clone(),
            holder: new.holder.clone(),
            expires_at: new.expires_at,
            claim_id: new.claim_id.to_string(),
        },
        (None, None) => panic!("event has no payload"),
    }
}

fn replay_store(store: &GraphStore) -> GraphState {
    let mut graph = GraphState::init(0);
    for (event_id, recorded_at, changes) in group_log(store) {
        if event_id == 1 {
            continue;
        }
        let applied = graph
            .apply(recorded_at, op_from_changes(&changes))
            .expect("oracle apply");
        assert_eq!(applied, event_id);
    }
    graph
}

fn check_core_reads(store: &GraphStore, graph: &GraphState) {
    assert_eq!(
        store.last_recorded_at().expect("clock"),
        graph.last_recorded_at()
    );
    let vocabulary = store.vocabulary().expect("vocabulary");
    assert_eq!(vocabulary.version as u64, graph.vocab_version());
    assert_eq!(vocabulary.kinds, graph.active_vocabulary());
    let nodes: Vec<_> = store
        .active_nodes()
        .expect("nodes")
        .iter()
        .map(as_oracle_node)
        .collect();
    assert_eq!(nodes, graph.active_nodes());
    let edges: Vec<_> = store
        .active_edges()
        .expect("edges")
        .iter()
        .map(as_oracle_edge)
        .collect();
    assert_eq!(edges, graph.active_edges());
}

fn check_claim_reads(store: &GraphStore, graph: &GraphState, now: i64) {
    let claims: Vec<_> = store
        .active_claims(now)
        .expect("claims")
        .iter()
        .map(as_oracle_claim)
        .collect();
    assert_eq!(claims, graph.active_claims(now));
    for node in NODES {
        let lease = store.active_lease(node, now).expect("lease");
        assert_eq!(
            lease.as_ref().map(as_oracle_claim),
            graph.lease_on(node, now)
        );
        let rows: Vec<_> = store
            .active_node(node)
            .expect("node")
            .iter()
            .map(as_oracle_node)
            .collect();
        assert_eq!(rows, graph.node_by_id(node));
        let from: Vec<_> = store
            .edges_from(node)
            .expect("from")
            .iter()
            .map(as_oracle_edge)
            .collect();
        assert_eq!(from, graph.edges_from(node));
        let to: Vec<_> = store
            .edges_to(node)
            .expect("to")
            .iter()
            .map(as_oracle_edge)
            .collect();
        assert_eq!(to, graph.edges_to(node));
    }
}

fn check_history_reads(store: &GraphStore, graph: &GraphState) {
    for node in NODES {
        let history = timed(
            &store.node_history(node).expect("node_history"),
            as_oracle_node,
        );
        assert_eq!(history, graph.node_history(node));
        let claims = timed(
            &store.claim_history(node).expect("claim_history"),
            as_oracle_claim,
        );
        assert_eq!(claims, graph.claim_history(node));
    }
    for edge in EDGES {
        let row = store.active_edge(edge).expect("edge");
        assert_eq!(row.as_ref().map(as_oracle_edge), graph.edge_by_id(edge));
    }
    let log = timed(
        &store
            .events_after(EventId(0), u32::MAX)
            .expect("events_after"),
        as_oracle_change,
    );
    assert_eq!(log, graph.events_after(0, usize::MAX));
}

fn check_filter_reads(store: &GraphStore, graph: &GraphState, now: i64) {
    let all_of = ["node"];
    let none_of = ["task"];
    let rows: Vec<_> = store
        .nodes_by_kinds(&all_of, &none_of, u32::MAX)
        .expect("nodes_by_kinds")
        .iter()
        .map(as_oracle_node)
        .collect();
    assert_eq!(
        rows,
        graph.nodes_by_kinds(&["node".into()], &["task".into()], usize::MAX)
    );
    let unclaimed: Vec<_> = store
        .unclaimed_nodes(&all_of, &none_of, now, u32::MAX)
        .expect("unclaimed")
        .iter()
        .map(as_oracle_node)
        .collect();
    assert_eq!(
        unclaimed,
        graph.unclaimed_nodes(&["node".into()], &["task".into()], now, usize::MAX)
    );
}

fn check_all_reads(store: &GraphStore) {
    let graph = replay_store(store);
    let now = store.last_recorded_at().expect("clock");
    check_core_reads(store, &graph);
    check_claim_reads(store, &graph, now);
    check_history_reads(store, &graph);
    check_filter_reads(store, &graph, now);
}

fn event_ids(store: &GraphStore) -> Vec<i64> {
    group_log(store)
        .into_iter()
        .map(|(event_id, _, _)| event_id)
        .collect()
}

fn assert_contiguous(ids: &[i64]) {
    assert!(!ids.is_empty());
    assert_eq!(ids[0], 1);
    for pair in ids.windows(2) {
        assert_eq!(pair[1], pair[0] + 1, "event ids {ids:?}");
    }
}

fn assert_clock_monotonic(store: &GraphStore) {
    let log = store
        .events_after(EventId(0), u32::MAX)
        .expect("events_after");
    let mut last = 0;
    let mut seen = BTreeMap::new();
    for recorded in log {
        let stamp = *seen
            .entry(recorded.event_id.0)
            .or_insert(recorded.recorded_at);
        assert_eq!(stamp, recorded.recorded_at);
        assert!(recorded.recorded_at >= last);
        last = recorded.recorded_at;
    }
    assert_eq!(store.last_recorded_at().expect("clock"), last);
}

fn assert_transfer_intact(store: &GraphStore) {
    for (_, _, changes) in group_log(store) {
        let claims: Vec<_> = changes
            .iter()
            .filter_map(|change| match change {
                Change::Claim(row) => Some(row),
                _ => None,
            })
            .collect();
        if claims.len() == 2 {
            let kinds: Vec<_> = claims.iter().map(|row| row.kind.as_str()).collect();
            assert!(kinds.contains(&"flygraph:retired"));
            assert!(kinds.contains(&"flygraph:lease"));
        } else {
            assert!(claims.len() <= 1);
        }
    }
}

fn assert_vocab_intact(store: &GraphStore) {
    let vocabulary = store.vocabulary().expect("vocabulary");
    assert!(vocabulary.version >= 1);
    assert!(vocabulary.kinds.iter().any(|kind| kind == "flygraph:lease"));
    assert!(
        vocabulary
            .kinds
            .iter()
            .any(|kind| kind == "flygraph:retired")
    );
    let mut kinds = vocabulary.kinds.clone();
    kinds.sort();
    kinds.dedup();
    assert_eq!(kinds.len(), vocabulary.kinds.len());
}

fn observe(store: &GraphStore, last: &mut i64) {
    assert_vocab_intact(store);
    assert_transfer_intact(store);
    let clock = store.last_recorded_at().expect("clock");
    assert!(clock >= *last);
    *last = clock;
    let _ = store.active_nodes().expect("nodes");
    let _ = store.active_edges().expect("edges");
    let _ = store.active_claims(clock).expect("claims");
    let _ = store.events_after(EventId(0), 8).expect("log");
}

fn writer_loop(path: &Path, ops: &[Op], start: &Barrier, ids: &Mutex<Vec<i64>>) {
    let mut store = GraphStore::open(path).expect("writer open");
    let mut last = 0;
    start.wait();
    for (index, op) in ops.iter().enumerate() {
        let now = 2 + index as i64;
        if let Ok(event_id) = apply_op(&mut store, now, op) {
            ids.lock().expect("ids").push(event_id.0);
        }
        observe(&store, &mut last);
    }
}

fn reader_loop(path: &Path, start: &Barrier, rounds: usize) {
    let store = GraphStore::open(path).expect("reader open");
    let mut last = 0;
    start.wait();
    for _ in 0..rounds {
        observe(&store, &mut last);
    }
}

fn run_threads(path: &Path, workloads: &[Vec<Op>], readers: usize) -> Vec<i64> {
    let start = Barrier::new(workloads.len() + readers);
    let ids = Mutex::new(Vec::new());
    thread::scope(|scope| {
        for ops in workloads {
            let (path, start, ids) = (path, &start, &ids);
            scope.spawn(move || writer_loop(path, ops, start, ids));
        }
        for _ in 0..readers {
            let (path, start) = (path, &start);
            scope.spawn(move || reader_loop(path, start, 24));
        }
    });
    ids.into_inner().expect("ids")
}

fn finish_linearizable(path: &Path, seeded: i64, ok_ids: Vec<i64>) {
    let store = GraphStore::open(path).expect("reopen");
    let mut ids = ok_ids;
    ids.sort();
    let unique = {
        let mut copy = ids.clone();
        copy.dedup();
        copy.len() == ids.len()
    };
    assert!(unique, "duplicate event ids {ids:?}");
    let stored = event_ids(&store);
    assert_contiguous(&stored);
    assert_eq!(stored.len() as i64, seeded + ids.len() as i64);
    for id in &ids {
        assert!(*id > seeded, "committed id {id} not after seed {seeded}");
        assert!(stored.contains(id));
    }
    assert_clock_monotonic(&store);
    assert_transfer_intact(&store);
    check_all_reads(&store);
}

fn op_strategy() -> impl Strategy<Value = Op> {
    let kind = prop::sample::select(&KINDS[..]).prop_map(str::to_string);
    let node = prop::sample::select(&NODES[..]).prop_map(str::to_string);
    let edge = prop::sample::select(&EDGES[..]).prop_map(str::to_string);
    let holder = prop::sample::select(&HOLDERS[..]).prop_map(str::to_string);
    let claim = 1u128..40;
    prop_oneof![
        kind.clone().prop_map(|kind| Op::AddKind { kind }),
        kind.clone().prop_map(|kind| Op::RetireKind { kind }),
        (node.clone(), kind.clone(), prop::option::of("[ab]{1,3}")).prop_map(
            |(node_id, kind, value)| Op::RecordNode {
                node_id,
                kind,
                value,
            }
        ),
        (edge, node.clone(), node.clone(), kind).prop_map(|(edge_id, src, dst, kind)| {
            Op::RecordEdge {
                edge_id,
                src,
                dst,
                kind,
            }
        }),
        (node, holder.clone(), 1i64..20, claim.clone()).prop_map(
            |(node_id, holder, ttl, claim)| Op::AcquireClaim {
                node_id,
                holder,
                ttl,
                claim,
            }
        ),
        claim.clone().prop_map(|claim| Op::RetireClaim { claim }),
        (claim.clone(), holder, 1i64..20, claim).prop_map(|(old_claim, holder, ttl, new_claim)| {
            Op::TransferClaim {
                old_claim,
                holder,
                ttl,
                new_claim,
            }
        }),
    ]
}

fn workload_strategy() -> impl Strategy<Value = Vec<Vec<Op>>> {
    prop::collection::vec(prop::collection::vec(op_strategy(), 6..14), 3..5)
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 12,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn concurrent_connections_are_linearizable(workloads in workload_strategy()) {
        let dir = TempDir::new();
        let path = dir.db();
        seed_store(&path);
        let seeded = GraphStore::open(&path)
            .expect("seed")
            .events_after(EventId(0), u32::MAX)
            .expect("log")
            .iter()
            .map(|row| row.event_id.0)
            .max()
            .expect("seed id");
        let ok_ids = run_threads(&path, &workloads, 2);
        finish_linearizable(&path, seeded, ok_ids);
    }
}

fn worker_payload(path: &Path, worker: usize, ops: usize, seed: u64) -> String {
    format!("{}|{worker}|{ops}|{seed}", path.display())
}

fn parse_worker(payload: &str) -> (PathBuf, usize, usize, u64) {
    let mut parts = payload.split('|');
    let path = PathBuf::from(parts.next().expect("path"));
    let worker = parts.next().expect("worker").parse().expect("worker id");
    let ops = parts.next().expect("ops").parse().expect("ops");
    let seed = parts.next().expect("seed").parse().expect("seed");
    (path, worker, ops, seed)
}

fn worker_op(worker: usize, index: usize, seed: u64) -> Op {
    let mix = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(index as u64 + 1);
    let node = NODES[(mix as usize + worker) % NODES.len()].to_string();
    let kind = KINDS[(mix as usize) % KINDS.len()].to_string();
    let claim = ((worker as u128) << 32) | (index as u128 + 1);
    match mix % 7 {
        0 => Op::AddKind {
            kind: format!("k{worker}_{index}"),
        },
        1 => Op::RetireKind { kind },
        2 => Op::RecordNode {
            node_id: node,
            kind: "node".into(),
            value: Some(format!("v{index}")),
        },
        3 => Op::RecordEdge {
            edge_id: format!("e{worker}_{index}"),
            src: NODES[worker % NODES.len()].into(),
            dst: node,
            kind: "link".into(),
        },
        4 => Op::AcquireClaim {
            node_id: node,
            holder: HOLDERS[worker % HOLDERS.len()].into(),
            ttl: 50,
            claim,
        },
        5 => Op::RetireClaim {
            claim: claim.saturating_sub(1).max(1),
        },
        _ => Op::TransferClaim {
            old_claim: claim.saturating_sub(1).max(1),
            holder: "dana".into(),
            ttl: 50,
            new_claim: claim | (1 << 48),
        },
    }
}

fn run_worker(payload: &str) {
    let (path, worker, ops, seed) = parse_worker(payload);
    let mut stdin = std::io::stdin();
    let mut buf = [0u8; 1];
    let _ = stdin.read(&mut buf);
    let mut store = GraphStore::open(&path).expect("worker open");
    for index in 0..ops {
        let now = 3 + index as i64;
        let _ = apply_op(&mut store, now, &worker_op(worker, index, seed));
        let _ = store.vocabulary().expect("vocabulary");
        let _ = store.active_claims(now).expect("claims");
    }
}

fn wait_ready(paths: &[PathBuf]) {
    let start = Instant::now();
    loop {
        if paths.iter().all(|path| path.exists()) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "workers not ready"
        );
        thread::yield_now();
    }
}

fn spawn_worker(
    exe: &Path,
    dir: &Path,
    payload: &str,
    worker: usize,
) -> (std::process::Child, PathBuf) {
    let ready = dir.join(format!("ready-{worker}"));
    let child = Command::new(exe)
        .args(["--exact", "wal_worker_entry", "--nocapture"])
        .env(WORKER_ENV, payload)
        .env("FLYGRAPH_S2A_READY", &ready)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn worker");
    (child, ready)
}

fn run_workers(path: &Path, dir: &Path, workers: usize, ops: usize, seed: u64) {
    let exe = env::current_exe().expect("current exe");
    let mut children = Vec::new();
    let mut ready = Vec::new();
    for worker in 0..workers {
        let payload = worker_payload(path, worker, ops, seed);
        let (child, marker) = spawn_worker(&exe, dir, &payload, worker);
        children.push(child);
        ready.push(marker);
    }
    wait_ready(&ready);
    for child in &mut children {
        drop(child.stdin.take());
    }
    for mut child in children {
        let status = child.wait().expect("wait worker");
        assert!(status.success(), "worker failed: {status}");
    }
}

fn multiprocess_case(workers: usize, ops: usize, seed: u64) {
    let dir = TempDir::new();
    let path = dir.db();
    seed_store(&path);
    run_workers(&path, &dir.0, workers, ops, seed);
    let store = GraphStore::open(&path).expect("reopen");
    assert_contiguous(&event_ids(&store));
    assert_clock_monotonic(&store);
    check_all_reads(&store);
}

#[test]
fn wal_worker_entry() {
    let Ok(payload) = env::var(WORKER_ENV) else {
        return;
    };
    if let Ok(ready) = env::var("FLYGRAPH_S2A_READY") {
        fs::write(ready, b"1").expect("ready");
    }
    run_worker(&payload);
}

#[test]
fn multiprocess_wal_contention_is_linearizable() {
    multiprocess_case(3, 28, 7);
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 4,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn multiprocess_wal_property(seed in 1u64..10_000, workers in 3usize..5, ops in 25usize..33) {
        multiprocess_case(workers, ops, seed);
    }
}

fn hold_exclusive(path: &Path) -> Connection {
    let holder = Connection::open(path).expect("holder");
    holder.execute_batch("BEGIN EXCLUSIVE").expect("exclusive");
    holder
}

fn assert_storage_timeout(elapsed: Duration, error: StoreError) {
    assert!(
        matches!(error, StoreError::Storage(_)),
        "expected storage error, got {error:?}"
    );
    assert!(elapsed >= Duration::from_secs(4), "too fast: {elapsed:?}");
    assert!(elapsed < Duration::from_secs(12), "too slow: {elapsed:?}");
}

#[test]
fn open_fails_fast_when_exclusive_lock_is_held() {
    let dir = TempDir::new();
    let path = dir.db();
    fs::write(&path, []).expect("empty db");
    let holder = hold_exclusive(&path);
    let start = Instant::now();
    let error = GraphStore::open(&path).expect_err("open must fail");
    assert_storage_timeout(start.elapsed(), error);
    holder.execute_batch("ROLLBACK").expect("rollback");
}

#[test]
fn write_fails_fast_when_exclusive_lock_is_held() {
    let dir = TempDir::new();
    let path = dir.db();
    seed_store(&path);
    let mut store = GraphStore::open(&path).expect("open");
    let holder = hold_exclusive(&path);
    let start = Instant::now();
    let error = store
        .record_node(4, "late", "node", None)
        .expect_err("write must fail");
    assert_storage_timeout(start.elapsed(), error);
    holder.execute_batch("ROLLBACK").expect("rollback");
}

#[test]
fn on_disk_journal_mode_is_wal() {
    let dir = TempDir::new();
    let path = dir.db();
    seed_store(&path);
    let conn = Connection::open(&path).expect("raw");
    let mode: String = conn
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .expect("journal_mode");
    assert_eq!(mode, "wal");
}

#[test]
fn concurrent_readers_never_see_torn_transfer_or_vocabulary() {
    let dir = TempDir::new();
    let path = dir.db();
    seed_store(&path);
    let claim = Uuid::from_u128(99);
    let mut setup = GraphStore::open(&path).expect("open");
    setup
        .acquire_claim(2, "n1", "alice", 500, claim)
        .expect("claim");
    drop(setup);
    let start = Arc::new(Barrier::new(4));
    thread::scope(|scope| {
        let writer_start = Arc::clone(&start);
        let writer_path = path.clone();
        scope.spawn(move || {
            let mut store = GraphStore::open(&writer_path).expect("open");
            writer_start.wait();
            for i in 0..12 {
                let old = Uuid::from_u128(99 + i);
                let new = Uuid::from_u128(100 + i);
                let _ = store.transfer_claim(3 + i as i64, old, "bob", 800, new);
            }
        });
        for _ in 0..3 {
            let reader_start = Arc::clone(&start);
            let reader_path = path.clone();
            scope.spawn(move || {
                let store = GraphStore::open(&reader_path).expect("open");
                reader_start.wait();
                for _ in 0..40 {
                    assert_vocab_intact(&store);
                    assert_transfer_intact(&store);
                }
            });
        }
    });
    check_all_reads(&GraphStore::open(&path).expect("reopen"));
}
