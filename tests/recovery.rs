#[allow(clippy::cognitive_complexity)]
mod oracle;

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use flygraph_core::{Change, EventId, GraphStore, StoreError, Uuid};
use oracle::{GraphState, VocabAction, WriteOp};
use proptest::prelude::*;
use rusqlite::Connection;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

const REQUIRED_OBJECTS: [(&str, &str); 35] = [
    ("table", "events"),
    ("table", "vocabulary"),
    ("table", "nodes"),
    ("table", "edges"),
    ("table", "claims"),
    ("index", "nodes_by_id"),
    ("index", "edges_by_id"),
    ("index", "edges_by_src"),
    ("index", "edges_by_dst"),
    ("index", "claims_by_node"),
    ("index", "claims_by_event"),
    ("index", "vocabulary_by_event"),
    ("view", "vocabulary_version"),
    ("view", "active_vocabulary"),
    ("view", "active_nodes"),
    ("view", "active_edges"),
    ("view", "event_clock"),
    ("view", "unretired_leases"),
    ("trigger", "events_no_update"),
    ("trigger", "events_no_delete"),
    ("trigger", "vocabulary_no_update"),
    ("trigger", "vocabulary_no_delete"),
    ("trigger", "nodes_no_update"),
    ("trigger", "nodes_no_delete"),
    ("trigger", "edges_no_update"),
    ("trigger", "edges_no_delete"),
    ("trigger", "claims_no_update"),
    ("trigger", "claims_no_delete"),
    ("trigger", "events_guard"),
    ("trigger", "vocabulary_guard"),
    ("trigger", "nodes_guard"),
    ("trigger", "edges_guard"),
    ("trigger", "claims_lease_guard"),
    ("trigger", "claims_successor_guard"),
    ("trigger", "claims_retire_guard"),
];

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!("flygraph-s2a-rec-{}-{n}", std::process::id()));
        fs::create_dir_all(&dir).expect("temp dir");
        TempDir(dir)
    }

    fn db(&self) -> PathBuf {
        self.0.join("graph.db")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = restore_tree(&self.0);
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn restore_tree(path: &Path) -> std::io::Result<()> {
    if !path.exists() {
        return Ok(());
    }
    let mut perm = fs::metadata(path)?.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        perm.set_mode(0o755);
    }
    fs::set_permissions(path, perm)?;
    if path.is_dir() {
        for entry in fs::read_dir(path)? {
            restore_tree(&entry?.path())?;
        }
    }
    Ok(())
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    PathBuf::from(format!("{}{suffix}", path.display()))
}

fn raw(path: &Path) -> Connection {
    Connection::open(path).expect("raw open")
}

fn checkpoint(path: &Path) {
    if let Ok(conn) = Connection::open(path) {
        let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
    }
}

fn populate(path: &Path, events: usize, uncheckpointed: bool) -> GraphStore {
    let mut store = GraphStore::open(path).expect("open");
    store.add_kind(1, "node").expect("node kind");
    store.add_kind(1, "link").expect("link kind");
    store.add_kind(1, "task").expect("task kind");
    let mut written = 4;
    let mut i = 0usize;
    while written < events {
        let node = format!("n{i}");
        store
            .record_node(2, &node, "node", Some("v"))
            .expect("node");
        written += 1;
        if written < events {
            store.record_node(2, &node, "task", None).expect("task");
            written += 1;
        }
        if written < events && i > 0 {
            let edge = format!("e{i}");
            let src = format!("n{}", i - 1);
            store
                .record_edge(3, &edge, &src, &node, "link")
                .expect("edge");
            written += 1;
        }
        if written < events && i.is_multiple_of(3) {
            store
                .acquire_claim(4, &node, "alice", 1000, Uuid::from_u128(i as u128 + 1))
                .expect("claim");
            written += 1;
        }
        i += 1;
    }
    if !uncheckpointed {
        drop(store);
        checkpoint(path);
        GraphStore::open(path).expect("reopen")
    } else {
        store
    }
}

fn snapshot_log(store: &GraphStore) -> Vec<(i64, i64, Vec<u8>)> {
    let log = store
        .events_after(EventId(0), u32::MAX)
        .expect("events_after");
    let mut grouped: BTreeMap<i64, (i64, Vec<u8>)> = BTreeMap::new();
    for recorded in log {
        let entry = grouped
            .entry(recorded.event_id.0)
            .or_insert_with(|| (recorded.recorded_at, Vec::new()));
        entry.1.extend(format!("{:?}", recorded.row).into_bytes());
    }
    grouped
        .into_iter()
        .map(|(id, (at, payload))| (id, at, payload))
        .collect()
}

fn group_changes(store: &GraphStore) -> Vec<(i64, i64, Vec<Change>)> {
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
        .map(|(id, (at, changes))| (id, at, changes))
        .collect()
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
        (None, None) => panic!("empty event"),
    }
}

fn replay(store: &GraphStore) -> GraphState {
    let mut graph = GraphState::init(0);
    for (event_id, recorded_at, changes) in group_changes(store) {
        if event_id == 1 {
            continue;
        }
        graph
            .apply(recorded_at, op_from_changes(&changes))
            .expect("replay");
    }
    graph
}

fn as_oracle_node(row: &flygraph_core::NodeRow) -> oracle::NodeRow {
    oracle::NodeRow {
        event_id: row.event_id.0,
        node_id: row.node_id.clone(),
        kind: row.kind.clone(),
        value: row.value.clone(),
    }
}

fn as_oracle_edge(row: &flygraph_core::EdgeRow) -> oracle::EdgeRow {
    oracle::EdgeRow {
        event_id: row.event_id.0,
        edge_id: row.edge_id.clone(),
        src_node_id: row.src_node_id.clone(),
        dst_node_id: row.dst_node_id.clone(),
        kind: row.kind.clone(),
    }
}

fn as_oracle_claim(row: &flygraph_core::ClaimRow) -> oracle::ClaimRow {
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

fn check_reads(store: &GraphStore, graph: &GraphState) {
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
    let now = graph.last_recorded_at();
    let claims: Vec<_> = store
        .active_claims(now)
        .expect("claims")
        .iter()
        .map(as_oracle_claim)
        .collect();
    assert_eq!(claims, graph.active_claims(now));
    let sample = nodes
        .first()
        .map(|row| row.node_id.clone())
        .unwrap_or_else(|| "n0".into());
    check_point_reads(store, graph, &sample, now);
}

fn check_id_reads(store: &GraphStore, graph: &GraphState, node: &str, now: i64) {
    let rows: Vec<_> = store
        .active_node(node)
        .expect("node")
        .iter()
        .map(as_oracle_node)
        .collect();
    assert_eq!(rows, graph.node_by_id(node));
    let edge = store.active_edge("e1").expect("edge");
    assert_eq!(edge.as_ref().map(as_oracle_edge), graph.edge_by_id("e1"));
    let lease = store.active_lease(node, now).expect("lease");
    assert_eq!(
        lease.as_ref().map(as_oracle_claim),
        graph.lease_on(node, now)
    );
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

fn check_filter_reads(store: &GraphStore, graph: &GraphState, now: i64) {
    let matched: Vec<_> = store
        .nodes_by_kinds(&["node"], &[], u32::MAX)
        .expect("kinds")
        .iter()
        .map(as_oracle_node)
        .collect();
    assert_eq!(
        matched,
        graph.nodes_by_kinds(&["node".into()], &[], usize::MAX)
    );
    let unclaimed: Vec<_> = store
        .unclaimed_nodes(&["node"], &[], now, u32::MAX)
        .expect("unclaimed")
        .iter()
        .map(as_oracle_node)
        .collect();
    assert_eq!(
        unclaimed,
        graph.unclaimed_nodes(&["node".into()], &[], now, usize::MAX)
    );
}

fn check_history_reads(store: &GraphStore, graph: &GraphState, node: &str) {
    let history: Vec<_> = store
        .node_history(node)
        .expect("history")
        .iter()
        .map(|row| (row.recorded_at, as_oracle_node(&row.row)))
        .collect();
    assert_eq!(history, graph.node_history(node));
    let claims: Vec<_> = store
        .claim_history(node)
        .expect("claims")
        .iter()
        .map(|row| (row.recorded_at, as_oracle_claim(&row.row)))
        .collect();
    assert_eq!(claims, graph.claim_history(node));
    let log: Vec<_> = store
        .events_after(EventId(0), u32::MAX)
        .expect("log")
        .iter()
        .map(|row| (row.recorded_at, as_oracle_change(&row.row)))
        .collect();
    assert_eq!(log, graph.events_after(0, usize::MAX));
}

fn check_point_reads(store: &GraphStore, graph: &GraphState, node: &str, now: i64) {
    check_id_reads(store, graph, node, now);
    check_filter_reads(store, graph, now);
    check_history_reads(store, graph, node);
}

fn is_prefix(original: &[(i64, i64, Vec<u8>)], recovered: &[(i64, i64, Vec<u8>)]) -> bool {
    recovered.len() <= original.len() && original.starts_with(recovered)
}

fn user_events(log: &[(i64, i64, Vec<u8>)]) -> usize {
    log.iter().filter(|(event_id, _, _)| *event_id > 1).count()
}

fn open_caught(path: &Path) -> Result<GraphStore, StoreError> {
    match catch_unwind(AssertUnwindSafe(|| GraphStore::open(path))) {
        Ok(result) => result,
        Err(_) => panic!("GraphStore::open panicked"),
    }
}

fn assert_prefix_reads(store: &GraphStore, original: &[(i64, i64, Vec<u8>)]) {
    let recovered = snapshot_log(store);
    assert!(
        is_prefix(original, &recovered),
        "recovered history is not a prefix"
    );
    assert!(
        user_events(original) == 0 || user_events(&recovered) > 0,
        "recovered store lost every user event"
    );
    let graph = replay(store);
    check_reads(store, &graph);
}

fn assert_recovered(path: &Path, original: &[(i64, i64, Vec<u8>)]) {
    match open_caught(path) {
        Err(StoreError::Storage(_))
        | Err(StoreError::InvariantViolation(_))
        | Err(StoreError::ClaimConflict(_))
        | Err(StoreError::NotFound(_)) => {}
        Err(other) => panic!("unexpected error {other:?}"),
        Ok(store) => assert_prefix_reads(&store, original),
    }
}

fn assert_dropped_wal(
    path: &Path,
    checkpointed: &[(i64, i64, Vec<u8>)],
    original: &[(i64, i64, Vec<u8>)],
) {
    let store = GraphStore::open(path).expect("dropped wal recovers checkpoint");
    let recovered = snapshot_log(&store);
    assert_eq!(recovered, checkpointed);
    assert!(is_prefix(original, &recovered));
    assert!(user_events(&recovered) > 0);
    check_reads(&store, &replay(&store));
}

fn assert_wal_corrupt(
    path: &Path,
    checkpointed: &[(i64, i64, Vec<u8>)],
    original: &[(i64, i64, Vec<u8>)],
) {
    match open_caught(path) {
        Err(StoreError::Storage(_)) => {}
        Err(other) => panic!("unexpected wal fault error {other:?}"),
        Ok(store) => {
            let recovered = snapshot_log(&store);
            assert!(is_prefix(original, &recovered));
            assert!(
                is_prefix(&recovered, checkpointed),
                "checkpointed user history was lost"
            );
            assert_prefix_reads(&store, original);
        }
    }
}

fn copy_live(src: &Path, dst: &Path) {
    fs::copy(src, dst).expect("copy db");
    let wal = sidecar(src, "-wal");
    if wal.exists() {
        fs::copy(&wal, sidecar(dst, "-wal")).expect("copy wal");
    }
}

fn assert_live_wal(path: &Path) {
    let wal = sidecar(path, "-wal");
    assert!(wal.exists(), "expected live -wal at {}", wal.display());
    assert!(
        fs::metadata(&wal).expect("wal metadata").len() > 0,
        "expected non-empty -wal"
    );
}

type EventLog = Vec<(i64, i64, Vec<u8>)>;

fn prepare_live_wal(path: &Path, events: usize) -> (GraphStore, EventLog, EventLog) {
    let seeded = populate(path, events.max(10), false);
    drop(seeded);
    checkpoint(path);
    let checkpointed = snapshot_log(&GraphStore::open(path).expect("checkpointed open"));
    assert!(user_events(&checkpointed) > 0);
    let mut store = GraphStore::open(path).expect("reopen for wal writes");
    for i in 0..6 {
        store
            .record_node(9, &format!("wal{i}"), "node", Some("w"))
            .expect("wal node");
    }
    assert_live_wal(path);
    let original = snapshot_log(&store);
    (store, checkpointed, original)
}

fn is_wal_fault(fault: &Fault) -> bool {
    matches!(
        fault,
        Fault::WalTruncate { .. } | Fault::WalFlip { .. } | Fault::DropShm | Fault::DropWal
    )
}

#[derive(Clone, Debug)]
enum Fault {
    Truncate { offset: u16 },
    Flip { offset: u16, byte: u8 },
    ZeroHeader,
    WalTruncate { keep: u16 },
    WalFlip { offset: u16 },
    DropShm,
    DropWal,
    Garbage,
    UserVersion { version: i64 },
    ApplicationId,
    DropObject { index: u8 },
}

fn apply_fault(path: &Path, live: &Path, fault: &Fault) {
    match fault {
        Fault::Truncate { offset } => truncate_db(path, *offset),
        Fault::Flip { offset, byte } => flip_db(path, *offset, *byte),
        Fault::ZeroHeader => zero_header(path),
        Fault::WalTruncate { keep } => truncate_wal(live, path, *keep),
        Fault::WalFlip { offset } => flip_wal(live, path, *offset),
        Fault::DropShm => drop_sidecar(live, path, "-shm", false),
        Fault::DropWal => drop_sidecar(live, path, "-wal", true),
        Fault::Garbage => {
            fs::write(path, [0x5Au8; 2048]).expect("garbage");
            let _ = fs::remove_file(sidecar(path, "-wal"));
            let _ = fs::remove_file(sidecar(path, "-shm"));
        }
        Fault::UserVersion { version } => restamp(path, *version, None),
        Fault::ApplicationId => restamp(path, 7, Some(0)),
        Fault::DropObject { index } => drop_object(path, *index),
    }
}

fn truncate_db(path: &Path, offset: u16) {
    let bytes = fs::read(path).unwrap_or_default();
    if bytes.is_empty() {
        return;
    }
    let cut = 1 + (offset as usize % bytes.len().max(1));
    let cut = cut.min(bytes.len().saturating_sub(1)).max(1);
    fs::write(path, &bytes[..cut.min(bytes.len())]).expect("truncate");
    let _ = fs::remove_file(sidecar(path, "-wal"));
    let _ = fs::remove_file(sidecar(path, "-shm"));
}

fn flip_db(path: &Path, offset: u16, byte: u8) {
    let mut bytes = fs::read(path).expect("read db");
    if bytes.is_empty() {
        return;
    }
    let index = offset as usize % bytes.len();
    bytes[index] ^= byte | 1;
    fs::write(path, bytes).expect("flip");
    let _ = fs::remove_file(sidecar(path, "-wal"));
    let _ = fs::remove_file(sidecar(path, "-shm"));
}

fn zero_header(path: &Path) {
    let mut bytes = fs::read(path).expect("read db");
    let n = bytes.len().min(100);
    for slot in bytes.iter_mut().take(n) {
        *slot = 0;
    }
    fs::write(path, bytes).expect("zero");
    let _ = fs::remove_file(sidecar(path, "-wal"));
    let _ = fs::remove_file(sidecar(path, "-shm"));
}

fn truncate_wal(live: &Path, path: &Path, keep: u16) {
    copy_live(live, path);
    assert_live_wal(path);
    let wal = sidecar(path, "-wal");
    let bytes = fs::read(&wal).expect("wal");
    let cut = (keep as usize % bytes.len()).max(1);
    fs::write(&wal, &bytes[..cut]).expect("truncate wal");
    let _ = fs::remove_file(sidecar(path, "-shm"));
}

fn flip_wal(live: &Path, path: &Path, offset: u16) {
    copy_live(live, path);
    assert_live_wal(path);
    let wal = sidecar(path, "-wal");
    let mut bytes = fs::read(&wal).expect("wal");
    let index = offset as usize % bytes.len();
    bytes[index] ^= 0xA5;
    fs::write(&wal, bytes).expect("flip wal");
    let _ = fs::remove_file(sidecar(path, "-shm"));
}

fn drop_sidecar(live: &Path, path: &Path, suffix: &str, keep_wal: bool) {
    copy_live(live, path);
    assert_live_wal(path);
    if suffix == "-wal" {
        let _ = fs::remove_file(sidecar(path, "-wal"));
        let _ = fs::remove_file(sidecar(path, "-shm"));
        return;
    }
    if suffix == "-shm" || !keep_wal {
        let _ = fs::remove_file(sidecar(path, suffix));
    }
}

fn restamp(path: &Path, version: i64, application_id: Option<i64>) {
    checkpoint(path);
    let conn = raw(path);
    if let Some(application_id) = application_id {
        conn.pragma_update(None, "application_id", application_id)
            .expect("application_id");
    }
    conn.pragma_update(None, "user_version", version)
        .expect("user_version");
    drop(conn);
    checkpoint(path);
}

fn drop_object(path: &Path, index: u8) {
    checkpoint(path);
    let (kind, name) = REQUIRED_OBJECTS[index as usize % REQUIRED_OBJECTS.len()];
    let conn = raw(path);
    conn.pragma_update(None, "foreign_keys", "OFF").expect("fk");
    let sql = format!("DROP {kind} {name}");
    conn.execute_batch(&sql).expect("drop object");
    drop(conn);
    checkpoint(path);
}

fn refuse_intact(path: &Path) {
    let before = fs::read(path).expect("bytes");
    let error = open_caught(path).expect_err("must refuse");
    assert!(
        matches!(
            error,
            StoreError::Storage(_)
                | StoreError::InvariantViolation(_)
                | StoreError::ClaimConflict(_)
                | StoreError::NotFound(_)
        ),
        "{error:?}"
    );
    assert_eq!(fs::read(path).expect("bytes"), before);
    assert!(!sidecar(path, "-wal").exists());
    assert!(!sidecar(path, "-shm").exists());
}

fn fault_strategy() -> impl Strategy<Value = Fault> {
    prop_oneof![
        (1u16..4000).prop_map(|offset| Fault::Truncate { offset }),
        (0u16..4000, 1u8..255).prop_map(|(offset, byte)| Fault::Flip { offset, byte }),
        Just(Fault::ZeroHeader),
        (1u16..2000).prop_map(|keep| Fault::WalTruncate { keep }),
        (0u16..2000).prop_map(|offset| Fault::WalFlip { offset }),
        Just(Fault::DropShm),
        Just(Fault::DropWal),
        Just(Fault::Garbage),
        prop::sample::select(&[5i64, 6, 99][..]).prop_map(|version| Fault::UserVersion { version }),
        Just(Fault::ApplicationId),
        (0u8..35).prop_map(|index| Fault::DropObject { index }),
    ]
}

fn is_refuse_fault(fault: &Fault) -> bool {
    matches!(
        fault,
        Fault::Garbage
            | Fault::UserVersion { .. }
            | Fault::ApplicationId
            | Fault::DropObject { .. }
    )
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 20,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn crash_corruption_and_truncation_recover_or_refuse(
        events in 10usize..36,
        uncheckpointed in any::<bool>(),
        fault in fault_strategy(),
    ) {
        let dir = TempDir::new();
        let live = dir.db();
        let target = dir.0.join("fault.db");
        if is_wal_fault(&fault) {
            let (store, checkpointed, original) = prepare_live_wal(&live, events);
            apply_fault(&target, &live, &fault);
            match fault {
                Fault::DropWal => assert_dropped_wal(&target, &checkpointed, &original),
                Fault::WalTruncate { .. } | Fault::WalFlip { .. } => {
                    assert_wal_corrupt(&target, &checkpointed, &original);
                }
                _ => assert_recovered(&target, &original),
            }
            drop(store);
            return Ok(());
        }
        let mut store = Some(populate(&live, events, true));
        let original = snapshot_log(store.as_ref().expect("store"));
        if !uncheckpointed {
            drop(store.take());
            checkpoint(&live);
        }
        if uncheckpointed {
            copy_live(&live, &target);
        } else {
            fs::copy(&live, &target).expect("copy");
        }
        apply_fault(&target, &live, &fault);
        if is_refuse_fault(&fault) {
            if matches!(fault, Fault::DropObject { .. } | Fault::UserVersion { .. } | Fault::ApplicationId)
            {
                let _ = fs::remove_file(sidecar(&target, "-wal"));
                let _ = fs::remove_file(sidecar(&target, "-shm"));
            }
            refuse_intact(&target);
        } else {
            assert_recovered(&target, &original);
        }
        drop(store);
    }
}

fn refuse_short_truncation(src: &Path, dir: &Path, len: usize) {
    let path = dir.join(format!("short-{len}.db"));
    let bytes = fs::read(src).expect("source");
    fs::write(&path, &bytes[..len]).expect("truncate");
    let before = fs::read(&path).expect("bytes");
    let error = GraphStore::open(&path).expect_err("short file must fail");
    assert!(matches!(error, StoreError::Storage(_)), "{error:?}");
    assert_eq!(fs::read(&path).expect("bytes"), before);
    assert!(!sidecar(&path, "-wal").exists());
    assert!(!sidecar(&path, "-shm").exists());
}

#[test]
fn truncated_header_bytes_are_refused_without_mutation() {
    let dir = TempDir::new();
    let path = dir.db();
    let store = populate(&path, 16, false);
    drop(store);
    checkpoint(&path);
    let _ = fs::remove_file(sidecar(&path, "-wal"));
    let _ = fs::remove_file(sidecar(&path, "-shm"));
    for len in [1usize, 2, 16, 50, 99] {
        refuse_short_truncation(&path, &dir.0, len);
    }
}

#[test]
fn refused_files_keep_bytes_and_create_no_sidecars() {
    let dir = TempDir::new();
    let path = dir.db();
    let store = populate(&path, 12, false);
    drop(store);
    for version in [5, 6, 99] {
        let stamped = dir.0.join(format!("v{version}.db"));
        fs::copy(&path, &stamped).expect("copy");
        restamp(&stamped, version, None);
        refuse_intact(&stamped);
    }
    let foreign = dir.0.join("foreign.db");
    fs::write(&foreign, b"not a flygraph store").expect("foreign");
    refuse_intact(&foreign);
    let missing = dir.0.join("missing-table.db");
    fs::copy(&path, &missing).expect("copy");
    drop_object(&missing, 4);
    refuse_intact(&missing);
}

#[test]
fn uncheckpointed_wal_recovers_every_committed_event() {
    let dir = TempDir::new();
    let live = dir.db();
    let store = populate(&live, 24, true);
    let original = snapshot_log(&store);
    let copy = dir.0.join("copy.db");
    copy_live(&live, &copy);
    let recovered = GraphStore::open(&copy).expect("recover wal");
    assert_eq!(snapshot_log(&recovered), original);
    check_reads(&recovered, &replay(&recovered));
    drop(store);
    let reopened = GraphStore::open(&live).expect("reopen");
    assert_eq!(snapshot_log(&reopened), original);
}

#[test]
fn transfer_claim_failure_rolls_back_without_event_gap() {
    let dir = TempDir::new();
    let path = dir.db();
    let mut store = GraphStore::open(&path).expect("open");
    store.add_kind(1, "node").expect("kind");
    store.record_node(1, "a", "node", None).expect("node");
    let claim = Uuid::from_u128(3);
    store
        .acquire_claim(1, "a", "alice", 100, claim)
        .expect("claim");
    let before_events = store
        .events_after(EventId(0), u32::MAX)
        .expect("events")
        .len();
    let before_claims = store.claim_history("a").expect("claims").len();
    let clock = store.last_recorded_at().expect("clock");
    let error = store
        .transfer_claim(2, claim, "bob", 2, Uuid::from_u128(4))
        .expect_err("transfer must fail");
    assert!(matches!(error, StoreError::InvariantViolation(_)));
    assert_eq!(
        store
            .events_after(EventId(0), u32::MAX)
            .expect("events")
            .len(),
        before_events
    );
    assert_eq!(
        store.claim_history("a").expect("claims").len(),
        before_claims
    );
    assert_eq!(store.last_recorded_at().expect("clock"), clock);
    let next = store.record_node(3, "b", "node", None).expect("next");
    let ids: Vec<_> = group_changes(&store)
        .into_iter()
        .map(|(id, _, _)| id)
        .collect();
    assert_eq!(*ids.last().expect("last"), next.0);
    for pair in ids.windows(2) {
        assert_eq!(pair[1], pair[0] + 1);
    }
}

#[cfg(unix)]
fn euid() -> u32 {
    let text = fs::read_to_string("/proc/self/status").unwrap_or_default();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Uid:")
            && let Some(value) = rest.split_whitespace().nth(1)
        {
            return value.parse().unwrap_or(1);
        }
    }
    1
}

#[cfg(unix)]
fn chmod(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let mut perm = fs::metadata(path).expect("meta").permissions();
    perm.set_mode(mode);
    fs::set_permissions(path, perm).expect("chmod");
}

#[cfg(unix)]
fn assert_readonly_open(path: &Path, before: Option<&[u8]>) {
    match GraphStore::open(path) {
        Err(error) => {
            assert!(matches!(error, StoreError::Storage(_)), "{error:?}");
            if let Some(before) = before {
                assert_eq!(fs::read(path).expect("bytes"), before);
                assert!(!sidecar(path, "-wal").exists());
                assert!(!sidecar(path, "-shm").exists());
            }
        }
        Ok(mut store) => {
            let error = store
                .record_node(9, "z", "node", None)
                .expect_err("write must fail");
            assert!(matches!(error, StoreError::Storage(_)), "{error:?}");
        }
    }
}

#[cfg(unix)]
#[test]
fn read_only_file_and_directory_fail_cleanly() {
    if euid() == 0 {
        return;
    }
    let dir = TempDir::new();
    let path = dir.db();
    let store = populate(&path, 12, false);
    drop(store);
    checkpoint(&path);
    let _ = fs::remove_file(sidecar(&path, "-wal"));
    let _ = fs::remove_file(sidecar(&path, "-shm"));
    let before = fs::read(&path).expect("bytes");
    chmod(&path, 0o444);
    assert_readonly_open(&path, Some(&before));
    chmod(&path, 0o644);
    let nested = dir.0.join("locked");
    fs::create_dir_all(&nested).expect("nested");
    let nested_db = nested.join("graph.db");
    fs::copy(&path, &nested_db).expect("copy");
    chmod(&nested, 0o555);
    assert_readonly_open(&nested_db, None);
    chmod(&nested, 0o755);
}
