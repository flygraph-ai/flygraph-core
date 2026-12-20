#![doc = include_str!("../docs/guide.md")]

mod store;

pub use store::{
    Change, ClaimRow, EdgeRow, EventId, GraphStore, KindRow, LEASE_KIND, NodeRow, RETIRED_KIND,
    Recorded, StoreError, Uuid, VocabState,
};
