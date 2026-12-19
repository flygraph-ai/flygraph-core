# flygraph-core

This crate stores an append-only, event-sourced graph in SQLite.
WAL mode creates `-wal` and `-shm` sidecar files beside the database file.
Every behaviour below is an example that `cargo test` runs.

## Technical Names and Technical Verbs

Use these names and verbs with one meaning.

| Technical Name | Meaning |
|---|---|
| `GraphStore` | The write boundary of one store |
| Event | One append-only change with an event ID and a recorded time |
| Node | An entity that carries kinds |
| Edge | A directed link from one node to another node |
| Kind | A label from the vocabulary |
| Claim | A time-limited lease on one node |
| Vocabulary | The set of kinds that a node or an edge can use |
| `StoreError` | The error type of every public method |

| Technical Verb | Meaning |
|---|---|
| open | Create a store or load a store that this library wrote |
| add | Put a new kind in the vocabulary |
| retire | End a kind, a node, an edge, or a lease for good |
| record | Append a node row or an edge row |
| acquire | Take a lease on a node |
| transfer | Replace a live lease in one event |
| read | Return rows from the store |

## Open a store

A new store holds Event 1 at time 0 and the two seed kinds, the library's own words under the prefix `flygraph:`.

```rust
use flygraph_core::{GraphStore, VocabState};

let store = GraphStore::open_in_memory()?;
assert_eq!(store.last_recorded_at()?, 0);
assert_eq!(
    store.vocabulary()?,
    VocabState {
        version: 1,
        kinds: vec!["flygraph:lease".into(), "flygraph:retired".into()],
    }
);
# Ok::<(), flygraph_core::StoreError>(())
```

`open` creates the file when it is missing and re-opens a store it wrote with every row as it was. A file that is not a store is refused and left as it is.

```rust
use flygraph_core::{EventId, GraphStore, StoreError, Uuid};

let dir = std::env::temp_dir().join(format!("flygraph-guide-{}", Uuid::new_v4()));
std::fs::create_dir_all(&dir).expect("temp dir");
let path = dir.join("graph.db");

let mut store = GraphStore::open(&path)?;
store.add_kind(10, "node")?;
store.record_node(10, "a", "node", Some("alpha"))?;
let written = store.events_after(EventId(0), u32::MAX)?;
drop(store);

let store = GraphStore::open(&path)?;
assert_eq!(store.events_after(EventId(0), u32::MAX)?, written);
assert_eq!(store.vocabulary()?.kinds, ["node", "flygraph:lease", "flygraph:retired"]);
assert_eq!(store.active_nodes()?.len(), 1);
assert_eq!(store.last_recorded_at()?, 10);
drop(store);

let notes = dir.join("notes.txt");
std::fs::write(&notes, "not a store").expect("write notes");
let refused = GraphStore::open(&notes).unwrap_err();
assert!(matches!(refused, StoreError::Storage(_)));
assert_eq!(std::fs::read_to_string(&notes).expect("read notes"), "not a store");
std::fs::remove_dir_all(&dir).expect("clean up");
# Ok::<(), flygraph_core::StoreError>(())
```

## Time

Every write takes the current time and returns the id of the event it appended. The store keeps the latest time it has been given and never moves back. The unit is the caller's: use one unit for `now` and `expires_at`.

```rust
use flygraph_core::{EventId, GraphStore};

let mut store = GraphStore::open_in_memory()?;
assert_eq!(store.add_kind(100, "node")?, EventId(2));
assert_eq!(store.last_recorded_at()?, 100);

assert_eq!(store.record_node(40, "a", "node", None)?, EventId(3));
assert_eq!(store.last_recorded_at()?, 100);
# Ok::<(), flygraph_core::StoreError>(())
```

## Vocabulary

A kind must be in the vocabulary before a node or edge can use it, and a new store has only the seed kinds. Adding or retiring a kind raises the version by one. A kind is added once, and a retired kind cannot come back.

```rust
use flygraph_core::GraphStore;

let mut store = GraphStore::open_in_memory()?;
let unknown = store.record_node(1, "a", "task", None).unwrap_err();
assert_eq!(unknown.to_string(), "INVARIANT: kind unknown or retired");

store.add_kind(2, "task")?;
assert_eq!(store.vocabulary()?.version, 2);
assert_eq!(store.vocabulary()?.kinds, ["task", "flygraph:lease", "flygraph:retired"]);
store.record_node(3, "a", "task", None)?;
let twice = store.add_kind(3, "task").unwrap_err();
assert_eq!(twice.to_string(), "INVARIANT: kind already exists");

store.retire_kind(4, "task")?;
assert_eq!(store.vocabulary()?.version, 3);
assert_eq!(store.vocabulary()?.kinds, ["flygraph:lease", "flygraph:retired"]);

let again = store.add_kind(5, "task").unwrap_err();
assert_eq!(again.to_string(), "INVARIANT: cannot re-add retired kind");
# Ok::<(), flygraph_core::StoreError>(())
```

## Reserved names

Every name that starts with `flygraph:` belongs to the library.
A new store holds two of them, `flygraph:retired` and `flygraph:lease`.
Neither seed kind can be retired, and no name with the prefix can be added.
The prefix match is exact, so `flygraph` and `Flygraph:x` are ordinary names.
The bare word `retired` is also ordinary: a row of that kind can carry a value and retires nothing.
In version 0.5.0 the seed kind `flygraph:lease` stays active, so a node or an edge can still use that kind as a label.

```rust
use flygraph_core::{GraphStore, StoreError};

let mut store = GraphStore::open_in_memory()?;
assert_eq!(store.vocabulary()?.kinds, ["flygraph:lease", "flygraph:retired"]);

for name in ["flygraph:anything", "flygraph:", "flygraph:retired"] {
    let reserved = store.add_kind(1, name).unwrap_err();
    assert_eq!(
        reserved,
        StoreError::InvariantViolation("INVARIANT: kind name is reserved".into())
    );
}
for seed in ["flygraph:retired", "flygraph:lease"] {
    let locked = store.retire_kind(1, seed).unwrap_err();
    assert_eq!(locked.to_string(), "INVARIANT: seed kind is permanently locked");
}
let unknown = store.retire_kind(1, "flygraph:anything").unwrap_err();
assert_eq!(unknown.to_string(), "NOT_FOUND: unknown kind");
assert_eq!(store.vocabulary()?.version, 1);

for name in ["flygraph", "Flygraph:x", "retired"] {
    store.add_kind(2, name)?;
}
assert_eq!(
    store.vocabulary()?.kinds,
    ["retired", "Flygraph:x", "flygraph", "flygraph:lease", "flygraph:retired"]
);

store.record_node(3, "a", "retired", Some("still here"))?;
assert_eq!(store.active_node("a")?.len(), 1);
store.record_node(4, "a", "flygraph:retired", None)?;
assert!(store.active_node("a")?.is_empty());

store.add_kind(5, "node")?;
store.record_node(5, "b", "node", None)?;
store.record_node(5, "c", "node", None)?;
store.record_node(5, "b", "flygraph:lease", Some("label"))?;
store.record_edge(5, "bc", "b", "c", "flygraph:lease")?;
assert_eq!(store.active_node("b")?.len(), 2);
assert_eq!(store.active_edge("bc")?.expect("edge").kind, "flygraph:lease");
# Ok::<(), flygraph_core::StoreError>(())
```

## Nodes

A node carries one optional text value per kind, and the latest write for a kind wins. `active_nodes` returns rows newest first. Recording the kind `flygraph:retired` with no value retires the whole node for good.

```rust
use flygraph_core::{GraphStore, NodeRow};

let mut store = GraphStore::open_in_memory()?;
store.add_kind(1, "node")?;
store.add_kind(1, "task")?;
store.record_node(2, "a", "node", Some("first"))?;
let task = store.record_node(3, "a", "task", None)?;
let latest = store.record_node(4, "a", "node", Some("second"))?;

assert_eq!(
    store.active_nodes()?,
    [
        NodeRow {
            event_id: latest,
            node_id: "a".into(),
            kind: "node".into(),
            value: Some("second".into()),
        },
        NodeRow {
            event_id: task,
            node_id: "a".into(),
            kind: "task".into(),
            value: None,
        },
    ]
);

let valued = store.record_node(5, "a", "flygraph:retired", Some("bye")).unwrap_err();
assert_eq!(valued.to_string(), "INVARIANT: node retirement value must be None");
store.record_node(5, "a", "flygraph:retired", None)?;
assert!(store.active_nodes()?.is_empty());

let gone = store.record_node(6, "a", "node", None).unwrap_err();
assert_eq!(gone.to_string(), "INVARIANT: node is permanently retired");
# Ok::<(), flygraph_core::StoreError>(())
```

## Edges

An edge joins two existing nodes. Retiring it means recording the kind `flygraph:retired` with the same two endpoints. An edge whose endpoint has been retired is no longer active.

```rust
use flygraph_core::{EdgeRow, GraphStore};

let mut store = GraphStore::open_in_memory()?;
store.add_kind(1, "node")?;
store.add_kind(1, "link")?;
for node in ["a", "b", "c"] {
    store.record_node(1, node, "node", None)?;
}
let ab = store.record_edge(2, "ab", "a", "b", "link")?;
let ac = store.record_edge(2, "ac", "a", "c", "link")?;
assert_eq!(
    store.active_edges()?,
    [
        EdgeRow {
            event_id: ac,
            edge_id: "ac".into(),
            src_node_id: "a".into(),
            dst_node_id: "c".into(),
            kind: "link".into(),
        },
        EdgeRow {
            event_id: ab,
            edge_id: "ab".into(),
            src_node_id: "a".into(),
            dst_node_id: "b".into(),
            kind: "link".into(),
        },
    ]
);

let dangling = store.record_edge(3, "ax", "a", "x", "link").unwrap_err();
assert_eq!(dangling.to_string(), "NOT_FOUND: edge endpoint node does not exist");

let reversed = store.record_edge(4, "ab", "b", "a", "flygraph:retired").unwrap_err();
assert_eq!(reversed.to_string(), "INVARIANT: edge retirement endpoints mismatch");
store.record_edge(4, "ab", "a", "b", "flygraph:retired")?;
assert_eq!(store.active_edges()?.len(), 1);

store.record_node(5, "c", "flygraph:retired", None)?;
assert!(store.active_edges()?.is_empty());
# Ok::<(), flygraph_core::StoreError>(())
```

## Claims

A claim is a lease on a node that the caller names with a fresh `Uuid`. A node holds one active lease at a time, and a lease is active until it is retired or the time reaches its `expires_at`.

```rust
use flygraph_core::{ClaimRow, GraphStore, StoreError, Uuid};

let mut store = GraphStore::open_in_memory()?;
store.add_kind(100, "node")?;
store.record_node(100, "job", "node", None)?;

let first = Uuid::new_v4();
let acquired = store.acquire_claim(100, "job", "alice", 160, first)?;
let taken = store.acquire_claim(110, "job", "bob", 170, Uuid::new_v4()).unwrap_err();
assert_eq!(
    taken,
    StoreError::ClaimConflict("CONFLICT: node already holds an active lease".into())
);

assert_eq!(
    store.active_claims(110)?,
    [ClaimRow {
        event_id: acquired,
        claim_id: first,
        node_id: "job".into(),
        holder: "alice".into(),
        kind: "flygraph:lease".into(),
        expires_at: 160,
    }]
);
assert_eq!(store.active_claims(159)?.len(), 1);
assert!(store.active_claims(160)?.is_empty());
# Ok::<(), flygraph_core::StoreError>(())
```

Once a lease has expired the node can be claimed again. `transfer_claim` replaces a live lease with a new one in a single event, for renewal or handover. `retire_claim` ends a lease early.

```rust
use flygraph_core::{GraphStore, Uuid};

let mut store = GraphStore::open_in_memory()?;
store.add_kind(100, "node")?;
store.record_node(100, "job", "node", None)?;
store.acquire_claim(100, "job", "alice", 160, Uuid::new_v4())?;

let second = Uuid::new_v4();
store.acquire_claim(160, "job", "bob", 220, second)?;

let third = Uuid::new_v4();
store.transfer_claim(170, second, "carol", 260, third)?;
let claims = store.active_claims(170)?;
assert_eq!(claims.len(), 1);
assert_eq!((claims[0].claim_id, claims[0].holder.as_str()), (third, "carol"));

let reused = store.transfer_claim(180, third, "dave", 300, second).unwrap_err();
assert_eq!(reused.to_string(), "INVARIANT: new_claim_id must be fresh");

store.retire_claim(190, third)?;
assert!(store.active_claims(190)?.is_empty());

let twice = store.retire_claim(200, third).unwrap_err();
assert_eq!(twice.to_string(), "INVARIANT: claim already retired");
# Ok::<(), flygraph_core::StoreError>(())
```

## One node, edge or lease

`active_node` returns the active rows of one node, `active_edge` one active edge, and `active_lease` the lease on a node at a time. An id the store does not hold is not an error: the read returns nothing. Retiring a node does not end a lease on it.

```rust
use flygraph_core::{GraphStore, Uuid};

let mut store = GraphStore::open_in_memory()?;
for kind in ["node", "link", "task"] {
    store.add_kind(1, kind)?;
}
store.record_node(2, "a", "node", Some("alpha"))?;
store.record_node(3, "a", "task", None)?;
store.record_node(4, "b", "node", None)?;
store.record_edge(5, "ab", "a", "b", "link")?;
let claim = Uuid::new_v4();
store.acquire_claim(6, "a", "alice", 60, claim)?;

let rows = store.active_node("a")?;
assert_eq!(rows.len(), 2);
assert_eq!((rows[0].kind.as_str(), rows[0].value.as_deref()), ("task", None));
assert_eq!((rows[1].kind.as_str(), rows[1].value.as_deref()), ("node", Some("alpha")));

let edge = store.active_edge("ab")?.expect("an active edge");
assert_eq!((edge.src_node_id.as_str(), edge.dst_node_id.as_str()), ("a", "b"));

let lease = store.active_lease("a", 59)?.expect("a live lease");
assert_eq!((lease.claim_id, lease.holder.as_str()), (claim, "alice"));
assert_eq!(store.active_lease("a", 60)?, None);
assert_eq!(store.active_lease("b", 59)?, None);

assert!(store.active_node("ghost")?.is_empty());
assert_eq!(store.active_edge("ghost")?, None);
assert_eq!(store.active_lease("ghost", 59)?, None);

store.record_node(7, "b", "flygraph:retired", None)?;
assert!(store.active_node("b")?.is_empty());
assert_eq!(store.active_edge("ab")?, None);

store.record_node(8, "a", "flygraph:retired", None)?;
assert!(store.active_node("a")?.is_empty());
assert_eq!(store.active_lease("a", 59)?.map(|lease| lease.claim_id), Some(claim));
# Ok::<(), flygraph_core::StoreError>(())
```

## Nodes by kind

`nodes_by_kinds` returns the active rows of every node that carries all the kinds in the first list and none of the kinds in the second. The node written to most recently comes first, and the rows come in the order `active_nodes` gives them. The limit counts nodes, not rows, so a node is never split, and `u32::MAX` means no limit. A kind the vocabulary does not hold is not an error: no node carries it. A retired kind still matches the nodes that carry it.

```rust
use flygraph_core::{GraphStore, NodeRow};

fn cells(rows: &[NodeRow]) -> Vec<(&str, &str)> {
    rows.iter()
        .map(|row| (row.node_id.as_str(), row.kind.as_str()))
        .collect()
}

let mut store = GraphStore::open_in_memory()?;
for kind in ["node", "task", "done"] {
    store.add_kind(1, kind)?;
}
store.record_node(2, "a", "task", None)?;
store.record_node(3, "b", "task", None)?;
store.record_node(4, "a", "done", None)?;
store.record_node(5, "c", "node", None)?;

let tasks = store.nodes_by_kinds(&["task"], &[], u32::MAX)?;
assert_eq!(cells(&tasks), [("a", "done"), ("b", "task"), ("a", "task")]);

let open = store.nodes_by_kinds(&["task"], &["done"], u32::MAX)?;
assert_eq!(cells(&open), [("b", "task")]);

let newest = store.nodes_by_kinds(&["task"], &[], 1)?;
assert_eq!(cells(&newest), [("a", "done"), ("a", "task")]);

assert_eq!(store.nodes_by_kinds(&[], &[], u32::MAX)?, store.active_nodes()?);
assert!(store.nodes_by_kinds(&[], &[], 0)?.is_empty());
assert!(store.nodes_by_kinds(&["ghost"], &[], u32::MAX)?.is_empty());
assert_eq!(store.nodes_by_kinds(&[], &["ghost"], u32::MAX)?.len(), 4);

store.retire_kind(6, "done")?;
let finished = store.nodes_by_kinds(&["done"], &[], u32::MAX)?;
assert_eq!(cells(&finished), [("a", "done"), ("a", "task")]);
# Ok::<(), flygraph_core::StoreError>(())
```

## Unclaimed nodes

`unclaimed_nodes` uses the same kind filter as `nodes_by_kinds`.
The read leaves out every node that holds a live lease at `now`.
The read returns the oldest node first, by the first event ID of each node.
A later write on the same node does not change that order.
The read keeps the rows of one node together.
The limit counts nodes, and a retired node takes no place in the limit.
A returned node can take a lease at `now` or later, until another write claims or retires the node.

```rust
use flygraph_core::{GraphStore, NodeRow, Uuid};

fn cells(rows: &[NodeRow]) -> Vec<(&str, &str)> {
    rows.iter()
        .map(|row| (row.node_id.as_str(), row.kind.as_str()))
        .collect()
}

let mut store = GraphStore::open_in_memory()?;
store.add_kind(1, "node")?;
store.add_kind(1, "task")?;
store.record_node(2, "a", "task", None)?;
store.record_node(3, "b", "task", None)?;
store.record_node(4, "c", "task", None)?;
store.record_node(5, "b", "node", None)?;
store.record_node(6, "a", "task", Some("edited"))?;

let newest_first = store.nodes_by_kinds(&["task"], &[], u32::MAX)?;
assert_eq!(
    cells(&newest_first),
    [("a", "task"), ("b", "node"), ("c", "task"), ("b", "task")]
);
let oldest_first = store.unclaimed_nodes(&["task"], &[], 6, u32::MAX)?;
assert_eq!(
    cells(&oldest_first),
    [("a", "task"), ("b", "node"), ("b", "task"), ("c", "task")]
);

let next = store.unclaimed_nodes(&["task"], &[], 6, 1)?;
assert_eq!(cells(&next), [("a", "task")]);
store.acquire_claim(7, &next[0].node_id, "alice", 60, Uuid::new_v4())?;

let while_leased = store.unclaimed_nodes(&["task"], &[], 59, 1)?;
assert_eq!(cells(&while_leased), [("b", "node"), ("b", "task")]);
let after_expiry = store.unclaimed_nodes(&["task"], &[], 60, 1)?;
assert_eq!(cells(&after_expiry), [("a", "task")]);

store.record_node(8, "b", "flygraph:retired", None)?;
let skipping_retired = store.unclaimed_nodes(&["task"], &[], 59, 1)?;
assert_eq!(cells(&skipping_retired), [("c", "task")]);
# Ok::<(), flygraph_core::StoreError>(())
```

The order uses the first event ID of each node.
A write with an earlier `now` still records at the last recorded time.

```rust
use flygraph_core::{GraphStore, NodeRow};

fn ids(rows: &[NodeRow]) -> Vec<&str> {
    rows.iter().map(|row| row.node_id.as_str()).collect()
}

let mut store = GraphStore::open_in_memory()?;
store.add_kind(10, "task")?;
store.record_node(10, "a", "task", None)?;
store.record_node(1, "b", "task", None)?;
assert_eq!(store.last_recorded_at()?, 10);
assert_eq!(ids(&store.unclaimed_nodes(&["task"], &[], 10, u32::MAX)?), ["a", "b"]);
# Ok::<(), flygraph_core::StoreError>(())
```

## Neighbours

`edges_from` returns the active edges that leave a node and `edges_to` the active edges that arrive at it, newest first.

```rust
use flygraph_core::{EdgeRow, GraphStore};

fn ids(edges: &[EdgeRow]) -> Vec<&str> {
    edges.iter().map(|edge| edge.edge_id.as_str()).collect()
}

let mut store = GraphStore::open_in_memory()?;
store.add_kind(1, "node")?;
store.add_kind(1, "link")?;
for node in ["a", "b", "c"] {
    store.record_node(1, node, "node", None)?;
}
store.record_edge(2, "ab", "a", "b", "link")?;
store.record_edge(3, "ac", "a", "c", "link")?;
store.record_edge(4, "cb", "c", "b", "link")?;

assert_eq!(ids(&store.edges_from("a")?), ["ac", "ab"]);
assert_eq!(ids(&store.edges_to("b")?), ["cb", "ab"]);
assert!(store.edges_to("a")?.is_empty());
assert!(store.edges_from("ghost")?.is_empty());

store.record_edge(5, "ab", "c", "b", "link")?;
assert_eq!(ids(&store.edges_from("a")?), ["ac"]);
assert_eq!(ids(&store.edges_from("c")?), ["ab", "cb"]);

store.record_node(6, "c", "flygraph:retired", None)?;
assert!(store.edges_from("a")?.is_empty());
assert!(store.edges_to("b")?.is_empty());
# Ok::<(), flygraph_core::StoreError>(())
```

## History

`node_history` returns every row ever written for a node, newest first, including the rows a later write replaced and the retirement. Each is a `Recorded` row: the row, the id of its event and the time of that event. `claim_history` returns every lease on a node and every tombstone the same way. A transfer writes its two rows in one event, and here the new lease comes before the tombstone of the old one.

```rust
use flygraph_core::{GraphStore, NodeRow, Recorded, Uuid};

let mut store = GraphStore::open_in_memory()?;
store.add_kind(10, "node")?;
let draft = store.record_node(10, "job", "node", Some("draft"))?;
let edited = store.record_node(20, "job", "node", Some("final"))?;
let (old, new) = (Uuid::new_v4(), Uuid::new_v4());
let acquired = store.acquire_claim(30, "job", "alice", 90, old)?;
let transferred = store.transfer_claim(40, old, "bob", 120, new)?;
let retired = store.record_node(50, "job", "flygraph:retired", None)?;
assert!(store.active_node("job")?.is_empty());

let rows = store.node_history("job")?;
assert_eq!(
    rows[0],
    Recorded {
        event_id: retired,
        recorded_at: 50,
        row: NodeRow {
            event_id: retired,
            node_id: "job".into(),
            kind: "flygraph:retired".into(),
            value: None,
        },
    }
);
let values: Vec<_> = rows
    .iter()
    .map(|recorded| (recorded.event_id, recorded.recorded_at, recorded.row.value.as_deref()))
    .collect();
assert_eq!(
    values,
    [(retired, 50, None), (edited, 20, Some("final")), (draft, 10, Some("draft"))]
);

let claims = store.claim_history("job")?;
let leases: Vec<_> = claims
    .iter()
    .map(|recorded| {
        let claim = &recorded.row;
        (recorded.event_id, recorded.recorded_at, claim.claim_id, claim.kind.as_str())
    })
    .collect();
assert_eq!(
    leases,
    [
        (transferred, 40, new, "flygraph:lease"),
        (transferred, 40, old, "flygraph:retired"),
        (acquired, 30, old, "flygraph:lease"),
    ]
);

assert!(store.node_history("ghost")?.is_empty());
assert!(store.claim_history("ghost")?.is_empty());
# Ok::<(), flygraph_core::StoreError>(())
```

## Event log

`events_after` returns the rows written after an event id, oldest first, each a `Change` with the time of its event. The limit counts events, and the rows of an event stay together. To read on, pass the id of the last event returned. Within a transfer the log lists the tombstone before the new lease, the reverse of `claim_history`.

```rust
use flygraph_core::{Change, EventId, GraphStore, KindRow, Uuid};

let mut store = GraphStore::open_in_memory()?;
let added = store.add_kind(10, "task")?;
let recorded = store.record_node(20, "job", "task", None)?;
let (old, new) = (Uuid::new_v4(), Uuid::new_v4());
let acquired = store.acquire_claim(30, "job", "alice", 90, old)?;
let transferred = store.transfer_claim(40, old, "bob", 120, new)?;

let page = store.events_after(EventId(0), 2)?;
assert_eq!(page.len(), 3);
let seeds: Vec<_> = page[..2]
    .iter()
    .map(|seed| match &seed.row {
        Change::Kind(row) => (seed.event_id, seed.recorded_at, row.kind.as_str()),
        _ => unreachable!(),
    })
    .collect();
assert_eq!(
    seeds,
    [(EventId(1), 0, "flygraph:retired"), (EventId(1), 0, "flygraph:lease")]
);
assert_eq!((page[2].event_id, page[2].recorded_at), (added, 10));
assert_eq!(
    page[2].row,
    Change::Kind(KindRow {
        event_id: added,
        kind: "task".into(),
        version: 2,
        retired: false,
    })
);

let rest = store.events_after(page[2].event_id, u32::MAX)?;
let written: Vec<_> = rest
    .iter()
    .map(|change| match &change.row {
        Change::Kind(row) => (change.event_id, row.kind.as_str()),
        Change::Node(row) => (change.event_id, row.node_id.as_str()),
        Change::Edge(row) => (change.event_id, row.edge_id.as_str()),
        Change::Claim(row) => (change.event_id, row.kind.as_str()),
    })
    .collect();
assert_eq!(
    written,
    [
        (recorded, "job"),
        (acquired, "flygraph:lease"),
        (transferred, "flygraph:retired"),
        (transferred, "flygraph:lease"),
    ]
);
assert_eq!([page, rest].concat(), store.events_after(EventId(0), u32::MAX)?);
assert!(store.events_after(transferred, u32::MAX)?.is_empty());

let retired = store.retire_kind(50, "task")?;
let tail = store.events_after(transferred, u32::MAX)?;
assert_eq!(
    tail[0].row,
    Change::Kind(KindRow {
        event_id: retired,
        kind: "task".into(),
        version: 3,
        retired: true,
    })
);
# Ok::<(), flygraph_core::StoreError>(())
```

## A `now` before the last event

`active_lease`, `unclaimed_nodes`, and `active_claims` clamp `now`.
The effective time is `max(now, last recorded time)`.
A later `now` stays as given.
`claim_history` shows what the store held and when.

```rust
use flygraph_core::{GraphStore, Uuid};

let mut store = GraphStore::open_in_memory()?;
store.add_kind(10, "node")?;
store.record_node(10, "job", "node", None)?;
store.acquire_claim(10, "job", "alice", 12, Uuid::new_v4())?;
let later = Uuid::new_v4();
store.acquire_claim(15, "job", "bob", 20, later)?;
assert_eq!(store.last_recorded_at()?, 15);

let at_11 = store.active_claims(11)?;
assert_eq!(at_11.len(), 1);
assert_eq!((at_11[0].claim_id, at_11[0].holder.as_str()), (later, "bob"));
assert_eq!(at_11, store.active_claims(15)?);
assert_eq!(store.active_lease("job", 11)?, store.active_lease("job", 15)?);
assert!(store.unclaimed_nodes(&[], &[], 11, u32::MAX)?.is_empty());

assert_eq!(store.active_claims(19)?, at_11);
assert!(store.active_claims(20)?.is_empty());
assert_eq!(store.active_lease("job", 19)?.map(|lease| lease.claim_id), Some(later));
assert_eq!(store.active_lease("job", 20)?, None);
assert!(store.unclaimed_nodes(&[], &[], 19, u32::MAX)?.is_empty());
assert_eq!(store.unclaimed_nodes(&[], &[], 20, u32::MAX)?.len(), 1);

let first = store.claim_history("job")?.pop().expect("the first lease");
assert_eq!(
    (first.recorded_at, first.row.holder.as_str(), first.row.expires_at),
    (10, "alice", 12)
);
# Ok::<(), flygraph_core::StoreError>(())
```

A read at `now` answers what a write at `now` will find. A lease that had run out by the time of the last event is not reported at an earlier `now`: its node reads as free, and a claim on it at that `now` succeeds and is recorded at the time of the last event.

```rust
use flygraph_core::{GraphStore, Uuid};

let mut store = GraphStore::open_in_memory()?;
store.add_kind(10, "node")?;
store.record_node(10, "job", "node", None)?;
store.acquire_claim(10, "job", "alice", 15, Uuid::new_v4())?;
store.add_kind(20, "task")?;
assert_eq!(store.last_recorded_at()?, 20);

assert_eq!(store.active_lease("job", 12)?, None);
assert!(store.active_claims(12)?.is_empty());
let free = store.unclaimed_nodes(&[], &[], 12, u32::MAX)?;
assert_eq!(free.len(), 1);
assert_eq!(free[0].node_id, "job");

let next = Uuid::new_v4();
let acquired = store.acquire_claim(12, "job", "bob", 40, next)?;
let newest = &store.claim_history("job")?[0];
assert_eq!((newest.event_id, newest.recorded_at), (acquired, 20));
assert_eq!(store.active_lease("job", 12)?.map(|lease| lease.claim_id), Some(next));
assert!(store.unclaimed_nodes(&[], &[], 12, u32::MAX)?.is_empty());
# Ok::<(), flygraph_core::StoreError>(())
```

## Errors

Every failure is a `StoreError` whose message starts with the name of its kind. A failed write appends nothing.

```rust
use flygraph_core::{GraphStore, StoreError, Uuid};

let mut store = GraphStore::open_in_memory()?;

let invariant = store.add_kind(1, "flygraph:mine").unwrap_err();
assert_eq!(
    invariant,
    StoreError::InvariantViolation("INVARIANT: kind name is reserved".into())
);

let not_found = store.retire_claim(1, Uuid::new_v4()).unwrap_err();
assert_eq!(
    not_found,
    StoreError::NotFound("NOT_FOUND: unknown claim_id".into())
);

assert_eq!(store.last_recorded_at()?, 0);
assert_eq!(store.vocabulary()?.version, 1);

let storage = GraphStore::open("/no/such/directory/graph.db").unwrap_err();
assert!(matches!(storage, StoreError::Storage(_)));
assert!(storage.to_string().starts_with("STORAGE:"));
# Ok::<(), flygraph_core::StoreError>(())
```

## Guarantees and limits

This section states three tiers for version 0.5.0.
The examples below run under `cargo test`.

### Formally proved in Lean 4

Lean 4 proves internal consistency of the sequential `step` machine.
The model lives in `tests/flygraph-core.lean`.
The proofs cover append-only model steps and contiguous event IDs.
The proofs cover a monotonic clock and the `now` clamp.
The proofs cover vocabulary rules, reserved-prefix rules, and retirement rules.
The proofs cover one active lease per node.
The proofs cover every read definition and its order.

Lean does not prove direct-SQL enforcement.
The model abstracts away SQLite, WAL, triggers, the format stamp, `Storage` errors, and `i64` bounds.
A write at `now = i64::MAX` pins the monotonic clock.
Later leases cannot start, because `expires_at` must be greater than the recorded time.

```rust
use flygraph_core::{GraphStore, Uuid};

let mut store = GraphStore::open_in_memory()?;
store.add_kind(1, "node")?;
store.record_node(1, "job", "node", None)?;
store.add_kind(i64::MAX, "later")?;
assert_eq!(store.last_recorded_at()?, i64::MAX);
let pinned = store
    .acquire_claim(i64::MAX, "job", "alice", i64::MAX, Uuid::new_v4())
    .unwrap_err();
assert_eq!(pinned.to_string(), "INVARIANT: expires_at must be > recorded_at");
store.add_kind(0, "still")?;
assert_eq!(store.last_recorded_at()?, i64::MAX);
let later = store
    .acquire_claim(0, "job", "alice", i64::MAX, Uuid::new_v4())
    .unwrap_err();
assert_eq!(later.to_string(), "INVARIANT: expires_at must be > recorded_at");
# Ok::<(), flygraph_core::StoreError>(())
```

`cargo test` compares Lean traces with `tests/oracle/mod.rs`.
Property tests compare the oracle with `GraphStore`.

### Enforced by Rust and SQLite

`GraphStore` is the write boundary.
Triggers block `UPDATE` and `DELETE`.
`open` checks the format stamp.
WAL mode creates `-wal` and `-shm` sidecar files beside the database file.
Each write uses `BEGIN IMMEDIATE`.
`GraphStore` implements `Send`.
`GraphStore` implements `!Sync`.
Writes take `&mut self`.
The default busy timeout is about 5 seconds.
A locked write returns `StoreError::Storage("STORAGE: database is locked")`.
Each read statement is atomic.
`vocabulary()` wraps its two queries in one transaction.

```rust
use flygraph_core::{GraphStore, StoreError, Uuid};
use rusqlite::Connection;

fn assert_send<T: Send>(_: T) {}

let dir = std::env::temp_dir().join(format!("flygraph-guide-{}", Uuid::new_v4()));
std::fs::create_dir_all(&dir).expect("temp dir");
let path = dir.join("graph.db");

let store = GraphStore::open(&path)?;
assert!(path.exists());
assert!(dir.join("graph.db-wal").exists());
assert!(dir.join("graph.db-shm").exists());
assert_send(store);

let store = GraphStore::open(&path)?;
let conn = Connection::open(&path).expect("raw open");
let timeout: i64 = conn
    .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
    .expect("busy_timeout");
assert_eq!(timeout, 5000);
assert!(conn.execute_batch("UPDATE events SET recorded_at = recorded_at").is_err());
assert!(conn.execute_batch("DELETE FROM events").is_err());
conn.pragma_update(None, "user_version", 4).expect("restamp");
drop(conn);
drop(store);
let refused = GraphStore::open(&path).unwrap_err();
assert!(matches!(refused, StoreError::Storage(_)));
std::fs::remove_dir_all(&dir).expect("clean up");
# Ok::<(), flygraph_core::StoreError>(())
```

```rust
use flygraph_core::GraphStore;

let store = GraphStore::open_in_memory()?;
let vocabulary = store.vocabulary()?;
assert_eq!(vocabulary.version, 1);
assert_eq!(vocabulary.kinds, ["flygraph:lease", "flygraph:retired"]);
# Ok::<(), flygraph_core::StoreError>(())
```

### Not guaranteed

The library does not set `PRAGMA synchronous`.
SQLite keeps its default value.
The library does not add crash recovery beyond SQLite WAL recovery.
The library does not stop an external process that changes the schema or the triggers.
Each read call sees the store at that call.
A later read can see a write from another `GraphStore` on the same file.
`StoreError::Storage` holds busy errors and corrupt-file errors.
The caller must inspect the message text to tell those errors apart.
In version 0.5.0 the prefix `flygraph:` blocks new vocabulary kinds.
The active seed kind `flygraph:lease` can still label nodes and edges.

```rust
use flygraph_core::{GraphStore, Uuid};
use rusqlite::Connection;

let dir = std::env::temp_dir().join(format!("flygraph-guide-{}", Uuid::new_v4()));
std::fs::create_dir_all(&dir).expect("temp dir");
let path = dir.join("graph.db");
let mut store = GraphStore::open(&path)?;
let conn = Connection::open(&path).expect("raw open");
let synchronous: i64 = conn
    .query_row("PRAGMA synchronous", [], |row| row.get(0))
    .expect("synchronous");
assert_eq!(synchronous, 2);

store.add_kind(1, "node")?;
store.record_node(1, "a", "node", None)?;
store.record_node(1, "b", "node", None)?;
let before = store.active_nodes()?;
let mut other = GraphStore::open(&path)?;
other.record_node(2, "c", "node", None)?;
assert_ne!(store.active_nodes()?, before);
store.record_node(2, "a", "flygraph:lease", Some("label"))?;
store.record_edge(2, "ab", "a", "b", "flygraph:lease")?;
assert_eq!(store.active_edge("ab")?.expect("edge").kind, "flygraph:lease");
drop(other);
let reserved = store.add_kind(3, "flygraph:other").unwrap_err();
assert_eq!(reserved.to_string(), "INVARIANT: kind name is reserved");
drop(conn);
drop(store);
std::fs::remove_dir_all(&dir).expect("clean up");
# Ok::<(), flygraph_core::StoreError>(())
```

A locked write returns `STORAGE: database is locked` after the default busy timeout.
A corrupt file also returns `StoreError::Storage`.
The caller reads the message text to tell those two cases apart.

```rust
use flygraph_core::{GraphStore, StoreError, Uuid};

let dir = std::env::temp_dir().join(format!("flygraph-guide-{}", Uuid::new_v4()));
std::fs::create_dir_all(&dir).expect("temp dir");
let junk = dir.join("junk.db");
std::fs::write(&junk, [0x5A_u8; 4096]).expect("junk file");
let corrupt = GraphStore::open(&junk).unwrap_err();
assert!(matches!(corrupt, StoreError::Storage(_)));
assert!(corrupt.to_string().starts_with("STORAGE:"));
assert_ne!(corrupt.to_string(), "STORAGE: database is locked");
std::fs::remove_dir_all(&dir).expect("clean up");
# Ok::<(), flygraph_core::StoreError>(())
```
