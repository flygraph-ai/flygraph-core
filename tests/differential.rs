#[allow(clippy::cognitive_complexity)]
mod oracle;

use std::any::Any;
use std::fmt::Debug;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use flygraph_core::{
    Change, ClaimRow, EdgeRow, EventId, GraphStore, NodeRow, Recorded, StoreError, Uuid, VocabState,
};
use oracle::{GraphState, VocabAction, WriteOp, distinct_ids};
use proptest::prelude::*;
use proptest::sample::select;
use proptest::strategy::ValueTree;
use proptest::test_runner::{
    Config, FailurePersistence, PersistedSeed, RngAlgorithm, TestRng, TestRunner,
};
use proptest_state_machine::{ReferenceStateMachine, StateMachineTest, prop_state_machine};
use rusqlite::{Connection, OpenFlags};

const LEAN_SEQUENCES: usize = 512;
const LEAN_STORE_SEQUENCES: usize = 64;
const SEED_DIR: &str = "tests/proptest-regressions";
const SEED_FILE: &str = "tests/proptest-regressions/differential.txt";
const LEAN_CASE_FILE: &str = "tests/proptest-regressions/lean.txt";
const LEAN_STORE_CASE_FILE: &str = "tests/proptest-regressions/lean-store.txt";

const NODES: [&str; 5] = ["n1", "n2", "n3", "n4", "n5"];
const EDGES: [&str; 3] = ["e1", "e2", "e3"];
const HOLDERS: [&str; 3] = ["alice", "bob", "carol"];
const USER_KINDS: [&str; 16] = [
    "node",
    "node",
    "node",
    "link",
    "link",
    "task",
    "note",
    "tag",
    "lease",
    "retired",
    "flygraph",
    "Flygraph:x",
    "xflygraph:y",
    "Flygraph:retired",
    "FLYGRAPH:RETIRED",
    "FLYGRAPH:LEASE",
];
const TOMBSTONE: &str = "flygraph:retired";
const LEASE: &str = "flygraph:lease";
const RESERVED_KINDS: [&str; 4] = [TOMBSTONE, LEASE, "flygraph:x", "flygraph:"];
const QUERIED_NODES: [&str; 6] = ["n1", "n2", "n3", "n4", "n5", "ghost"];
const QUERIED_EDGES: [&str; 4] = ["e1", "e2", "e3", "ghost"];
const QUERIED_KINDS: [&str; 18] = [
    "node",
    "link",
    "task",
    "note",
    "tag",
    "lease",
    "retired",
    "flygraph",
    "Flygraph:x",
    "xflygraph:y",
    "Flygraph:retired",
    "FLYGRAPH:RETIRED",
    "FLYGRAPH:LEASE",
    TOMBSTONE,
    LEASE,
    "flygraph:x",
    "flygraph:",
    "ghost",
];
const LIMITS: [u32; 6] = [0, 1, 1, 2, 3, u32::MAX];

#[derive(Clone, Debug)]
struct SeedFile;

fn saved_lines(path: &str) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect()
}

fn save_line(path: &str, line: &str) {
    if saved_lines(path).iter().any(|saved| saved == line) {
        return;
    }
    std::fs::create_dir_all(SEED_DIR).expect("create seed dir");
    let mut file = OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
        .expect("open seed file");
    writeln!(file, "{line}").expect("save seed");
}

impl FailurePersistence for SeedFile {
    fn load_persisted_failures2(&self, _: Option<&'static str>) -> Vec<PersistedSeed> {
        saved_lines(SEED_FILE)
            .iter()
            .map(|line| line.parse().expect("every seed file line is a seed"))
            .collect()
    }

    fn save_persisted_failure2(
        &mut self,
        _: Option<&'static str>,
        seed: PersistedSeed,
        _: &dyn Debug,
    ) {
        save_line(SEED_FILE, &seed.to_string());
    }

    fn box_clone(&self) -> Box<dyn FailurePersistence> {
        Box::new(SeedFile)
    }

    fn eq(&self, other: &dyn FailurePersistence) -> bool {
        other.as_any().is::<SeedFile>()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[derive(Clone, Debug)]
struct Query {
    node: String,
    edge: String,
    all_of: Vec<String>,
    none_of: Vec<String>,
    limit: u32,
    after: i64,
}

impl Query {
    fn first() -> Self {
        Query {
            node: "n1".to_string(),
            edge: "e1".to_string(),
            all_of: Vec::new(),
            none_of: Vec::new(),
            limit: u32::MAX,
            after: 0,
        }
    }
}

#[derive(Clone, Debug)]
struct Step {
    reopen: bool,
    dt: i64,
    op: WriteOp,
    probe: i64,
    query: Query,
}

#[derive(Clone, Debug)]
struct Applied {
    reopen: bool,
    now: i64,
    op: WriteOp,
    probe: i64,
    query: Query,
    held: Option<oracle::ClaimRow>,
    expected: Result<i64, oracle::StoreError>,
}

#[derive(Clone, Debug)]
struct Model {
    graph: GraphState,
    last: Option<Applied>,
}

fn resolve(step: &Step, now: i64) -> WriteOp {
    let mut op = step.op.clone();
    if let WriteOp::AcquireClaim { expires_at: t, .. }
    | WriteOp::TransferClaim {
        new_expires_at: t, ..
    } = &mut op
    {
        *t += now;
    }
    op
}

fn held_in_graph(graph: &GraphState, now: i64, op: &WriteOp) -> Option<oracle::ClaimRow> {
    match op {
        WriteOp::AcquireClaim { node_id, .. } => graph.lease_on(node_id, now),
        WriteOp::TransferClaim { old_claim_id, .. } => {
            let mut claims = graph.active_claims(now).into_iter();
            claims.find(|c| &c.claim_id == old_claim_id)
        }
        _ => None,
    }
}

fn text(pool: &'static [&'static str]) -> impl Strategy<Value = String> {
    select(pool).prop_map(String::from)
}

fn claim_id(graph: &GraphState) -> impl Strategy<Value = String> + use<> {
    (1..graph.claims.len() as u128 + 3).prop_map(|n| Uuid::from_u128(n).to_string())
}

fn held_claim_id(graph: &GraphState) -> BoxedStrategy<String> {
    if graph.claims.is_empty() {
        return claim_id(graph).boxed();
    }
    let held: Vec<String> = graph.claims.iter().map(|c| c.claim_id.clone()).collect();
    prop_oneof![4 => select(held), 1 => claim_id(graph)].boxed()
}

fn user_kinds(keep: impl Fn(&str) -> bool) -> Vec<String> {
    let kept = USER_KINDS.iter().filter(|kind| keep(kind));
    kept.map(|kind| kind.to_string()).collect()
}

fn active_user_kinds(graph: &GraphState) -> Vec<String> {
    user_kinds(|kind| graph.kind_active(kind))
}

fn vocabulary_kind(preferred: Vec<String>) -> impl Strategy<Value = String> {
    prop_oneof![4 => known_or(2, preferred, &USER_KINDS), 1 => text(&RESERVED_KINDS)]
}

fn row_kind(graph: &GraphState) -> impl Strategy<Value = String> + use<> {
    prop_oneof![
        20 => known_or(5, active_user_kinds(graph), &USER_KINDS),
        2 => Just(TOMBSTONE.to_string()),
        1 => text(&RESERVED_KINDS),
    ]
}

fn any_edge(graph: &GraphState) -> impl Strategy<Value = WriteOp> + use<> {
    (text(&EDGES), text(&NODES), text(&NODES), row_kind(graph)).prop_map(
        |(edge_id, src, dst, kind)| WriteOp::RecordEdge {
            edge_id,
            src,
            dst,
            kind,
        },
    )
}

fn live_edge(graph: &GraphState) -> BoxedStrategy<WriteOp> {
    let rows = graph.active_nodes();
    let live = distinct_ids(&rows.into_iter().map(|row| row.node_id).collect::<Vec<_>>());
    if live.is_empty() {
        return any_edge(graph).boxed();
    }
    (
        text(&EDGES),
        select(live.clone()),
        select(live),
        row_kind(graph),
    )
        .prop_map(|(edge_id, src, dst, kind)| WriteOp::RecordEdge {
            edge_id,
            src,
            dst,
            kind,
        })
        .boxed()
}

fn edge_retirement(graph: &GraphState) -> BoxedStrategy<WriteOp> {
    if graph.edges.is_empty() {
        return any_edge(graph).boxed();
    }
    select(graph.edges.clone())
        .prop_map(|row| WriteOp::RecordEdge {
            edge_id: row.edge_id,
            src: row.src_node_id,
            dst: row.dst_node_id,
            kind: TOMBSTONE.to_string(),
        })
        .boxed()
}

fn vocabulary_ops(graph: &GraphState) -> impl Strategy<Value = WriteOp> + use<> {
    let unused = user_kinds(|kind| !graph.kind_exists(kind));
    let retired = user_kinds(|kind| graph.kind_retired(kind));
    let used = user_kinds(|kind| graph.kind_exists(kind));
    prop_oneof![
        5 => vocabulary_kind(unused).prop_map(|kind| WriteOp::AddKind { kind }),
        1 => vocabulary_kind(retired).prop_map(|kind| WriteOp::AddKind { kind }),
        2 => vocabulary_kind(used).prop_map(|kind| WriteOp::RetireKind { kind }),
    ]
}

fn graph_ops(graph: &GraphState) -> impl Strategy<Value = WriteOp> + use<> {
    let value = proptest::option::of(text(&["x", "y"]));
    let node = (text(&NODES), row_kind(graph), value).prop_map(|(node_id, kind, value)| {
        WriteOp::RecordNode {
            node_id,
            kind,
            value,
        }
    });
    let edge = prop_oneof![
        2 => any_edge(graph),
        3 => live_edge(graph),
        1 => edge_retirement(graph)
    ];
    let edges = if graph.nodes.is_empty() { 1 } else { 6 };
    prop_oneof![6 => node, edges => edge]
}

fn claim_ops(graph: &GraphState) -> impl Strategy<Value = WriteOp> + use<> {
    let ttl = -1i64..=12;
    let claimed = graph.claims.iter().map(|c| c.node_id.clone()).collect();
    let node = prop_oneof![text(&NODES), known_or(2, claimed, &NODES)];
    let acquire = (node, text(&HOLDERS), ttl.clone(), claim_id(graph)).prop_map(
        |(node_id, holder, expires_at, claim_id)| WriteOp::AcquireClaim {
            node_id,
            holder,
            expires_at,
            claim_id,
        },
    );
    let retire = held_claim_id(graph).prop_map(|claim_id| WriteOp::RetireClaim { claim_id });
    let transfer = (held_claim_id(graph), text(&HOLDERS), ttl, claim_id(graph)).prop_map(
        |(old_claim_id, new_holder, new_expires_at, new_claim_id)| WriteOp::TransferClaim {
            old_claim_id,
            new_holder,
            new_expires_at,
            new_claim_id,
        },
    );
    prop_oneof![4 => acquire, 1 => retire, 2 => transfer]
}

fn known_or(
    weight: u32,
    known: Vec<String>,
    pool: &'static [&'static str],
) -> BoxedStrategy<String> {
    if known.is_empty() {
        return text(pool).boxed();
    }
    prop_oneof![weight => select(known), 1 => text(pool)].boxed()
}

fn queries(graph: &GraphState) -> impl Strategy<Value = Query> + use<> {
    let claimed = graph.claims.iter().map(|c| c.node_id.clone()).collect();
    let linked = graph.edges.iter().map(|e| e.edge_id.clone()).collect();
    let endpoints = graph
        .edges
        .iter()
        .flat_map(|e| [e.src_node_id.clone(), e.dst_node_id.clone()])
        .collect();
    let node = prop_oneof![
        known_or(2, claimed, &QUERIED_NODES),
        known_or(2, endpoints, &QUERIED_NODES)
    ];
    let carried: Vec<String> = graph.active_nodes().into_iter().map(|n| n.kind).collect();
    let kinds = |weight| {
        proptest::collection::vec(known_or(weight, carried.clone(), &QUERIED_KINDS), 0..=2)
    };
    let after = prop_oneof![1 => Just(0i64), 4 => 0..=graph.last_event_id() + 1];
    (
        node,
        known_or(2, linked, &QUERIED_EDGES),
        kinds(2),
        kinds(1),
        select(&LIMITS[..]),
        after,
    )
        .prop_map(|(node, edge, all_of, none_of, limit, after)| Query {
            node,
            edge,
            all_of,
            none_of,
            limit,
            after,
        })
}

impl ReferenceStateMachine for Model {
    type State = Model;
    type Transition = Step;

    fn init_state() -> BoxedStrategy<Model> {
        Just(Model {
            graph: GraphState::init(0),
            last: None,
        })
        .boxed()
    }

    fn transitions(model: &Model) -> BoxedStrategy<Step> {
        let graph = &model.graph;
        let warm = !active_user_kinds(graph).is_empty();
        let vocabulary = if warm { 2 } else { 60 };
        let claims = if graph.nodes.is_empty() { 1 } else { 9 };
        let op = prop_oneof![
            vocabulary => vocabulary_ops(graph),
            12 => graph_ops(graph),
            claims => claim_ops(graph)
        ];
        let reopen = proptest::bool::weighted(0.15);
        (reopen, -3i64..=5, op, -6i64..=14, queries(graph))
            .prop_map(|(reopen, dt, op, probe, query)| Step {
                reopen,
                dt,
                op,
                probe,
                query,
            })
            .boxed()
    }

    fn apply(mut model: Model, step: &Step) -> Model {
        let now = model.graph.last_recorded_at() + step.dt;
        let op = resolve(step, now);
        if step.reopen {
            let graph = std::mem::take(&mut model.graph);
            model.graph = GraphState::open_or_init(Some(graph), now);
        }
        let held = held_in_graph(&model.graph, now, &op);
        let expected = model.graph.apply(now, op.clone());
        model.last = Some(Applied {
            reopen: step.reopen,
            now,
            op,
            probe: step.probe,
            query: step.query.clone(),
            held,
            expected,
        });
        model
    }
}

fn uuid(claim_id: &str) -> Uuid {
    Uuid::parse_str(claim_id).expect("generated claim ids are UUIDs")
}

fn run_write(store: &mut GraphStore, now: i64, op: &WriteOp) -> Result<EventId, StoreError> {
    match op {
        WriteOp::AddKind { kind } => store.add_kind(now, kind),
        WriteOp::RetireKind { kind } => store.retire_kind(now, kind),
        WriteOp::RecordNode {
            node_id,
            kind,
            value,
        } => store.record_node(now, node_id, kind, value.as_deref()),
        WriteOp::RecordEdge {
            edge_id,
            src,
            dst,
            kind,
        } => store.record_edge(now, edge_id, src, dst, kind),
        WriteOp::AcquireClaim {
            node_id,
            holder,
            expires_at,
            claim_id,
        } => store.acquire_claim(now, node_id, holder, *expires_at, uuid(claim_id)),
        WriteOp::RetireClaim { claim_id } => store.retire_claim(now, uuid(claim_id)),
        WriteOp::TransferClaim {
            old_claim_id,
            new_holder,
            new_expires_at,
            new_claim_id,
        } => store.transfer_claim(
            now,
            uuid(old_claim_id),
            new_holder,
            *new_expires_at,
            uuid(new_claim_id),
        ),
    }
}

fn run(store: &mut GraphStore, applied: &Applied) -> Result<EventId, StoreError> {
    run_write(store, applied.now, &applied.op)
}

fn as_oracle_error(error: StoreError) -> oracle::StoreError {
    match error {
        StoreError::InvariantViolation(m) => oracle::StoreError::InvariantViolation(m),
        StoreError::ClaimConflict(m) => oracle::StoreError::ClaimConflict(m),
        StoreError::NotFound(m) => oracle::StoreError::NotFound(m),
        StoreError::Storage(m) => oracle::StoreError::Storage(m),
        _ => oracle::StoreError::Storage(error.to_string()),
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
        _ => unreachable!(),
    }
}

fn timed<T, R>(
    rows: &[Recorded<T>],
    convert: impl Fn(&T) -> R,
    event_id: impl Fn(&R) -> i64,
) -> Vec<(i64, R)> {
    rows.iter()
        .map(|recorded| {
            let row = convert(&recorded.row);
            assert_eq!(recorded.event_id.0, event_id(&row));
            (recorded.recorded_at, row)
        })
        .collect()
}

fn distinct<T: Ord>(mut items: Vec<T>) -> bool {
    let len = items.len();
    items.sort();
    items.dedup();
    items.len() == len
}

fn clock_and_version(store: &GraphStore) -> (i64, i64) {
    let clock = store.last_recorded_at().expect("event_clock");
    (clock, store.vocabulary().expect("vocabulary").version)
}

fn check_step(before: (i64, i64), after: (i64, i64), applied: &Applied) {
    if applied.expected.is_err() {
        assert_eq!(after, before, "failed write left a trace: {applied:?}");
        return;
    }
    let bump = matches!(
        applied.op,
        WriteOp::AddKind { .. } | WriteOp::RetireKind { .. }
    );
    assert_eq!(after.0, before.0.max(applied.now), "clock: {applied:?}");
    assert_eq!(after.1, before.1 + i64::from(bump), "version: {applied:?}");
}

fn check_reads(store: &GraphStore, graph: &GraphState) -> (Vec<NodeRow>, Vec<EdgeRow>) {
    let clock = store.last_recorded_at().expect("event_clock");
    assert_eq!(clock, graph.last_recorded_at());
    let vocabulary = store.vocabulary().expect("vocabulary");
    assert_eq!(vocabulary.version as u64, graph.vocab_version());
    assert_eq!(vocabulary.kinds, graph.active_vocabulary());
    let nodes = store.active_nodes().expect("active_nodes");
    let edges = store.active_edges().expect("active_edges");
    let node_rows: Vec<_> = nodes.iter().map(as_oracle_node).collect();
    let edge_rows: Vec<_> = edges.iter().map(as_oracle_edge).collect();
    assert_eq!(node_rows, graph.active_nodes());
    assert_eq!(edge_rows, graph.active_edges());
    (nodes, edges)
}

fn check_claims_at(store: &GraphStore, graph: &GraphState, now: i64) {
    let claims = store.active_claims(now).expect("active_claims");
    let claim_rows: Vec<_> = claims.iter().map(as_oracle_claim).collect();
    assert_eq!(claim_rows, graph.active_claims(now), "now {now}");
    let live = now.max(graph.last_recorded_at());
    assert!(
        claims
            .iter()
            .all(|c| c.kind == LEASE && c.expires_at > live),
        "lease not live at {live}, now {now}"
    );
    assert!(distinct(claims.iter().map(|c| c.claim_id).collect()));
    assert!(
        distinct(claims.iter().map(|c| &c.node_id).collect()),
        "two leases on a node now {now}"
    );
}

fn check_graph(nodes: &[NodeRow], edges: &[EdgeRow]) {
    assert!(nodes.iter().all(|n| n.kind != TOMBSTONE));
    assert!(distinct(
        nodes.iter().map(|n| (&n.node_id, &n.kind)).collect()
    ));
    assert!(distinct(edges.iter().map(|e| &e.edge_id).collect()));
    let live = |id: &String| nodes.iter().any(|n| &n.node_id == id);
    for edge in edges {
        assert_ne!(edge.kind, TOMBSTONE);
        assert!(
            live(&edge.src_node_id) && live(&edge.dst_node_id),
            "dangling {edge:?}"
        );
    }
}

fn check_by_id(store: &GraphStore, graph: &GraphState, query: &Query) {
    let node = query.node.as_str();
    let rows = store.active_node(node).expect("active_node");
    let rows: Vec<_> = rows.iter().map(as_oracle_node).collect();
    assert_eq!(rows, graph.node_by_id(node), "active_node {query:?}");
    let edge = store.active_edge(&query.edge).expect("active_edge");
    let edge = edge.as_ref().map(as_oracle_edge);
    assert_eq!(edge, graph.edge_by_id(&query.edge), "active_edge {query:?}");
    let from = store.edges_from(node).expect("edges_from");
    let from: Vec<_> = from.iter().map(as_oracle_edge).collect();
    assert_eq!(from, graph.edges_from(node), "edges_from {query:?}");
    let to = store.edges_to(node).expect("edges_to");
    let to: Vec<_> = to.iter().map(as_oracle_edge).collect();
    assert_eq!(to, graph.edges_to(node), "edges_to {query:?}");
}

fn check_history(store: &GraphStore, graph: &GraphState, query: &Query) {
    let node = query.node.as_str();
    let rows = store.node_history(node).expect("node_history");
    let rows = timed(&rows, as_oracle_node, |row| row.event_id);
    assert_eq!(rows, graph.node_history(node), "node_history {query:?}");
    let claims = store.claim_history(node).expect("claim_history");
    let claims = timed(&claims, as_oracle_claim, |row| row.event_id);
    assert_eq!(claims, graph.claim_history(node), "claim_history {query:?}");
    let log = store.events_after(EventId(query.after), query.limit);
    let log = timed(&log.expect("events_after"), as_oracle_change, |change| {
        change.event_id()
    });
    let expected = graph.events_after(query.after, query.limit as usize);
    assert_eq!(log, expected, "events_after {query:?}");
}

fn kinds(list: &[String]) -> Vec<&str> {
    list.iter().map(String::as_str).collect()
}

fn check_by_kinds(store: &GraphStore, graph: &GraphState, query: &Query) {
    let (all_of, none_of) = (kinds(&query.all_of), kinds(&query.none_of));
    let rows = store.nodes_by_kinds(&all_of, &none_of, query.limit);
    let rows: Vec<_> = rows
        .expect("nodes_by_kinds")
        .iter()
        .map(as_oracle_node)
        .collect();
    let expected = graph.nodes_by_kinds(&query.all_of, &query.none_of, query.limit as usize);
    assert_eq!(rows, expected, "nodes_by_kinds {query:?}");
}

fn check_query_at(store: &GraphStore, graph: &GraphState, query: &Query, now: i64) {
    let node = query.node.as_str();
    let lease = store.active_lease(node, now).expect("active_lease");
    let lease = lease.as_ref().map(as_oracle_claim);
    let expected = graph.lease_on(node, now);
    assert_eq!(lease, expected, "active_lease now {now} {query:?}");
    let (all_of, none_of) = (kinds(&query.all_of), kinds(&query.none_of));
    let rows = store.unclaimed_nodes(&all_of, &none_of, now, query.limit);
    let rows: Vec<_> = rows
        .expect("unclaimed_nodes")
        .iter()
        .map(as_oracle_node)
        .collect();
    let limit = query.limit as usize;
    let expected = graph.unclaimed_nodes(&query.all_of, &query.none_of, now, limit);
    assert_eq!(rows, expected, "unclaimed_nodes now {now} {query:?}");
}

fn check_query(store: &GraphStore, graph: &GraphState, query: &Query, probe: i64) {
    check_by_id(store, graph, query);
    check_history(store, graph, query);
    check_by_kinds(store, graph, query);
    let clock = graph.last_recorded_at();
    for now in [clock, clock + probe, i64::MIN, i64::MAX] {
        check_query_at(store, graph, query, now);
    }
}

fn held_in_store(store: &GraphStore, applied: &Applied) -> Option<oracle::ClaimRow> {
    let now = applied.now;
    match &applied.op {
        WriteOp::AcquireClaim { node_id, .. } => {
            let lease = store.active_lease(node_id, now).expect("active_lease");
            lease.as_ref().map(as_oracle_claim)
        }
        WriteOp::TransferClaim { old_claim_id, .. } => {
            let claims = store.active_claims(now).expect("active_claims");
            let mut claims = claims.iter().map(as_oracle_claim);
            claims.find(|c| &c.claim_id == old_claim_id)
        }
        _ => None,
    }
}

fn check_held(applied: &Applied) {
    let conflict = matches!(applied.expected, Err(oracle::StoreError::ClaimConflict(_)));
    let absent = match applied.op {
        WriteOp::AcquireClaim { .. } => applied.expected.is_ok(),
        WriteOp::TransferClaim { .. } => conflict,
        _ => return,
    };
    if applied.expected.is_ok() || conflict {
        assert_eq!(applied.held.is_none(), absent, "read before: {applied:?}");
    }
}

fn apply_step(store: &mut GraphStore, model: &Model) {
    let applied = model.last.as_ref().expect("the model applied this step");
    let before = clock_and_version(store);
    assert_eq!(held_in_store(store, applied), applied.held, "{applied:?}");
    check_held(applied);
    let got = run(store, applied)
        .map(|event_id| event_id.0)
        .map_err(as_oracle_error);
    assert_eq!(got, applied.expected, "{applied:?}");
    check_step(before, clock_and_version(store), applied);
}

fn check_store(store: &GraphStore, model: &Model) {
    let graph = &model.graph;
    let (nodes, edges) = check_reads(store, graph);
    check_graph(&nodes, &edges);
    let clock = graph.last_recorded_at();
    let probe = model.last.as_ref().map_or(0, |applied| applied.probe);
    for now in [clock, clock + probe, i64::MIN, i64::MAX] {
        check_claims_at(store, graph, now);
    }
    let first = Query::first();
    let query = model.last.as_ref().map_or(&first, |applied| &applied.query);
    check_query(store, graph, query, probe);
}

struct StoreUnderTest;

impl StateMachineTest for StoreUnderTest {
    type SystemUnderTest = GraphStore;
    type Reference = Model;

    fn init_test(_: &Model) -> GraphStore {
        GraphStore::open_in_memory().expect("open_in_memory")
    }

    fn apply(mut store: GraphStore, model: &Model, _: Step) -> GraphStore {
        apply_step(&mut store, model);
        store
    }

    fn check_invariants(store: &GraphStore, model: &Model) {
        check_store(store, model);
    }
}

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

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct DiskStore {
    store: GraphStore,
    raw: Connection,
    dir: TempDir,
}

fn rows<T>(
    raw: &Connection,
    sql: &str,
    map: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> Vec<T> {
    let mut statement = raw.prepare_cached(sql).expect(sql);
    let rows = statement.query_map([], map).expect(sql);
    rows.map(|row| row.expect(sql)).collect()
}

fn stored_vocab(raw: &Connection) -> Vec<oracle::VocabRow> {
    let sql = "SELECT event_id, kind, action = 'retire', version FROM vocabulary \
               ORDER BY 1 DESC, 2 ASC";
    rows(raw, sql, |row| {
        let retired: bool = row.get(2)?;
        Ok(oracle::VocabRow {
            event_id: row.get(0)?,
            kind: row.get(1)?,
            action: if retired {
                VocabAction::Retire
            } else {
                VocabAction::Add
            },
            version: row.get::<_, i64>(3)? as u64,
        })
    })
}

fn stored_graph(raw: &Connection) -> GraphState {
    GraphState {
        events: rows(
            raw,
            "SELECT event_id, recorded_at FROM events ORDER BY event_id DESC",
            |row| {
                Ok(oracle::EventRow {
                    event_id: row.get(0)?,
                    recorded_at: row.get(1)?,
                })
            },
        ),
        vocab: stored_vocab(raw),
        nodes: rows(
            raw,
            "SELECT event_id, node_id, kind, value FROM nodes ORDER BY event_id DESC",
            |row| {
                Ok(oracle::NodeRow {
                    event_id: row.get(0)?,
                    node_id: row.get(1)?,
                    kind: row.get(2)?,
                    value: row.get(3)?,
                })
            },
        ),
        edges: rows(
            raw,
            "SELECT event_id, edge_id, src_node_id, dst_node_id, kind FROM edges \
             ORDER BY event_id DESC",
            |row| {
                Ok(oracle::EdgeRow {
                    event_id: row.get(0)?,
                    edge_id: row.get(1)?,
                    src_node_id: row.get(2)?,
                    dst_node_id: row.get(3)?,
                    kind: row.get(4)?,
                })
            },
        ),
        claims: rows(
            raw,
            "SELECT event_id, claim_id, node_id, holder, kind, expires_at FROM claims \
             ORDER BY event_id DESC, kind ASC",
            |row| {
                Ok(oracle::ClaimRow {
                    event_id: row.get(0)?,
                    claim_id: row.get(1)?,
                    node_id: row.get(2)?,
                    holder: row.get(3)?,
                    kind: row.get(4)?,
                    expires_at: row.get(5)?,
                })
            },
        ),
    }
}

struct DiskStoreUnderTest;

impl StateMachineTest for DiskStoreUnderTest {
    type SystemUnderTest = DiskStore;
    type Reference = Model;

    fn init_test(_: &Model) -> DiskStore {
        let dir = TempDir::new();
        let store = GraphStore::open(dir.db()).expect("open");
        let raw = Connection::open_with_flags(dir.db(), OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("raw open");
        DiskStore { store, raw, dir }
    }

    fn apply(disk: DiskStore, model: &Model, _: Step) -> DiskStore {
        let applied = model.last.as_ref().expect("the model applied this step");
        let DiskStore { store, raw, dir } = disk;
        let mut store = if applied.reopen {
            drop(store);
            GraphStore::open(dir.db()).expect("re-open")
        } else {
            store
        };
        apply_step(&mut store, model);
        DiskStore { store, raw, dir }
    }

    fn check_invariants(disk: &DiskStore, model: &Model) {
        check_store(&disk.store, model);
        assert_eq!(stored_graph(&disk.raw), model.graph);
    }
}

fn hex_token(text: &str) -> String {
    text.as_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn push_hex(out: &mut String, text: &str) {
    out.push_str(&hex_token(text));
    out.push('\n');
}

fn push_kinds(out: &mut String, kinds: &[String]) {
    push_hex(out, &kinds.len().to_string());
    for kind in kinds {
        push_hex(out, kind);
    }
}

fn push_value(out: &mut String, value: &Option<String>) {
    match value {
        Some(text) => {
            push_hex(out, "some");
            push_hex(out, text);
        }
        None => push_hex(out, "none"),
    }
}

fn push_op(out: &mut String, op: &WriteOp) {
    match op {
        WriteOp::AddKind { kind } => {
            push_hex(out, "addKind");
            push_hex(out, kind);
        }
        WriteOp::RetireKind { kind } => {
            push_hex(out, "retireKind");
            push_hex(out, kind);
        }
        WriteOp::RecordNode {
            node_id,
            kind,
            value,
        } => {
            push_hex(out, "recordNode");
            push_hex(out, node_id);
            push_hex(out, kind);
            push_value(out, value);
        }
        WriteOp::RecordEdge {
            edge_id,
            src,
            dst,
            kind,
        } => {
            push_hex(out, "recordEdge");
            push_hex(out, edge_id);
            push_hex(out, src);
            push_hex(out, dst);
            push_hex(out, kind);
        }
        WriteOp::AcquireClaim {
            node_id,
            holder,
            expires_at,
            claim_id,
        } => {
            push_hex(out, "acquireClaim");
            push_hex(out, node_id);
            push_hex(out, holder);
            push_hex(out, &expires_at.to_string());
            push_hex(out, claim_id);
        }
        WriteOp::RetireClaim { claim_id } => {
            push_hex(out, "retireClaim");
            push_hex(out, claim_id);
        }
        WriteOp::TransferClaim {
            old_claim_id,
            new_holder,
            new_expires_at,
            new_claim_id,
        } => {
            push_hex(out, "transferClaim");
            push_hex(out, old_claim_id);
            push_hex(out, new_holder);
            push_hex(out, &new_expires_at.to_string());
            push_hex(out, new_claim_id);
        }
    }
}

fn render_error(error: &oracle::StoreError) -> String {
    let variant = match error {
        oracle::StoreError::InvariantViolation(_) => "InvariantViolation",
        oracle::StoreError::ClaimConflict(_) => "ClaimConflict",
        oracle::StoreError::NotFound(_) => "NotFound",
        oracle::StoreError::Storage(_) => "Storage",
    };
    format!("error {variant} {error}")
}

fn render_node(row: &oracle::NodeRow) -> String {
    let value = row
        .value
        .as_ref()
        .map_or("none".to_string(), |v| format!("some {v}"));
    format!("node {} {} {} {value}", row.event_id, row.node_id, row.kind)
}

fn render_edge(row: &oracle::EdgeRow) -> String {
    format!(
        "edge {} {} {} {} {}",
        row.event_id, row.edge_id, row.src_node_id, row.dst_node_id, row.kind
    )
}

fn render_claim(row: &oracle::ClaimRow) -> String {
    format!(
        "claim {} {} {} {} {} {}",
        row.event_id, row.claim_id, row.node_id, row.holder, row.kind, row.expires_at
    )
}

fn push_query(out: &mut String, query: &Query) {
    push_hex(out, &query.node);
    push_hex(out, &query.edge);
    push_kinds(out, &query.all_of);
    push_kinds(out, &query.none_of);
    push_hex(out, &query.limit.to_string());
    push_hex(out, &query.after.to_string());
}

fn render_vocab(row: &oracle::VocabRow) -> String {
    let action = match row.action {
        VocabAction::Add => "add",
        VocabAction::Retire => "retire",
    };
    format!(
        "vocab {} {} {action} {}",
        row.event_id, row.kind, row.version
    )
}

fn render_change(change: &oracle::Change) -> String {
    match change {
        oracle::Change::Vocab(row) => render_vocab(row),
        oracle::Change::Node(row) => render_node(row),
        oracle::Change::Edge(row) => render_edge(row),
        oracle::Change::Claim(row) => render_claim(row),
    }
}

fn render_found<T>(found: Option<T>, render: impl Fn(&T) -> String) -> String {
    found.map_or("none".to_string(), |row| render(&row))
}

fn tagged<T>(tag: &str, rows: Vec<T>, render: impl Fn(&T) -> String) -> Vec<String> {
    rows.iter()
        .map(|row| format!("{tag} {}", render(row)))
        .collect()
}

fn render_query_at(graph: &GraphState, query: &Query, now: i64, out: &mut Vec<String>) {
    let limit = query.limit as usize;
    let lease = graph.lease_on(&query.node, now);
    out.push(format!(
        "lease-on {now} {}",
        render_found(lease, render_claim)
    ));
    let unclaimed = graph.unclaimed_nodes(&query.all_of, &query.none_of, now, limit);
    out.extend(tagged(
        &format!("unclaimed-nodes {now}"),
        unclaimed,
        render_node,
    ));
}

fn render_query(graph: &GraphState, probe: i64, query: &Query, out: &mut Vec<String>) {
    let node = query.node.as_str();
    let limit = query.limit as usize;
    let edge = graph.edge_by_id(&query.edge);
    let matching = graph.nodes_by_kinds(&query.all_of, &query.none_of, limit);
    out.extend(tagged("node-by-id", graph.node_by_id(node), render_node));
    out.push(format!("edge-by-id {}", render_found(edge, render_edge)));
    out.extend(tagged("nodes-by-kinds", matching, render_node));
    out.extend(tagged("edges-from", graph.edges_from(node), render_edge));
    out.extend(tagged("edges-to", graph.edges_to(node), render_edge));
    out.extend(tagged(
        "node-history",
        graph.node_history(node),
        |(at, row)| format!("{at} {}", render_node(row)),
    ));
    out.extend(tagged(
        "claim-history",
        graph.claim_history(node),
        |(at, row)| format!("{at} {}", render_claim(row)),
    ));
    out.extend(tagged(
        "events-after",
        graph.events_after(query.after, limit),
        |(at, change)| format!("{at} {}", render_change(change)),
    ));
    let clock = graph.last_recorded_at();
    render_query_at(graph, query, clock, out);
    render_query_at(graph, query, clock + probe, out);
}

fn render_reads(graph: &GraphState, probe: i64, query: &Query, out: &mut Vec<String>) {
    let clock = graph.last_recorded_at();
    out.push(format!(
        "head {} {clock} {}",
        graph.last_event_id(),
        graph.vocab_version()
    ));
    out.push(format!("kinds {}", graph.active_vocabulary().join(" ")));
    out.extend(
        graph
            .active_nodes()
            .iter()
            .map(|row| format!("active {}", render_node(row))),
    );
    out.extend(
        graph
            .active_edges()
            .iter()
            .map(|row| format!("active {}", render_edge(row))),
    );
    for now in [clock, clock + probe] {
        out.extend(
            graph
                .active_claims(now)
                .iter()
                .map(|row| format!("active {now} {}", render_claim(row))),
        );
    }
    render_query(graph, probe, query, out);
}

fn render_state(graph: &GraphState, out: &mut Vec<String>) {
    out.extend(
        graph
            .events
            .iter()
            .map(|row| format!("event {} {}", row.event_id, row.recorded_at)),
    );
    out.extend(graph.vocab.iter().map(render_vocab));
    out.extend(graph.nodes.iter().map(render_node));
    out.extend(graph.edges.iter().map(render_edge));
    out.extend(graph.claims.iter().map(render_claim));
    out.push("end".to_string());
}

#[derive(Clone, Debug)]
struct LeanStep {
    reopen: bool,
    now: i64,
    probe: i64,
    op: WriteOp,
    query: Query,
}

struct LeanCase {
    seed: [u8; 32],
    index: usize,
    steps: Vec<LeanStep>,
    expected: Vec<String>,
}

impl LeanCase {
    fn saved_as(&self) -> String {
        let seed: String = self.seed.iter().map(|byte| format!("{byte:02x}")).collect();
        format!("{seed} {}", self.index)
    }
}

fn oracle_trace(seed: [u8; 32], index: usize, mut model: Model, steps: &[Step]) -> LeanCase {
    let mut lean_steps = Vec::new();
    let mut expected = Vec::new();
    render_reads(&model.graph, 0, &Query::first(), &mut expected);
    for step in steps {
        model = Model::apply(model, step);
        let applied = model.last.as_ref().expect("the model applied this step");
        lean_steps.push(LeanStep {
            reopen: applied.reopen,
            now: applied.now,
            probe: applied.probe,
            op: applied.op.clone(),
            query: applied.query.clone(),
        });
        expected.push(match &applied.expected {
            Ok(event_id) => format!("ok {event_id}"),
            Err(error) => render_error(error),
        });
        render_reads(&model.graph, applied.probe, &applied.query, &mut expected);
    }
    render_state(&model.graph, &mut expected);
    LeanCase {
        seed,
        index,
        steps: lean_steps,
        expected,
    }
}

fn encode_batch(cases: &[LeanCase]) -> String {
    let mut out = String::new();
    push_hex(&mut out, &cases.len().to_string());
    for case in cases {
        push_hex(&mut out, &case.steps.len().to_string());
        for step in &case.steps {
            push_hex(&mut out, if step.reopen { "1" } else { "0" });
            push_hex(&mut out, &step.now.to_string());
            push_hex(&mut out, &step.probe.to_string());
            push_op(&mut out, &step.op);
            push_query(&mut out, &step.query);
        }
    }
    out
}

fn decode_hex_line(line: &str) -> String {
    assert!(line.len().is_multiple_of(2), "even hex length");
    let mut bytes = Vec::with_capacity(line.len() / 2);
    for at in (0..line.len()).step_by(2) {
        bytes.push(u8::from_str_radix(&line[at..at + 2], 16).expect("hex trace token"));
    }
    String::from_utf8(bytes).expect("utf-8 trace token")
}

fn lean_cases(seed: [u8; 32], keep: impl Fn(usize) -> bool, count: usize) -> Vec<LeanCase> {
    let rng = TestRng::from_seed(RngAlgorithm::ChaCha, &seed);
    let mut runner = TestRunner::new_with_rng(Config::default(), rng);
    let strategy = Model::sequential_strategy(1..80);
    let mut cases = Vec::new();
    for index in 0..count {
        let (model, steps, _) = strategy
            .new_tree(&mut runner)
            .expect("a generated sequence")
            .current();
        if keep(index) {
            cases.push(oracle_trace(seed, index, model, &steps));
        }
    }
    cases
}

fn parse_saved_case(line: &str) -> ([u8; 32], usize) {
    let (hex, index) = line.split_once(' ').expect("a seed and an index");
    let index: usize = index.parse().expect("a sequence index");
    assert_eq!(hex.len(), 64, "a 32-byte seed");
    let mut seed = [0u8; 32];
    for (byte, at) in seed.iter_mut().zip((0..64).step_by(2)) {
        *byte = u8::from_str_radix(&hex[at..at + 2], 16).expect("a hex seed");
    }
    (seed, index)
}

fn saved_lean_case(line: &str) -> LeanCase {
    let (seed, index) = parse_saved_case(line);
    lean_cases(seed, |i| i == index, index + 1)
        .pop()
        .expect("the saved sequence")
}

fn fresh_seed() -> [u8; 32] {
    let mut seed = [0u8; 32];
    seed[..16].copy_from_slice(Uuid::new_v4().as_bytes());
    seed[16..].copy_from_slice(Uuid::new_v4().as_bytes());
    seed
}

const LEAN_DRIVER: &str = r#"
def hexNibble (c : Char) : Option Nat :=
  let n := c.toNat
  if 48 ≤ n && n ≤ 57 then some (n - 48)
  else if 97 ≤ n && n ≤ 102 then some (n - 87)
  else if 65 ≤ n && n ≤ 70 then some (n - 55)
  else none

def decodeHexBytes : List Char → Option (List UInt8)
  | [] => some []
  | a :: b :: rest => do
    let hi ← hexNibble a
    let lo ← hexNibble b
    let tail ← decodeHexBytes rest
    pure (UInt8.ofNat (hi * 16 + lo) :: tail)
  | _ => none

def bytesOfList (xs : List UInt8) : ByteArray :=
  xs.foldl (fun b x => b.push x) ByteArray.empty

def decodeHex (token : String) : Option String := do
  let bytes ← decodeHexBytes token.toList
  String.fromUTF8? (bytesOfList bytes)

def hexDigit (n : Nat) : Char :=
  if n < 10 then Char.ofNat (48 + n) else Char.ofNat (87 + n)

def encodeHexBytes : List UInt8 → List Char
  | [] => []
  | b :: rest =>
    let n := b.toNat
    hexDigit (n / 16) :: hexDigit (n % 16) :: encodeHexBytes rest

def encodeHex (s : String) : String :=
  String.ofList (encodeHexBytes s.toUTF8.toList)

def readToken (stdin : IO.FS.Stream) : IO String := do
  let line ← stdin.getLine
  if line.isEmpty then
    throw (IO.userError "truncated token stream")
  pure line.trimAsciiEnd.copy

def needHex (stdin : IO.FS.Stream) : IO String := do
  let token ← readToken stdin
  match decodeHex token with
  | some s => pure s
  | none => throw (IO.userError s!"bad hex token {token}")

def needInt (stdin : IO.FS.Stream) : IO Int := do
  let s ← needHex stdin
  match s.toInt? with
  | some n => pure n
  | none => throw (IO.userError s!"bad int {s}")

def needNat (stdin : IO.FS.Stream) : IO Nat := do
  let s ← needHex stdin
  match s.toNat? with
  | some n => pure n
  | none => throw (IO.userError s!"bad nat {s}")

def needBool (stdin : IO.FS.Stream) : IO Bool := do
  let s ← needHex stdin
  match s with
  | "0" => pure false
  | "1" => pure true
  | _ => throw (IO.userError s!"bad bool {s}")

def needKinds (stdin : IO.FS.Stream) : IO (List String) := do
  let n ← needNat stdin
  let rec go (k : Nat) (acc : List String) : IO (List String) :=
    match k with
    | 0 => pure acc.reverse
    | k+1 => do
      let kind ← needHex stdin
      go k (kind :: acc)
  go n []

def needValue (stdin : IO.FS.Stream) : IO (Option String) := do
  let tag ← needHex stdin
  match tag with
  | "none" => pure none
  | "some" => do
    let v ← needHex stdin
    pure (some v)
  | _ => throw (IO.userError s!"bad option {tag}")

open GraphStoreSpec

def needOp (stdin : IO.FS.Stream) : IO WriteOp := do
  let tag ← needHex stdin
  match tag with
  | "addKind" => do
    let kind ← needHex stdin
    pure (.addKind kind)
  | "retireKind" => do
    let kind ← needHex stdin
    pure (.retireKind kind)
  | "recordNode" => do
    let nodeId ← needHex stdin
    let kind ← needHex stdin
    let value ← needValue stdin
    pure (.recordNode nodeId kind value)
  | "recordEdge" => do
    let edgeId ← needHex stdin
    let src ← needHex stdin
    let dst ← needHex stdin
    let kind ← needHex stdin
    pure (.recordEdge edgeId src dst kind)
  | "acquireClaim" => do
    let nodeId ← needHex stdin
    let holder ← needHex stdin
    let expiresAt ← needInt stdin
    let claimId ← needHex stdin
    pure (.acquireClaim nodeId holder expiresAt claimId)
  | "retireClaim" => do
    let claimId ← needHex stdin
    pure (.retireClaim claimId)
  | "transferClaim" => do
    let oldClaimId ← needHex stdin
    let newHolder ← needHex stdin
    let newExpiresAt ← needInt stdin
    let newClaimId ← needHex stdin
    pure (.transferClaim oldClaimId newHolder newExpiresAt newClaimId)
  | _ => throw (IO.userError s!"bad op {tag}")

def needQuery (stdin : IO.FS.Stream) : IO Query := do
  let node ← needHex stdin
  let edge ← needHex stdin
  let allOf ← needKinds stdin
  let noneOf ← needKinds stdin
  let limit ← needNat stdin
  let afterInt ← needInt stdin
  if afterInt < 0 then
    throw (IO.userError s!"bad after {afterInt}")
  pure { node := node, edge := edge, allOf := allOf, noneOf := noneOf, limit := limit, after := afterInt.toNat }

def needStep (stdin : IO.FS.Stream) : IO (Bool × Timestamp × Int × WriteOp × Query) := do
  let reopen ← needBool stdin
  let now ← needInt stdin
  let probe ← needInt stdin
  let op ← needOp stdin
  let query ← needQuery stdin
  pure (reopen, now, probe, op, query)

def needSteps (n : Nat) (stdin : IO.FS.Stream) :
    IO (List (Bool × Timestamp × Int × WriteOp × Query)) := do
  let rec go (k : Nat) (acc : List (Bool × Timestamp × Int × WriteOp × Query)) :
      IO (List (Bool × Timestamp × Int × WriteOp × Query)) :=
    match k with
    | 0 => pure acc.reverse
    | k+1 => do
      let step ← needStep stdin
      go k (step :: acc)
  go n []

def emitTrace (lines : List String) : IO Unit := do
  for line in lines do
    IO.println (encodeHex line)

def runSequences (n : Nat) (stdin : IO.FS.Stream) : IO Unit := do
  match n with
  | 0 => pure ()
  | n+1 => do
    let stepsN ← needNat stdin
    let steps ← needSteps stepsN stdin
    emitTrace (trace 0 steps)
    runSequences n stdin

def main : IO Unit := do
  let stdin ← IO.getStdin
  let n ← needNat stdin
  runSequences n stdin
"#;

fn lean_tests_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join(name)
}

fn read_lean(name: &str) -> String {
    std::fs::read_to_string(lean_tests_path(name)).expect("read Lean source")
}

fn command_output(command: &mut Command, what: &str) -> std::process::Output {
    command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap_or_else(|error| panic!("{what} failed to start: {error}"))
}

fn assert_success(output: &std::process::Output, what: &str) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{what} failed:\n{stdout}{stderr}");
}

struct LeanTraceBin {
    dir: TempDir,
    bin: PathBuf,
}

impl LeanTraceBin {
    fn compile() -> Self {
        let dir = TempDir::new();
        let root = dir.path();
        let source = root.join("trace.lean");
        let c_file = root.join("trace.c");
        let bin = root.join("trace");
        let wrapper = format!(
            "{}\n{}\n{}",
            read_lean("flygraph-core.lean"),
            read_lean("flygraph-core-trace.lean"),
            LEAN_DRIVER
        );
        std::fs::write(&source, wrapper).expect("write Lean wrapper");
        let compiled = command_output(
            Command::new("lean")
                .arg("--root")
                .arg(root)
                .arg("-c")
                .arg(&c_file)
                .arg(&source),
            "lean -c",
        );
        assert_success(&compiled, "lean -c");
        let linked = command_output(
            Command::new("leanc")
                .arg("-O3")
                .arg("-o")
                .arg(&bin)
                .arg(&c_file),
            "leanc -O3",
        );
        assert_success(&linked, "leanc -O3");
        LeanTraceBin { dir, bin }
    }

    fn run(&self, input: &str) -> Vec<String> {
        let mut child = Command::new(&self.bin)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("compiled Lean trace binary");
        let mut stdin = child.stdin.take().expect("trace stdin");
        let payload = input.to_string();
        let writer = std::thread::spawn(move || stdin.write_all(payload.as_bytes()));
        let output = child.wait_with_output().expect("trace binary ran");
        writer
            .join()
            .expect("writer thread")
            .expect("trace binary read the batch");
        let stdout = String::from_utf8(output.stdout).expect("trace printed UTF-8");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "trace binary failed:\n{stdout}{stderr}"
        );
        stdout.lines().map(decode_hex_line).collect()
    }
}

impl Drop for LeanTraceBin {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.dir.path());
    }
}

fn compiled_lean_bin() -> &'static LeanTraceBin {
    static BIN: OnceLock<LeanTraceBin> = OnceLock::new();
    BIN.get_or_init(LeanTraceBin::compile)
}

fn lean_steps_of(mut model: Model, steps: &[Step]) -> Vec<LeanStep> {
    let mut lean_steps = Vec::new();
    for step in steps {
        model = Model::apply(model, step);
        let applied = model.last.as_ref().expect("the model applied this step");
        lean_steps.push(LeanStep {
            reopen: applied.reopen,
            now: applied.now,
            probe: applied.probe,
            op: applied.op.clone(),
            query: applied.query.clone(),
        });
    }
    lean_steps
}

fn store_input_cases(seed: [u8; 32], keep: impl Fn(usize) -> bool, count: usize) -> Vec<LeanCase> {
    let rng = TestRng::from_seed(RngAlgorithm::ChaCha, &seed);
    let mut runner = TestRunner::new_with_rng(Config::default(), rng);
    let strategy = Model::sequential_strategy(1..80);
    let mut cases = Vec::new();
    for index in 0..count {
        let (model, steps, _) = strategy
            .new_tree(&mut runner)
            .expect("a generated sequence")
            .current();
        if keep(index) {
            cases.push(LeanCase {
                seed,
                index,
                steps: lean_steps_of(model, &steps),
                expected: Vec::new(),
            });
        }
    }
    cases
}

fn saved_store_case(line: &str) -> LeanCase {
    let (seed, index) = parse_saved_case(line);
    store_input_cases(seed, |i| i == index, index + 1)
        .pop()
        .expect("the saved sequence")
}

fn render_store_error(error: &StoreError) -> String {
    let variant = match error {
        StoreError::InvariantViolation(_) => "InvariantViolation",
        StoreError::ClaimConflict(_) => "ClaimConflict",
        StoreError::NotFound(_) => "NotFound",
        StoreError::Storage(_) => "Storage",
        _ => "Storage",
    };
    format!("error {variant} {error}")
}

fn render_store_node(row: &NodeRow) -> String {
    let value = row
        .value
        .as_ref()
        .map_or("none".to_string(), |v| format!("some {v}"));
    format!(
        "node {} {} {} {value}",
        row.event_id.0, row.node_id, row.kind
    )
}

fn render_store_edge(row: &EdgeRow) -> String {
    format!(
        "edge {} {} {} {} {}",
        row.event_id.0, row.edge_id, row.src_node_id, row.dst_node_id, row.kind
    )
}

fn render_store_claim(row: &ClaimRow) -> String {
    let claim_id = row.claim_id.to_string();
    format!(
        "claim {} {claim_id} {} {} {} {}",
        row.event_id.0, row.node_id, row.holder, row.kind, row.expires_at
    )
}

fn render_store_change(change: &Change) -> String {
    match change {
        Change::Kind(row) => {
            let action = if row.retired { "retire" } else { "add" };
            format!(
                "vocab {} {} {action} {}",
                row.event_id.0, row.kind, row.version
            )
        }
        Change::Node(row) => render_store_node(row),
        Change::Edge(row) => render_store_edge(row),
        Change::Claim(row) => render_store_claim(row),
        _ => String::new(),
    }
}

fn render_store_query_at(store: &GraphStore, query: &Query, now: i64, out: &mut Vec<String>) {
    let lease = store.active_lease(&query.node, now).expect("active_lease");
    out.push(format!(
        "lease-on {now} {}",
        render_found(lease, render_store_claim)
    ));
    let (all_of, none_of) = (kinds(&query.all_of), kinds(&query.none_of));
    let unclaimed = store
        .unclaimed_nodes(&all_of, &none_of, now, query.limit)
        .expect("unclaimed_nodes");
    out.extend(tagged(
        &format!("unclaimed-nodes {now}"),
        unclaimed,
        render_store_node,
    ));
}

fn render_store_query(store: &GraphStore, probe: i64, query: &Query, out: &mut Vec<String>) {
    let node = query.node.as_str();
    let edge = store.active_edge(&query.edge).expect("active_edge");
    let (all_of, none_of) = (kinds(&query.all_of), kinds(&query.none_of));
    let matching = store
        .nodes_by_kinds(&all_of, &none_of, query.limit)
        .expect("nodes_by_kinds");
    out.extend(tagged(
        "node-by-id",
        store.active_node(node).expect("active_node"),
        render_store_node,
    ));
    out.push(format!(
        "edge-by-id {}",
        render_found(edge, render_store_edge)
    ));
    out.extend(tagged("nodes-by-kinds", matching, render_store_node));
    out.extend(tagged(
        "edges-from",
        store.edges_from(node).expect("edges_from"),
        render_store_edge,
    ));
    out.extend(tagged(
        "edges-to",
        store.edges_to(node).expect("edges_to"),
        render_store_edge,
    ));
    out.extend(tagged(
        "node-history",
        store.node_history(node).expect("node_history"),
        |recorded| {
            format!(
                "{} {}",
                recorded.recorded_at,
                render_store_node(&recorded.row)
            )
        },
    ));
    out.extend(tagged(
        "claim-history",
        store.claim_history(node).expect("claim_history"),
        |recorded| {
            format!(
                "{} {}",
                recorded.recorded_at,
                render_store_claim(&recorded.row)
            )
        },
    ));
    out.extend(tagged(
        "events-after",
        store
            .events_after(EventId(query.after), query.limit)
            .expect("events_after"),
        |recorded| {
            format!(
                "{} {}",
                recorded.recorded_at,
                render_store_change(&recorded.row)
            )
        },
    ));
    let clock = store.last_recorded_at().expect("event_clock");
    render_store_query_at(store, query, clock, out);
    render_store_query_at(store, query, clock + probe, out);
}

fn render_store_reads(
    store: &GraphStore,
    last_event_id: i64,
    probe: i64,
    query: &Query,
    out: &mut Vec<String>,
) {
    let clock = store.last_recorded_at().expect("event_clock");
    let vocabulary: VocabState = store.vocabulary().expect("vocabulary");
    out.push(format!(
        "head {last_event_id} {clock} {}",
        vocabulary.version
    ));
    out.push(format!("kinds {}", vocabulary.kinds.join(" ")));
    out.extend(
        store
            .active_nodes()
            .expect("active_nodes")
            .iter()
            .map(|row| format!("active {}", render_store_node(row))),
    );
    out.extend(
        store
            .active_edges()
            .expect("active_edges")
            .iter()
            .map(|row| format!("active {}", render_store_edge(row))),
    );
    for now in [clock, clock + probe] {
        out.extend(
            store
                .active_claims(now)
                .expect("active_claims")
                .iter()
                .map(|row| format!("active {now} {}", render_store_claim(row))),
        );
    }
    render_store_query(store, probe, query, out);
}

fn dump_store_rows(raw: &Connection, out: &mut Vec<String>) {
    out.extend(rows(
        raw,
        "SELECT event_id, recorded_at FROM events ORDER BY event_id DESC",
        |row| {
            Ok(format!(
                "event {} {}",
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?
            ))
        },
    ));
    out.extend(rows(
        raw,
        "SELECT event_id, kind, action, version FROM vocabulary ORDER BY 1 DESC, 2 ASC",
        |row| {
            Ok(format!(
                "vocab {} {} {} {}",
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?
            ))
        },
    ));
    out.extend(rows(
        raw,
        "SELECT event_id, node_id, kind, value FROM nodes ORDER BY event_id DESC",
        |row| {
            let value: Option<String> = row.get(3)?;
            let value = value.map_or("none".to_string(), |v| format!("some {v}"));
            Ok(format!(
                "node {} {} {} {value}",
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?
            ))
        },
    ));
    out.extend(rows(
        raw,
        "SELECT event_id, edge_id, src_node_id, dst_node_id, kind FROM edges \
         ORDER BY event_id DESC",
        |row| {
            Ok(format!(
                "edge {} {} {} {} {}",
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?
            ))
        },
    ));
    out.extend(rows(
        raw,
        "SELECT event_id, claim_id, node_id, holder, kind, expires_at FROM claims \
         ORDER BY event_id DESC, kind ASC",
        |row| {
            Ok(format!(
                "claim {} {} {} {} {} {}",
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, i64>(5)?
            ))
        },
    ));
    out.push("end".to_string());
}

fn push_store_write(
    store: &mut GraphStore,
    last_event_id: &mut i64,
    step: &LeanStep,
    out: &mut Vec<String>,
) {
    match run_write(store, step.now, &step.op) {
        Ok(event_id) => {
            *last_event_id = event_id.0;
            out.push(format!("ok {}", event_id.0));
        }
        Err(error) => out.push(render_store_error(&error)),
    }
    render_store_reads(store, *last_event_id, step.probe, &step.query, out);
}

fn replay_memory_store(steps: &[LeanStep]) -> Vec<String> {
    let mut store = GraphStore::open_in_memory().expect("open_in_memory");
    let mut last_event_id = 1;
    let mut out = Vec::new();
    render_store_reads(&store, last_event_id, 0, &Query::first(), &mut out);
    for step in steps {
        push_store_write(&mut store, &mut last_event_id, step, &mut out);
    }
    out
}

fn open_disk_store() -> DiskStore {
    let dir = TempDir::new();
    let store = GraphStore::open(dir.db()).expect("open");
    let raw =
        Connection::open_with_flags(dir.db(), OpenFlags::SQLITE_OPEN_READ_ONLY).expect("raw open");
    DiskStore { store, raw, dir }
}

fn replay_disk_store(steps: &[LeanStep]) -> Vec<String> {
    let mut disk = open_disk_store();
    let mut last_event_id = 1;
    let mut out = Vec::new();
    render_store_reads(&disk.store, last_event_id, 0, &Query::first(), &mut out);
    for step in steps {
        if step.reopen {
            drop(disk.store);
            disk.store = GraphStore::open(disk.dir.db()).expect("re-open");
        }
        push_store_write(&mut disk.store, &mut last_event_id, step, &mut out);
    }
    dump_store_rows(&disk.raw, &mut out);
    out
}

fn lean_store_cases() -> Vec<LeanCase> {
    let mut cases: Vec<LeanCase> = saved_lines(LEAN_STORE_CASE_FILE)
        .iter()
        .map(|line| saved_store_case(line))
        .collect();
    cases.extend(store_input_cases(
        fresh_seed(),
        |_| true,
        LEAN_STORE_SEQUENCES,
    ));
    cases
}

fn split_lean_traces(got: Vec<String>) -> Vec<Vec<String>> {
    got.split_inclusive(|line| line == "end")
        .map(|chunk| chunk.to_vec())
        .collect()
}

fn reads_before_state(trace: &[String]) -> &[String] {
    match trace.iter().position(|line| line.starts_with("event ")) {
        Some(at) => &trace[..at],
        None => trace,
    }
}

fn first_diff(left: &[String], right: &[String]) -> usize {
    (0..left.len().max(right.len()))
        .find(|&i| left.get(i) != right.get(i))
        .expect("a differing line")
}

fn assert_store_traces(
    cases: &[LeanCase],
    lean_traces: &[Vec<String>],
    store_traces: &[Vec<String>],
    public_only: bool,
) {
    assert_eq!(
        lean_traces.len(),
        cases.len(),
        "one Lean trace per sequence"
    );
    assert_eq!(
        store_traces.len(),
        cases.len(),
        "one GraphStore trace per sequence"
    );
    let diverged = cases.iter().enumerate().find(|(index, _)| {
        let lean = if public_only {
            reads_before_state(&lean_traces[*index])
        } else {
            lean_traces[*index].as_slice()
        };
        lean != store_traces[*index].as_slice()
    });
    if let Some((index, case)) = diverged {
        save_line(LEAN_STORE_CASE_FILE, &case.saved_as());
        let lean = if public_only {
            reads_before_state(&lean_traces[index])
        } else {
            lean_traces[index].as_slice()
        };
        let store = store_traces[index].as_slice();
        let line = first_diff(lean, store);
        panic!(
            "Lean and GraphStore diverge at trace line {line} of sequence {}, saved in {LEAN_STORE_CASE_FILE}:\n  lean:  {:?}\n  store: {:?}\nsteps (reopen, now, probe, op, query):\n{:#?}",
            case.saved_as(),
            lean.get(line),
            store.get(line),
            case.steps
        );
    }
}

#[test]
fn lean_model_agrees_with_oracle() {
    let mut cases: Vec<LeanCase> = saved_lines(LEAN_CASE_FILE)
        .iter()
        .map(|line| saved_lean_case(line))
        .collect();
    cases.extend(lean_cases(fresh_seed(), |_| true, LEAN_SEQUENCES));
    let lean = compiled_lean_bin();
    let got = lean.run(&encode_batch(&cases));
    let traces: Vec<&[String]> = got.split_inclusive(|line| line == "end").collect();
    assert_eq!(traces.len(), cases.len(), "one trace per sequence");
    let diverged = cases
        .iter()
        .zip(&traces)
        .find(|(case, trace)| case.expected != **trace);
    if let Some((case, trace)) = diverged {
        save_line(LEAN_CASE_FILE, &case.saved_as());
        let line = (0..case.expected.len().max(trace.len()))
            .find(|&i| case.expected.get(i) != trace.get(i))
            .expect("a differing line");
        panic!(
            "Lean and the oracle diverge at trace line {line} of sequence {}, saved in {LEAN_CASE_FILE}:\n  oracle: {:?}\n  lean:   {:?}\nsteps (reopen, now, probe, op, query):\n{:#?}",
            case.saved_as(),
            case.expected.get(line),
            trace.get(line),
            case.steps
        );
    }
}

#[test]
fn lean_model_agrees_with_disk_store() {
    let cases = lean_store_cases();
    let lean_traces = split_lean_traces(compiled_lean_bin().run(&encode_batch(&cases)));
    let store_traces: Vec<Vec<String>> = cases
        .iter()
        .map(|case| replay_disk_store(&case.steps))
        .collect();
    assert_store_traces(&cases, &lean_traces, &store_traces, false);
}

#[test]
fn lean_model_agrees_with_memory_store() {
    let cases = lean_store_cases();
    let lean_traces = split_lean_traces(compiled_lean_bin().run(&encode_batch(&cases)));
    let store_traces: Vec<Vec<String>> = cases
        .iter()
        .map(|case| replay_memory_store(&case.steps))
        .collect();
    assert_store_traces(&cases, &lean_traces, &store_traces, true);
}

prop_state_machine! {
    #![proptest_config(Config {
        cases: 256,
        failure_persistence: Some(Box::new(SeedFile)),
        ..Config::default()
    })]

    #[test]
    fn store_agrees_with_oracle(sequential 1..80 => StoreUnderTest);
}

prop_state_machine! {
    #![proptest_config(Config {
        cases: 128,
        failure_persistence: Some(Box::new(SeedFile)),
        ..Config::default()
    })]

    #[test]
    fn disk_store_agrees_with_oracle(sequential 1..80 => DiskStoreUnderTest);
}

fn apply_both(store: &mut GraphStore, graph: &mut GraphState, now: i64, op: WriteOp) {
    let applied = Applied {
        reopen: false,
        now,
        op: op.clone(),
        probe: 0,
        query: Query::first(),
        held: held_in_graph(graph, now, &op),
        expected: {
            let mut next = graph.clone();
            next.apply(now, op.clone())
        },
    };
    apply_step(
        store,
        &Model {
            graph: graph.clone(),
            last: Some(applied),
        },
    );
    let _ = graph.apply(now, op);
}

fn check_against_oracle(store: &GraphStore, graph: &GraphState, query: &Query) {
    check_reads(store, graph);
    let clock = graph.last_recorded_at();
    for now in [clock, clock.saturating_add(1), i64::MIN, i64::MAX, 0, -1] {
        check_claims_at(store, graph, now);
        check_query_at(store, graph, query, now);
    }
    check_by_id(store, graph, query);
    check_history(store, graph, query);
    check_by_kinds(store, graph, query);
}

fn replay(ops: &[(i64, WriteOp)], query: Query) {
    let mut store = GraphStore::open_in_memory().expect("open_in_memory");
    let mut graph = GraphState::init(0);
    check_against_oracle(&store, &graph, &query);
    for (now, op) in ops {
        apply_both(&mut store, &mut graph, *now, op.clone());
        check_against_oracle(&store, &graph, &query);
    }
}

fn claim(n: u128) -> String {
    Uuid::from_u128(n).to_string()
}

#[test]
fn empty_strings_agree_with_oracle() {
    replay(
        &[
            (
                1,
                WriteOp::AddKind {
                    kind: String::new(),
                },
            ),
            (
                1,
                WriteOp::RecordNode {
                    node_id: String::new(),
                    kind: String::new(),
                    value: Some(String::new()),
                },
            ),
            (
                2,
                WriteOp::RecordNode {
                    node_id: String::new(),
                    kind: String::new(),
                    value: None,
                },
            ),
            (
                2,
                WriteOp::AddKind {
                    kind: "link".into(),
                },
            ),
            (
                3,
                WriteOp::RecordNode {
                    node_id: "a".into(),
                    kind: "link".into(),
                    value: Some(String::new()),
                },
            ),
            (
                3,
                WriteOp::RecordEdge {
                    edge_id: String::new(),
                    src: String::new(),
                    dst: "a".into(),
                    kind: "link".into(),
                },
            ),
            (
                4,
                WriteOp::AcquireClaim {
                    node_id: String::new(),
                    holder: String::new(),
                    expires_at: 40,
                    claim_id: claim(1),
                },
            ),
        ],
        Query {
            node: String::new(),
            edge: String::new(),
            all_of: vec![String::new()],
            none_of: vec!["missing".into()],
            limit: 4,
            after: 0,
        },
    );
}

#[test]
fn unicode_whitespace_and_sql_metacharacters_agree_with_oracle() {
    replay(
        &[
            (1, WriteOp::AddKind { kind: " ".into() }),
            (
                1,
                WriteOp::AddKind {
                    kind: "\u{1F600}".into(),
                },
            ),
            (
                1,
                WriteOp::AddKind {
                    kind: "k'ind".into(),
                },
            ),
            (1, WriteOp::AddKind { kind: "%".into() }),
            (1, WriteOp::AddKind { kind: "_".into() }),
            (
                1,
                WriteOp::AddKind {
                    kind: "\u{e9}".into(),
                },
            ),
            (
                2,
                WriteOp::RecordNode {
                    node_id: " ".into(),
                    kind: " ".into(),
                    value: Some("  ".into()),
                },
            ),
            (
                2,
                WriteOp::RecordNode {
                    node_id: "\u{1F600}".into(),
                    kind: "\u{1F600}".into(),
                    value: Some("n'x".into()),
                },
            ),
            (
                2,
                WriteOp::RecordNode {
                    node_id: "n'x".into(),
                    kind: "k'ind".into(),
                    value: Some("%_".into()),
                },
            ),
            (
                3,
                WriteOp::RecordEdge {
                    edge_id: "e'1".into(),
                    src: " ".into(),
                    dst: "\u{1F600}".into(),
                    kind: "%".into(),
                },
            ),
            (
                4,
                WriteOp::AcquireClaim {
                    node_id: "n'x".into(),
                    holder: "\u{1F600} ".into(),
                    expires_at: 50,
                    claim_id: claim(2),
                },
            ),
        ],
        Query {
            node: "\u{1F600}".into(),
            edge: "e'1".into(),
            all_of: vec!["k'ind".into(), "%".into(), "_".into()],
            none_of: vec![" ".into()],
            limit: 8,
            after: 0,
        },
    );
}

#[test]
fn extreme_write_timestamps_agree_with_oracle() {
    replay(
        &[
            (
                i64::MIN,
                WriteOp::AddKind {
                    kind: "node".into(),
                },
            ),
            (
                -1,
                WriteOp::RecordNode {
                    node_id: "a".into(),
                    kind: "node".into(),
                    value: Some("v".into()),
                },
            ),
            (
                0,
                WriteOp::AcquireClaim {
                    node_id: "a".into(),
                    holder: "alice".into(),
                    expires_at: 1,
                    claim_id: claim(3),
                },
            ),
            (
                i64::MAX - 1,
                WriteOp::RecordNode {
                    node_id: "a".into(),
                    kind: "node".into(),
                    value: Some("late".into()),
                },
            ),
            (
                i64::MAX,
                WriteOp::TransferClaim {
                    old_claim_id: claim(3),
                    new_holder: "bob".into(),
                    new_expires_at: i64::MAX,
                    new_claim_id: claim(4),
                },
            ),
        ],
        Query {
            node: "a".into(),
            edge: "e1".into(),
            all_of: vec!["node".into()],
            none_of: Vec::new(),
            limit: 1,
            after: 0,
        },
    );
}

#[test]
fn negative_events_after_and_long_filters_agree_with_oracle() {
    let mut store = GraphStore::open_in_memory().expect("open_in_memory");
    let mut graph = GraphState::init(0);
    for kind in ["node", "task", "note", "tag"] {
        apply_both(
            &mut store,
            &mut graph,
            1,
            WriteOp::AddKind { kind: kind.into() },
        );
    }
    apply_both(
        &mut store,
        &mut graph,
        2,
        WriteOp::RecordNode {
            node_id: "a".into(),
            kind: "node".into(),
            value: None,
        },
    );
    apply_both(
        &mut store,
        &mut graph,
        2,
        WriteOp::RecordNode {
            node_id: "a".into(),
            kind: "task".into(),
            value: Some("t".into()),
        },
    );
    apply_both(
        &mut store,
        &mut graph,
        2,
        WriteOp::RecordNode {
            node_id: "b".into(),
            kind: "node".into(),
            value: None,
        },
    );
    apply_both(
        &mut store,
        &mut graph,
        2,
        WriteOp::RecordNode {
            node_id: "b".into(),
            kind: "note".into(),
            value: None,
        },
    );
    for after in [i64::MIN, -1, 0, 1] {
        for limit in [0, 1, 3, u32::MAX] {
            let query = Query {
                node: "a".into(),
                edge: "e1".into(),
                all_of: vec!["node".into(), "task".into(), "node".into(), "note".into()],
                none_of: vec!["tag".into(), "task".into(), "tag".into(), "missing".into()],
                limit,
                after,
            };
            check_against_oracle(&store, &graph, &query);
        }
    }
}
