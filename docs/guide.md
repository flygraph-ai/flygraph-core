# flygraph-core

An append-only, event-sourced graph in one SQLite file. Every behaviour below is an example that `cargo test` runs.

## Open a store

A new store holds Event 1 at time 0 and the four seed kinds.

```rust
use flygraph_core::{GraphStore, VocabState};

let store = GraphStore::open_in_memory()?;
assert_eq!(store.last_recorded_at()?, 0);
assert_eq!(
    store.vocabulary()?,
    VocabState {
        version: 1,
        kinds: vec!["lease".into(), "link".into(), "node".into(), "retired".into()],
    }
);
# Ok::<(), flygraph_core::StoreError>(())
```

`open` creates the file when it is missing and re-opens it unchanged when it exists.

```rust
use flygraph_core::{GraphStore, Uuid};

let dir = std::env::temp_dir().join(format!("flygraph-guide-{}", Uuid::new_v4()));
std::fs::create_dir_all(&dir).expect("temp dir");
let path = dir.join("graph.db");

let mut store = GraphStore::open(&path)?;
store.record_node(10, "a", "node", Some("alpha"))?;
drop(store);

let store = GraphStore::open(&path)?;
assert_eq!(store.active_nodes()?.len(), 1);
assert_eq!(store.last_recorded_at()?, 10);
drop(store);
std::fs::remove_dir_all(&dir).expect("clean up");
# Ok::<(), flygraph_core::StoreError>(())
```

## Time

Every write takes the current time and returns the id of the event it appended. The store keeps the latest time it has been given and never moves back. The unit is the caller's: use one unit for `now`, `expires_at` and `as_of`.

```rust
use flygraph_core::{EventId, GraphStore};

let mut store = GraphStore::open_in_memory()?;
assert_eq!(store.record_node(100, "a", "node", None)?, EventId(2));
assert_eq!(store.last_recorded_at()?, 100);

assert_eq!(store.record_node(40, "b", "node", None)?, EventId(3));
assert_eq!(store.last_recorded_at()?, 100);
# Ok::<(), flygraph_core::StoreError>(())
```

## Vocabulary

A kind must be in the vocabulary before a node or edge can use it. Adding or retiring a kind raises the version by one. A retired kind cannot come back, and the seed kinds cannot be retired.

```rust
use flygraph_core::GraphStore;

let mut store = GraphStore::open_in_memory()?;
let unknown = store.record_node(1, "a", "task", None).unwrap_err();
assert_eq!(unknown.to_string(), "INVARIANT: kind unknown or retired");

store.add_kind(2, "task")?;
assert_eq!(store.vocabulary()?.version, 2);
assert_eq!(store.vocabulary()?.kinds, ["task", "lease", "link", "node", "retired"]);
store.record_node(3, "a", "task", None)?;

store.retire_kind(4, "task")?;
assert_eq!(store.vocabulary()?.version, 3);
assert_eq!(store.vocabulary()?.kinds, ["lease", "link", "node", "retired"]);

let again = store.add_kind(5, "task").unwrap_err();
assert_eq!(again.to_string(), "INVARIANT: cannot re-add retired kind");
let seed = store.retire_kind(6, "node").unwrap_err();
assert_eq!(seed.to_string(), "INVARIANT: seed kind is permanently locked");
# Ok::<(), flygraph_core::StoreError>(())
```

## Nodes

A node carries one optional text value per kind, and the latest write for a kind wins. Reads return rows newest first. Recording the kind `retired` with no value retires the whole node for good.

```rust
use flygraph_core::{GraphStore, NodeRow};

let mut store = GraphStore::open_in_memory()?;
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

let valued = store.record_node(5, "a", "retired", Some("bye")).unwrap_err();
assert_eq!(valued.to_string(), "INVARIANT: node retirement value must be None");
store.record_node(5, "a", "retired", None)?;
assert!(store.active_nodes()?.is_empty());

let gone = store.record_node(6, "a", "node", None).unwrap_err();
assert_eq!(gone.to_string(), "INVARIANT: node is permanently retired");
# Ok::<(), flygraph_core::StoreError>(())
```

## Edges

An edge joins two existing nodes. Retiring it means recording the kind `retired` with the same two endpoints. An edge whose endpoint has been retired is no longer active.

```rust
use flygraph_core::{EdgeRow, GraphStore};

let mut store = GraphStore::open_in_memory()?;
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

let reversed = store.record_edge(4, "ab", "b", "a", "retired").unwrap_err();
assert_eq!(reversed.to_string(), "INVARIANT: edge retirement endpoints mismatch");
store.record_edge(4, "ab", "a", "b", "retired")?;
assert_eq!(store.active_edges()?.len(), 1);

store.record_node(5, "c", "retired", None)?;
assert!(store.active_edges()?.is_empty());
# Ok::<(), flygraph_core::StoreError>(())
```

## Claims

A claim is a lease on a node that the caller names with a fresh `Uuid`. A node holds one active lease at a time, and a lease is active at a time earlier than its `expires_at`.

```rust
use flygraph_core::{ClaimRow, GraphStore, StoreError, Uuid};

let mut store = GraphStore::open_in_memory()?;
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
        kind: "lease".into(),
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

## Errors

Every failure is a `StoreError` whose message starts with the name of its kind. A failed write appends nothing.

```rust
use flygraph_core::{GraphStore, StoreError, Uuid};

let mut store = GraphStore::open_in_memory()?;

let invariant = store.add_kind(1, "node").unwrap_err();
assert_eq!(
    invariant,
    StoreError::InvariantViolation("INVARIANT: kind already exists".into())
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
