/-!
# GraphStoreSpec — Formal Specification of the Storage-First Event-Sourced Graph
Matches AGENTS.md (6 Primitives, 7 Core Writes, 4 Errors, 10 Invariants).
Logs are stored newest-first (head = latest append) so append-only proofs and
latest-wins lookups are structural.
-/

namespace GraphStoreSpec

-- ============================================================================
-- 1. Six Formal Primitives & Closed Error Enum
-- ============================================================================

abbrev EventId   := Nat
abbrev Timestamp := Int
abbrev NodeId    := String
abbrev EdgeId    := String
abbrev ClaimId   := String   -- Models UUID v4
abbrev Kind      := String

def maxTs (a b : Timestamp) : Timestamp :=
  if a ≤ b then b else a

def kRetired : Kind := "retired"
def kNode    : Kind := "node"
def kLink    : Kind := "link"
def kLease   : Kind := "lease"

def seedKinds : List Kind := [kRetired, kNode, kLink, kLease]

def isSeedKind (k : Kind) : Bool :=
  seedKinds.contains k

inductive StoreError where
  | invariantViolation (msg : String)
  | claimConflict      (msg : String)
  | notFound           (msg : String)
  | storage            (msg : String)
  deriving DecidableEq, Repr

structure EventRow where
  eventId    : EventId
  recordedAt : Timestamp
  deriving DecidableEq, Repr

inductive VocabAction where
  | add
  | retire
  deriving DecidableEq, Repr

structure VocabRow where
  eventId : EventId
  kind    : Kind
  action  : VocabAction
  version : Nat
  deriving DecidableEq, Repr

structure NodeRow where
  eventId : EventId
  nodeId  : NodeId
  kind    : Kind
  value   : Option String
  deriving DecidableEq, Repr

structure EdgeRow where
  eventId   : EventId
  edgeId    : EdgeId
  srcNodeId : NodeId
  dstNodeId : NodeId
  kind      : Kind
  deriving DecidableEq, Repr

structure ClaimRow where
  eventId   : EventId
  claimId   : ClaimId
  nodeId    : NodeId
  holder    : String
  kind      : Kind       -- "lease" or "retired"
  expiresAt : Timestamp
  deriving DecidableEq, Repr

/-- Strictly append-only storage state (newest rows at the head of each list). -/
structure GraphState where
  events : List EventRow
  vocab  : List VocabRow
  nodes  : List NodeRow
  edges  : List EdgeRow
  claims : List ClaimRow
  deriving DecidableEq, Repr

-- ============================================================================
-- 2. Bootstrapping (Event #1, V @ v1) & Idempotent Open
-- ============================================================================

def GraphState.init (t0 : Timestamp) : GraphState :=
  { events := [{ eventId := 1, recordedAt := t0 }]
    vocab  := seedKinds.reverse.map fun k =>
                { eventId := 1, kind := k, action := .add, version := 1 }
    nodes  := []
    edges  := []
    claims := [] }

/-- Idempotent GraphStore::open: seeds Event #1 iff the store is empty. -/
def GraphState.openOrInit (existing : Option GraphState) (t0 : Timestamp) : GraphState :=
  match existing with
  | some s => s
  | none   => GraphState.init t0

-- ============================================================================
-- 3. Derived Views (Pure SQL-View Equivalents, Zero Wall-Clock Calls)
-- ============================================================================

def GraphState.lastEventId (s : GraphState) : EventId :=
  match s.events with
  | e :: _ => e.eventId
  | []     => 0

def GraphState.lastRecordedAt (s : GraphState) : Timestamp :=
  match s.events with
  | e :: _ => e.recordedAt
  | []     => 0

def GraphState.vocabVersion (s : GraphState) : Nat :=
  match s.vocab with
  | v :: _ => v.version
  | []     => 0

def GraphState.kindExists (s : GraphState) (k : Kind) : Bool :=
  s.vocab.any fun v => v.kind == k

def GraphState.kindRetired (s : GraphState) (k : Kind) : Bool :=
  s.vocab.any fun v => v.kind == k && v.action == .retire

def GraphState.kindActive (s : GraphState) (k : Kind) : Bool :=
  s.kindExists k && !s.kindRetired k

/-- active_vocabulary view -/
def GraphState.activeVocabulary (s : GraphState) : List Kind :=
  (s.vocab.filter fun v => v.action == .add && !s.kindRetired v.kind).map (·.kind)

def GraphState.nodeExists (s : GraphState) (nid : NodeId) : Bool :=
  s.nodes.any fun n => n.nodeId == nid

def GraphState.nodeRetired (s : GraphState) (nid : NodeId) : Bool :=
  s.nodes.any fun n => n.nodeId == nid && n.kind == kRetired

def GraphState.nodeActive (s : GraphState) (nid : NodeId) : Bool :=
  s.nodeExists nid && !s.nodeRetired nid

/-- Latest-wins per (node_id, kind) for non-retired nodes (grandfathers retired kinds). -/
def GraphState.activeNodes (s : GraphState) : List NodeRow :=
  let rec go (seen : List (NodeId × Kind)) : List NodeRow → List NodeRow
    | [] => []
    | r :: rs =>
      if s.nodeRetired r.nodeId || seen.contains (r.nodeId, r.kind) then
        go seen rs
      else
        r :: go ((r.nodeId, r.kind) :: seen) rs
  go [] s.nodes

def GraphState.edgeExists (s : GraphState) (eid : EdgeId) : Bool :=
  s.edges.any fun e => e.edgeId == eid

def GraphState.edgeRetired (s : GraphState) (eid : EdgeId) : Bool :=
  s.edges.any fun e => e.edgeId == eid && e.kind == kRetired

def GraphState.edgeEndpoints (s : GraphState) (eid : EdgeId) : Option (NodeId × NodeId) :=
  (s.edges.find? fun e => e.edgeId == eid).map fun e => (e.srcNodeId, e.dstNodeId)

/-- active_edges view: latest non-retired edge whose src and dst are both active. -/
def GraphState.activeEdges (s : GraphState) : List EdgeRow :=
  let rec go (seen : List EdgeId) : List EdgeRow → List EdgeRow
    | [] => []
    | r :: rs =>
      if s.edgeRetired r.edgeId || seen.contains r.edgeId then
        go seen rs
      else if s.nodeActive r.srcNodeId && s.nodeActive r.dstNodeId then
        r :: go (r.edgeId :: seen) rs
      else
        go (r.edgeId :: seen) rs
  go [] s.edges

def GraphState.claimLease (s : GraphState) (cid : ClaimId) : Option ClaimRow :=
  s.claims.find? fun c => c.claimId == cid && c.kind == kLease

def GraphState.claimExists (s : GraphState) (cid : ClaimId) : Bool :=
  s.claims.any fun c => c.claimId == cid

def GraphState.claimRetired (s : GraphState) (cid : ClaimId) : Bool :=
  s.claims.any fun c => c.claimId == cid && c.kind == kRetired

/-- active_claims(as_of): non-retired "lease" rows where as_of < expires_at. -/
def GraphState.activeClaims (s : GraphState) (asOf : Timestamp) : List ClaimRow :=
  s.claims.filter fun c =>
    c.kind == kLease && !s.claimRetired c.claimId && asOf < c.expiresAt

def GraphState.nodeHasActiveClaim (s : GraphState) (nid : NodeId) (t : Timestamp) : Bool :=
  (s.activeClaims t).any fun c => c.nodeId == nid

-- ============================================================================
-- 4. The 7 Allowed Core Write Operations
-- ============================================================================

inductive WriteOp where
  | addKind       (kind : Kind)
  | retireKind    (kind : Kind)
  | recordNode    (nodeId : NodeId) (kind : Kind) (value : Option String)
  | recordEdge    (edgeId : EdgeId) (src : NodeId) (dst : NodeId) (kind : Kind)
  | acquireClaim  (nodeId : NodeId) (holder : String) (expiresAt : Timestamp) (claimId : ClaimId)
  | retireClaim   (claimId : ClaimId)
  | transferClaim (oldClaimId : ClaimId) (newHolder : String) (newExpiresAt : Timestamp) (newClaimId : ClaimId)
  deriving DecidableEq, Repr

/-- Clamped monotonic event clock: max(last_recorded_at, now). -/
def nextEvent (s : GraphState) (now : Timestamp) : EventRow :=
  { eventId    := s.lastEventId + 1
    recordedAt := maxTs s.lastRecordedAt now }

def step (s : GraphState) (now : Timestamp) (op : WriteOp) :
    Except StoreError (EventId × GraphState) :=
  let ev := nextEvent s now
  match op with

  -- 1. add_kind
  | .addKind k =>
    if s.kindRetired k then
      .error (.invariantViolation "INVARIANT: cannot re-add retired kind")
    else if s.kindExists k then
      .error (.invariantViolation "INVARIANT: kind already exists")
    else
      let row : VocabRow :=
        { eventId := ev.eventId, kind := k, action := .add, version := s.vocabVersion + 1 }
      .ok (ev.eventId, { s with events := ev :: s.events, vocab := row :: s.vocab })

  -- 2. retire_kind
  | .retireKind k =>
    if isSeedKind k then
      .error (.invariantViolation "INVARIANT: seed kind is permanently locked")
    else if !s.kindExists k then
      .error (.notFound "NOT_FOUND: unknown kind")
    else if s.kindRetired k then
      .error (.invariantViolation "INVARIANT: kind already retired")
    else
      let row : VocabRow :=
        { eventId := ev.eventId, kind := k, action := .retire, version := s.vocabVersion + 1 }
      .ok (ev.eventId, { s with events := ev :: s.events, vocab := row :: s.vocab })

  -- 3. record_node
  | .recordNode nid k val =>
    if !s.kindActive k then
      .error (.invariantViolation "INVARIANT: kind unknown or retired")
    else if s.nodeRetired nid then
      .error (.invariantViolation "INVARIANT: node is permanently retired")
    else if k == kRetired && val.isSome then
      .error (.invariantViolation "INVARIANT: node retirement value must be None")
    else
      let row : NodeRow := { eventId := ev.eventId, nodeId := nid, kind := k, value := val }
      .ok (ev.eventId, { s with events := ev :: s.events, nodes := row :: s.nodes })

  -- 4. record_edge
  | .recordEdge eid src dst k =>
    if !s.kindActive k then
      .error (.invariantViolation "INVARIANT: kind unknown or retired")
    else if s.edgeRetired eid then
      .error (.invariantViolation "INVARIANT: edge is permanently retired")
    else if !s.nodeExists src || !s.nodeExists dst then
      .error (.notFound "NOT_FOUND: edge endpoint node does not exist")
    else if s.nodeRetired src || s.nodeRetired dst then
      .error (.invariantViolation "INVARIANT: edge endpoint node is retired")
    else if k == kRetired then
      match s.edgeEndpoints eid with
      | none =>
        .error (.notFound "NOT_FOUND: cannot retire unknown edge")
      | some (esrc, edst) =>
        if esrc != src || edst != dst then
          .error (.invariantViolation "INVARIANT: edge retirement endpoints mismatch")
        else
          let row : EdgeRow :=
            { eventId := ev.eventId, edgeId := eid, srcNodeId := src, dstNodeId := dst, kind := k }
          .ok (ev.eventId, { s with events := ev :: s.events, edges := row :: s.edges })
    else
      let row : EdgeRow :=
        { eventId := ev.eventId, edgeId := eid, srcNodeId := src, dstNodeId := dst, kind := k }
      .ok (ev.eventId, { s with events := ev :: s.events, edges := row :: s.edges })

  -- 5. acquire_claim
  | .acquireClaim nid holder exp cid =>
    if !s.nodeExists nid then
      .error (.notFound "NOT_FOUND: claim target node does not exist")
    else if s.nodeRetired nid then
      .error (.invariantViolation "INVARIANT: cannot claim retired node")
    else if s.claimExists cid then
      .error (.invariantViolation "INVARIANT: claim_id must be fresh")
    else if exp ≤ ev.recordedAt then
      .error (.invariantViolation "INVARIANT: expires_at must be > recorded_at")
    else if s.nodeHasActiveClaim nid ev.recordedAt then
      .error (.claimConflict "CONFLICT: node already holds an active lease")
    else
      let row : ClaimRow :=
        { eventId := ev.eventId, claimId := cid, nodeId := nid,
          holder := holder, kind := kLease, expiresAt := exp }
      .ok (ev.eventId, { s with events := ev :: s.events, claims := row :: s.claims })

  -- 6. retire_claim
  | .retireClaim cid =>
    match s.claimLease cid with
    | none =>
      .error (.notFound "NOT_FOUND: unknown claim_id")
    | some old =>
      if s.claimRetired cid then
        .error (.invariantViolation "INVARIANT: claim already retired")
      else
        let row : ClaimRow :=
          { eventId := ev.eventId, claimId := cid, nodeId := old.nodeId,
            holder := old.holder, kind := kRetired, expiresAt := old.expiresAt }
        .ok (ev.eventId, { s with events := ev :: s.events, claims := row :: s.claims })

  -- 7. transfer_claim (atomic retire + acquire under ONE shared EventId)
  | .transferClaim oldCid newHolder newExp newCid =>
    match s.claimLease oldCid with
    | none =>
      .error (.notFound "NOT_FOUND: unknown old_claim_id")
    | some old =>
      if s.claimRetired oldCid then
        .error (.invariantViolation "INVARIANT: old claim already retired")
      else if s.nodeRetired old.nodeId then
        .error (.invariantViolation "INVARIANT: target node is retired")
      else if ev.recordedAt ≥ old.expiresAt then
        .error (.claimConflict "CONFLICT: old claim expired at recorded_at")
      else if s.claimExists newCid || newCid == oldCid then
        .error (.invariantViolation "INVARIANT: new_claim_id must be fresh")
      else if newExp ≤ ev.recordedAt then
        .error (.invariantViolation "INVARIANT: new_expires_at must be > recorded_at")
      else
        let retireRow : ClaimRow :=
          { eventId := ev.eventId, claimId := oldCid, nodeId := old.nodeId,
            holder := old.holder, kind := kRetired, expiresAt := old.expiresAt }
        let acquireRow : ClaimRow :=
          { eventId := ev.eventId, claimId := newCid, nodeId := old.nodeId,
            holder := newHolder, kind := kLease, expiresAt := newExp }
        .ok (ev.eventId, { s with
          events := ev :: s.events
          claims := acquireRow :: retireRow :: s.claims })

-- ============================================================================
-- 5. Formal System Invariants (Invariants 1–8 & 10)
-- ============================================================================

/-- Invariant 2: Monotonic event IDs and non-decreasing recorded_at. -/
def MonotonicClock : List EventRow → Prop
  | [] | [_] => True
  | e2 :: e1 :: rest =>
      e1.eventId < e2.eventId ∧ e1.recordedAt ≤ e2.recordedAt ∧ MonotonicClock (e1 :: rest)

/-- Invariant 3: Seed kinds always present and never retired; version >= 1. -/
def SeedLocked (s : GraphState) : Prop :=
  (∀ k ∈ seedKinds, s.kindExists k = true ∧ s.kindRetired k = false) ∧
  s.vocabVersion ≥ 1

/-- Invariant 4: Every kind referenced in nodes, edges, and claims exists in vocab. -/
def VocabIntegrity (s : GraphState) : Prop :=
  (∀ n ∈ s.nodes,  s.kindExists n.kind = true) ∧
  (∀ e ∈ s.edges,  s.kindExists e.kind = true) ∧
  (∀ c ∈ s.claims, s.kindExists c.kind = true)

/-- Invariant 5: At any timestamp t >= last_recorded_at, each node_id has at most one active "lease". -/
def ClaimMutualExclusion (s : GraphState) : Prop :=
  ∀ (t : Timestamp), s.lastRecordedAt ≤ t →
    ∀ (c1 c2 : ClaimRow),
      c1 ∈ s.activeClaims t →
      c2 ∈ s.activeClaims t →
      c1.nodeId = c2.nodeId →
      c1.claimId = c2.claimId

/-- Invariant 8: active_edges never returns a dangling edge. -/
def NoDanglingActiveEdges (s : GraphState) : Prop :=
  ∀ e ∈ s.activeEdges,
    s.nodeActive e.srcNodeId = true ∧ s.nodeActive e.dstNodeId = true

/-- Combined state invariant. -/
structure WellFormed (s : GraphState) : Prop where
  monotonicClock : MonotonicClock s.events
  seedLocked     : SeedLocked s
  vocabIntegrity : VocabIntegrity s
  claimMutex     : ClaimMutualExclusion s
  noDangling     : NoDanglingActiveEdges s

/-- Invariant 1 (Append-Only): Every successful transition strictly extends logs. -/
def IsAppendOnly (s s' : GraphState) : Prop :=
  (∃ p, s'.events = p ++ s.events) ∧
  (∃ p, s'.vocab  = p ++ s.vocab)  ∧
  (∃ p, s'.nodes  = p ++ s.nodes)  ∧
  (∃ p, s'.edges  = p ++ s.edges)  ∧
  (∃ p, s'.claims = p ++ s.claims)

-- ============================================================================
-- 6. Helper Lemmas
-- ============================================================================

private theorem le_maxTs_left (a b : Timestamp) : a ≤ maxTs a b := by
  unfold maxTs
  split
  · assumption
  · exact Int.le_refl a

private theorem find?_eq_some_mem_and_pred {α : Type} {p : α → Bool} {l : List α} {a : α}
    (h : l.find? p = some a) : a ∈ l ∧ p a = true := by
  induction l with
  | nil => simp [List.find?] at h
  | cons x xs ih =>
    simp only [List.find?] at h
    cases hx : p x with
    | true =>
      simp only [hx, Option.some.injEq] at h
      subst h
      exact ⟨by simp, hx⟩
    | false =>
      simp only [hx] at h
      have ⟨hm, hp⟩ := ih h
      exact ⟨by simp [hm], hp⟩

private theorem monotonicClock_cons (s : GraphState) (now : Timestamp)
    (h : MonotonicClock s.events) :
    MonotonicClock (nextEvent s now :: s.events) := by
  cases he : s.events with
  | nil => trivial
  | cons e1 rest =>
    rw [he] at h
    refine ⟨?_, ?_, h⟩
    · simp [nextEvent, GraphState.lastEventId, he]
    · simp only [nextEvent, GraphState.lastRecordedAt, he]
      exact le_maxTs_left e1.recordedAt now

private theorem activeEdges_go_noDangling (s : GraphState) (seen : List EdgeId) (es : List EdgeRow) :
    ∀ e ∈ GraphState.activeEdges.go s seen es,
      s.nodeActive e.srcNodeId = true ∧ s.nodeActive e.dstNodeId = true := by
  induction es generalizing seen with
  | nil =>
    intro e he
    simp [GraphState.activeEdges.go] at he
  | cons r rs ih =>
    intro e he
    unfold GraphState.activeEdges.go at he
    split at he
    · exact ih seen e he
    · split at he
      · next hact =>
        simp only [List.mem_cons] at he
        rcases he with rfl | he'
        · simp only [Bool.and_eq_true] at hact
          exact hact
        · exact ih (r.edgeId :: seen) e he'
      · exact ih (r.edgeId :: seen) e he

private theorem noDangling_always (s : GraphState) : NoDanglingActiveEdges s :=
  activeEdges_go_noDangling s [] s.edges

private theorem kindExists_cons_vocab (s : GraphState) (ev : EventRow) (vr : VocabRow) (k : Kind)
    (h : s.kindExists k = true) :
    ({ s with events := ev :: s.events, vocab := vr :: s.vocab }).kindExists k = true := by
  simp only [GraphState.kindExists, List.any_cons, Bool.or_eq_true] at h ⊢
  exact Or.inr h

private theorem claimMutex_same_claims (s : GraphState) (now : Timestamp)
    (v : List VocabRow) (n : List NodeRow) (e : List EdgeRow)
    (hm : ClaimMutualExclusion s) :
    ClaimMutualExclusion { s with events := nextEvent s now :: s.events, vocab := v, nodes := n, edges := e } := by
  intro t ht c1 c2 hc1 hc2 hnode
  simp only [GraphState.lastRecordedAt, nextEvent] at ht
  exact hm t (Int.le_trans (le_maxTs_left s.lastRecordedAt now) ht) c1 c2 hc1 hc2 hnode

-- ============================================================================
-- 7. Core Theorems (Zero sorrys)
-- ============================================================================

/-- Invariant 10: Re-opening an existing store is a no-op. -/
theorem open_idempotent (s : GraphState) (t : Timestamp) :
    GraphState.openOrInit (some s) t = s := rfl

/-- Base Case: Event #1 seed state satisfies WellFormed. -/
theorem init_wellFormed (t0 : Timestamp) : WellFormed (GraphState.init t0) := by
  refine ⟨trivial, ?_, ?_, ?_, noDangling_always _⟩
  · constructor
    · intro k hk
      simp [GraphState.init, GraphState.kindExists, GraphState.kindRetired, seedKinds] at hk ⊢
      rcases hk with rfl | rfl | rfl | rfl <;> decide
    · simp [GraphState.init, GraphState.vocabVersion, seedKinds]
  · simp [VocabIntegrity, GraphState.init]
  · intro t _ c1 c2 hc1
    simp [GraphState.activeClaims, GraphState.init] at hc1

/-- Invariant 1: Every valid step is strictly append-only. -/
theorem step_is_append_only (s s' : GraphState) (now : Timestamp) (op : WriteOp) (eid : EventId)
    (h : step s now op = .ok (eid, s')) : IsAppendOnly s s' := by
  unfold step at h
  cases op <;> dsimp only at h <;>
    repeat (any_goals (first | contradiction | split at h))
  all_goals
    simp only [Except.ok.injEq, Prod.mk.injEq] at h
    rcases h with ⟨rfl, rfl⟩
    first
    | exact ⟨⟨[_], rfl⟩, ⟨[], rfl⟩, ⟨[], rfl⟩, ⟨[], rfl⟩, ⟨[], rfl⟩⟩
    | exact ⟨⟨[_], rfl⟩, ⟨[_], rfl⟩, ⟨[], rfl⟩, ⟨[], rfl⟩, ⟨[], rfl⟩⟩
    | exact ⟨⟨[_], rfl⟩, ⟨[], rfl⟩, ⟨[_], rfl⟩, ⟨[], rfl⟩, ⟨[], rfl⟩⟩
    | exact ⟨⟨[_], rfl⟩, ⟨[], rfl⟩, ⟨[], rfl⟩, ⟨[_], rfl⟩, ⟨[], rfl⟩⟩
    | exact ⟨⟨[_], rfl⟩, ⟨[], rfl⟩, ⟨[], rfl⟩, ⟨[], rfl⟩, ⟨[_], rfl⟩⟩
    | exact ⟨⟨[_], rfl⟩, ⟨[], rfl⟩, ⟨[], rfl⟩, ⟨[], rfl⟩, ⟨[_, _], rfl⟩⟩

/-- Primary Preservation Theorem: all 7 write operations preserve WellFormed. -/
theorem step_preserves_wellFormed
    (s s' : GraphState) (now : Timestamp) (op : WriteOp) (eid : EventId)
    (hwf : WellFormed s) (hstep : step s now op = .ok (eid, s')) :
    WellFormed s' := by
  unfold step at hstep
  cases op with

  -- 1. addKind
  | addKind k =>
    dsimp only at hstep
    split at hstep; · contradiction
    split at hstep; · contradiction
    simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
    rcases hstep with ⟨rfl, rfl⟩
    refine ⟨monotonicClock_cons s now hwf.monotonicClock, ?_, ?_,
            claimMutex_same_claims s now _ _ _ hwf.claimMutex, noDangling_always _⟩
    · constructor
      · intro sk hsk
        have ⟨hex, hret⟩ := hwf.seedLocked.1 sk hsk
        refine ⟨kindExists_cons_vocab s _ _ sk hex, ?_⟩
        simp only [GraphState.kindRetired, List.any_cons, Bool.or_eq_false_iff, Bool.and_eq_false_iff] at hret ⊢
        exact ⟨Or.inr rfl, hret⟩
      · simp [GraphState.vocabVersion]
    · refine ⟨fun n hn => kindExists_cons_vocab s _ _ _ (hwf.vocabIntegrity.1 n hn),
              fun e he => kindExists_cons_vocab s _ _ _ (hwf.vocabIntegrity.2.1 e he),
              fun c hc => kindExists_cons_vocab s _ _ _ (hwf.vocabIntegrity.2.2 c hc)⟩

  -- 2. retireKind
  | retireKind k =>
    dsimp only at hstep
    split at hstep; · contradiction
    next hnotseed =>
      split at hstep; · contradiction
      split at hstep; · contradiction
      simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
      rcases hstep with ⟨rfl, rfl⟩
      refine ⟨monotonicClock_cons s now hwf.monotonicClock, ?_, ?_,
              claimMutex_same_claims s now _ _ _ hwf.claimMutex, noDangling_always _⟩
      · constructor
        · intro sk hsk
          have ⟨hex, hret⟩ := hwf.seedLocked.1 sk hsk
          refine ⟨kindExists_cons_vocab s _ _ sk hex, ?_⟩
          have hne : (k == sk) = false := by
            cases hks : (k == sk) with
            | false => rfl
            | true =>
              have heq : k = sk := eq_of_beq hks
              subst heq
              have : isSeedKind k = true := by
                simp only [isSeedKind, List.contains_iff_mem]
                exact hsk
              exact absurd this hnotseed
          simp only [GraphState.kindRetired, List.any_cons, Bool.or_eq_false_iff, Bool.and_eq_false_iff] at hret ⊢
          exact ⟨Or.inl hne, hret⟩
        · simp [GraphState.vocabVersion]
      · refine ⟨fun n hn => kindExists_cons_vocab s _ _ _ (hwf.vocabIntegrity.1 n hn),
                fun e he => kindExists_cons_vocab s _ _ _ (hwf.vocabIntegrity.2.1 e he),
                fun c hc => kindExists_cons_vocab s _ _ _ (hwf.vocabIntegrity.2.2 c hc)⟩

  -- 3. recordNode
  | recordNode nid k val =>
    dsimp only at hstep
    split at hstep; · contradiction
    next hact =>
      split at hstep; · contradiction
      split at hstep; · contradiction
      simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
      rcases hstep with ⟨rfl, rfl⟩
      have hkex : s.kindExists k = true := by
        simp only [Bool.not_eq_true', GraphState.kindActive, Bool.and_eq_false_iff,
                   Bool.not_eq_false', not_or] at hact
        cases h : s.kindExists k with
        | true => rfl
        | false => exact absurd h hact.1
      refine ⟨monotonicClock_cons s now hwf.monotonicClock, hwf.seedLocked, ?_,
              claimMutex_same_claims s now _ _ _ hwf.claimMutex, noDangling_always _⟩

      refine ⟨?_, hwf.vocabIntegrity.2.1, hwf.vocabIntegrity.2.2⟩
      intro n hn
      simp only [List.mem_cons] at hn
      rcases hn with rfl | hn'
      · exact hkex
      · exact hwf.vocabIntegrity.1 n hn'

  -- 4. recordEdge
  | recordEdge eid' src dst k =>
    dsimp only at hstep
    split at hstep; · contradiction
    next hact =>
      have hkex : s.kindExists k = true := by
        simp only [Bool.not_eq_true', GraphState.kindActive, Bool.and_eq_false_iff,
                   Bool.not_eq_false', not_or] at hact
        cases h : s.kindExists k with
        | true => rfl
        | false => exact absurd h hact.1
      repeat (any_goals (first | contradiction | split at hstep))
      all_goals
        simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
        rcases hstep with ⟨rfl, rfl⟩
        refine ⟨monotonicClock_cons s now hwf.monotonicClock, hwf.seedLocked, ?_,
                claimMutex_same_claims s now _ _ _ hwf.claimMutex, noDangling_always _⟩
        refine ⟨hwf.vocabIntegrity.1, ?_, hwf.vocabIntegrity.2.2⟩
        intro e he
        simp only [List.mem_cons] at he
        rcases he with rfl | he'
        · exact hkex
        · exact hwf.vocabIntegrity.2.1 e he'

  -- 5. acquireClaim
  | acquireClaim nid holder exp cid =>
    dsimp only at hstep
    split at hstep; · contradiction
    split at hstep; · contradiction
    split at hstep; · contradiction
    split at hstep; · contradiction
    split at hstep; · contradiction
    next hnoact =>
      simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
      rcases hstep with ⟨rfl, rfl⟩
      have hleaseEx : s.kindExists kLease = true :=
        (hwf.seedLocked.1 kLease (by simp [seedKinds])).1
      refine ⟨monotonicClock_cons s now hwf.monotonicClock, hwf.seedLocked, ?_, ?_, noDangling_always _⟩
      · refine ⟨hwf.vocabIntegrity.1, hwf.vocabIntegrity.2.1, ?_⟩
        intro c hc
        simp only [List.mem_cons] at hc
        rcases hc with rfl | hc'
        · exact hleaseEx
        · exact hwf.vocabIntegrity.2.2 c hc'
      · intro t ht c1 c2 hc1 hc2 hnode
        simp only [GraphState.lastRecordedAt, nextEvent] at ht
        have hretEq : ∀ x,
            ({ s with events := nextEvent s now :: s.events,
                      claims := { eventId := (nextEvent s now).eventId, claimId := cid,
                                  nodeId := nid, holder := holder, kind := kLease,
                                  expiresAt := exp } :: s.claims }).claimRetired x =
            s.claimRetired x := by
          intro x
          simp [GraphState.claimRetired, kLease, kRetired]
        have toOld : ∀ c, c ∈ s.claims →
            c ∈ ({ s with events := nextEvent s now :: s.events,
                          claims := { eventId := (nextEvent s now).eventId, claimId := cid,
                                      nodeId := nid, holder := holder, kind := kLease,
                                      expiresAt := exp } :: s.claims }).activeClaims t →
            c ∈ s.activeClaims t ∧ c ∈ s.activeClaims (nextEvent s now).recordedAt := by
          intro c hcm hca
          simp only [GraphState.activeClaims, List.mem_filter, Bool.and_eq_true,
                     Bool.not_eq_true', hretEq, decide_eq_true_eq] at hca ⊢
          have hexp : t < c.expiresAt := hca.2.2
          refine ⟨⟨hcm, ⟨hca.2.1, hexp⟩⟩,
                  ⟨hcm, ⟨hca.2.1, Int.lt_of_le_of_lt ht hexp⟩⟩⟩
        have hc1' := hc1
        have hc2' := hc2
        simp only [GraphState.activeClaims, List.mem_filter, List.mem_cons] at hc1' hc2'
        rcases hc1'.1 with rfl | h1m <;> rcases hc2'.1 with rfl | h2m
        · rfl
        · exfalso
          have ⟨_, h2ev⟩ := toOld c2 h2m hc2
          apply hnoact
          simp only [GraphState.nodeHasActiveClaim, List.any_eq_true]
          exact ⟨c2, h2ev, by simp [← hnode]⟩
        · exfalso
          have ⟨_, h1ev⟩ := toOld c1 h1m hc1
          apply hnoact
          simp only [GraphState.nodeHasActiveClaim, List.any_eq_true]
          exact ⟨c1, h1ev, by simp [hnode]⟩
        · have ⟨h1t, _⟩ := toOld c1 h1m hc1
          have ⟨h2t, _⟩ := toOld c2 h2m hc2
          exact hwf.claimMutex t (Int.le_trans (le_maxTs_left s.lastRecordedAt now) ht) c1 c2 h1t h2t hnode

  -- 6. retireClaim
  | retireClaim cid =>
    dsimp only at hstep
    split at hstep; · contradiction
    next old _ =>
      split at hstep; · contradiction
      simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
      rcases hstep with ⟨rfl, rfl⟩
      have hretEx : s.kindExists kRetired = true :=
        (hwf.seedLocked.1 kRetired (by simp [seedKinds])).1
      refine ⟨monotonicClock_cons s now hwf.monotonicClock, hwf.seedLocked, ?_, ?_, noDangling_always _⟩
      · refine ⟨hwf.vocabIntegrity.1, hwf.vocabIntegrity.2.1, ?_⟩
        intro c hc
        simp only [List.mem_cons] at hc
        rcases hc with rfl | hc'
        · exact hretEx
        · exact hwf.vocabIntegrity.2.2 c hc'
      · intro t ht c1 c2 hc1 hc2 hnode
        simp only [GraphState.lastRecordedAt, nextEvent] at ht
        have toOld : ∀ c,
            c ∈ ({ s with events := nextEvent s now :: s.events,
                          claims := { eventId := (nextEvent s now).eventId, claimId := cid,
                                      nodeId := old.nodeId, holder := old.holder,
                                      kind := kRetired, expiresAt := old.expiresAt } :: s.claims }).activeClaims t →
            c ∈ s.activeClaims t := by
          intro c hc
          simp only [GraphState.activeClaims, List.mem_filter, List.mem_cons,
                     Bool.and_eq_true, Bool.not_eq_true'] at hc ⊢
          rcases hc.1 with rfl | hcm
          · simp [kRetired, kLease] at hc
          · refine ⟨hcm, ⟨⟨hc.2.1.1, ?_⟩, hc.2.2⟩⟩
            have hr := hc.2.1.2
            simp only [GraphState.claimRetired, List.any_cons, Bool.or_eq_false_iff] at hr
            exact hr.2
        exact hwf.claimMutex t (Int.le_trans (le_maxTs_left s.lastRecordedAt now) ht) c1 c2 (toOld c1 hc1) (toOld c2 hc2) hnode

  -- 7. transferClaim
  | transferClaim oldCid newHolder newExp newCid =>
    dsimp only at hstep
    split at hstep; · contradiction
    next old hlease =>
      split at hstep; · contradiction
      next hnotret =>
        split at hstep; · contradiction
        split at hstep; · contradiction
        next hnotexp =>
          split at hstep; · contradiction
          split at hstep; · contradiction
          simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
          rcases hstep with ⟨rfl, rfl⟩
          have hleaseEx : s.kindExists kLease = true :=
            (hwf.seedLocked.1 kLease (by simp [seedKinds])).1
          have hretEx : s.kindExists kRetired = true :=
            (hwf.seedLocked.1 kRetired (by simp [seedKinds])).1
          have ⟨holdMem, holdPred⟩ := find?_eq_some_mem_and_pred hlease
          simp only [Bool.and_eq_true, beq_iff_eq] at holdPred
          have holdCid : old.claimId = oldCid := holdPred.1
          have holdKind : old.kind = kLease := holdPred.2
          have holdActive : old ∈ s.activeClaims (nextEvent s now).recordedAt := by
            simp only [GraphState.activeClaims, List.mem_filter, Bool.and_eq_true,
                       Bool.not_eq_true', decide_eq_true_eq]
            refine ⟨holdMem, ⟨⟨by simp [holdKind], ?_⟩, ?_⟩⟩
            · rw [holdCid]
              cases hr : s.claimRetired oldCid with
              | false => rfl
              | true => exact absurd hr hnotret
            · exact Int.not_le.mp hnotexp
          refine ⟨monotonicClock_cons s now hwf.monotonicClock, hwf.seedLocked, ?_, ?_, noDangling_always _⟩
          · refine ⟨hwf.vocabIntegrity.1, hwf.vocabIntegrity.2.1, ?_⟩
            intro c hc
            simp only [List.mem_cons] at hc
            rcases hc with rfl | rfl | hc'
            · exact hleaseEx
            · exact hretEx
            · exact hwf.vocabIntegrity.2.2 c hc'
          · intro t ht c1 c2 hc1 hc2 hnode
            simp only [GraphState.lastRecordedAt, nextEvent] at ht
            let acqRow : ClaimRow :=
              { eventId := (nextEvent s now).eventId, claimId := newCid, nodeId := old.nodeId,
                holder := newHolder, kind := kLease, expiresAt := newExp }
            let retRow : ClaimRow :=
              { eventId := (nextEvent s now).eventId, claimId := oldCid, nodeId := old.nodeId,
                holder := old.holder, kind := kRetired, expiresAt := old.expiresAt }
            have unpack : ∀ c,
                c ∈ ({ s with events := nextEvent s now :: s.events,
                              claims := acqRow :: retRow :: s.claims }).activeClaims t →
                c = acqRow ∨ (c ∈ s.activeClaims t ∧ c ∈ s.activeClaims (nextEvent s now).recordedAt ∧ c.claimId ≠ oldCid) := by
              intro c hc
              simp only [GraphState.activeClaims, List.mem_filter, List.mem_cons,
                         Bool.and_eq_true, Bool.not_eq_true'] at hc
              rcases hc.1 with rfl | rfl | hcm
              · exact Or.inl rfl
              · simp [retRow, kRetired, kLease] at hc
              · right
                have hr := hc.2.1.2
                simp only [GraphState.claimRetired, List.any_cons, Bool.or_eq_false_iff,
                           acqRow, retRow, kLease, kRetired, beq_self_eq_true, Bool.and_true,
                           beq_eq_false_iff_ne] at hr
                have hne : oldCid ≠ c.claimId := hr.2.1
                have hsret : s.claimRetired c.claimId = false := hr.2.2
                have hexp : t < c.expiresAt := by
                  have := hc.2.2
                  simp only [decide_eq_true_eq] at this
                  exact this
                refine ⟨?_, ?_, Ne.symm hne⟩
                · simp only [GraphState.activeClaims, List.mem_filter, Bool.and_eq_true,
                             Bool.not_eq_true', decide_eq_true_eq]
                  exact ⟨hcm, ⟨⟨hc.2.1.1, hsret⟩, hexp⟩⟩
                · simp only [GraphState.activeClaims, List.mem_filter, Bool.and_eq_true,
                             Bool.not_eq_true', decide_eq_true_eq]
                  exact ⟨hcm, ⟨⟨hc.2.1.1, hsret⟩, Int.lt_of_le_of_lt ht hexp⟩⟩
            rcases unpack c1 hc1 with rfl | ⟨h1t, h1ev, h1ne⟩ <;>
              rcases unpack c2 hc2 with rfl | ⟨h2t, h2ev, h2ne⟩
            · rfl
            · exfalso
              have heq := hwf.claimMutex (nextEvent s now).recordedAt
                (le_maxTs_left s.lastRecordedAt now)
                c2 old h2ev holdActive (by simpa [acqRow] using hnode.symm)
              exact h2ne (heq.trans holdCid)
            · exfalso
              have heq := hwf.claimMutex (nextEvent s now).recordedAt
                (le_maxTs_left s.lastRecordedAt now)
                c1 old h1ev holdActive (by simpa [acqRow] using hnode)
              exact h1ne (heq.trans holdCid)
            · exact hwf.claimMutex t (Int.le_trans (le_maxTs_left s.lastRecordedAt now) ht) c1 c2 h1t h2t hnode

end GraphStoreSpec
