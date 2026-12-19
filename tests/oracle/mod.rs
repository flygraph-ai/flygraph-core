#![allow(dead_code)]

use std::fmt;

pub type EventId = i64;
pub type Timestamp = i64;
pub type NodeId = String;
pub type EdgeId = String;
pub type ClaimId = String;
pub type Kind = String;

pub const K_RETIRED: &str = "flygraph:retired";
pub const K_LEASE: &str = "flygraph:lease";

pub const SEED_KINDS: [&str; 2] = [K_RETIRED, K_LEASE];

pub fn is_seed_kind(k: &str) -> bool {
    SEED_KINDS.contains(&k)
}

pub const RESERVED_PREFIX: &str = "flygraph:";

pub fn is_reserved(k: &str) -> bool {
    k.starts_with(RESERVED_PREFIX)
}

pub fn max_ts(a: Timestamp, b: Timestamp) -> Timestamp {
    if a <= b { b } else { a }
}

pub fn distinct_ids(ids: &[NodeId]) -> Vec<NodeId> {
    let mut out: Vec<NodeId> = Vec::new();
    for id in ids {
        if !out.contains(id) {
            out.push(id.clone());
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreError {
    InvariantViolation(String),
    ClaimConflict(String),
    NotFound(String),
    Storage(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::InvariantViolation(m) => write!(f, "{m}"),
            StoreError::ClaimConflict(m) => write!(f, "{m}"),
            StoreError::NotFound(m) => write!(f, "{m}"),
            StoreError::Storage(m) => write!(f, "{m}"),
        }
    }
}

impl StoreError {
    pub fn prefix(&self) -> &'static str {
        match self {
            StoreError::InvariantViolation(_) => "INVARIANT:",
            StoreError::ClaimConflict(_) => "CONFLICT:",
            StoreError::NotFound(_) => "NOT_FOUND:",
            StoreError::Storage(_) => "STORAGE:",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventRow {
    pub event_id: EventId,
    pub recorded_at: Timestamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VocabAction {
    Add,
    Retire,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VocabRow {
    pub event_id: EventId,
    pub kind: Kind,
    pub action: VocabAction,
    pub version: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeRow {
    pub event_id: EventId,
    pub node_id: NodeId,
    pub kind: Kind,
    pub value: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EdgeRow {
    pub event_id: EventId,
    pub edge_id: EdgeId,
    pub src_node_id: NodeId,
    pub dst_node_id: NodeId,
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaimRow {
    pub event_id: EventId,
    pub claim_id: ClaimId,
    pub node_id: NodeId,
    pub holder: String,
    pub kind: Kind,
    pub expires_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct GraphState {
    pub events: Vec<EventRow>,
    pub vocab: Vec<VocabRow>,
    pub nodes: Vec<NodeRow>,
    pub edges: Vec<EdgeRow>,
    pub claims: Vec<ClaimRow>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Vocab(VocabRow),
    Node(NodeRow),
    Edge(EdgeRow),
    Claim(ClaimRow),
}

impl Change {
    pub fn event_id(&self) -> EventId {
        match self {
            Change::Vocab(r) => r.event_id,
            Change::Node(r) => r.event_id,
            Change::Edge(r) => r.event_id,
            Change::Claim(r) => r.event_id,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshots {
    pub vocab_version: u64,
    pub active_vocabulary: Vec<Kind>,
    pub active_nodes: Vec<NodeRow>,
    pub active_edges: Vec<EdgeRow>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WriteOp {
    AddKind {
        kind: Kind,
    },
    RetireKind {
        kind: Kind,
    },
    RecordNode {
        node_id: NodeId,
        kind: Kind,
        value: Option<String>,
    },
    RecordEdge {
        edge_id: EdgeId,
        src: NodeId,
        dst: NodeId,
        kind: Kind,
    },
    AcquireClaim {
        node_id: NodeId,
        holder: String,
        expires_at: Timestamp,
        claim_id: ClaimId,
    },
    RetireClaim {
        claim_id: ClaimId,
    },
    TransferClaim {
        old_claim_id: ClaimId,
        new_holder: String,
        new_expires_at: Timestamp,
        new_claim_id: ClaimId,
    },
}

impl GraphState {
    pub fn init(t0: Timestamp) -> Self {
        let events = vec![EventRow {
            event_id: 1,
            recorded_at: t0,
        }];
        let vocab: Vec<VocabRow> = SEED_KINDS
            .iter()
            .rev()
            .map(|k| VocabRow {
                event_id: 1,
                kind: (*k).to_string(),
                action: VocabAction::Add,
                version: 1,
            })
            .collect();
        GraphState {
            events,
            vocab,
            nodes: Vec::new(),
            edges: Vec::new(),
            claims: Vec::new(),
        }
    }

    pub fn open_or_init(existing: Option<GraphState>, t0: Timestamp) -> GraphState {
        match existing {
            Some(s) => s,
            None => GraphState::init(t0),
        }
    }

    pub fn last_event_id(&self) -> EventId {
        self.events.first().map(|e| e.event_id).unwrap_or(0)
    }

    pub fn last_recorded_at(&self) -> Timestamp {
        self.events.first().map(|e| e.recorded_at).unwrap_or(0)
    }

    pub fn vocab_version(&self) -> u64 {
        self.vocab.first().map(|v| v.version).unwrap_or(0)
    }

    pub fn kind_exists(&self, k: &str) -> bool {
        self.vocab.iter().any(|v| v.kind == k)
    }

    pub fn kind_retired(&self, k: &str) -> bool {
        self.vocab
            .iter()
            .any(|v| v.kind == k && v.action == VocabAction::Retire)
    }

    pub fn kind_active(&self, k: &str) -> bool {
        self.kind_exists(k) && !self.kind_retired(k)
    }

    pub fn active_vocabulary(&self) -> Vec<Kind> {
        self.vocab
            .iter()
            .filter(|v| v.action == VocabAction::Add && !self.kind_retired(&v.kind))
            .map(|v| v.kind.clone())
            .collect()
    }

    pub fn node_exists(&self, nid: &str) -> bool {
        self.nodes.iter().any(|n| n.node_id == nid)
    }

    pub fn node_retired(&self, nid: &str) -> bool {
        self.nodes
            .iter()
            .any(|n| n.node_id == nid && n.kind == K_RETIRED)
    }

    pub fn node_active(&self, nid: &str) -> bool {
        self.node_exists(nid) && !self.node_retired(nid)
    }

    pub fn active_nodes(&self) -> Vec<NodeRow> {
        let mut seen: Vec<(NodeId, Kind)> = Vec::new();
        let mut out = Vec::new();
        for r in &self.nodes {
            if self.node_retired(&r.node_id)
                || seen.iter().any(|s| s.0 == r.node_id && s.1 == r.kind)
            {
                continue;
            }
            seen.push((r.node_id.clone(), r.kind.clone()));
            out.push(r.clone());
        }
        out
    }

    pub fn edge_exists(&self, eid: &str) -> bool {
        self.edges.iter().any(|e| e.edge_id == eid)
    }

    pub fn edge_retired(&self, eid: &str) -> bool {
        self.edges
            .iter()
            .any(|e| e.edge_id == eid && e.kind == K_RETIRED)
    }

    pub fn edge_endpoints_mismatch(&self, eid: &str, src: &str, dst: &str) -> bool {
        match self.edge_endpoints(eid) {
            Some((esrc, edst)) => esrc != src || edst != dst,
            None => false,
        }
    }

    pub fn edge_endpoints(&self, eid: &str) -> Option<(NodeId, NodeId)> {
        self.edges
            .iter()
            .find(|e| e.edge_id == eid)
            .map(|e| (e.src_node_id.clone(), e.dst_node_id.clone()))
    }

    pub fn active_edges(&self) -> Vec<EdgeRow> {
        let mut seen: Vec<EdgeId> = Vec::new();
        let mut out = Vec::new();
        for r in &self.edges {
            if self.edge_retired(&r.edge_id) || seen.iter().any(|s| s == &r.edge_id) {
                continue;
            }
            seen.push(r.edge_id.clone());
            if self.node_active(&r.src_node_id) && self.node_active(&r.dst_node_id) {
                out.push(r.clone());
            }
        }
        out
    }

    pub fn claim_lease(&self, cid: &str) -> Option<&ClaimRow> {
        self.claims
            .iter()
            .find(|c| c.claim_id == cid && c.kind == K_LEASE)
    }

    pub fn claim_exists(&self, cid: &str) -> bool {
        self.claims.iter().any(|c| c.claim_id == cid)
    }

    pub fn claim_retired(&self, cid: &str) -> bool {
        self.claims
            .iter()
            .any(|c| c.claim_id == cid && c.kind == K_RETIRED)
    }

    pub fn active_claims(&self, now: Timestamp) -> Vec<ClaimRow> {
        self.claims
            .iter()
            .filter(|c| {
                c.kind == K_LEASE
                    && !self.claim_retired(&c.claim_id)
                    && !self.node_retired(&c.node_id)
                    && max_ts(self.last_recorded_at(), now) < c.expires_at
            })
            .cloned()
            .collect()
    }

    pub fn node_has_active_claim(&self, nid: &str, now: Timestamp) -> bool {
        self.active_claims(now).iter().any(|c| c.node_id == nid)
    }

    pub fn carries(&self, nid: &str, k: &str) -> bool {
        self.active_nodes()
            .iter()
            .any(|r| r.node_id == nid && r.kind == k)
    }

    pub fn matches_kinds(&self, all_of: &[Kind], none_of: &[Kind], nid: &str) -> bool {
        all_of.iter().all(|k| self.carries(nid, k)) && !none_of.iter().any(|k| self.carries(nid, k))
    }

    pub fn node_by_id(&self, nid: &str) -> Vec<NodeRow> {
        self.active_nodes()
            .into_iter()
            .filter(|r| r.node_id == nid)
            .collect()
    }

    pub fn edge_by_id(&self, eid: &str) -> Option<EdgeRow> {
        self.active_edges().into_iter().find(|e| e.edge_id == eid)
    }

    pub fn lease_on(&self, nid: &str, now: Timestamp) -> Option<ClaimRow> {
        self.active_claims(now)
            .into_iter()
            .find(|c| c.node_id == nid)
    }

    pub fn nodes_by_kinds(&self, all_of: &[Kind], none_of: &[Kind], limit: usize) -> Vec<NodeRow> {
        let matching: Vec<NodeId> = self
            .active_nodes()
            .iter()
            .filter(|r| self.matches_kinds(all_of, none_of, &r.node_id))
            .map(|r| r.node_id.clone())
            .collect();
        let ids: Vec<NodeId> = distinct_ids(&matching).into_iter().take(limit).collect();
        self.active_nodes()
            .into_iter()
            .filter(|r| ids.contains(&r.node_id))
            .collect()
    }

    pub fn unclaimed_nodes(
        &self,
        all_of: &[Kind],
        none_of: &[Kind],
        now: Timestamp,
        limit: usize,
    ) -> Vec<NodeRow> {
        let recorded: Vec<NodeId> = self.nodes.iter().rev().map(|r| r.node_id.clone()).collect();
        distinct_ids(&recorded)
            .into_iter()
            .filter(|nid| {
                self.node_active(nid)
                    && self.matches_kinds(all_of, none_of, nid)
                    && !self.node_has_active_claim(nid, now)
            })
            .take(limit)
            .flat_map(|nid| self.node_by_id(&nid))
            .collect()
    }

    pub fn edges_from(&self, nid: &str) -> Vec<EdgeRow> {
        self.active_edges()
            .into_iter()
            .filter(|e| e.src_node_id == nid)
            .collect()
    }

    pub fn edges_to(&self, nid: &str) -> Vec<EdgeRow> {
        self.active_edges()
            .into_iter()
            .filter(|e| e.dst_node_id == nid)
            .collect()
    }

    pub fn recorded_at(&self, eid: EventId) -> Timestamp {
        self.events
            .iter()
            .find(|e| e.event_id == eid)
            .map(|e| e.recorded_at)
            .unwrap_or(0)
    }

    pub fn node_history(&self, nid: &str) -> Vec<(Timestamp, NodeRow)> {
        self.nodes
            .iter()
            .filter(|r| r.node_id == nid)
            .map(|r| (self.recorded_at(r.event_id), r.clone()))
            .collect()
    }

    pub fn claim_history(&self, nid: &str) -> Vec<(Timestamp, ClaimRow)> {
        self.claims
            .iter()
            .filter(|c| c.node_id == nid)
            .map(|c| (self.recorded_at(c.event_id), c.clone()))
            .collect()
    }

    pub fn changes_at(&self, eid: EventId) -> Vec<Change> {
        let vocab = self.vocab.iter().filter(|r| r.event_id == eid);
        let nodes = self.nodes.iter().filter(|r| r.event_id == eid);
        let edges = self.edges.iter().filter(|r| r.event_id == eid);
        let claims = self.claims.iter().filter(|r| r.event_id == eid);
        let mut changes: Vec<Change> = vocab
            .map(|r| Change::Vocab(r.clone()))
            .chain(nodes.map(|r| Change::Node(r.clone())))
            .chain(edges.map(|r| Change::Edge(r.clone())))
            .chain(claims.map(|r| Change::Claim(r.clone())))
            .collect();
        changes.reverse();
        changes
    }

    pub fn events_after(&self, after: EventId, limit: usize) -> Vec<(Timestamp, Change)> {
        self.events
            .iter()
            .rev()
            .filter(|e| after < e.event_id)
            .take(limit)
            .flat_map(|e| {
                self.changes_at(e.event_id)
                    .into_iter()
                    .map(|c| (e.recorded_at, c))
            })
            .collect()
    }

    pub fn snapshots(&self) -> Snapshots {
        Snapshots {
            vocab_version: self.vocab_version(),
            active_vocabulary: self.active_vocabulary(),
            active_nodes: self.active_nodes(),
            active_edges: self.active_edges(),
        }
    }

    fn next_event(&self, now: Timestamp) -> EventRow {
        EventRow {
            event_id: self.last_event_id() + 1,
            recorded_at: max_ts(self.last_recorded_at(), now),
        }
    }

    pub fn apply(&mut self, now: Timestamp, op: WriteOp) -> Result<EventId, StoreError> {
        let (eid, next) = step(self, now, op)?;
        *self = next;
        Ok(eid)
    }
}

pub fn next_event(s: &GraphState, now: Timestamp) -> EventRow {
    s.next_event(now)
}

pub fn step(
    s: &GraphState,
    now: Timestamp,
    op: WriteOp,
) -> Result<(EventId, GraphState), StoreError> {
    let ev = s.next_event(now);
    match op {
        WriteOp::AddKind { kind: k } => {
            if is_reserved(&k) {
                return Err(StoreError::InvariantViolation(
                    "INVARIANT: kind name is reserved".into(),
                ));
            }
            if s.kind_retired(&k) {
                return Err(StoreError::InvariantViolation(
                    "INVARIANT: cannot re-add retired kind".into(),
                ));
            }
            if s.kind_exists(&k) {
                return Err(StoreError::InvariantViolation(
                    "INVARIANT: kind already exists".into(),
                ));
            }
            let row = VocabRow {
                event_id: ev.event_id,
                kind: k,
                action: VocabAction::Add,
                version: s.vocab_version() + 1,
            };
            let mut next = s.clone();
            next.events.insert(0, ev.clone());
            next.vocab.insert(0, row);
            Ok((ev.event_id, next))
        }
        WriteOp::RetireKind { kind: k } => {
            if is_seed_kind(&k) {
                return Err(StoreError::InvariantViolation(
                    "INVARIANT: seed kind is permanently locked".into(),
                ));
            }
            if !s.kind_exists(&k) {
                return Err(StoreError::NotFound("NOT_FOUND: unknown kind".into()));
            }
            if s.kind_retired(&k) {
                return Err(StoreError::InvariantViolation(
                    "INVARIANT: kind already retired".into(),
                ));
            }
            let row = VocabRow {
                event_id: ev.event_id,
                kind: k,
                action: VocabAction::Retire,
                version: s.vocab_version() + 1,
            };
            let mut next = s.clone();
            next.events.insert(0, ev.clone());
            next.vocab.insert(0, row);
            Ok((ev.event_id, next))
        }
        WriteOp::RecordNode {
            node_id: nid,
            kind: k,
            value: val,
        } => {
            if !s.kind_active(&k) {
                return Err(StoreError::InvariantViolation(
                    "INVARIANT: kind unknown or retired".into(),
                ));
            }
            if k == K_LEASE {
                return Err(StoreError::InvariantViolation(
                    "INVARIANT: flygraph:lease cannot label a node or an edge".into(),
                ));
            }
            if s.node_retired(&nid) {
                return Err(StoreError::InvariantViolation(
                    "INVARIANT: node is permanently retired".into(),
                ));
            }
            if k == K_RETIRED && !s.node_exists(&nid) {
                return Err(StoreError::NotFound(
                    "NOT_FOUND: cannot retire unknown node".into(),
                ));
            }
            if k == K_RETIRED && val.is_some() {
                return Err(StoreError::InvariantViolation(
                    "INVARIANT: node retirement value must be None".into(),
                ));
            }
            let row = NodeRow {
                event_id: ev.event_id,
                node_id: nid,
                kind: k,
                value: val,
            };
            let mut next = s.clone();
            next.events.insert(0, ev.clone());
            next.nodes.insert(0, row);
            Ok((ev.event_id, next))
        }
        WriteOp::RecordEdge {
            edge_id: eid,
            src,
            dst,
            kind: k,
        } => {
            if !s.kind_active(&k) {
                return Err(StoreError::InvariantViolation(
                    "INVARIANT: kind unknown or retired".into(),
                ));
            }
            if k == K_LEASE {
                return Err(StoreError::InvariantViolation(
                    "INVARIANT: flygraph:lease cannot label a node or an edge".into(),
                ));
            }
            if s.edge_retired(&eid) {
                return Err(StoreError::InvariantViolation(
                    "INVARIANT: edge is permanently retired".into(),
                ));
            }
            if !s.node_exists(&src) || !s.node_exists(&dst) {
                return Err(StoreError::NotFound(
                    "NOT_FOUND: edge endpoint node does not exist".into(),
                ));
            }
            if s.node_retired(&src) || s.node_retired(&dst) {
                return Err(StoreError::InvariantViolation(
                    "INVARIANT: edge endpoint node is retired".into(),
                ));
            }
            if s.edge_endpoints_mismatch(&eid, &src, &dst) {
                return Err(StoreError::InvariantViolation(
                    "INVARIANT: edge endpoints are immutable".into(),
                ));
            }
            if k == K_RETIRED && !s.edge_exists(&eid) {
                return Err(StoreError::NotFound(
                    "NOT_FOUND: cannot retire unknown edge".into(),
                ));
            }
            let row = EdgeRow {
                event_id: ev.event_id,
                edge_id: eid,
                src_node_id: src,
                dst_node_id: dst,
                kind: k,
            };
            let mut next = s.clone();
            next.events.insert(0, ev.clone());
            next.edges.insert(0, row);
            Ok((ev.event_id, next))
        }
        WriteOp::AcquireClaim {
            node_id: nid,
            holder,
            expires_at: exp,
            claim_id: cid,
        } => {
            if !s.node_exists(&nid) {
                return Err(StoreError::NotFound(
                    "NOT_FOUND: claim target node does not exist".into(),
                ));
            }
            if s.node_retired(&nid) {
                return Err(StoreError::InvariantViolation(
                    "INVARIANT: cannot claim retired node".into(),
                ));
            }
            if s.claim_exists(&cid) {
                return Err(StoreError::InvariantViolation(
                    "INVARIANT: claim_id must be fresh".into(),
                ));
            }
            if exp <= ev.recorded_at {
                return Err(StoreError::InvariantViolation(
                    "INVARIANT: expires_at must be > recorded_at".into(),
                ));
            }
            if s.node_has_active_claim(&nid, ev.recorded_at) {
                return Err(StoreError::ClaimConflict(
                    "CONFLICT: node already holds an active lease".into(),
                ));
            }
            let row = ClaimRow {
                event_id: ev.event_id,
                claim_id: cid,
                node_id: nid,
                holder,
                kind: K_LEASE.to_string(),
                expires_at: exp,
            };
            let mut next = s.clone();
            next.events.insert(0, ev.clone());
            next.claims.insert(0, row);
            Ok((ev.event_id, next))
        }
        WriteOp::RetireClaim { claim_id: cid } => {
            let old = match s.claim_lease(&cid) {
                None => {
                    return Err(StoreError::NotFound("NOT_FOUND: unknown claim_id".into()));
                }
                Some(old) => old.clone(),
            };
            if s.claim_retired(&cid) {
                return Err(StoreError::InvariantViolation(
                    "INVARIANT: claim already retired".into(),
                ));
            }
            let row = ClaimRow {
                event_id: ev.event_id,
                claim_id: cid,
                node_id: old.node_id,
                holder: old.holder,
                kind: K_RETIRED.to_string(),
                expires_at: old.expires_at,
            };
            let mut next = s.clone();
            next.events.insert(0, ev.clone());
            next.claims.insert(0, row);
            Ok((ev.event_id, next))
        }
        WriteOp::TransferClaim {
            old_claim_id: old_cid,
            new_holder,
            new_expires_at: new_exp,
            new_claim_id: new_cid,
        } => {
            let old = match s.claim_lease(&old_cid) {
                None => {
                    return Err(StoreError::NotFound("NOT_FOUND: unknown claim_id".into()));
                }
                Some(old) => old.clone(),
            };
            if s.claim_retired(&old_cid) {
                return Err(StoreError::InvariantViolation(
                    "INVARIANT: claim already retired".into(),
                ));
            }
            if s.node_retired(&old.node_id) {
                return Err(StoreError::InvariantViolation(
                    "INVARIANT: target node is retired".into(),
                ));
            }
            if ev.recorded_at >= old.expires_at {
                return Err(StoreError::ClaimConflict(
                    "CONFLICT: old claim expired at recorded_at".into(),
                ));
            }
            if s.claim_exists(&new_cid) || new_cid == old_cid {
                return Err(StoreError::InvariantViolation(
                    "INVARIANT: new_claim_id must be fresh".into(),
                ));
            }
            if new_exp <= ev.recorded_at {
                return Err(StoreError::InvariantViolation(
                    "INVARIANT: new_expires_at must be > recorded_at".into(),
                ));
            }
            let retire_row = ClaimRow {
                event_id: ev.event_id,
                claim_id: old_cid,
                node_id: old.node_id.clone(),
                holder: old.holder.clone(),
                kind: K_RETIRED.to_string(),
                expires_at: old.expires_at,
            };
            let acquire_row = ClaimRow {
                event_id: ev.event_id,
                claim_id: new_cid,
                node_id: old.node_id,
                holder: new_holder,
                kind: K_LEASE.to_string(),
                expires_at: new_exp,
            };
            let mut next = s.clone();
            next.events.insert(0, ev.clone());
            next.claims.insert(0, retire_row);
            next.claims.insert(0, acquire_row);
            Ok((ev.event_id, next))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: Timestamp = 1_000;
    const K_NODE: &str = "node";
    const K_LINK: &str = "link";

    fn ok(s: &mut GraphState, now: Timestamp, op: WriteOp) -> EventId {
        s.apply(now, op).expect("expected Ok")
    }

    fn err(s: &GraphState, now: Timestamp, op: WriteOp) -> StoreError {
        step(s, now, op).expect_err("expected Err")
    }

    fn add(k: &str) -> WriteOp {
        WriteOp::AddKind { kind: k.into() }
    }

    fn retire(k: &str) -> WriteOp {
        WriteOp::RetireKind { kind: k.into() }
    }

    fn with_kinds(list: &[&str]) -> GraphState {
        let mut s = GraphState::init(T0);
        for k in list {
            ok(&mut s, T0, add(k));
        }
        s
    }

    fn node(nid: &str, k: &str, v: Option<&str>) -> WriteOp {
        WriteOp::RecordNode {
            node_id: nid.into(),
            kind: k.into(),
            value: v.map(|s| s.to_string()),
        }
    }

    fn edge(eid: &str, src: &str, dst: &str, k: &str) -> WriteOp {
        WriteOp::RecordEdge {
            edge_id: eid.into(),
            src: src.into(),
            dst: dst.into(),
            kind: k.into(),
        }
    }

    fn acquire(nid: &str, holder: &str, exp: Timestamp, cid: &str) -> WriteOp {
        WriteOp::AcquireClaim {
            node_id: nid.into(),
            holder: holder.into(),
            expires_at: exp,
            claim_id: cid.into(),
        }
    }

    fn transfer(old: &str, holder: &str, exp: Timestamp, new: &str) -> WriteOp {
        WriteOp::TransferClaim {
            old_claim_id: old.into(),
            new_holder: holder.into(),
            new_expires_at: exp,
            new_claim_id: new.into(),
        }
    }

    fn retire_claim(cid: &str) -> WriteOp {
        WriteOp::RetireClaim {
            claim_id: cid.into(),
        }
    }

    fn leases(claims: &[ClaimRow]) -> Vec<(&str, &str)> {
        claims
            .iter()
            .map(|c| (c.node_id.as_str(), c.holder.as_str()))
            .collect()
    }

    fn kinds(list: &[&str]) -> Vec<Kind> {
        list.iter().map(|k| k.to_string()).collect()
    }

    fn cells(rows: &[NodeRow]) -> Vec<(&str, &str)> {
        rows.iter()
            .map(|r| (r.node_id.as_str(), r.kind.as_str()))
            .collect()
    }

    fn changed(log: &[(Timestamp, Change)]) -> Vec<(Timestamp, EventId, &str)> {
        log.iter()
            .map(|(at, change)| {
                let kind = match change {
                    Change::Vocab(r) => r.kind.as_str(),
                    Change::Node(r) => r.kind.as_str(),
                    Change::Edge(r) => r.kind.as_str(),
                    Change::Claim(r) => r.kind.as_str(),
                };
                (*at, change.event_id(), kind)
            })
            .collect()
    }

    #[test]
    fn init_seeds_event_one_and_exactly_two_kinds() {
        let s = GraphState::init(T0);
        assert_eq!(s.last_event_id(), 1);
        assert_eq!(s.last_recorded_at(), T0);
        assert_eq!(s.vocab_version(), 1);
        assert_eq!(SEED_KINDS, ["flygraph:retired", "flygraph:lease"]);
        for k in SEED_KINDS {
            assert!(s.kind_exists(k), "missing seed {k}");
            assert!(!s.kind_retired(k), "seed {k} retired");
            assert!(s.kind_active(k));
            assert!(is_reserved(k), "seed {k} not reserved");
        }
        let seed = |k: &str| VocabRow {
            event_id: 1,
            kind: k.to_string(),
            action: VocabAction::Add,
            version: 1,
        };
        assert_eq!(
            s.vocab,
            vec![seed("flygraph:lease"), seed("flygraph:retired")]
        );
        assert_eq!(
            s.active_vocabulary(),
            vec!["flygraph:lease", "flygraph:retired"]
        );
        assert_eq!(
            s.changes_at(1),
            vec![
                Change::Vocab(seed("flygraph:retired")),
                Change::Vocab(seed("flygraph:lease")),
            ]
        );
        for k in ["retired", "lease", "node", "link"] {
            assert!(!s.kind_exists(k), "{k} is seeded");
        }
        assert!(s.active_nodes().is_empty());
        assert!(s.active_edges().is_empty());
        assert!(s.active_claims(T0).is_empty());
    }

    #[test]
    fn open_idempotent() {
        let s = GraphState::init(T0);
        assert_eq!(GraphState::open_or_init(Some(s.clone()), 99_999), s);
        let fresh = GraphState::open_or_init(None, T0);
        assert_eq!(fresh, GraphState::init(T0));
    }

    #[test]
    fn add_kind_increments_version_duplicate_and_readd_fail() {
        let mut s = GraphState::init(T0);
        let e2 = ok(
            &mut s,
            T0,
            WriteOp::AddKind {
                kind: "ticket".into(),
            },
        );
        assert_eq!(e2, 2);
        assert_eq!(s.vocab_version(), 2);
        assert!(s.kind_active("ticket"));

        match err(
            &s,
            T0,
            WriteOp::AddKind {
                kind: "ticket".into(),
            },
        ) {
            StoreError::InvariantViolation(m) => {
                assert!(m.starts_with("INVARIANT:"));
                assert!(m.contains("already exists"));
            }
            e => panic!("wrong error {e:?}"),
        }

        ok(
            &mut s,
            T0,
            WriteOp::RetireKind {
                kind: "ticket".into(),
            },
        );
        assert_eq!(s.vocab_version(), 3);
        assert!(!s.kind_active("ticket"));
        assert!(s.kind_exists("ticket"));

        match err(
            &s,
            T0,
            WriteOp::AddKind {
                kind: "ticket".into(),
            },
        ) {
            StoreError::InvariantViolation(m) => {
                assert!(m.contains("cannot re-add retired kind"));
            }
            e => panic!("wrong error {e:?}"),
        }
    }

    #[test]
    fn cannot_retire_seed_kind() {
        let s = GraphState::init(T0);
        for k in SEED_KINDS {
            match err(&s, T0, WriteOp::RetireKind { kind: k.into() }) {
                StoreError::InvariantViolation(m) => {
                    assert!(m.contains("permanently locked"), "{k}: {m}");
                }
                e => panic!("{k}: {e:?}"),
            }
        }
        for k in ["nope", "retired", "lease", "node", "link", "flygraph:x"] {
            match err(&s, T0, retire(k)) {
                StoreError::NotFound(m) => assert!(m.starts_with("NOT_FOUND:"), "{k}: {m}"),
                e => panic!("{k}: {e:?}"),
            }
        }
    }

    #[test]
    fn reserved_kind_names_are_refused_before_any_other_check() {
        let mut s = GraphState::init(T0);
        assert!(s.kind_exists("flygraph:retired"));
        assert!(!s.kind_exists("flygraph:x"));
        let reserved = StoreError::InvariantViolation("INVARIANT: kind name is reserved".into());
        for k in [
            "flygraph:",
            "flygraph:x",
            "flygraph:retired",
            "flygraph:lease",
        ] {
            assert!(is_reserved(k), "{k}");
            assert_eq!(s.apply(T0 + 1, add(k)), Err(reserved.clone()), "{k}");
        }
        assert_eq!(s, GraphState::init(T0));
    }

    #[test]
    fn near_miss_kind_names_are_ordinary_kinds() {
        let mut s = GraphState::init(T0);
        let names = [
            "flygraph",
            "Flygraph:x",
            "xflygraph:y",
            "retired",
            "lease",
            "node",
            "link",
        ];
        for (i, k) in names.iter().enumerate() {
            assert!(!is_reserved(k), "{k}");
            assert!(!is_seed_kind(k), "{k}");
            ok(&mut s, T0, add(k));
            assert!(s.kind_active(k), "{k}");
            assert_eq!(s.vocab_version(), i as u64 + 2);
        }
        for k in names {
            ok(&mut s, T0, retire(k));
            assert!(!s.kind_active(k), "{k}");
        }
        assert_eq!(
            s.active_vocabulary(),
            vec!["flygraph:lease", "flygraph:retired"]
        );
    }

    #[test]
    fn bare_retired_is_an_ordinary_kind_and_only_the_seed_retires() {
        let mut s = with_kinds(&["retired", K_LINK]);
        ok(&mut s, T0, node("a", "retired", Some("x")));
        ok(&mut s, T0, node("b", "retired", None));
        assert!(!s.node_retired("a"));
        assert!(s.node_active("a"));
        assert_eq!(
            cells(&s.active_nodes()),
            vec![("b", "retired"), ("a", "retired")]
        );
        ok(&mut s, T0, edge("e1", "a", "b", "retired"));
        match err(&s, T0, edge("e1", "b", "a", "retired")) {
            StoreError::InvariantViolation(m) => {
                assert!(m.contains("endpoints are immutable"));
            }
            e => panic!("{e:?}"),
        }
        ok(&mut s, T0, edge("e1", "a", "b", "retired"));
        assert!(!s.edge_retired("e1"));
        assert_eq!(
            s.edge_by_id("e1").map(|e| (e.src_node_id, e.kind)),
            Some(("a".into(), "retired".into()))
        );
        ok(&mut s, T0, edge("e1", "a", "b", K_LINK));
        ok(&mut s, T0, edge("e1", "a", "b", K_RETIRED));
        assert!(s.edge_retired("e1"));
        assert!(s.active_edges().is_empty());
        ok(&mut s, T0, node("a", K_LINK, None));
        ok(&mut s, T0, node("a", K_RETIRED, None));
        assert!(s.node_retired("a"));
        assert_eq!(cells(&s.active_nodes()), vec![("b", "retired")]);
        match err(&s, T0, node("a", "retired", None)) {
            StoreError::InvariantViolation(m) => assert!(m.contains("permanently retired")),
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn claim_rows_carry_the_seed_kinds_not_the_bare_words() {
        let mut s = with_kinds(&["lease", "retired"]);
        ok(&mut s, T0, node("n1", "lease", None));
        ok(&mut s, T0, acquire("n1", "alice", T0 + 10, "c1"));
        assert_eq!(s.claims[0].kind, "flygraph:lease");
        assert_eq!(s.active_claims(T0).len(), 1);
        ok(&mut s, T0, node("n1", "retired", None));
        assert_eq!(s.active_claims(T0).len(), 1);
        ok(&mut s, T0, node("n1", K_RETIRED, None));
        assert!(s.active_claims(T0).is_empty());
        assert_eq!(s.lease_on("n1", T0), None);
        ok(
            &mut s,
            T0,
            WriteOp::RetireClaim {
                claim_id: "c1".into(),
            },
        );
        assert_eq!(s.claims[0].kind, "flygraph:retired");
        assert!(s.claim_retired("c1"));
        assert!(s.active_claims(T0).is_empty());
        assert!(!s.node_active("n1"));
    }

    #[test]
    fn record_node_latest_wins_and_entity_wide_tombstone() {
        let mut s = with_kinds(&[K_NODE]);
        ok(&mut s, T0, node("n1", K_NODE, None));
        ok(
            &mut s,
            T0,
            node("n1", "node", Some("ignored-label-value-ok")),
        );
        let active = s.active_nodes();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].value.as_deref(), Some("ignored-label-value-ok"));

        ok(&mut s, T0, node("n1", K_RETIRED, None));
        assert!(s.node_retired("n1"));
        assert!(s.active_nodes().is_empty());

        match err(&s, T0, node("n1", K_NODE, None)) {
            StoreError::InvariantViolation(m) => {
                assert!(m.contains("permanently retired"));
            }
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn lease_kind_cannot_label_a_node_or_an_edge() {
        let mut s = with_kinds(&[K_NODE, K_LINK]);
        ok(&mut s, T0, node("a", K_NODE, None));
        ok(&mut s, T0, node("b", K_NODE, None));
        match err(&s, T0, node("a", K_LEASE, Some("label"))) {
            StoreError::InvariantViolation(m) => {
                assert_eq!(
                    m,
                    "INVARIANT: flygraph:lease cannot label a node or an edge"
                );
            }
            e => panic!("{e:?}"),
        }
        match err(&s, T0, edge("ab", "a", "b", K_LEASE)) {
            StoreError::InvariantViolation(m) => {
                assert_eq!(
                    m,
                    "INVARIANT: flygraph:lease cannot label a node or an edge"
                );
            }
            e => panic!("{e:?}"),
        }
        assert!(s.active_nodes().iter().all(|row| row.kind != K_LEASE));
        assert!(s.active_edges().is_empty());
    }

    #[test]
    fn retiring_an_unknown_node_is_not_found() {
        let s = with_kinds(&[K_NODE]);
        match err(&s, T0, node("ghost", K_RETIRED, None)) {
            StoreError::NotFound(m) => {
                assert_eq!(m, "NOT_FOUND: cannot retire unknown node");
            }
            e => panic!("{e:?}"),
        }
        match err(&s, T0, node("ghost", K_RETIRED, Some("bye"))) {
            StoreError::NotFound(m) => {
                assert_eq!(m, "NOT_FOUND: cannot retire unknown node");
            }
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn node_retire_value_must_be_none() {
        let mut s = with_kinds(&[K_NODE]);
        ok(&mut s, T0, node("n1", K_NODE, None));
        match err(&s, T0, node("n1", K_RETIRED, Some("x"))) {
            StoreError::InvariantViolation(m) => {
                assert!(m.contains("value must be None"));
            }
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn grandfathering_retired_kind_stays_on_old_rows() {
        let mut s = with_kinds(&[K_NODE, "body"]);
        ok(&mut s, T0, node("n1", K_NODE, None));
        ok(&mut s, T0, node("n1", "body", Some("hello")));
        ok(
            &mut s,
            T0,
            WriteOp::RetireKind {
                kind: "body".into(),
            },
        );
        let bodies: Vec<_> = s
            .active_nodes()
            .into_iter()
            .filter(|r| r.kind == "body")
            .collect();
        assert_eq!(bodies.len(), 1);
        assert_eq!(bodies[0].value.as_deref(), Some("hello"));
        match err(&s, T0, node("n1", "body", Some("nope"))) {
            StoreError::InvariantViolation(m) => {
                assert!(m.contains("unknown or retired"));
            }
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn edge_missing_vs_retired_endpoint_and_view_filter() {
        let mut s = with_kinds(&[K_NODE, K_LINK]);
        ok(&mut s, T0, node("a", K_NODE, None));
        match err(&s, T0, edge("e1", "a", "missing", K_LINK)) {
            StoreError::NotFound(m) => assert!(m.contains("does not exist")),
            e => panic!("{e:?}"),
        }
        ok(&mut s, T0, node("b", K_NODE, None));
        ok(&mut s, T0, edge("e1", "a", "b", K_LINK));
        assert_eq!(s.active_edges().len(), 1);

        ok(&mut s, T0, node("b", K_RETIRED, None));
        assert!(
            s.active_edges().is_empty(),
            "endpoint retire must hide edge"
        );
        match err(&s, T0, edge("e2", "a", "b", K_LINK)) {
            StoreError::InvariantViolation(m) => {
                assert!(m.contains("endpoint node is retired"));
            }
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn edge_retire_must_echo_latest_endpoints() {
        let mut s = with_kinds(&[K_NODE, K_LINK]);
        ok(&mut s, T0, node("a", K_NODE, None));
        ok(&mut s, T0, node("b", K_NODE, None));
        ok(&mut s, T0, node("c", K_NODE, None));
        ok(&mut s, T0, edge("e1", "a", "b", K_LINK));
        match err(&s, T0, edge("e1", "a", "c", K_LINK)) {
            StoreError::InvariantViolation(m) => {
                assert!(m.contains("endpoints are immutable"));
            }
            e => panic!("{e:?}"),
        }
        match err(&s, T0, edge("e1", "a", "c", K_RETIRED)) {
            StoreError::InvariantViolation(m) => {
                assert!(m.contains("endpoints are immutable"));
            }
            e => panic!("{e:?}"),
        }
        ok(&mut s, T0, edge("e1", "a", "b", K_RETIRED));
        assert!(s.edge_retired("e1"));
        assert!(s.active_edges().is_empty());
        match err(&s, T0, edge("e1", "a", "c", K_LINK)) {
            StoreError::InvariantViolation(m) => {
                assert!(m.contains("permanently retired"));
            }
            e => panic!("{e:?}"),
        }
        match err(&s, T0, edge("unknown", "a", "c", K_RETIRED)) {
            StoreError::NotFound(m) => assert!(m.contains("unknown edge")),
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn claim_mutex_and_acquire_after_expiry() {
        let mut s = with_kinds(&[K_NODE]);
        ok(&mut s, T0, node("n1", K_NODE, None));
        ok(&mut s, T0, acquire("n1", "alice", T0 + 50, "c1"));
        match err(&s, T0, acquire("n1", "bob", T0 + 80, "c2")) {
            StoreError::ClaimConflict(m) => {
                assert!(m.starts_with("CONFLICT:"));
            }
            e => panic!("{e:?}"),
        }
        ok(&mut s, T0 + 50, acquire("n1", "bob", T0 + 80, "c2"));
        let live = s.active_claims(T0 + 50);
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].claim_id, "c2");
        assert_eq!(s.last_recorded_at(), T0 + 50);
        assert_eq!(s.active_claims(s.last_recorded_at()), live);
        assert_eq!(s.active_claims(T0 + 49), live);
    }

    #[test]
    fn retire_claim_expired_unretired_ok_then_invariant() {
        let mut s = with_kinds(&[K_NODE]);
        ok(&mut s, T0, node("n1", K_NODE, None));
        ok(&mut s, T0, acquire("n1", "alice", T0 + 10, "c1"));
        let eid = ok(
            &mut s,
            T0 + 100,
            WriteOp::RetireClaim {
                claim_id: "c1".into(),
            },
        );
        assert_eq!(eid, 5);
        match err(
            &s,
            T0 + 100,
            WriteOp::RetireClaim {
                claim_id: "c1".into(),
            },
        ) {
            StoreError::InvariantViolation(m) => assert!(m.contains("already retired")),
            e => panic!("{e:?}"),
        }
        match err(
            &s,
            T0,
            WriteOp::RetireClaim {
                claim_id: "nope".into(),
            },
        ) {
            StoreError::NotFound(m) => assert!(m.starts_with("NOT_FOUND:")),
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn transfer_one_event_id_two_claim_rows() {
        let mut s = with_kinds(&[K_NODE]);
        ok(&mut s, T0, node("n1", K_NODE, None));
        ok(&mut s, T0, acquire("n1", "alice", T0 + 100, "c1"));
        let before = s.last_event_id();
        let eid = ok(
            &mut s,
            T0 + 1,
            WriteOp::TransferClaim {
                old_claim_id: "c1".into(),
                new_holder: "bob".into(),
                new_expires_at: T0 + 200,
                new_claim_id: "c2".into(),
            },
        );
        assert_eq!(eid, before + 1);
        assert_eq!(s.last_event_id(), eid);
        assert!(s.claim_retired("c1"));
        let live = s.active_claims(T0 + 1);
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].claim_id, "c2");
        assert_eq!(live[0].holder, "bob");
        assert_eq!(live[0].event_id, eid);
        let retired = s
            .claims
            .iter()
            .find(|c| c.claim_id == "c1" && c.kind == K_RETIRED)
            .unwrap();
        assert_eq!(retired.event_id, eid, "retire + acquire share EventId");
        assert_eq!(s.claims[0].claim_id, "c2");
        assert_eq!(s.claims[1].claim_id, "c1");
        assert_eq!(s.claims[1].kind, K_RETIRED);
    }

    #[test]
    fn transfer_expired_is_conflict_not_ok() {
        let mut s = with_kinds(&[K_NODE]);
        ok(&mut s, T0, node("n1", K_NODE, None));
        ok(&mut s, T0, acquire("n1", "alice", T0 + 10, "c1"));
        match err(
            &s,
            T0 + 10,
            WriteOp::TransferClaim {
                old_claim_id: "c1".into(),
                new_holder: "bob".into(),
                new_expires_at: T0 + 100,
                new_claim_id: "c2".into(),
            },
        ) {
            StoreError::ClaimConflict(m) => {
                assert!(m.contains("expired at recorded_at"));
            }
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn transfer_rejects_reused_or_same_claim_id() {
        let mut s = with_kinds(&[K_NODE]);
        ok(&mut s, T0, node("n1", K_NODE, None));
        ok(&mut s, T0, acquire("n1", "alice", T0 + 100, "c1"));
        match err(
            &s,
            T0,
            WriteOp::TransferClaim {
                old_claim_id: "c1".into(),
                new_holder: "bob".into(),
                new_expires_at: T0 + 200,
                new_claim_id: "c1".into(),
            },
        ) {
            StoreError::InvariantViolation(m) => {
                assert!(m.contains("must be fresh"));
            }
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn clock_never_goes_backwards() {
        let mut s = with_kinds(&[K_NODE]);
        ok(&mut s, T0 + 50, node("n1", K_NODE, None));
        assert_eq!(s.last_recorded_at(), T0 + 50);
        ok(&mut s, 0, node("n1", K_NODE, Some("x")));
        assert_eq!(s.last_recorded_at(), T0 + 50);
        assert_eq!(s.last_event_id(), 4);
        assert!(s.events.windows(2).all(|w| w[0].event_id > w[1].event_id));
        assert!(
            s.events
                .windows(2)
                .all(|w| w[0].recorded_at >= w[1].recorded_at)
        );
    }

    #[test]
    fn acquire_already_expired_rejected_and_unknown_node() {
        let mut s = with_kinds(&[K_NODE]);
        match err(&s, T0, acquire("n1", "alice", T0 + 10, "c1")) {
            StoreError::NotFound(_) => {}
            e => panic!("{e:?}"),
        }
        ok(&mut s, T0, node("n1", K_NODE, None));
        match err(&s, T0, acquire("n1", "alice", T0, "c1")) {
            StoreError::InvariantViolation(m) => {
                assert!(m.contains("expires_at must be > recorded_at"));
            }
            e => panic!("{e:?}"),
        }
        ok(&mut s, T0, node("n1", K_RETIRED, None));
        match err(&s, T0, acquire("n1", "alice", T0 + 10, "c1")) {
            StoreError::InvariantViolation(m) => {
                assert!(m.contains("retired node"));
            }
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn step_is_append_only_and_transfer_does_not_rewrite_tails() {
        let mut s = with_kinds(&[K_NODE]);
        ok(&mut s, T0, node("n1", K_NODE, None));
        ok(&mut s, T0, acquire("n1", "alice", T0 + 50, "c1"));
        let events_tail = s.events.clone();
        let claims_tail = s.claims.clone();
        ok(
            &mut s,
            T0 + 1,
            WriteOp::TransferClaim {
                old_claim_id: "c1".into(),
                new_holder: "bob".into(),
                new_expires_at: T0 + 80,
                new_claim_id: "c2".into(),
            },
        );
        assert_eq!(&s.events[1..], &events_tail[..]);
        assert_eq!(&s.claims[2..], &claims_tail[..]);
        assert_eq!(s.claims.len(), claims_tail.len() + 2);
        assert_eq!(s.events.len(), events_tail.len() + 1);
    }

    #[test]
    fn limit_counts_nodes_and_never_splits_one() {
        let mut s = with_kinds(&[K_NODE, K_LINK]);
        ok(&mut s, T0, node("a", K_NODE, None));
        ok(&mut s, T0, node("b", K_NODE, None));
        ok(&mut s, T0, node("a", K_LINK, None));
        assert_eq!(
            cells(&s.active_nodes()),
            vec![("a", "link"), ("b", "node"), ("a", "node")]
        );
        assert!(s.nodes_by_kinds(&[], &[], 0).is_empty());
        assert_eq!(
            cells(&s.nodes_by_kinds(&[], &[], 1)),
            vec![("a", "link"), ("a", "node")]
        );
        assert_eq!(s.nodes_by_kinds(&[], &[], 2), s.active_nodes());
        assert_eq!(
            cells(&s.nodes_by_kinds(&kinds(&["node"]), &kinds(&["link"]), 9)),
            vec![("b", "node")]
        );
        assert!(s.unclaimed_nodes(&[], &[], T0, 0).is_empty());
        assert_eq!(
            cells(&s.unclaimed_nodes(&[], &[], T0, 1)),
            vec![("a", "link"), ("a", "node")]
        );
        assert_eq!(
            cells(&s.unclaimed_nodes(&[], &[], T0, 2)),
            vec![("a", "link"), ("a", "node"), ("b", "node")]
        );
    }

    #[test]
    fn unclaimed_nodes_are_oldest_first_by_first_recording() {
        let mut s = with_kinds(&[K_NODE]);
        ok(&mut s, T0, node("a", K_NODE, None));
        ok(&mut s, T0, node("b", K_NODE, None));
        assert_eq!(
            cells(&s.nodes_by_kinds(&[], &[], 9)),
            vec![("b", "node"), ("a", "node")]
        );
        assert_eq!(
            cells(&s.unclaimed_nodes(&[], &[], T0, 9)),
            vec![("a", "node"), ("b", "node")]
        );
        ok(&mut s, T0, node("b", K_NODE, Some("updated")));
        ok(&mut s, T0, node("a", K_NODE, Some("updated")));
        let unclaimed = s.unclaimed_nodes(&[], &[], T0, 9);
        assert_eq!(cells(&unclaimed), vec![("a", "node"), ("b", "node")]);
        assert_eq!(unclaimed[0].event_id, 6);
        assert_eq!(unclaimed[1].event_id, 5);
        ok(&mut s, T0, node("b", K_NODE, Some("again")));
        assert_eq!(
            cells(&s.unclaimed_nodes(&[], &[], T0, 1)),
            vec![("a", "node")]
        );
    }

    #[test]
    fn unclaimed_nodes_skip_a_node_while_its_lease_is_live() {
        let mut s = with_kinds(&[K_NODE]);
        ok(&mut s, T0, node("a", K_NODE, None));
        ok(&mut s, T0, node("b", K_NODE, None));
        ok(&mut s, T0, acquire("a", "alice", T0 + 10, "c1"));
        assert_eq!(
            s.lease_on("a", T0 + 9).map(|c| c.claim_id),
            Some("c1".into())
        );
        assert_eq!(s.lease_on("a", T0 + 10), None);
        assert_eq!(s.lease_on("b", T0), None);
        assert_eq!(
            cells(&s.unclaimed_nodes(&[], &[], T0 + 9, 1)),
            vec![("b", "node")]
        );
        assert_eq!(
            cells(&s.unclaimed_nodes(&[], &[], T0 + 10, 1)),
            vec![("a", "node")]
        );
    }

    #[test]
    fn read_below_the_clock_lists_only_the_lease_live_at_the_clock() {
        let mut s = with_kinds(&[K_NODE]);
        ok(&mut s, T0, node("n", K_NODE, None));
        ok(&mut s, T0, acquire("n", "alice", T0 + 10, "c1"));
        ok(&mut s, T0 + 12, acquire("n", "bob", T0 + 20, "c2"));
        assert_eq!(s.last_recorded_at(), T0 + 12);
        assert!(!s.claim_retired("c1"));
        assert_eq!(leases(&s.active_claims(T0 + 5)), vec![("n", "bob")]);
        assert_eq!(s.active_claims(T0 + 5), s.active_claims(T0 + 12));
        assert_eq!(
            s.lease_on("n", T0 + 5).map(|c| c.claim_id),
            Some("c2".into())
        );
        assert_eq!(s.lease_on("n", T0 + 5), s.lease_on("n", T0 + 12));
        assert!(s.node_has_active_claim("n", T0 + 5));
        assert!(s.unclaimed_nodes(&[], &[], T0 + 5, 9).is_empty());
    }

    #[test]
    fn node_whose_lease_ran_out_reads_as_free_below_the_clock_and_can_be_acquired() {
        let mut s = with_kinds(&[K_NODE]);
        ok(&mut s, T0, node("n", K_NODE, None));
        ok(&mut s, T0, acquire("n", "alice", T0 + 10, "c1"));
        ok(&mut s, T0 + 12, node("m", K_NODE, None));
        assert!(s.active_claims(T0 + 5).is_empty());
        assert!(!s.node_has_active_claim("n", T0 + 5));
        assert_eq!(s.lease_on("n", T0 + 5), None);
        assert_eq!(
            cells(&s.unclaimed_nodes(&[], &[], T0 + 5, 9)),
            vec![("n", "node"), ("m", "node")]
        );
        let eid = ok(&mut s, T0 + 5, acquire("n", "bob", T0 + 20, "c2"));
        assert_eq!(s.recorded_at(eid), T0 + 12);
        assert_eq!(
            s.lease_on("n", T0 + 5).map(|c| c.holder),
            Some("bob".into())
        );
        assert_eq!(
            cells(&s.unclaimed_nodes(&[], &[], T0 + 5, 9)),
            vec![("m", "node")]
        );
        match err(&s, T0 + 5, acquire("n", "carol", T0 + 30, "c3")) {
            StoreError::ClaimConflict(m) => assert!(m.starts_with("CONFLICT:")),
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn every_read_below_the_clock_is_the_read_at_the_clock() {
        let ids = ["live", "expired", "retired", "moved", "lapsed", "free"];
        let mut s = with_kinds(&[K_NODE]);
        for nid in ids {
            ok(&mut s, T0, node(nid, K_NODE, None));
        }
        ok(&mut s, T0 + 1, acquire("live", "alice", T0 + 30, "c1"));
        ok(&mut s, T0 + 1, acquire("expired", "alice", T0 + 10, "c2"));
        ok(&mut s, T0 + 1, acquire("retired", "bob", T0 + 30, "c3"));
        ok(&mut s, T0 + 1, acquire("moved", "carol", T0 + 30, "c4"));
        ok(&mut s, T0 + 1, acquire("lapsed", "carol", T0 + 6, "c6"));
        ok(&mut s, T0 + 3, retire_claim("c3"));
        ok(&mut s, T0 + 4, transfer("c4", "bob", T0 + 40, "c5"));
        ok(&mut s, T0 + 5, transfer("c6", "alice", T0 + 9, "c7"));
        ok(&mut s, T0 + 12, node("free", K_NODE, Some("x")));
        let clock = s.last_recorded_at();
        assert_eq!(clock, T0 + 12);
        assert_eq!(
            leases(&s.active_claims(clock)),
            vec![("moved", "bob"), ("live", "alice")]
        );
        assert_eq!(
            cells(&s.unclaimed_nodes(&[], &[], clock, 9)),
            vec![
                ("expired", "node"),
                ("retired", "node"),
                ("lapsed", "node"),
                ("free", "node")
            ]
        );
        for now in T0 - 3..clock {
            assert_eq!(s.active_claims(now), s.active_claims(clock), "{now}");
            for nid in ids {
                assert_eq!(s.lease_on(nid, now), s.lease_on(nid, clock), "{nid} {now}");
                assert_eq!(
                    s.node_has_active_claim(nid, now),
                    s.node_has_active_claim(nid, clock),
                    "{nid} {now}"
                );
            }
            for limit in [1, 3, 9] {
                assert_eq!(
                    s.unclaimed_nodes(&[], &[], now, limit),
                    s.unclaimed_nodes(&[], &[], clock, limit),
                    "{now} {limit}"
                );
            }
        }
    }

    #[test]
    fn write_that_only_moves_the_clock_changes_a_read_below_it() {
        let mut s = with_kinds(&[K_NODE]);
        ok(&mut s, T0, node("n", K_NODE, None));
        ok(&mut s, T0, acquire("n", "alice", T0 + 10, "c1"));
        let claims = s.claims.clone();
        assert_eq!(leases(&s.active_claims(T0 + 7)), vec![("n", "alice")]);
        assert_eq!(
            s.lease_on("n", T0 + 7).map(|c| c.claim_id),
            Some("c1".into())
        );
        assert!(s.unclaimed_nodes(&[], &[], T0 + 7, 9).is_empty());
        ok(&mut s, T0 + 9, node("m", K_NODE, None));
        assert_eq!(leases(&s.active_claims(T0 + 7)), vec![("n", "alice")]);
        assert_eq!(leases(&s.active_claims(T0 + 9)), vec![("n", "alice")]);
        ok(&mut s, T0 + 12, node("m", K_NODE, Some("x")));
        assert_eq!(s.claims, claims);
        assert!(s.active_claims(T0 + 7).is_empty());
        assert_eq!(s.lease_on("n", T0 + 7), None);
        assert_eq!(
            cells(&s.unclaimed_nodes(&[], &[], T0 + 7, 9)),
            vec![("n", "node"), ("m", "node")]
        );
    }

    #[test]
    fn reads_at_or_after_the_clock_use_the_time_given() {
        let mut s = with_kinds(&[K_NODE]);
        ok(&mut s, T0, node("n", K_NODE, None));
        ok(&mut s, T0, node("m", K_NODE, None));
        ok(&mut s, T0, acquire("n", "alice", T0 + 20, "c1"));
        ok(&mut s, T0, acquire("m", "bob", T0 + 12, "c2"));
        ok(&mut s, T0 + 12, node("n", K_NODE, Some("x")));
        assert_eq!(s.last_recorded_at(), T0 + 12);
        for now in [T0 + 12, T0 + 19] {
            assert_eq!(leases(&s.active_claims(now)), vec![("n", "alice")], "{now}");
            assert_eq!(
                s.lease_on("n", now).map(|c| c.claim_id),
                Some("c1".into()),
                "{now}"
            );
            assert_eq!(
                cells(&s.unclaimed_nodes(&[], &[], now, 9)),
                vec![("m", "node")],
                "{now}"
            );
        }
        for now in [T0 + 20, T0 + 21] {
            assert!(s.active_claims(now).is_empty(), "{now}");
            assert_eq!(s.lease_on("n", now), None, "{now}");
            assert_eq!(
                cells(&s.unclaimed_nodes(&[], &[], now, 9)),
                vec![("n", "node"), ("m", "node")],
                "{now}"
            );
        }
        assert_eq!(s.lease_on("m", T0 + 12), None);
        assert_eq!(s.lease_on("m", T0 + 11), None);
    }

    #[test]
    fn retired_node_does_not_use_up_a_place_in_the_limit() {
        let mut s = with_kinds(&[K_NODE]);
        ok(&mut s, T0, node("a", K_NODE, None));
        ok(&mut s, T0, node("b", K_NODE, None));
        ok(&mut s, T0, node("a", K_RETIRED, None));
        assert!(s.matches_kinds(&[], &[], "a"));
        assert!(s.node_by_id("a").is_empty());
        assert_eq!(
            cells(&s.unclaimed_nodes(&[], &[], T0, 1)),
            vec![("b", "node")]
        );
        assert_eq!(cells(&s.nodes_by_kinds(&[], &[], 1)), vec![("b", "node")]);
        assert_eq!(s.node_history("a").len(), 2);
    }

    #[test]
    fn transfer_rows_are_lease_first_in_history_and_tombstone_first_in_the_log() {
        let mut s = with_kinds(&[K_NODE]);
        ok(&mut s, T0, node("n1", K_NODE, None));
        ok(&mut s, T0 + 1, acquire("n1", "alice", T0 + 100, "c1"));
        let eid = ok(&mut s, T0 + 2, transfer("c1", "bob", T0 + 200, "c2"));
        let history = s.claim_history("n1");
        let rows: Vec<(Timestamp, &str, &str)> = history
            .iter()
            .map(|(at, c)| (*at, c.claim_id.as_str(), c.kind.as_str()))
            .collect();
        assert_eq!(
            rows,
            vec![
                (T0 + 2, "c2", "flygraph:lease"),
                (T0 + 2, "c1", "flygraph:retired"),
                (T0 + 1, "c1", "flygraph:lease"),
            ]
        );
        let log = s.events_after(eid - 1, 9);
        assert_eq!(
            changed(&log),
            vec![
                (T0 + 2, eid, "flygraph:retired"),
                (T0 + 2, eid, "flygraph:lease")
            ]
        );
        assert!(s.claim_history("n2").is_empty());
    }

    #[test]
    fn events_after_limit_counts_events_not_rows() {
        let mut s = GraphState::init(T0);
        ok(&mut s, T0 + 5, add(K_NODE));
        ok(&mut s, T0 + 7, node("n1", K_NODE, None));
        assert!(s.events_after(0, 0).is_empty());
        assert_eq!(
            changed(&s.events_after(0, 1)),
            vec![(T0, 1, "flygraph:retired"), (T0, 1, "flygraph:lease")]
        );
        assert_eq!(s.events_after(0, 2).len(), 3);
        assert_eq!(
            changed(&s.events_after(1, 9)),
            vec![(T0 + 5, 2, "node"), (T0 + 7, 3, "node")]
        );
        assert_eq!(changed(&s.events_after(2, 9)), vec![(T0 + 7, 3, "node")]);
        assert!(s.events_after(3, 9).is_empty());
        assert_eq!(s.recorded_at(2), T0 + 5);
        assert_eq!(s.recorded_at(3), T0 + 7);
        assert_eq!(s.recorded_at(99), 0);
    }
}
