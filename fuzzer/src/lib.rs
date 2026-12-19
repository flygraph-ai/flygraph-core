#[path = "../../tests/oracle/mod.rs"]
pub mod oracle;

use arbitrary::{Arbitrary, Unstructured};
use flygraph_core::{
    Change, ClaimRow, EdgeRow, EventId, GraphStore, KindRow, NodeRow, Recorded, StoreError, Uuid,
};
use oracle::{GraphState, VocabAction, WriteOp};
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const MAX_OPS: usize = 64;
pub const DEFAULT_CASES: u32 = 32;
pub const DEFAULT_MAX_LEN: usize = 40;

static DISK_SEQ: AtomicU64 = AtomicU64::new(0);

const PLAIN_NODES: &[&str] = &["n0", "n1", "n2", "n3", "n4", "n5"];
const PLAIN_EDGES: &[&str] = &["e0", "e1", "e2", "e3"];
const PLAIN_KINDS: &[&str] = &[
    "node",
    "link",
    "task",
    "bug",
    "owns",
    "ghost",
    "lease",
    "retired",
    "flygraph",
    "Flygraph:x",
    "flygraph:retired",
    "flygraph:lease",
    "flygraph:x",
    "flygraph:",
];
const PLAIN_HOLDERS: &[&str] = &["alice", "bob", "carol"];
const WEIRD_TEXT: &[&str] = &[
    "",
    " ",
    "a",
    "A",
    "a ",
    " a",
    "1",
    "1.0",
    "01",
    "a\0b",
    "a\0",
    "\u{e9}",
    "e\u{301}",
    "\u{1F600}",
    "retired",
    "Retired",
    "lease",
    "%",
    "_",
    "n'x",
    "NULL",
    "';",
    "\"",
    "\\",
    "--",
    "flygraph:lease",
    "flygraph:retired",
    "flygraph:",
    "flygraph:x",
    "Flygraph:x",
    "FLYGRAPH:LEASE",
    "flygraph",
    " flygraph:x",
    "node",
    "link",
];

#[derive(Debug, Clone, Arbitrary)]
pub enum FuzzWrite {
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
        expires_at: i64,
        claim_id: u128,
    },
    RetireClaim {
        claim_id: u128,
    },
    TransferClaim {
        old_claim_id: u128,
        new_holder: String,
        new_expires_at: i64,
        new_claim_id: u128,
    },
}

#[derive(Debug, Clone, Arbitrary)]
pub struct FuzzOp {
    pub now: i64,
    pub write: FuzzWrite,
}

#[derive(Debug, Clone)]
pub struct FuzzSequence {
    pub ops: Vec<FuzzOp>,
}

impl<'a> Arbitrary<'a> for FuzzSequence {
    fn arbitrary(u: &mut Unstructured<'a>) -> arbitrary::Result<Self> {
        let len = u.int_in_range(0..=MAX_OPS)?;
        let mut ops = Vec::with_capacity(len);
        for _ in 0..len {
            ops.push(FuzzOp::arbitrary_biased(u)?);
        }
        Ok(Self { ops })
    }
}

impl FuzzOp {
    fn arbitrary_biased(u: &mut Unstructured<'_>) -> arbitrary::Result<Self> {
        let now = if u.ratio(1, 8)? {
            *u.choose(&[i64::MIN, -1, 0, 1, i64::MAX])?
        } else {
            i64::arbitrary(u)?
        };
        let write = if u.ratio(1, 3)? {
            FuzzWrite::arbitrary_weird(u)?
        } else {
            FuzzWrite::arbitrary(u)?
        };
        Ok(Self { now, write })
    }
}

impl FuzzWrite {
    fn arbitrary_weird(u: &mut Unstructured<'_>) -> arbitrary::Result<Self> {
        let tag = u.int_in_range(0..=6)?;
        Ok(match tag {
            0 => Self::AddKind {
                kind: weird_pick(u)?,
            },
            1 => Self::RetireKind {
                kind: weird_pick(u)?,
            },
            2 => Self::RecordNode {
                node_id: weird_pick(u)?,
                kind: weird_pick(u)?,
                value: if u.ratio(1, 2)? {
                    None
                } else {
                    Some(weird_pick(u)?)
                },
            },
            3 => Self::RecordEdge {
                edge_id: weird_pick(u)?,
                src: weird_pick(u)?,
                dst: weird_pick(u)?,
                kind: weird_pick(u)?,
            },
            4 => Self::AcquireClaim {
                node_id: weird_pick(u)?,
                holder: weird_pick(u)?,
                expires_at: i64::arbitrary(u)?,
                claim_id: u128::arbitrary(u)?,
            },
            5 => Self::RetireClaim {
                claim_id: u128::arbitrary(u)?,
            },
            _ => Self::TransferClaim {
                old_claim_id: u128::arbitrary(u)?,
                new_holder: weird_pick(u)?,
                new_expires_at: i64::arbitrary(u)?,
                new_claim_id: u128::arbitrary(u)?,
            },
        })
    }
}

fn weird_pick(u: &mut Unstructured<'_>) -> arbitrary::Result<String> {
    if u.ratio(3, 4)? {
        Ok((*u.choose(WEIRD_TEXT)?).to_string())
    } else {
        String::arbitrary(u)
    }
}

pub fn decode_sequence(data: &[u8]) -> Option<FuzzSequence> {
    let mut unstructured = Unstructured::new(data);
    FuzzSequence::arbitrary(&mut unstructured).ok()
}

pub fn claim_uuid(label: &str) -> Uuid {
    if let Ok(parsed) = Uuid::parse_str(label) {
        return parsed;
    }
    let mut hash = 0xcbf29ce484222325u64;
    for b in label.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    Uuid::from_u128((u128::from(hash) << 64) | u128::from(hash | 1))
}

fn claim_text(id: u128) -> String {
    Uuid::from_u128(id).to_string()
}

impl FuzzWrite {
    pub fn to_write_op(&self) -> WriteOp {
        match self {
            Self::AddKind { kind } => WriteOp::AddKind { kind: kind.clone() },
            Self::RetireKind { kind } => WriteOp::RetireKind { kind: kind.clone() },
            Self::RecordNode {
                node_id,
                kind,
                value,
            } => WriteOp::RecordNode {
                node_id: node_id.clone(),
                kind: kind.clone(),
                value: value.clone(),
            },
            Self::RecordEdge {
                edge_id,
                src,
                dst,
                kind,
            } => WriteOp::RecordEdge {
                edge_id: edge_id.clone(),
                src: src.clone(),
                dst: dst.clone(),
                kind: kind.clone(),
            },
            Self::AcquireClaim {
                node_id,
                holder,
                expires_at,
                claim_id,
            } => WriteOp::AcquireClaim {
                node_id: node_id.clone(),
                holder: holder.clone(),
                expires_at: *expires_at,
                claim_id: claim_text(*claim_id),
            },
            Self::RetireClaim { claim_id } => WriteOp::RetireClaim {
                claim_id: claim_text(*claim_id),
            },
            Self::TransferClaim {
                old_claim_id,
                new_holder,
                new_expires_at,
                new_claim_id,
            } => WriteOp::TransferClaim {
                old_claim_id: claim_text(*old_claim_id),
                new_holder: new_holder.clone(),
                new_expires_at: *new_expires_at,
                new_claim_id: claim_text(*new_claim_id),
            },
        }
    }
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
        Change::Kind(KindRow {
            event_id,
            kind,
            version,
            retired,
        }) => oracle::Change::Vocab(oracle::VocabRow {
            event_id: event_id.0,
            kind: kind.clone(),
            action: if *retired {
                VocabAction::Retire
            } else {
                VocabAction::Add
            },
            version: *version as u64,
        }),
        Change::Node(row) => oracle::Change::Node(as_oracle_node(row)),
        Change::Edge(row) => oracle::Change::Edge(as_oracle_edge(row)),
        Change::Claim(row) => oracle::Change::Claim(as_oracle_claim(row)),
        _ => unreachable!(),
    }
}

fn timed_nodes(rows: &[Recorded<NodeRow>]) -> Vec<(i64, oracle::NodeRow)> {
    rows.iter()
        .map(|row| (row.recorded_at, as_oracle_node(&row.row)))
        .collect()
}

fn timed_claims(rows: &[Recorded<ClaimRow>]) -> Vec<(i64, oracle::ClaimRow)> {
    rows.iter()
        .map(|row| (row.recorded_at, as_oracle_claim(&row.row)))
        .collect()
}

fn timed_changes(rows: &[Recorded<Change>]) -> Vec<(i64, oracle::Change)> {
    rows.iter()
        .map(|row| (row.recorded_at, as_oracle_change(&row.row)))
        .collect()
}

fn kinds(list: &[String]) -> Vec<&str> {
    list.iter().map(String::as_str).collect()
}

fn read_times(s: &GraphState) -> Vec<i64> {
    let clock = s.last_recorded_at();
    let mut ts = vec![
        i64::MIN,
        0,
        clock.saturating_sub(1),
        clock,
        clock.saturating_add(1),
        i64::MAX,
    ];
    for c in s
        .claims
        .iter()
        .filter(|c| !s.claim_retired(&c.claim_id))
        .take(3)
    {
        ts.push(c.expires_at.saturating_sub(1));
        ts.push(c.expires_at);
    }
    ts.sort();
    ts.dedup();
    ts
}

fn read_filters(s: &GraphState) -> Vec<(Vec<String>, Vec<String>, u32)> {
    let oldest: Vec<String> = s.nodes.last().map(|n| n.kind.clone()).into_iter().collect();
    let newest: Vec<String> = s
        .nodes
        .first()
        .map(|n| n.kind.clone())
        .into_iter()
        .collect();
    let mut long_all = oldest.clone();
    long_all.extend(newest.clone());
    long_all.push("node".into());
    long_all.push("node".into());
    let mut overlap = newest.clone();
    overlap.extend(oldest.clone());
    vec![
        (vec![], vec![], u32::MAX),
        (oldest.clone(), vec![], 2),
        (oldest.clone(), newest.clone(), 1),
        (long_all, newest.clone(), 3),
        (overlap, oldest, 0),
        (vec!["node".into(), "node".into()], vec!["ghost".into()], 4),
    ]
}

fn queried_ids(s: &GraphState) -> (Vec<String>, Vec<String>) {
    let mut nodes: Vec<String> = s.nodes.iter().map(|n| n.node_id.clone()).collect();
    nodes.push("absent".into());
    nodes.push(String::new());
    let nodes = oracle::distinct_ids(&nodes);
    let mut edges: Vec<String> = s.edges.iter().map(|e| e.edge_id.clone()).collect();
    edges.push("absent".into());
    let edges = oracle::distinct_ids(&edges);
    (nodes, edges)
}

fn push_diff(out: &mut String, label: &str, got: impl std::fmt::Debug, want: impl std::fmt::Debug) {
    out.push_str(&format!(
        "  {label}:\n    store: {got:?}\n    oracle: {want:?}\n"
    ));
}

fn check_eq<T: PartialEq + std::fmt::Debug>(out: &mut String, label: &str, got: T, want: T) {
    if got != want {
        push_diff(out, label, got, want);
    }
}

pub fn diff_reads(store: &GraphStore, s: &GraphState) -> String {
    let mut out = String::new();
    match store.last_recorded_at() {
        Ok(clock) => check_eq(&mut out, "clock", clock, s.last_recorded_at()),
        Err(error) => {
            push_diff(&mut out, "clock", error, s.last_recorded_at());
            return out;
        }
    }
    match store.vocabulary() {
        Ok(vocabulary) => {
            check_eq(
                &mut out,
                "vocabulary_version",
                vocabulary.version as u64,
                s.vocab_version(),
            );
            check_eq(
                &mut out,
                "vocabulary",
                vocabulary.kinds,
                s.active_vocabulary(),
            );
        }
        Err(error) => push_diff(&mut out, "vocabulary", error, s.active_vocabulary()),
    }
    match store.active_nodes() {
        Ok(rows) => {
            let got: Vec<_> = rows.iter().map(as_oracle_node).collect();
            check_eq(&mut out, "nodes", got, s.active_nodes());
        }
        Err(error) => push_diff(&mut out, "nodes", error, s.active_nodes()),
    }
    match store.active_edges() {
        Ok(rows) => {
            let got: Vec<_> = rows.iter().map(as_oracle_edge).collect();
            check_eq(&mut out, "edges", got, s.active_edges());
        }
        Err(error) => push_diff(&mut out, "edges", error, s.active_edges()),
    }
    let (nodes, edges) = queried_ids(s);
    let filters = read_filters(s);
    for (i, now) in read_times(s).into_iter().enumerate() {
        match store.active_claims(now) {
            Ok(rows) => {
                let got: Vec<_> = rows.iter().map(as_oracle_claim).collect();
                check_eq(
                    &mut out,
                    &format!("active_claims now={now}"),
                    got,
                    s.active_claims(now),
                );
            }
            Err(error) => push_diff(
                &mut out,
                &format!("active_claims now={now}"),
                error,
                s.active_claims(now),
            ),
        }
        for id in &nodes {
            match store.active_node(id) {
                Ok(rows) => {
                    let got: Vec<_> = rows.iter().map(as_oracle_node).collect();
                    check_eq(&mut out, &format!("node {id:?}"), got, s.node_by_id(id));
                }
                Err(error) => push_diff(&mut out, &format!("node {id:?}"), error, s.node_by_id(id)),
            }
            match store.active_lease(id, now) {
                Ok(row) => {
                    let got = row.as_ref().map(as_oracle_claim);
                    check_eq(
                        &mut out,
                        &format!("claim {id:?} now={now}"),
                        got,
                        s.lease_on(id, now),
                    );
                }
                Err(error) => push_diff(
                    &mut out,
                    &format!("claim {id:?} now={now}"),
                    error,
                    s.lease_on(id, now),
                ),
            }
            match store.edges_from(id) {
                Ok(rows) => {
                    let got: Vec<_> = rows.iter().map(as_oracle_edge).collect();
                    check_eq(
                        &mut out,
                        &format!("edges_from {id:?}"),
                        got,
                        s.edges_from(id),
                    );
                }
                Err(error) => push_diff(
                    &mut out,
                    &format!("edges_from {id:?}"),
                    error,
                    s.edges_from(id),
                ),
            }
            match store.edges_to(id) {
                Ok(rows) => {
                    let got: Vec<_> = rows.iter().map(as_oracle_edge).collect();
                    check_eq(&mut out, &format!("edges_to {id:?}"), got, s.edges_to(id));
                }
                Err(error) => {
                    push_diff(&mut out, &format!("edges_to {id:?}"), error, s.edges_to(id))
                }
            }
            match store.node_history(id) {
                Ok(rows) => {
                    let got = timed_nodes(&rows);
                    check_eq(
                        &mut out,
                        &format!("node_history {id:?}"),
                        got,
                        s.node_history(id),
                    );
                }
                Err(error) => push_diff(
                    &mut out,
                    &format!("node_history {id:?}"),
                    error,
                    s.node_history(id),
                ),
            }
            match store.claim_history(id) {
                Ok(rows) => {
                    let got = timed_claims(&rows);
                    check_eq(
                        &mut out,
                        &format!("claim_history {id:?}"),
                        got,
                        s.claim_history(id),
                    );
                }
                Err(error) => push_diff(
                    &mut out,
                    &format!("claim_history {id:?}"),
                    error,
                    s.claim_history(id),
                ),
            }
        }
        for id in &edges {
            match store.active_edge(id) {
                Ok(row) => {
                    let got = row.as_ref().map(as_oracle_edge);
                    check_eq(&mut out, &format!("edge {id:?}"), got, s.edge_by_id(id));
                }
                Err(error) => push_diff(&mut out, &format!("edge {id:?}"), error, s.edge_by_id(id)),
            }
        }
        let (all_of, none_of, limit) = &filters[i % filters.len()];
        let all_refs = kinds(all_of);
        let none_refs = kinds(none_of);
        match store.nodes_by_kinds(&all_refs, &none_refs, *limit) {
            Ok(rows) => {
                let got: Vec<_> = rows.iter().map(as_oracle_node).collect();
                let want = s.nodes_by_kinds(all_of, none_of, *limit as usize);
                check_eq(
                    &mut out,
                    &format!("nodes_by_kinds {all_of:?} {none_of:?} limit={limit}"),
                    got,
                    want,
                );
            }
            Err(error) => push_diff(
                &mut out,
                "nodes_by_kinds",
                error,
                s.nodes_by_kinds(all_of, none_of, *limit as usize),
            ),
        }
        match store.unclaimed_nodes(&all_refs, &none_refs, now, *limit) {
            Ok(rows) => {
                let got: Vec<_> = rows.iter().map(as_oracle_node).collect();
                let want = s.unclaimed_nodes(all_of, none_of, now, *limit as usize);
                check_eq(
                    &mut out,
                    &format!("unclaimed {all_of:?} {none_of:?} limit={limit} now={now}"),
                    got,
                    want,
                );
            }
            Err(error) => push_diff(
                &mut out,
                "unclaimed",
                error,
                s.unclaimed_nodes(all_of, none_of, now, *limit as usize),
            ),
        }
    }
    let last = s.last_event_id();
    for after in [-1, 0, last, last + 1, i64::MIN] {
        match store.events_after(EventId(after), 8) {
            Ok(rows) => {
                let got = timed_changes(&rows);
                let want = s.events_after(after, 8);
                check_eq(&mut out, &format!("events_after {after}"), got, want);
            }
            Err(error) => push_diff(
                &mut out,
                &format!("events_after {after}"),
                error,
                s.events_after(after, 8),
            ),
        }
    }
    out
}

fn parse_claim(claim_id: &str) -> Result<Uuid, String> {
    Uuid::parse_str(claim_id).map_err(|error| format!("claim id {claim_id}: {error}"))
}

fn apply_store(store: &mut GraphStore, now: i64, op: &WriteOp) -> Result<EventId, StoreError> {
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
        } => match parse_claim(claim_id) {
            Ok(id) => store.acquire_claim(now, node_id, holder, *expires_at, id),
            Err(_) => Err(StoreError::Storage(format!(
                "STORAGE: claim id {claim_id} is not a UUID"
            ))),
        },
        WriteOp::RetireClaim { claim_id } => match parse_claim(claim_id) {
            Ok(id) => store.retire_claim(now, id),
            Err(_) => Err(StoreError::Storage(format!(
                "STORAGE: claim id {claim_id} is not a UUID"
            ))),
        },
        WriteOp::TransferClaim {
            old_claim_id,
            new_holder,
            new_expires_at,
            new_claim_id,
        } => match (parse_claim(old_claim_id), parse_claim(new_claim_id)) {
            (Ok(old), Ok(new)) => store.transfer_claim(now, old, new_holder, *new_expires_at, new),
            _ => Err(StoreError::Storage(
                "STORAGE: claim id is not a UUID".into(),
            )),
        },
    }
}

fn wipe(path: &Path) {
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(format!("{}-wal", path.display()));
    let _ = std::fs::remove_file(format!("{}-shm", path.display()));
}

fn temp_db() -> PathBuf {
    let n = DISK_SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("flygraph-fuzzer-{}-{n}.db", std::process::id()))
}

struct Session {
    store: GraphStore,
    path: Option<PathBuf>,
}

impl Session {
    fn open(disk: bool) -> Result<Self, String> {
        if disk {
            let path = temp_db();
            wipe(&path);
            let store = GraphStore::open(&path).map_err(|e| format!("open disk: {e}"))?;
            Ok(Self {
                store,
                path: Some(path),
            })
        } else {
            let store = GraphStore::open_in_memory().map_err(|e| format!("open memory: {e}"))?;
            Ok(Self { store, path: None })
        }
    }

    fn reopen(&mut self) -> Result<(), String> {
        let Some(path) = self.path.clone() else {
            return Ok(());
        };
        let dummy = GraphStore::open_in_memory().map_err(|e| format!("reopen dummy: {e}"))?;
        let old = std::mem::replace(&mut self.store, dummy);
        drop(old);
        self.store = GraphStore::open(&path).map_err(|e| format!("reopen: {e}"))?;
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(path) = &self.path {
            wipe(path);
        }
    }
}

fn compare_step(
    store: &mut GraphStore,
    state: &mut GraphState,
    now: i64,
    op: &WriteOp,
) -> Result<(), String> {
    let before_clock = store.last_recorded_at().ok();
    let store_r = apply_store(store, now, op);
    let ora_r = oracle::step(state, now, op.clone());
    let mut problem = String::new();
    match (&store_r, ora_r) {
        (Ok(eid), Ok((oeid, next))) => {
            if eid.0 != oeid {
                problem.push_str(&format!("  event id: store {} oracle {oeid}\n", eid.0));
            }
            *state = next;
        }
        (Err(se), Err(oe)) => {
            if store.last_recorded_at().ok() != before_clock {
                problem.push_str("  rejected op moved the clock\n");
            }
            let mapped = as_oracle_error(se.clone());
            if mapped != oe {
                problem.push_str(&format!("  error differs: store {se:?} oracle {oe:?}\n"));
            }
        }
        (Ok(eid), Err(oe)) => {
            problem.push_str(&format!("  store Ok({}) but oracle Err({oe:?})\n", eid.0));
        }
        (Err(se), Ok((oeid, next))) => {
            problem.push_str(&format!("  store Err({se:?}) but oracle Ok({oeid})\n"));
            *state = next;
        }
    }
    problem.push_str(&diff_reads(store, state));
    if problem.is_empty() {
        Ok(())
    } else {
        Err(problem)
    }
}

pub fn run_ops(ops: &[(i64, WriteOp)], disk: bool) -> Result<(), String> {
    let mut session = Session::open(disk)?;
    let t0 = session
        .store
        .last_recorded_at()
        .map_err(|e| format!("clock: {e}"))?;
    let mut state = GraphState::init(t0);
    let init = diff_reads(&session.store, &state);
    if !init.is_empty() {
        return Err(format!("init mismatch\n{init}"));
    }
    for (i, (now, op)) in ops.iter().enumerate() {
        if let Err(problem) = compare_step(&mut session.store, &mut state, *now, op) {
            return Err(format!("step {i} now={now} {op:?}\n{problem}"));
        }
        if disk && i > 0 && i % 8 == 0 {
            session.reopen()?;
            let after = diff_reads(&session.store, &state);
            if !after.is_empty() {
                return Err(format!("reopen after step {i}\n{after}"));
            }
        }
    }
    if disk {
        session.reopen()?;
        let after = diff_reads(&session.store, &state);
        if !after.is_empty() {
            return Err(format!("final reopen\n{after}"));
        }
    }
    Ok(())
}

pub fn run_sequence(sequence: &FuzzSequence, disk: bool) -> Result<(), String> {
    let ops: Vec<(i64, WriteOp)> = sequence
        .ops
        .iter()
        .map(|op| (op.now, op.write.to_write_op()))
        .collect();
    run_ops(&ops, disk)
}

fn text_strategy(weird: bool) -> BoxedStrategy<String> {
    if weird {
        prop_oneof![
            4 => proptest::sample::select(WEIRD_TEXT).prop_map(str::to_string),
            1 => any::<String>(),
        ]
        .boxed()
    } else {
        prop_oneof![
            5 => proptest::sample::select(PLAIN_KINDS).prop_map(str::to_string),
            1 => proptest::sample::select(WEIRD_TEXT).prop_map(str::to_string),
        ]
        .boxed()
    }
}

fn id_strategy(weird: bool, plain: &'static [&'static str]) -> BoxedStrategy<String> {
    if weird {
        text_strategy(true)
    } else {
        prop_oneof![
            6 => proptest::sample::select(plain).prop_map(str::to_string),
            1 => text_strategy(true),
        ]
        .boxed()
    }
}

fn time_strategy(weird: bool) -> BoxedStrategy<i64> {
    if weird {
        prop_oneof![
            3 => -20i64..40,
            1 => Just(i64::MIN),
            1 => Just(i64::MAX),
            1 => Just(-1i64),
            1 => Just(0i64),
            1 => any::<i64>(),
        ]
        .boxed()
    } else {
        prop_oneof![4 => -8i64..24, 1 => any::<i64>()].boxed()
    }
}

fn write_strategy(weird: bool) -> BoxedStrategy<FuzzWrite> {
    let kind = text_strategy(weird);
    let node = id_strategy(weird, PLAIN_NODES);
    let edge = id_strategy(weird, PLAIN_EDGES);
    let holder = if weird {
        text_strategy(true)
    } else {
        prop_oneof![
            5 => proptest::sample::select(PLAIN_HOLDERS).prop_map(str::to_string),
            1 => text_strategy(true),
        ]
        .boxed()
    };
    let value = proptest::option::of(text_strategy(weird));
    let claim = 1u128..32;
    prop_oneof![
        2 => kind.clone().prop_map(|kind| FuzzWrite::AddKind { kind }),
        2 => kind.clone().prop_map(|kind| FuzzWrite::RetireKind { kind }),
        4 => (node.clone(), kind.clone(), value).prop_map(|(node_id, kind, value)| {
            FuzzWrite::RecordNode {
                node_id,
                kind,
                value,
            }
        }),
        3 => (edge, node.clone(), node.clone(), kind).prop_map(|(edge_id, src, dst, kind)| {
            FuzzWrite::RecordEdge {
                edge_id,
                src,
                dst,
                kind,
            }
        }),
        3 => (node, holder.clone(), time_strategy(weird), claim.clone()).prop_map(
            |(node_id, holder, expires_at, claim_id)| FuzzWrite::AcquireClaim {
                node_id,
                holder,
                expires_at,
                claim_id,
            }
        ),
        2 => claim.clone().prop_map(|claim_id| FuzzWrite::RetireClaim { claim_id }),
        2 => (claim.clone(), holder, time_strategy(weird), claim).prop_map(
            |(old_claim_id, new_holder, new_expires_at, new_claim_id)| FuzzWrite::TransferClaim {
                old_claim_id,
                new_holder,
                new_expires_at,
                new_claim_id,
            }
        ),
    ]
    .boxed()
}

pub fn sequence_strategy(max_len: usize, weird: bool) -> impl Strategy<Value = FuzzSequence> {
    let max_len = max_len.clamp(1, MAX_OPS);
    let op = (time_strategy(weird), write_strategy(weird))
        .prop_map(|(now, write)| FuzzOp { now, write });
    proptest::collection::vec(op, 1..=max_len).prop_map(|ops| FuzzSequence { ops })
}

pub fn prop_cases(default: u32) -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

pub fn run_proptest(
    cases: u32,
    max_len: usize,
    seed: u64,
    weird: bool,
    disk: bool,
) -> Result<(), String> {
    let mut seed_bytes = [0u8; 32];
    seed_bytes[..8].copy_from_slice(&seed.to_le_bytes());
    let rng = TestRng::from_seed(RngAlgorithm::ChaCha, &seed_bytes);
    let mut runner = TestRunner::new_with_rng(
        Config {
            cases,
            failure_persistence: None,
            source_file: Some("fuzzer"),
            ..Config::default()
        },
        rng,
    );
    runner
        .run(&sequence_strategy(max_len, weird), |sequence| {
            run_sequence(&sequence, disk).map_err(TestCaseError::fail)?;
            Ok(())
        })
        .map_err(|error| format!("seed {seed}: {error}"))
}

#[derive(Clone, Copy)]
enum When {
    Rel(i64),
    Abs(i64),
}

struct HandCase {
    name: &'static str,
    ops: Vec<(When, WriteOp)>,
}

fn add_kind(kind: &str) -> WriteOp {
    WriteOp::AddKind { kind: kind.into() }
}

fn retire_kind(kind: &str) -> WriteOp {
    WriteOp::RetireKind { kind: kind.into() }
}

fn node(id: &str, kind: &str, value: Option<&str>) -> WriteOp {
    WriteOp::RecordNode {
        node_id: id.into(),
        kind: kind.into(),
        value: value.map(str::to_string),
    }
}

fn edge(id: &str, src: &str, dst: &str, kind: &str) -> WriteOp {
    WriteOp::RecordEdge {
        edge_id: id.into(),
        src: src.into(),
        dst: dst.into(),
        kind: kind.into(),
    }
}

fn acquire(node_id: &str, holder: &str, expires_at: i64, claim: &str) -> WriteOp {
    WriteOp::AcquireClaim {
        node_id: node_id.into(),
        holder: holder.into(),
        expires_at,
        claim_id: claim_uuid(claim).to_string(),
    }
}

fn retire_claim(claim: &str) -> WriteOp {
    WriteOp::RetireClaim {
        claim_id: claim_uuid(claim).to_string(),
    }
}

fn transfer(old: &str, holder: &str, expires_at: i64, new: &str) -> WriteOp {
    WriteOp::TransferClaim {
        old_claim_id: claim_uuid(old).to_string(),
        new_holder: holder.into(),
        new_expires_at: expires_at,
        new_claim_id: claim_uuid(new).to_string(),
    }
}

fn rel(delta: i64, op: WriteOp) -> (When, WriteOp) {
    (When::Rel(delta), op)
}

fn abs(at: i64, op: WriteOp) -> (When, WriteOp) {
    (When::Abs(at), op)
}

fn hand_cases() -> Vec<HandCase> {
    vec![
        HandCase {
            name: "vocab lifecycle",
            ops: vec![
                rel(0, add_kind("task")),
                rel(0, add_kind("task")),
                rel(0, retire_kind("task")),
                rel(0, retire_kind("task")),
                rel(0, add_kind("task")),
                rel(0, retire_kind("nope")),
                rel(0, retire_kind("flygraph:retired")),
                rel(0, retire_kind("node")),
                rel(0, retire_kind("link")),
                rel(0, retire_kind("flygraph:lease")),
                rel(0, add_kind("flygraph:retired")),
                rel(0, add_kind("flygraph:lease")),
                rel(0, retire_kind("retired")),
                rel(0, add_kind("retired")),
                rel(0, add_kind("lease")),
                rel(0, add_kind("node")),
                rel(0, retire_kind("retired")),
                rel(0, retire_kind("lease")),
                rel(0, retire_kind("node")),
                rel(0, add_kind("retired")),
                rel(0, add_kind("")),
                rel(0, retire_kind("")),
                rel(0, add_kind("")),
                rel(0, add_kind("Task")),
                rel(0, add_kind("task ")),
            ],
        },
        HandCase {
            name: "reserved names, near misses and the bare words",
            ops: vec![
                rel(0, add_kind("flygraph:")),
                rel(0, add_kind("flygraph:x")),
                rel(0, add_kind("flygraph:retired")),
                rel(0, add_kind("flygraph:lease")),
                rel(0, add_kind("flygraph:retired\0")),
                rel(0, add_kind("flygraph:\0")),
                rel(0, add_kind("flygraph:\u{e9}")),
                rel(0, retire_kind("flygraph:")),
                rel(0, retire_kind("flygraph:x")),
                rel(0, retire_kind("flygraph:retired")),
                rel(0, retire_kind("flygraph:lease")),
                rel(0, retire_kind("flygraph:retired\0")),
                rel(0, add_kind("flygraph")),
                rel(0, add_kind("Flygraph:x")),
                rel(0, add_kind("FLYGRAPH:x")),
                rel(0, add_kind("xflygraph:y")),
                rel(0, add_kind(" flygraph:x")),
                rel(0, add_kind("flygraph\0:x")),
                rel(0, add_kind("flygrap")),
                rel(0, add_kind("\u{e9}flygraph:")),
                rel(0, add_kind("flygraph")),
                rel(0, retire_kind("Flygraph:x")),
                rel(0, add_kind("Flygraph:x")),
                rel(0, retire_kind("Flygraph:x")),
                rel(0, node("a", "flygraph:x", None)),
                rel(0, node("a", "flygraph:", None)),
                rel(0, node("a", "Flygraph:x", None)),
                rel(0, node("a", "flygraph:lease", Some("v"))),
                rel(0, node("a", "flygraph", Some("v"))),
                rel(0, edge("e", "a", "a", "flygraph:lease")),
                rel(0, edge("e", "a", "a", "flygraph:x")),
                rel(0, node("a", "retired", None)),
                rel(0, add_kind("retired")),
                rel(0, add_kind("lease")),
                rel(0, node("a", "retired", Some("v"))),
                rel(0, node("a", "retired", None)),
                rel(0, node("a", "flygraph", None)),
                rel(0, node("b", "lease", None)),
                rel(0, edge("f", "a", "b", "flygraph:retired")),
                rel(0, edge("f", "a", "b", "retired")),
                rel(0, edge("f", "b", "a", "retired")),
                rel(0, edge("f", "a", "b", "flygraph:retired")),
                rel(0, edge("f", "b", "a", "flygraph:retired")),
                rel(0, edge("f", "b", "a", "retired")),
                rel(0, edge("e", "a", "a", "retired")),
                rel(0, add_kind("node")),
                rel(0, node("a", "node", None)),
                rel(0, acquire("a", "al", 5, "c1")),
                rel(0, transfer("c1", "bo", 6, "c2")),
                rel(0, retire_claim("c2")),
                rel(0, retire_kind("retired")),
                rel(0, node("b", "retired", None)),
                rel(0, node("a", "flygraph:retired", Some("x"))),
                rel(0, node("a", "flygraph:retired", None)),
                rel(0, node("a", "lease", None)),
                rel(0, edge("e", "a", "a", "lease")),
                rel(0, acquire("a", "al", 5, "c3")),
                rel(0, acquire("b", "al", 5, "c3")),
                rel(0, node("b", "flygraph:retired", None)),
                rel(0, retire_claim("c3")),
            ],
        },
        HandCase {
            name: "node kinds, grandfathering, retire",
            ops: vec![
                rel(0, node("a", "node", None)),
                rel(0, add_kind("node")),
                rel(0, add_kind("link")),
                rel(0, node("a", "ghost", None)),
                rel(0, add_kind("task")),
                rel(1, node("a", "task", Some("1"))),
                rel(1, node("a", "node", None)),
                rel(1, node("a", "flygraph:lease", Some("x"))),
                rel(1, node("a", "link", Some(""))),
                rel(2, retire_kind("task")),
                rel(2, node("a", "task", Some("2"))),
                rel(2, node("a", "node", Some("v2"))),
                rel(2, node("a", "flygraph:retired", Some("why"))),
                rel(2, node("a", "flygraph:retired", None)),
                rel(2, node("a", "flygraph:retired", None)),
                rel(2, node("a", "node", None)),
                rel(2, node("a", "flygraph:retired", Some("x"))),
                rel(2, node("a", "ghost", None)),
                rel(2, node("brandnew", "flygraph:retired", None)),
                rel(2, node("brandnew", "node", None)),
                rel(2, node("b2", "flygraph:retired", Some("v"))),
                rel(2, node("", "node", None)),
                rel(2, node("", "flygraph:retired", None)),
            ],
        },
        HandCase {
            name: "edges: rerecord, retire, endpoints, dangling",
            ops: vec![
                rel(0, edge("e", "a", "b", "link")),
                rel(0, add_kind("node")),
                rel(0, add_kind("link")),
                rel(0, edge("e", "a", "b", "link")),
                rel(0, node("a", "node", None)),
                rel(0, edge("e", "a", "b", "link")),
                rel(0, edge("e", "b", "a", "link")),
                rel(0, edge("e", "a", "b", "link")),
                rel(0, node("b", "node", None)),
                rel(0, edge("e", "a", "b", "flygraph:retired")),
                rel(0, edge("e", "a", "b", "ghost")),
                rel(0, edge("e", "a", "b", "link")),
                rel(0, edge("e", "b", "a", "node")),
                rel(0, edge("e", "a", "b", "flygraph:retired")),
                rel(0, edge("e", "b", "b", "flygraph:retired")),
                rel(0, edge("e", "a", "a", "flygraph:retired")),
                rel(0, edge("e2", "a", "a", "flygraph:lease")),
                rel(0, edge("e3", "b", "a", "link")),
                rel(0, edge("e", "b", "a", "flygraph:retired")),
                rel(0, edge("e", "b", "a", "link")),
                rel(0, edge("e", "b", "a", "flygraph:retired")),
                rel(0, edge("e", "zz", "a", "flygraph:retired")),
                rel(0, node("c", "node", None)),
                rel(0, edge("e4", "c", "a", "link")),
                rel(0, node("a", "flygraph:retired", None)),
                rel(0, edge("e3", "b", "a", "flygraph:retired")),
                rel(0, edge("e3", "b", "c", "link")),
                rel(0, edge("e3", "b", "c", "flygraph:retired")),
                rel(0, edge("e2", "a", "a", "flygraph:retired")),
                rel(0, edge("e9", "zz", "a", "link")),
                rel(0, edge("e9", "a", "zz", "link")),
                rel(0, edge("e9", "zz", "a", "ghost")),
                rel(0, edge("e4", "c", "a", "flygraph:retired")),
                rel(0, edge("e4", "c", "c", "link")),
                rel(0, edge("e4", "c", "c", "flygraph:retired")),
            ],
        },
        HandCase {
            name: "edge kind retired after use; vocabulary retire while rows live",
            ops: vec![
                rel(0, add_kind("node")),
                rel(0, add_kind("link")),
                rel(0, add_kind("owns")),
                rel(0, node("a", "node", None)),
                rel(0, node("b", "owns", Some("x"))),
                rel(0, edge("e", "a", "b", "owns")),
                rel(0, retire_kind("owns")),
                rel(0, edge("e", "a", "b", "owns")),
                rel(0, edge("e", "b", "a", "link")),
                rel(0, edge("f", "a", "b", "owns")),
                rel(0, node("b", "owns", Some("y"))),
                rel(0, node("b", "node", None)),
                rel(0, edge("e", "b", "a", "flygraph:retired")),
            ],
        },
        HandCase {
            name: "claims: boundaries",
            ops: vec![
                rel(0, add_kind("node")),
                rel(0, acquire("a", "al", 10, "c1")),
                rel(0, node("a", "node", None)),
                rel(0, acquire("a", "al", 0, "c1")),
                rel(0, acquire("a", "al", -1, "c1")),
                rel(0, acquire("a", "al", 1, "c1")),
                rel(0, acquire("a", "bo", 5, "c2")),
                rel(0, acquire("a", "bo", 5, "c1")),
                rel(0, acquire("a", "bo", 0, "c1")),
                rel(1, acquire("a", "bo", 6, "c2")),
                rel(1, acquire("a", "bo", 6, "c3")),
                rel(1, transfer("c1", "x", 10, "c4")),
                rel(1, retire_claim("c1")),
                rel(1, retire_claim("c1")),
                rel(1, transfer("c1", "x", 10, "c4")),
                rel(4, transfer("c2", "x", 13, "c2")),
                rel(4, transfer("c2", "x", 13, "c1")),
                rel(4, transfer("c2", "x", 8, "c4")),
                rel(4, transfer("c2", "x", 7, "c4")),
                rel(4, transfer("c2", "x", 9, "c4")),
                rel(4, transfer("c2", "x", 9, "c5")),
                rel(3, transfer("c4", "y", 9, "c5")),
                rel(0, transfer("c5", "y", 5, "c6")),
                rel(5, transfer("c5", "y", 12, "c6")),
                rel(6, transfer("c5", "y", 13, "c7")),
                rel(6, transfer("c5", "y", 13, "c7")),
                rel(6, transfer("zz", "y", 13, "c8")),
                rel(6, transfer("zz", "y", -1, "c1")),
                rel(6, retire_claim("zz")),
                rel(6, retire_claim("c7")),
                rel(6, acquire("a", "q", 13, "c9")),
                rel(6, acquire("a", "q", 13, "c7")),
                rel(6, acquire("zz", "q", -1, "c7")),
            ],
        },
        HandCase {
            name: "claims on retired node; transfer after node retired",
            ops: vec![
                rel(0, add_kind("node")),
                rel(0, node("a", "node", None)),
                rel(0, acquire("a", "al", 100, "c1")),
                rel(0, node("a", "flygraph:retired", None)),
                rel(0, transfer("c1", "bo", 200, "c2")),
                rel(0, transfer("c1", "bo", -5, "c1")),
                rel(0, acquire("a", "bo", 200, "c2")),
                rel(0, acquire("a", "bo", -200, "c1")),
                rel(200, transfer("c1", "bo", 500, "c2")),
                rel(200, retire_claim("c1")),
                rel(200, retire_claim("c1")),
                rel(200, transfer("c1", "bo", 500, "c2")),
            ],
        },
        HandCase {
            name: "retired lease id reuse; lease expired then retired; two nodes",
            ops: vec![
                rel(0, add_kind("node")),
                rel(0, node("a", "node", None)),
                rel(0, node("b", "node", None)),
                rel(0, acquire("a", "al", 2, "c1")),
                rel(0, acquire("b", "al", 2, "c2")),
                rel(0, acquire("b", "al", 2, "c1")),
                rel(0, retire_claim("c1")),
                rel(0, acquire("a", "al", 2, "c1")),
                rel(0, acquire("a", "al", 2, "c3")),
                rel(0, transfer("c3", "bo", 9, "c2")),
                rel(0, transfer("c2", "bo", 9, "c3")),
                rel(0, transfer("c2", "bo", 9, "c4")),
                rel(3, acquire("a", "x", 7, "c5")),
                rel(3, acquire("a", "x", 7, "c6")),
                rel(3, retire_claim("c3")),
                rel(3, retire_claim("c5")),
                rel(3, acquire("a", "x", 7, "c6")),
            ],
        },
        HandCase {
            name: "clock: backward clamped, extremes",
            ops: vec![
                rel(-100, add_kind("node")),
                rel(-100, node("a", "node", None)),
                abs(0, node("a", "node", Some("1"))),
                abs(i64::MIN, node("a", "node", Some("2"))),
                abs(-1, acquire("a", "al", 1, "c1")),
                rel(10, add_kind("k")),
                rel(5, retire_kind("k")),
                rel(10, retire_claim("c1")),
                rel(10, acquire("a", "al", i64::MAX, "c2")),
                abs(i64::MAX - 1, node("a", "node", Some("3"))),
                abs(i64::MAX - 1, transfer("c2", "bo", i64::MAX, "c3")),
                abs(i64::MAX - 1, transfer("c3", "bo", i64::MAX - 1, "c4")),
                abs(i64::MAX, transfer("c3", "bo", i64::MAX, "c4")),
                abs(i64::MAX, acquire("a", "al", i64::MAX, "c5")),
                abs(i64::MAX, retire_claim("c3")),
                abs(0, acquire("a", "al", i64::MAX, "c5")),
                abs(0, node("a", "flygraph:retired", None)),
                abs(0, add_kind("late")),
                rel(0, acquire("a", "al", i64::MIN, "c6")),
            ],
        },
        HandCase {
            name: "same id across namespaces and weird strings",
            ops: vec![
                rel(0, add_kind("node")),
                rel(0, add_kind("link")),
                rel(0, node("x", "node", None)),
                rel(0, edge("x", "x", "x", "link")),
                rel(0, acquire("x", "x", 5, "x")),
                rel(0, add_kind("x")),
                rel(0, node("x", "x", Some("x"))),
                rel(0, edge("x", "x", "x", "x")),
                rel(0, retire_kind("x")),
                rel(0, transfer("x", "x", 6, "X")),
                rel(0, node("a\0b", "node", None)),
                rel(0, node("a", "flygraph:retired", None)),
                rel(0, node("a\0b", "node", Some("s"))),
                rel(0, edge("q", "a\0b", "x", "link")),
                rel(0, node("a\0", "flygraph:retired", None)),
                rel(0, edge("q", "a\0b", "x", "flygraph:retired")),
                rel(0, node("1", "node", None)),
                rel(0, node("1.0", "flygraph:retired", None)),
                rel(0, node("01", "node", None)),
                rel(0, edge("1", "1", "01", "link")),
                rel(0, edge("1.0", "1", "01", "flygraph:retired")),
                rel(0, edge("1", "1", "1.0", "link")),
                rel(0, acquire("1", "h", 5, "1")),
                rel(0, acquire("01", "h", 5, "1.0")),
                rel(0, retire_claim("01")),
                rel(0, retire_claim("1.0")),
                rel(0, add_kind("Retired")),
                rel(0, node("1", "Retired", Some("not a tombstone"))),
                rel(0, edge("1", "1", "01", "Retired")),
                rel(0, edge("1", "1", "01", "link")),
                rel(0, add_kind("retired\0")),
                rel(0, node("1", "retired\0", Some("v"))),
                rel(0, edge("1", "1", "01", "retired\0")),
                rel(0, add_kind("flygraph:retired\0")),
                rel(0, node("1", "flygraph:retired\0", None)),
                rel(0, edge("1", "1", "01", "flygraph:retired\0")),
                rel(0, add_kind("retired")),
                rel(0, node("1", "retired", Some("not a tombstone either"))),
                rel(0, edge("1", "01", "1", "retired")),
                rel(0, node("01", "node", Some("still"))),
            ],
        },
    ]
}

fn resolve_when(when: When, t0: i64) -> i64 {
    match when {
        When::Rel(delta) => t0.saturating_add(delta),
        When::Abs(at) => at,
    }
}

fn rewrite_claim_times(op: WriteOp, t0: i64, when: When) -> WriteOp {
    match (when, op) {
        (
            When::Rel(_),
            WriteOp::AcquireClaim {
                node_id,
                holder,
                expires_at,
                claim_id,
            },
        ) => WriteOp::AcquireClaim {
            node_id,
            holder,
            expires_at: t0.saturating_add(expires_at),
            claim_id,
        },
        (
            When::Rel(_),
            WriteOp::TransferClaim {
                old_claim_id,
                new_holder,
                new_expires_at,
                new_claim_id,
            },
        ) => WriteOp::TransferClaim {
            old_claim_id,
            new_holder,
            new_expires_at: t0.saturating_add(new_expires_at),
            new_claim_id,
        },
        (_, other) => other,
    }
}

pub fn run_hand() -> Result<(), String> {
    for case in hand_cases() {
        for disk in [false, true] {
            let mut session = Session::open(disk)?;
            let t0 = session
                .store
                .last_recorded_at()
                .map_err(|e| format!("clock: {e}"))?;
            let mut state = GraphState::init(t0);
            for (i, (when, op)) in case.ops.iter().enumerate() {
                let now = resolve_when(*when, t0);
                let op = rewrite_claim_times(op.clone(), t0, *when);
                if let Err(problem) = compare_step(&mut session.store, &mut state, now, &op) {
                    return Err(format!(
                        "hand case '{}' disk={disk} step {i} t0={t0}\n{problem}",
                        case.name
                    ));
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runner(cases: u32) -> TestRunner {
        TestRunner::new(Config {
            cases: prop_cases(cases),
            failure_persistence: None,
            ..Config::default()
        })
    }

    #[test]
    fn hand_edge_cases_match_oracle() {
        run_hand().expect("hand suite");
    }

    #[test]
    fn memory_sequences_match_oracle() {
        runner(DEFAULT_CASES)
            .run(&sequence_strategy(DEFAULT_MAX_LEN, false), |sequence| {
                run_sequence(&sequence, false).map_err(TestCaseError::fail)?;
                Ok(())
            })
            .expect("memory sequences");
    }

    #[test]
    fn disk_sequences_survive_reopen() {
        runner(24)
            .run(&sequence_strategy(32, false), |sequence| {
                run_sequence(&sequence, true).map_err(TestCaseError::fail)?;
                Ok(())
            })
            .expect("disk sequences");
    }

    #[test]
    fn weird_sequences_match_oracle() {
        runner(24)
            .run(&sequence_strategy(32, true), |sequence| {
                run_sequence(&sequence, false).map_err(TestCaseError::fail)?;
                Ok(())
            })
            .expect("weird sequences");
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 16,
            .. ProptestConfig::default()
        })]

        #[test]
        fn lease_kind_and_unknown_retire_are_rejected(
            node_id in text_strategy(true),
            edge_id in text_strategy(true)
        ) {
            let sequence = FuzzSequence {
                ops: vec![
                    FuzzOp { now: 1, write: FuzzWrite::AddKind { kind: "node".into() } },
                    FuzzOp { now: 1, write: FuzzWrite::RecordNode { node_id: node_id.clone(), kind: "node".into(), value: None } },
                    FuzzOp { now: 2, write: FuzzWrite::RecordNode { node_id: node_id.clone(), kind: "flygraph:lease".into(), value: Some("v".into()) } },
                    FuzzOp { now: 2, write: FuzzWrite::RecordEdge { edge_id, src: node_id.clone(), dst: node_id, kind: "flygraph:lease".into() } },
                    FuzzOp { now: 3, write: FuzzWrite::RecordNode { node_id: "ghost".into(), kind: "flygraph:retired".into(), value: None } },
                ],
            };
            prop_assert!(run_sequence(&sequence, false).is_ok());
        }
    }
}
