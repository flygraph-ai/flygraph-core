#[allow(clippy::cognitive_complexity)]
mod oracle;

use flygraph_core::{ClaimRow, EdgeRow, EventId, GraphStore, NodeRow, StoreError, Uuid};
use oracle::{GraphState, WriteOp};
use proptest::prelude::*;
use proptest::sample::select;
use proptest::test_runner::{Config, FileFailurePersistence};
use proptest_state_machine::{ReferenceStateMachine, StateMachineTest, prop_state_machine};

const NODES: [&str; 5] = ["n1", "n2", "n3", "n4", "n5"];
const EDGES: [&str; 3] = ["e1", "e2", "e3"];
const HOLDERS: [&str; 3] = ["alice", "bob", "carol"];
const VOCAB_KINDS: [&str; 7] = ["task", "note", "tag", "node", "link", "lease", "retired"];
const ROW_KINDS: [&str; 10] = [
    "node", "node", "node", "link", "link", "retired", "lease", "task", "note", "tag",
];

#[derive(Clone, Debug)]
struct Step {
    dt: i64,
    op: WriteOp,
    probe: i64,
}

#[derive(Clone, Debug)]
struct Applied {
    now: i64,
    op: WriteOp,
    probe: i64,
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

fn any_edge() -> impl Strategy<Value = WriteOp> {
    (text(&EDGES), text(&NODES), text(&NODES), text(&ROW_KINDS)).prop_map(
        |(edge_id, src, dst, kind)| WriteOp::RecordEdge {
            edge_id,
            src,
            dst,
            kind,
        },
    )
}

fn edge_retirement(graph: &GraphState) -> BoxedStrategy<WriteOp> {
    if graph.edges.is_empty() {
        return any_edge().boxed();
    }
    select(graph.edges.clone())
        .prop_map(|row| WriteOp::RecordEdge {
            edge_id: row.edge_id,
            src: row.src_node_id,
            dst: row.dst_node_id,
            kind: oracle::K_RETIRED.to_string(),
        })
        .boxed()
}

fn vocabulary_ops() -> impl Strategy<Value = WriteOp> {
    prop_oneof![
        2 => text(&VOCAB_KINDS).prop_map(|kind| WriteOp::AddKind { kind }),
        1 => text(&VOCAB_KINDS).prop_map(|kind| WriteOp::RetireKind { kind }),
    ]
}

fn graph_ops(graph: &GraphState) -> impl Strategy<Value = WriteOp> + use<> {
    let value = proptest::option::of(text(&["x", "y"]));
    let node = (text(&NODES), text(&ROW_KINDS), value).prop_map(|(node_id, kind, value)| {
        WriteOp::RecordNode {
            node_id,
            kind,
            value,
        }
    });
    prop_oneof![5 => node, 3 => any_edge(), 1 => edge_retirement(graph)]
}

fn claim_ops(graph: &GraphState) -> impl Strategy<Value = WriteOp> + use<> {
    let ttl = -1i64..=12;
    let acquire = (text(&NODES), text(&HOLDERS), ttl.clone(), claim_id(graph)).prop_map(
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
        let op = prop_oneof![3 => vocabulary_ops(), 9 => graph_ops(graph), 7 => claim_ops(graph)];
        (-3i64..=5, op, -6i64..=14)
            .prop_map(|(dt, op, probe)| Step { dt, op, probe })
            .boxed()
    }

    fn apply(mut model: Model, step: &Step) -> Model {
        let now = model.graph.last_recorded_at() + step.dt;
        let op = resolve(step, now);
        let expected = model.graph.apply(now, op.clone());
        model.last = Some(Applied {
            now,
            op,
            probe: step.probe,
            expected,
        });
        model
    }
}

fn uuid(claim_id: &str) -> Uuid {
    Uuid::parse_str(claim_id).expect("generated claim ids are UUIDs")
}

fn run(store: &mut GraphStore, applied: &Applied) -> Result<EventId, StoreError> {
    let now = applied.now;
    match &applied.op {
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

fn as_oracle_error(error: StoreError) -> oracle::StoreError {
    match error {
        StoreError::InvariantViolation(m) => oracle::StoreError::InvariantViolation(m),
        StoreError::ClaimConflict(m) => oracle::StoreError::ClaimConflict(m),
        StoreError::NotFound(m) => oracle::StoreError::NotFound(m),
        StoreError::Storage(m) => oracle::StoreError::Storage(m),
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

fn check_claims_as_of(store: &GraphStore, graph: &GraphState, as_of: i64) {
    let claims = store.active_claims(as_of).expect("active_claims");
    let claim_rows: Vec<_> = claims.iter().map(as_oracle_claim).collect();
    assert_eq!(claim_rows, graph.active_claims(as_of), "as_of {as_of}");
    assert!(
        claims
            .iter()
            .all(|c| c.kind == "lease" && c.expires_at > as_of)
    );
    assert!(distinct(claims.iter().map(|c| c.claim_id).collect()));
    if as_of >= graph.last_recorded_at() {
        assert!(
            distinct(claims.iter().map(|c| &c.node_id).collect()),
            "two leases on a node as_of {as_of}"
        );
    }
}

fn check_graph(nodes: &[NodeRow], edges: &[EdgeRow]) {
    assert!(nodes.iter().all(|n| n.kind != "retired"));
    assert!(distinct(
        nodes.iter().map(|n| (&n.node_id, &n.kind)).collect()
    ));
    assert!(distinct(edges.iter().map(|e| &e.edge_id).collect()));
    let live = |id: &String| nodes.iter().any(|n| &n.node_id == id);
    for edge in edges {
        assert_ne!(edge.kind, "retired");
        assert!(
            live(&edge.src_node_id) && live(&edge.dst_node_id),
            "dangling {edge:?}"
        );
    }
}

struct StoreUnderTest;

impl StateMachineTest for StoreUnderTest {
    type SystemUnderTest = GraphStore;
    type Reference = Model;

    fn init_test(_: &Model) -> GraphStore {
        GraphStore::open_in_memory().expect("open_in_memory")
    }

    fn apply(mut store: GraphStore, model: &Model, _: Step) -> GraphStore {
        let applied = model.last.as_ref().expect("the model applied this step");
        let before = clock_and_version(&store);
        let got = run(&mut store, applied)
            .map(|event_id| event_id.0)
            .map_err(as_oracle_error);
        assert_eq!(got, applied.expected, "{applied:?}");
        check_step(before, clock_and_version(&store), applied);
        store
    }

    fn check_invariants(store: &GraphStore, model: &Model) {
        let graph = &model.graph;
        let (nodes, edges) = check_reads(store, graph);
        check_graph(&nodes, &edges);
        let clock = graph.last_recorded_at();
        let probe = model.last.as_ref().map_or(0, |applied| applied.probe);
        check_claims_as_of(store, graph, clock);
        check_claims_as_of(store, graph, clock + probe);
    }
}

prop_state_machine! {
    #![proptest_config(Config {
        cases: 256,
        failure_persistence: Some(Box::new(FileFailurePersistence::Direct(
            "proptest-regressions/differential.txt",
        ))),
        ..Config::default()
    })]

    #[test]
    fn store_agrees_with_oracle(sequential 1..80 => StoreUnderTest);
}
