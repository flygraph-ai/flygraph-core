#![doc = include_str!("../docs/guide.md")]

mod store;

pub use store::{
    Change, ClaimRow, EdgeRow, EventId, GraphStore, KindRow, NodeRow, Recorded, StoreError, Uuid,
    VocabState,
};
