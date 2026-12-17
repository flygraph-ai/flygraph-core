#[allow(clippy::cognitive_complexity)]
mod oracle;

use flygraph_core::{ClaimRow, EdgeRow, EventId, GraphStore, NodeRow, StoreError};
use oracle::{GraphState, WriteOp};
use proptest::prelude::*;
use proptest::sample::select;
use proptest::test_runner::{Config, FileFailurePersistence};
use proptest_state_machine::{ReferenceStateMachine, StateMachineTest, prop_state_machine};
use uuid::Uuid;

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
    omit: bool,
}

#[derive(Clone, Debug)]
struct Applied {
    now: i64,
    op: WriteOp,
    omit: bool,
    expected: Result<i64, oracle::StoreError>,
}

#[derive(Clone, Debug)]
struct Model {
    graph: GraphState,
    last: Option<Applied>,
}

fn stand_in(graph: &GraphState) -> String {
    Uuid::from_u128(1 << 64 | graph.events.len() as u128).to_string()
}

fn resolve(step: &Step, graph: &GraphState, now: i64) -> WriteOp {
    let mut op = step.op.clone();
    if let WriteOp::AcquireClaim {
        expires_at: t,
        claim_id: id,
        ..
    }
    | WriteOp::TransferClaim {
        new_expires_at: t,
        new_claim_id: id,
        ..
    } = &mut op
    {
        *t += now;
        if step.omit {
            *id = stand_in(graph);
        }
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
        (-3i64..=5, op, proptest::bool::weighted(0.4))
            .prop_map(|(dt, op, omit)| Step { dt, op, omit })
            .boxed()
    }

    fn apply(mut model: Model, step: &Step) -> Model {
        let now = model.graph.last_recorded_at() + step.dt;
        let op = resolve(step, &model.graph, now);
        let expected = model.graph.apply(now, op.clone());
        model.last = Some(Applied {
            now,
            op,
            omit: step.omit,
            expected,
        });
        model
    }
}

struct Sut {
    store: GraphStore,
    generated: Vec<(String, Uuid)>,
}

fn uuid(generated: &[(String, Uuid)], claim_id: &str) -> Uuid {
    match generated.iter().find(|(stand_in, _)| stand_in == claim_id) {
        Some((_, real)) => *real,
        None => Uuid::parse_str(claim_id).expect("generated claim ids are UUIDs"),
    }
}

fn oracle_id(generated: &[(String, Uuid)], claim_id: Uuid) -> String {
    match generated.iter().find(|(_, real)| *real == claim_id) {
        Some((stand_in, _)) => stand_in.clone(),
        None => claim_id.to_string(),
    }
}

fn omitted_id(applied: &Applied) -> Option<&str> {
    match &applied.op {
        WriteOp::AcquireClaim { claim_id, .. }
        | WriteOp::TransferClaim {
            new_claim_id: claim_id,
            ..
        } if applied.omit => Some(claim_id),
        _ => None,
    }
}

fn learn(sut: &mut Sut, event_id: i64, stand_in: &str) {
    let claims = sut.store.active_claims().expect("active_claims");
    let lease = claims
        .iter()
        .find(|c| c.event_id.0 == event_id)
        .expect("the new lease is active");
    assert_eq!(lease.claim_id.get_version_num(), 4, "generated id is v4");
    sut.generated.push((stand_in.to_string(), lease.claim_id));
}

fn run(sut: &mut Sut, applied: &Applied) -> Result<EventId, StoreError> {
    let Sut { store, generated } = sut;
    let supplied = |claim_id: &str| (!applied.omit).then(|| uuid(generated, claim_id));
    match &applied.op {
        WriteOp::AddKind { kind } => store.add_kind(kind),
        WriteOp::RetireKind { kind } => store.retire_kind(kind),
        WriteOp::RecordNode {
            node_id,
            kind,
            value,
        } => store.record_node(node_id, kind, value.as_deref()),
        WriteOp::RecordEdge {
            edge_id,
            src,
            dst,
            kind,
        } => store.record_edge(edge_id, src, dst, kind),
        WriteOp::AcquireClaim {
            node_id,
            holder,
            expires_at,
            claim_id,
        } => store.acquire_claim(node_id, holder, *expires_at, supplied(claim_id)),
        WriteOp::RetireClaim { claim_id } => store.retire_claim(uuid(generated, claim_id)),
        WriteOp::TransferClaim {
            old_claim_id,
            new_holder,
            new_expires_at,
            new_claim_id,
        } => store.transfer_claim(
            uuid(generated, old_claim_id),
            new_holder,
            *new_expires_at,
            supplied(new_claim_id),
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

fn as_oracle_claim(generated: &[(String, Uuid)], row: &ClaimRow) -> oracle::ClaimRow {
    oracle::ClaimRow {
        event_id: row.event_id.0,
        claim_id: oracle_id(generated, row.claim_id),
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

fn check_reads(sut: &Sut, graph: &GraphState) -> (Vec<NodeRow>, Vec<EdgeRow>, Vec<ClaimRow>) {
    let store = &sut.store;
    let clock = store.last_recorded_at().expect("event_clock");
    assert_eq!(clock, graph.last_recorded_at());
    let vocabulary = store.vocabulary().expect("vocabulary");
    assert_eq!(vocabulary.version as u64, graph.vocab_version());
    assert_eq!(vocabulary.kinds, graph.active_vocabulary());
    let nodes = store.active_nodes().expect("active_nodes");
    let edges = store.active_edges().expect("active_edges");
    let claims = store.active_claims().expect("active_claims");
    let node_rows: Vec<_> = nodes.iter().map(as_oracle_node).collect();
    let edge_rows: Vec<_> = edges.iter().map(as_oracle_edge).collect();
    let claim_rows: Vec<_> = claims
        .iter()
        .map(|row| as_oracle_claim(&sut.generated, row))
        .collect();
    assert_eq!(node_rows, graph.active_nodes());
    assert_eq!(edge_rows, graph.active_edges());
    assert_eq!(claim_rows, graph.active_claims(clock));
    (nodes, edges, claims)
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

fn check_claims(claims: &[ClaimRow], clock: i64) {
    assert!(
        claims
            .iter()
            .all(|c| c.kind == "lease" && c.expires_at > clock)
    );
    assert!(
        distinct(claims.iter().map(|c| &c.node_id).collect()),
        "two leases on a node"
    );
    assert!(distinct(claims.iter().map(|c| c.claim_id).collect()));
}

struct StoreUnderTest;

impl StateMachineTest for StoreUnderTest {
    type SystemUnderTest = Sut;
    type Reference = Model;

    fn init_test(_: &Model) -> Sut {
        Sut {
            store: GraphStore::open_in_memory().expect("open_in_memory"),
            generated: Vec::new(),
        }
    }

    fn apply(mut sut: Sut, model: &Model, _: Step) -> Sut {
        let applied = model.last.as_ref().expect("the model applied this step");
        let before = clock_and_version(&sut.store);
        sut.store.set_now(Some(applied.now));
        let got = run(&mut sut, applied)
            .map(|event_id| event_id.0)
            .map_err(as_oracle_error);
        assert_eq!(got, applied.expected, "{applied:?}");
        if let (Ok(event_id), Some(stand_in)) = (&got, omitted_id(applied)) {
            learn(&mut sut, *event_id, stand_in);
        }
        check_step(before, clock_and_version(&sut.store), applied);
        sut
    }

    fn check_invariants(sut: &Sut, model: &Model) {
        let (nodes, edges, claims) = check_reads(sut, &model.graph);
        check_graph(&nodes, &edges);
        check_claims(&claims, model.graph.last_recorded_at());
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
