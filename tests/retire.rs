use flygraph_core::{Change, EventId, GraphStore, LEASE_KIND, RETIRED_KIND, StoreError, Uuid};
use proptest::prelude::*;

const NODES: [&str; 4] = ["a", "b", "c", "d"];
const EDGES: [&str; 3] = ["ab", "bc", "cd"];
const KINDS: [&str; 3] = ["node", "link", "task"];

#[derive(Clone, Debug)]
enum Setup {
    AddKind {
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
        claim: u128,
    },
    RetireNode {
        node_id: String,
    },
    RetireEdge {
        edge_id: String,
        src: String,
        dst: String,
    },
}

fn apply_setup(store: &mut GraphStore, now: i64, op: &Setup) -> Result<EventId, StoreError> {
    match op {
        Setup::AddKind { kind } => store.add_kind(now, kind),
        Setup::RecordNode {
            node_id,
            kind,
            value,
        } => store.record_node(now, node_id, kind, value.as_deref()),
        Setup::RecordEdge {
            edge_id,
            src,
            dst,
            kind,
        } => store.record_edge(now, edge_id, src, dst, kind),
        Setup::AcquireClaim { node_id, claim } => {
            store.acquire_claim(now, node_id, "alice", now + 50, Uuid::from_u128(*claim))
        }
        Setup::RetireNode { node_id } => store.retire_node(now, node_id),
        Setup::RetireEdge { edge_id, src, dst } => store.retire_edge(now, edge_id, src, dst),
    }
}

fn snapshot(store: &GraphStore) -> Result<Vec<String>, StoreError> {
    let now = store.last_recorded_at()?;
    let mut rows = vec![
        format!("clock:{now}"),
        format!("vocab:{:?}", store.vocabulary()?),
        format!("nodes:{:?}", store.active_nodes()?),
        format!("edges:{:?}", store.active_edges()?),
        format!("claims:{:?}", store.active_claims(now)?),
        format!("events:{:?}", store.events_after(EventId(0), u32::MAX)?),
    ];
    for node in NODES {
        rows.push(format!("node:{node}:{:?}", store.active_node(node)?));
        rows.push(format!("lease:{node}:{:?}", store.active_lease(node, now)?));
        rows.push(format!("from:{node}:{:?}", store.edges_from(node)?));
        rows.push(format!("to:{node}:{:?}", store.edges_to(node)?));
        rows.push(format!("nh:{node}:{:?}", store.node_history(node)?));
        rows.push(format!("ch:{node}:{:?}", store.claim_history(node)?));
        rows.push(format!(
            "kinds:{node}:{:?}",
            store.nodes_by_kinds(&["node"], &[], u32::MAX)?
        ));
        rows.push(format!(
            "free:{node}:{:?}",
            store.unclaimed_nodes(&["node"], &[], now, u32::MAX)?
        ));
    }
    for edge in EDGES {
        rows.push(format!("edge:{edge}:{:?}", store.active_edge(edge)?));
    }
    Ok(rows)
}

fn same_result(
    left: &Result<EventId, StoreError>,
    right: &Result<EventId, StoreError>,
) -> Result<(), TestCaseError> {
    prop_assert_eq!(left, right);
    Ok(())
}

fn play(history: &[Setup]) -> (GraphStore, GraphStore) {
    let mut helper = GraphStore::open_in_memory().expect("helper");
    let mut record = GraphStore::open_in_memory().expect("record");
    for kind in KINDS {
        helper.add_kind(1, kind).expect("kind");
        record.add_kind(1, kind).expect("kind");
    }
    for (index, op) in history.iter().enumerate() {
        let now = 2 + index as i64;
        let left = apply_setup(&mut helper, now, op);
        let right = apply_setup(&mut record, now, op);
        assert_eq!(left, right);
    }
    (helper, record)
}

fn setup_strategy() -> impl Strategy<Value = Setup> {
    let node = prop::sample::select(&NODES[..]).prop_map(str::to_string);
    let edge = prop::sample::select(&EDGES[..]).prop_map(str::to_string);
    let kind = prop::sample::select(&KINDS[..]).prop_map(str::to_string);
    prop_oneof![
        kind.clone().prop_map(|kind| Setup::AddKind { kind }),
        (node.clone(), kind.clone(), prop::option::of("[ab]{1,3}")).prop_map(
            |(node_id, kind, value)| Setup::RecordNode {
                node_id,
                kind,
                value,
            }
        ),
        (edge.clone(), node.clone(), node.clone(), kind).prop_map(|(edge_id, src, dst, kind)| {
            Setup::RecordEdge {
                edge_id,
                src,
                dst,
                kind,
            }
        }),
        (node.clone(), 1u128..12)
            .prop_map(|(node_id, claim)| Setup::AcquireClaim { node_id, claim }),
        node.prop_map(|node_id| Setup::RetireNode { node_id }),
        (
            edge,
            prop::sample::select(&NODES[..]).prop_map(str::to_string),
            prop::sample::select(&NODES[..]).prop_map(str::to_string),
        )
            .prop_map(|(edge_id, src, dst)| Setup::RetireEdge { edge_id, src, dst }),
    ]
}

#[test]
fn reserved_kind_constants_match_seed_names() {
    assert_eq!(RETIRED_KIND, "flygraph:retired");
    assert_eq!(LEASE_KIND, "flygraph:lease");
    let store = GraphStore::open_in_memory().expect("open");
    assert_eq!(
        store.vocabulary().expect("vocabulary").kinds,
        [LEASE_KIND, RETIRED_KIND]
    );
}

fn seeded_pair() -> (GraphStore, GraphStore) {
    let mut helper = GraphStore::open_in_memory().expect("helper");
    let mut record = GraphStore::open_in_memory().expect("record");
    seed_graph(&mut helper);
    seed_graph(&mut record);
    (helper, record)
}

fn seed_graph(store: &mut GraphStore) {
    store.add_kind(1, "node").expect("node");
    store.add_kind(1, "link").expect("link");
    store.record_node(1, "a", "node", None).expect("a");
    store.record_node(1, "b", "node", None).expect("b");
    store.record_edge(2, "ab", "a", "b", "link").expect("edge");
    store
        .acquire_claim(3, "a", "alice", 80, Uuid::from_u128(1))
        .expect("lease");
}

fn assert_same_stores(helper: &GraphStore, record: &GraphStore) {
    assert_eq!(
        snapshot(helper).expect("helper"),
        snapshot(record).expect("record")
    );
}

#[test]
fn retire_unknown_node_matches_record_node() {
    let (mut helper, mut record) = seeded_pair();
    let left = helper.retire_node(4, "ghost");
    let right = record.record_node(4, "ghost", RETIRED_KIND, None);
    assert_eq!(left, right);
    assert!(matches!(left, Err(StoreError::NotFound(_))));
    assert_same_stores(&helper, &record);
}

#[test]
fn retire_edge_wrong_endpoint_matches_record_edge() {
    let (mut helper, mut record) = seeded_pair();
    let left = helper.retire_edge(4, "ab", "b", "a");
    let right = record.record_edge(4, "ab", "b", "a", RETIRED_KIND);
    assert_eq!(left, right);
    assert!(matches!(left, Err(StoreError::InvariantViolation(_))));
    assert_same_stores(&helper, &record);
}

#[test]
fn retire_unknown_edge_matches_record_edge() {
    let (mut helper, mut record) = seeded_pair();
    let left = helper.retire_edge(4, "zz", "a", "b");
    let right = record.record_edge(4, "zz", "a", "b", RETIRED_KIND);
    assert_eq!(left, right);
    assert_same_stores(&helper, &record);
}

#[test]
fn retire_active_edge_and_leased_node_match_record() {
    let (mut helper, mut record) = seeded_pair();
    let left_edge = helper.retire_edge(5, "ab", "a", "b").expect("retire edge");
    let right_edge = record
        .record_edge(5, "ab", "a", "b", RETIRED_KIND)
        .expect("record edge");
    assert_eq!(left_edge, right_edge);
    assert_eq!(helper.active_edge("ab").expect("edge"), None);

    let left_node = helper.retire_node(6, "a").expect("retire leased node");
    let right_node = record
        .record_node(6, "a", RETIRED_KIND, None)
        .expect("record leased node");
    assert_eq!(left_node, right_node);
    assert!(helper.active_node("a").expect("a").is_empty());
    assert_eq!(helper.active_lease("a", 6).expect("lease"), None);
    assert_same_stores(&helper, &record);

    let last = helper
        .events_after(EventId(0), u32::MAX)
        .expect("events")
        .into_iter()
        .rev()
        .find_map(|recorded| match recorded.row {
            Change::Node(row) if row.node_id == "a" => Some(row.kind),
            _ => None,
        });
    assert_eq!(last.as_deref(), Some(RETIRED_KIND));
}

#[test]
fn retire_already_retired_node_and_edge_match_record() {
    let (mut helper, mut record) = seeded_pair();
    helper.retire_edge(5, "ab", "a", "b").expect("retire edge");
    record
        .record_edge(5, "ab", "a", "b", RETIRED_KIND)
        .expect("record edge");
    helper.retire_node(6, "a").expect("retire node");
    record
        .record_node(6, "a", RETIRED_KIND, None)
        .expect("record node");

    let left_node = helper.retire_node(7, "a");
    let right_node = record.record_node(7, "a", RETIRED_KIND, None);
    assert_eq!(left_node, right_node);
    assert!(matches!(left_node, Err(StoreError::InvariantViolation(_))));

    let left_edge = helper.retire_edge(8, "ab", "a", "b");
    let right_edge = record.record_edge(8, "ab", "a", "b", RETIRED_KIND);
    assert_eq!(left_edge, right_edge);
    assert_same_stores(&helper, &record);
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 64,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn retire_node_matches_record_node(
        history in prop::collection::vec(setup_strategy(), 0..16),
        node_id in prop::sample::select(&NODES[..]).prop_map(str::to_string),
        now in 20i64..40,
    ) {
        let (mut helper, mut record) = play(&history);
        let left = helper.retire_node(now, &node_id);
        let right = record.record_node(now, &node_id, RETIRED_KIND, None);
        same_result(&left, &right)?;
        prop_assert_eq!(snapshot(&helper).expect("helper"), snapshot(&record).expect("record"));
    }

    #[test]
    fn retire_edge_matches_record_edge(
        history in prop::collection::vec(setup_strategy(), 0..16),
        edge_id in prop::sample::select(&EDGES[..]).prop_map(str::to_string),
        src in prop::sample::select(&NODES[..]).prop_map(str::to_string),
        dst in prop::sample::select(&NODES[..]).prop_map(str::to_string),
        now in 20i64..40,
    ) {
        let (mut helper, mut record) = play(&history);
        let left = helper.retire_edge(now, &edge_id, &src, &dst);
        let right = record.record_edge(now, &edge_id, &src, &dst, RETIRED_KIND);
        same_result(&left, &right)?;
        prop_assert_eq!(snapshot(&helper).expect("helper"), snapshot(&record).expect("record"));
    }
}
