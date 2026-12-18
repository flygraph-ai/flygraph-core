namespace GraphStoreSpec

abbrev EventId   := Nat
abbrev Timestamp := Int
abbrev NodeId    := String
abbrev EdgeId    := String
abbrev ClaimId   := String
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
  kind      : Kind
  expiresAt : Timestamp
  deriving DecidableEq, Repr

structure GraphState where
  events : List EventRow
  vocab  : List VocabRow
  nodes  : List NodeRow
  edges  : List EdgeRow
  claims : List ClaimRow
  deriving DecidableEq, Repr

def GraphState.init (t0 : Timestamp) : GraphState :=
  { events := [{ eventId := 1, recordedAt := t0 }]
    vocab  := seedKinds.reverse.map fun k =>
                { eventId := 1, kind := k, action := .add, version := 1 }
    nodes  := []
    edges  := []
    claims := [] }

def GraphState.openOrInit (existing : Option GraphState) (t0 : Timestamp) : GraphState :=
  match existing with
  | some s => s
  | none   => GraphState.init t0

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

def GraphState.activeVocabulary (s : GraphState) : List Kind :=
  (s.vocab.filter fun v => v.action == .add && !s.kindRetired v.kind).map (·.kind)

def GraphState.nodeExists (s : GraphState) (nid : NodeId) : Bool :=
  s.nodes.any fun n => n.nodeId == nid

def GraphState.nodeRetired (s : GraphState) (nid : NodeId) : Bool :=
  s.nodes.any fun n => n.nodeId == nid && n.kind == kRetired

def GraphState.nodeActive (s : GraphState) (nid : NodeId) : Bool :=
  s.nodeExists nid && !s.nodeRetired nid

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

def GraphState.activeClaims (s : GraphState) (asOf : Timestamp) : List ClaimRow :=
  s.claims.filter fun c =>
    c.kind == kLease && !s.claimRetired c.claimId && asOf < c.expiresAt

def GraphState.nodeHasActiveClaim (s : GraphState) (nid : NodeId) (t : Timestamp) : Bool :=
  (s.activeClaims t).any fun c => c.nodeId == nid

inductive Change where
  | vocab (r : VocabRow)
  | node  (r : NodeRow)
  | edge  (r : EdgeRow)
  | claim (r : ClaimRow)
  deriving DecidableEq, Repr

def Change.eventId : Change → EventId
  | .vocab r => r.eventId
  | .node r  => r.eventId
  | .edge r  => r.eventId
  | .claim r => r.eventId

def distinctIds : List NodeId → List NodeId
  | [] => []
  | x :: xs => x :: (distinctIds xs).filter fun y => y != x

def GraphState.carries (s : GraphState) (nid : NodeId) (k : Kind) : Bool :=
  s.activeNodes.any fun r => r.nodeId == nid && r.kind == k

def GraphState.matchesKinds (s : GraphState) (allOf noneOf : List Kind) (nid : NodeId) : Bool :=
  allOf.all (s.carries nid) && !noneOf.any (s.carries nid)

def GraphState.nodeById (s : GraphState) (nid : NodeId) : List NodeRow :=
  s.activeNodes.filter fun r => r.nodeId == nid

def GraphState.edgeById (s : GraphState) (eid : EdgeId) : Option EdgeRow :=
  s.activeEdges.find? fun e => e.edgeId == eid

def GraphState.leaseOn (s : GraphState) (nid : NodeId) (t : Timestamp) : Option ClaimRow :=
  (s.activeClaims t).find? fun c => c.nodeId == nid

def GraphState.nodesByKinds (s : GraphState) (allOf noneOf : List Kind) (limit : Nat) :
    List NodeRow :=
  let matching := s.activeNodes.filter fun r => s.matchesKinds allOf noneOf r.nodeId
  let ids := (distinctIds (matching.map (·.nodeId))).take limit
  s.activeNodes.filter fun r => ids.contains r.nodeId

def GraphState.unclaimedNodes (s : GraphState) (allOf noneOf : List Kind) (t : Timestamp)
    (limit : Nat) : List NodeRow :=
  let unclaimed := (distinctIds (s.nodes.reverse.map (·.nodeId))).filter fun nid =>
    s.nodeActive nid && s.matchesKinds allOf noneOf nid && !s.nodeHasActiveClaim nid t
  (unclaimed.take limit).flatMap s.nodeById

def GraphState.edgesFrom (s : GraphState) (nid : NodeId) : List EdgeRow :=
  s.activeEdges.filter fun e => e.srcNodeId == nid

def GraphState.edgesTo (s : GraphState) (nid : NodeId) : List EdgeRow :=
  s.activeEdges.filter fun e => e.dstNodeId == nid

def GraphState.recordedAt (s : GraphState) (eid : EventId) : Timestamp :=
  match s.events.find? fun e => e.eventId == eid with
  | some e => e.recordedAt
  | none   => 0

def GraphState.nodeHistory (s : GraphState) (nid : NodeId) : List (Timestamp × NodeRow) :=
  (s.nodes.filter fun r => r.nodeId == nid).map fun r => (s.recordedAt r.eventId, r)

def GraphState.claimHistory (s : GraphState) (nid : NodeId) : List (Timestamp × ClaimRow) :=
  (s.claims.filter fun c => c.nodeId == nid).map fun c => (s.recordedAt c.eventId, c)

def GraphState.changesAt (s : GraphState) (eid : EventId) : List Change :=
  ((s.vocab.filter fun r => r.eventId == eid).map Change.vocab
    ++ (s.nodes.filter fun r => r.eventId == eid).map Change.node
    ++ (s.edges.filter fun r => r.eventId == eid).map Change.edge
    ++ (s.claims.filter fun r => r.eventId == eid).map Change.claim).reverse

def GraphState.eventsAfter (s : GraphState) (after : EventId) (limit : Nat) :
    List (Timestamp × Change) :=
  ((s.events.reverse.filter fun e => after < e.eventId).take limit).flatMap fun e =>
    (s.changesAt e.eventId).map fun c => (e.recordedAt, c)

inductive WriteOp where
  | addKind       (kind : Kind)
  | retireKind    (kind : Kind)
  | recordNode    (nodeId : NodeId) (kind : Kind) (value : Option String)
  | recordEdge    (edgeId : EdgeId) (src : NodeId) (dst : NodeId) (kind : Kind)
  | acquireClaim  (nodeId : NodeId) (holder : String) (expiresAt : Timestamp) (claimId : ClaimId)
  | retireClaim   (claimId : ClaimId)
  | transferClaim (oldClaimId : ClaimId) (newHolder : String) (newExpiresAt : Timestamp) (newClaimId : ClaimId)
  deriving DecidableEq, Repr

def nextEvent (s : GraphState) (now : Timestamp) : EventRow :=
  { eventId    := s.lastEventId + 1
    recordedAt := maxTs s.lastRecordedAt now }

def step (s : GraphState) (now : Timestamp) (op : WriteOp) :
    Except StoreError (EventId × GraphState) :=
  let ev := nextEvent s now
  match op with

  | .addKind k =>
    if s.kindRetired k then
      .error (.invariantViolation "INVARIANT: cannot re-add retired kind")
    else if s.kindExists k then
      .error (.invariantViolation "INVARIANT: kind already exists")
    else
      let row : VocabRow :=
        { eventId := ev.eventId, kind := k, action := .add, version := s.vocabVersion + 1 }
      .ok (ev.eventId, { s with events := ev :: s.events, vocab := row :: s.vocab })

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

  | .transferClaim oldCid newHolder newExp newCid =>
    match s.claimLease oldCid with
    | none =>
      .error (.notFound "NOT_FOUND: unknown claim_id")
    | some old =>
      if s.claimRetired oldCid then
        .error (.invariantViolation "INVARIANT: claim already retired")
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

def MonotonicClock : List EventRow → Prop
  | [] | [_] => True
  | e2 :: e1 :: rest =>
      e1.eventId < e2.eventId ∧ e1.recordedAt ≤ e2.recordedAt ∧ MonotonicClock (e1 :: rest)

def SeedLocked (s : GraphState) : Prop :=
  (∀ k ∈ seedKinds, s.kindExists k = true ∧ s.kindRetired k = false) ∧
  s.vocabVersion ≥ 1

def VocabIntegrity (s : GraphState) : Prop :=
  (∀ n ∈ s.nodes,  s.kindExists n.kind = true) ∧
  (∀ e ∈ s.edges,  s.kindExists e.kind = true) ∧
  (∀ c ∈ s.claims, s.kindExists c.kind = true)

def ClaimMutualExclusion (s : GraphState) : Prop :=
  ∀ (t : Timestamp), s.lastRecordedAt ≤ t →
    ∀ (c1 c2 : ClaimRow),
      c1 ∈ s.activeClaims t →
      c2 ∈ s.activeClaims t →
      c1.nodeId = c2.nodeId →
      c1.claimId = c2.claimId

def NoDanglingActiveEdges (s : GraphState) : Prop :=
  ∀ e ∈ s.activeEdges,
    s.nodeActive e.srcNodeId = true ∧ s.nodeActive e.dstNodeId = true

structure WellFormed (s : GraphState) : Prop where
  monotonicClock : MonotonicClock s.events
  seedLocked     : SeedLocked s
  vocabIntegrity : VocabIntegrity s
  claimMutex     : ClaimMutualExclusion s
  noDangling     : NoDanglingActiveEdges s

def IsAppendOnly (s s' : GraphState) : Prop :=
  (∃ p, s'.events = p ++ s.events) ∧
  (∃ p, s'.vocab  = p ++ s.vocab)  ∧
  (∃ p, s'.nodes  = p ++ s.nodes)  ∧
  (∃ p, s'.edges  = p ++ s.edges)  ∧
  (∃ p, s'.claims = p ++ s.claims)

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

theorem open_idempotent (s : GraphState) (t : Timestamp) :
    GraphState.openOrInit (some s) t = s := rfl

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

theorem step_preserves_wellFormed
    (s s' : GraphState) (now : Timestamp) (op : WriteOp) (eid : EventId)
    (hwf : WellFormed s) (hstep : step s now op = .ok (eid, s')) :
    WellFormed s' := by
  unfold step at hstep
  cases op with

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

theorem step_event_id_and_clock (s s' : GraphState) (now : Timestamp) (op : WriteOp) (eid : EventId)
    (h : step s now op = .ok (eid, s')) :
    eid = s.lastEventId + 1 ∧ s'.events = nextEvent s now :: s.events := by
  unfold step at h
  cases op <;> dsimp only at h <;>
    repeat (any_goals (first | contradiction | split at h))
  all_goals
    simp only [Except.ok.injEq, Prod.mk.injEq] at h
    rcases h with ⟨rfl, rfl⟩
    exact ⟨rfl, rfl⟩

theorem step_clock (s s' : GraphState) (now : Timestamp) (op : WriteOp) (eid : EventId)
    (h : step s now op = .ok (eid, s')) :
    s'.lastEventId = eid ∧ s'.lastRecordedAt = maxTs s.lastRecordedAt now := by
  have ⟨h1, h2⟩ := step_event_id_and_clock s s' now op eid h
  simp [GraphState.lastEventId, GraphState.lastRecordedAt, h2, nextEvent, h1]

theorem step_vocab_version (s s' : GraphState) (now : Timestamp) (op : WriteOp) (eid : EventId)
    (h : step s now op = .ok (eid, s')) :
    s'.vocabVersion = match op with
      | .addKind _ | .retireKind _ => s.vocabVersion + 1
      | _ => s.vocabVersion := by
  unfold step at h
  cases op <;> dsimp only at h <;>
    repeat (any_goals (first | contradiction | split at h))
  all_goals
    simp only [Except.ok.injEq, Prod.mk.injEq] at h
    rcases h with ⟨rfl, rfl⟩
    rfl

theorem vocab_version_addKind (s s' : GraphState) (now : Timestamp) (k : Kind) (eid : EventId)
    (h : step s now (.addKind k) = .ok (eid, s')) :
    s'.vocabVersion = s.vocabVersion + 1 ∧ eid = s.lastEventId + 1 ∧
    s'.vocab = { eventId := s.lastEventId + 1, kind := k, action := .add, version := s.vocabVersion + 1 } :: s.vocab := by
  unfold step at h
  dsimp only at h
  split at h; · contradiction
  split at h; · contradiction
  simp only [Except.ok.injEq, Prod.mk.injEq] at h
  rcases h with ⟨rfl, rfl⟩
  simp [GraphState.vocabVersion, nextEvent]

theorem vocab_version_retireKind (s s' : GraphState) (now : Timestamp) (k : Kind) (eid : EventId)
    (h : step s now (.retireKind k) = .ok (eid, s')) :
    s'.vocabVersion = s.vocabVersion + 1 ∧ eid = s.lastEventId + 1 ∧
    s'.vocab = { eventId := s.lastEventId + 1, kind := k, action := .retire, version := s.vocabVersion + 1 } :: s.vocab := by
  unfold step at h
  dsimp only at h
  split at h; · contradiction
  split at h; · contradiction
  split at h; · contradiction
  simp only [Except.ok.injEq, Prod.mk.injEq] at h
  rcases h with ⟨rfl, rfl⟩
  simp [GraphState.vocabVersion, nextEvent]

theorem vocab_untouched (s s' : GraphState) (now : Timestamp) (op : WriteOp) (eid : EventId)
    (hop : (∀ k, op ≠ .addKind k) ∧ (∀ k, op ≠ .retireKind k))
    (h : step s now op = .ok (eid, s')) : s'.vocab = s.vocab := by
  unfold step at h
  cases op with
  | addKind k => exact absurd rfl (hop.1 k)
  | retireKind k => exact absurd rfl (hop.2 k)
  | _ =>
    dsimp only at h
    repeat (any_goals (first | contradiction | split at h))
    all_goals
      simp only [Except.ok.injEq, Prod.mk.injEq] at h
      rcases h with ⟨rfl, rfl⟩
      rfl

def EdgeTombstoneIsLatest (s : GraphState) : Prop :=
  ∀ eid : EdgeId, s.edgeRetired eid = true →
    ∃ r, s.edges.find? (fun e => e.edgeId == eid) = some r ∧ r.kind = kRetired

def ActiveLeaseIsLatest (s : GraphState) : Prop :=
  ∀ t : Timestamp, s.lastRecordedAt ≤ t → ∀ c ∈ s.activeClaims t,
    s.claims.find? (fun r => r.nodeId == c.nodeId && r.kind == kLease) = some c

structure LatestRows (s : GraphState) : Prop where
  edgeTombstone : EdgeTombstoneIsLatest s
  activeLease   : ActiveLeaseIsLatest s

private theorem edgeTombstone_cons (s : GraphState) (ev : EventRow) (row : EdgeRow)
    (hnot : ¬ s.edgeRetired row.edgeId = true) (h : EdgeTombstoneIsLatest s) :
    EdgeTombstoneIsLatest { s with events := ev :: s.events, edges := row :: s.edges } := by
  intro eid hret
  simp only [GraphState.edgeRetired, List.any_cons, Bool.or_eq_true, Bool.and_eq_true,
             beq_iff_eq] at hret
  by_cases heq : row.edgeId = eid
  · refine ⟨row, List.find?_cons_of_pos (by simp [heq]), ?_⟩
    rcases hret with ⟨_, hk⟩ | hold
    · exact hk
    · exfalso
      apply hnot
      rw [heq]
      exact hold
  · rcases hret with ⟨he, _⟩ | hold
    · exact absurd he heq
    · have ⟨r, hr, hk⟩ := h eid hold
      refine ⟨r, ?_, hk⟩
      rw [List.find?_cons_of_neg (by simp [heq])]
      exact hr

private theorem activeLease_same_claims (s : GraphState) (now : Timestamp)
    (v : List VocabRow) (n : List NodeRow) (e : List EdgeRow) (h : ActiveLeaseIsLatest s) :
    ActiveLeaseIsLatest
      { s with events := nextEvent s now :: s.events, vocab := v, nodes := n, edges := e } := by
  intro t ht c hc
  simp only [GraphState.lastRecordedAt, nextEvent] at ht
  exact h t (Int.le_trans (le_maxTs_left s.lastRecordedAt now) ht) c hc

theorem init_latestRows (t0 : Timestamp) : LatestRows (GraphState.init t0) := by
  constructor
  · intro eid h
    simp [GraphState.init, GraphState.edgeRetired] at h
  · intro t _ c hc
    simp [GraphState.activeClaims, GraphState.init] at hc

theorem step_preserves_latestRows
    (s s' : GraphState) (now : Timestamp) (op : WriteOp) (eid : EventId)
    (hl : LatestRows s) (hstep : step s now op = .ok (eid, s')) : LatestRows s' := by
  unfold step at hstep
  cases op with

  | addKind k =>
    dsimp only at hstep
    split at hstep; · contradiction
    split at hstep; · contradiction
    simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
    rcases hstep with ⟨rfl, rfl⟩
    exact ⟨hl.edgeTombstone, activeLease_same_claims s now _ _ _ hl.activeLease⟩

  | retireKind k =>
    dsimp only at hstep
    split at hstep; · contradiction
    split at hstep; · contradiction
    split at hstep; · contradiction
    simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
    rcases hstep with ⟨rfl, rfl⟩
    exact ⟨hl.edgeTombstone, activeLease_same_claims s now _ _ _ hl.activeLease⟩

  | recordNode nid k val =>
    dsimp only at hstep
    split at hstep; · contradiction
    split at hstep; · contradiction
    split at hstep; · contradiction
    simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
    rcases hstep with ⟨rfl, rfl⟩
    exact ⟨hl.edgeTombstone, activeLease_same_claims s now _ _ _ hl.activeLease⟩

  | recordEdge edge src dst k =>
    dsimp only at hstep
    split at hstep; · contradiction
    split at hstep; · contradiction
    next hnotret =>
      repeat (any_goals (first | contradiction | split at hstep))
      all_goals
        simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
        rcases hstep with ⟨rfl, rfl⟩
        exact ⟨edgeTombstone_cons s _ _ hnotret hl.edgeTombstone,
               activeLease_same_claims s now _ _ _ hl.activeLease⟩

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
      refine ⟨hl.edgeTombstone, ?_⟩
      intro t ht c hc
      simp only [GraphState.lastRecordedAt, nextEvent] at ht
      have hc' := hc
      simp only [GraphState.activeClaims, List.mem_filter, List.mem_cons, Bool.and_eq_true,
                 Bool.not_eq_true', decide_eq_true_eq] at hc'
      rcases hc'.1 with rfl | hcm
      · exact List.find?_cons_of_pos (by simp)
      · have hret : s.claimRetired c.claimId = false := by
          have hr := hc'.2.1.2
          simp only [GraphState.claimRetired, List.any_cons, Bool.or_eq_false_iff] at hr
          exact hr.2
        have hold : c ∈ s.activeClaims t := by
          simp only [GraphState.activeClaims, List.mem_filter, Bool.and_eq_true,
                     Bool.not_eq_true', decide_eq_true_eq]
          exact ⟨hcm, ⟨hc'.2.1.1, hret⟩, hc'.2.2⟩
        have hfind := hl.activeLease t
          (Int.le_trans (le_maxTs_left s.lastRecordedAt now) ht) c hold
        by_cases hn : nid = c.nodeId
        · exfalso
          apply hnoact
          simp only [GraphState.nodeHasActiveClaim, List.any_eq_true]
          refine ⟨c, ?_, by simp [hn]⟩
          simp only [GraphState.activeClaims, List.mem_filter, Bool.and_eq_true,
                     Bool.not_eq_true', decide_eq_true_eq]
          exact ⟨hcm, ⟨hc'.2.1.1, hret⟩, Int.lt_of_le_of_lt ht hc'.2.2⟩
        · rw [List.find?_cons_of_neg (by simp [hn])]
          exact hfind

  | retireClaim cid =>
    dsimp only at hstep
    split at hstep; · contradiction
    next old _ =>
      split at hstep; · contradiction
      simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
      rcases hstep with ⟨rfl, rfl⟩
      refine ⟨hl.edgeTombstone, ?_⟩
      intro t ht c hc
      simp only [GraphState.lastRecordedAt, nextEvent] at ht
      have hc' := hc
      simp only [GraphState.activeClaims, List.mem_filter, List.mem_cons, Bool.and_eq_true,
                 Bool.not_eq_true', decide_eq_true_eq] at hc'
      rcases hc'.1 with rfl | hcm
      · simp [kRetired, kLease] at hc'
      · have hret : s.claimRetired c.claimId = false := by
          have hr := hc'.2.1.2
          simp only [GraphState.claimRetired, List.any_cons, Bool.or_eq_false_iff] at hr
          exact hr.2
        have hold : c ∈ s.activeClaims t := by
          simp only [GraphState.activeClaims, List.mem_filter, Bool.and_eq_true,
                     Bool.not_eq_true', decide_eq_true_eq]
          exact ⟨hcm, ⟨hc'.2.1.1, hret⟩, hc'.2.2⟩
        have hfind := hl.activeLease t
          (Int.le_trans (le_maxTs_left s.lastRecordedAt now) ht) c hold
        rw [List.find?_cons_of_neg (by simp [kRetired, kLease])]
        exact hfind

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
          have holdFind := hl.activeLease (nextEvent s now).recordedAt
            (le_maxTs_left s.lastRecordedAt now) old holdActive
          refine ⟨hl.edgeTombstone, ?_⟩
          intro t ht c hc
          simp only [GraphState.lastRecordedAt, nextEvent] at ht
          have hc' := hc
          simp only [GraphState.activeClaims, List.mem_filter, List.mem_cons, Bool.and_eq_true,
                     Bool.not_eq_true', decide_eq_true_eq] at hc'
          rcases hc'.1 with rfl | rfl | hcm
          · exact List.find?_cons_of_pos (by simp)
          · simp [kRetired, kLease] at hc'
          · have hr := hc'.2.1.2
            simp only [GraphState.claimRetired, List.any_cons, Bool.or_eq_false_iff,
                       kLease, kRetired, beq_self_eq_true, Bool.and_true,
                       beq_eq_false_iff_ne] at hr
            have hne : oldCid ≠ c.claimId := hr.2.1
            have hret : s.claimRetired c.claimId = false := hr.2.2
            have hold : c ∈ s.activeClaims t := by
              simp only [GraphState.activeClaims, List.mem_filter, Bool.and_eq_true,
                         Bool.not_eq_true', decide_eq_true_eq]
              exact ⟨hcm, ⟨hc'.2.1.1, hret⟩, hc'.2.2⟩
            have hfind := hl.activeLease t
              (Int.le_trans (le_maxTs_left s.lastRecordedAt now) ht) c hold
            by_cases hn : old.nodeId = c.nodeId
            · exfalso
              rw [hn, hfind] at holdFind
              exact hne ((congrArg ClaimRow.claimId (Option.some.inj holdFind)).trans holdCid).symm
            · rw [List.find?_cons_of_neg (by simp [hn]),
                  List.find?_cons_of_neg (by simp [kRetired, kLease])]
              exact hfind

theorem edgeRetired_iff_latest_row (s : GraphState) (h : EdgeTombstoneIsLatest s) (eid : EdgeId) :
    s.edgeRetired eid = true ↔
      ∃ r, s.edges.find? (fun e => e.edgeId == eid) = some r ∧ r.kind = kRetired := by
  constructor
  · exact h eid
  · intro ⟨r, hfind, hk⟩
    have ⟨hm, hp⟩ := find?_eq_some_mem_and_pred hfind
    simp only [beq_iff_eq] at hp
    simp only [GraphState.edgeRetired, List.any_eq_true, Bool.and_eq_true, beq_iff_eq]
    exact ⟨r, hm, hp, hk⟩

theorem nodeHasActiveClaim_iff_latest_lease (s : GraphState) (h : ActiveLeaseIsLatest s)
    (nid : NodeId) (t : Timestamp) (ht : s.lastRecordedAt ≤ t) :
    s.nodeHasActiveClaim nid t = true ↔
      ∃ c, s.claims.find? (fun r => r.nodeId == nid && r.kind == kLease) = some c ∧
        c ∈ s.activeClaims t := by
  constructor
  · intro hact
    simp only [GraphState.nodeHasActiveClaim, List.any_eq_true, beq_iff_eq] at hact
    have ⟨c, hc, hn⟩ := hact
    have hfind := h t ht c hc
    rw [hn] at hfind
    exact ⟨c, hfind, hc⟩
  · intro ⟨c, hfind, hc⟩
    have ⟨_, hp⟩ := find?_eq_some_mem_and_pred hfind
    simp only [Bool.and_eq_true, beq_iff_eq] at hp
    simp only [GraphState.nodeHasActiveClaim, List.any_eq_true, beq_iff_eq]
    exact ⟨c, hc, hp.1⟩

theorem active_lease_unique_per_node (s : GraphState) (h : ActiveLeaseIsLatest s)
    (t : Timestamp) (ht : s.lastRecordedAt ≤ t) (c1 c2 : ClaimRow)
    (h1 : c1 ∈ s.activeClaims t) (h2 : c2 ∈ s.activeClaims t)
    (hnode : c1.nodeId = c2.nodeId) : c1 = c2 := by
  have f1 := h t ht c1 h1
  have f2 := h t ht c2 h2
  rw [hnode, f2] at f1
  exact (Option.some.inj f1).symm

private theorem mem_distinctIds (l : List NodeId) (a : NodeId) : a ∈ distinctIds l ↔ a ∈ l := by
  induction l with
  | nil => simp [distinctIds]
  | cons x xs ih =>
    simp only [distinctIds, List.mem_cons, List.mem_filter, ih, bne_iff_ne, ne_eq]
    by_cases h : a = x <;> simp [h]

private theorem distinctIds_nodup (l : List NodeId) : (distinctIds l).Nodup := by
  induction l with
  | nil => simp [distinctIds]
  | cons x xs ih =>
    rw [distinctIds, List.nodup_cons]
    exact ⟨by simp, ih.sublist List.filter_sublist⟩

private theorem distinctIds_length_le (l : List NodeId) : (distinctIds l).length ≤ l.length := by
  induction l with
  | nil => simp [distinctIds]
  | cons x xs ih =>
    simp only [distinctIds, List.length_cons]
    exact Nat.succ_le_succ (Nat.le_trans (List.length_filter_le _ _) ih)

private theorem nodup_length_le_of_subset {l₁ : List NodeId} (hn : l₁.Nodup) :
    ∀ l₂ : List NodeId, (∀ a ∈ l₁, a ∈ l₂) → l₁.length ≤ l₂.length := by
  induction l₁ with
  | nil => simp
  | cons x xs ih =>
    intro l₂ hs
    have ⟨hx, hxs⟩ := List.nodup_cons.mp hn
    have hmem : x ∈ l₂ := hs x List.mem_cons_self
    have hsub : ∀ a ∈ xs, a ∈ l₂.erase x := by
      intro a ha
      have hne : a ≠ x := fun h => hx (h ▸ ha)
      exact (List.mem_erase_of_ne hne).mpr (hs a (List.mem_cons_of_mem _ ha))
    have hlen := ih hxs (l₂.erase x) hsub
    have hpos := List.length_pos_of_mem hmem
    rw [List.length_erase_of_mem hmem] at hlen
    simp only [List.length_cons]
    omega

private theorem mem_take_of_le {m n : Nat} (h : m ≤ n) (l : List NodeId) (a : NodeId)
    (ha : a ∈ l.take m) : a ∈ l.take n := by
  have hp : l.take m <+: l.take n := List.take_prefix_take_left h
  exact hp.subset ha

private theorem exists_mem_take {limit : Nat} (hpos : 0 < limit) {l : List NodeId} {a : NodeId}
    (ha : a ∈ l) : ∃ b, b ∈ l.take limit := by
  cases l with
  | nil => simp at ha
  | cons x xs =>
    cases limit with
    | zero => omega
    | succ k => exact ⟨x, by simp⟩

private theorem activeNodes_go_sub (s : GraphState) (seen : List (NodeId × Kind))
    (l : List NodeRow) :
    ∀ r ∈ GraphState.activeNodes.go s seen l, r ∈ l ∧ s.nodeRetired r.nodeId = false := by
  induction l generalizing seen with
  | nil =>
    intro r hr
    simp [GraphState.activeNodes.go] at hr
  | cons x xs ih =>
    intro r hr
    unfold GraphState.activeNodes.go at hr
    split at hr
    · have ⟨hm, hn⟩ := ih seen r hr
      exact ⟨List.mem_cons_of_mem _ hm, hn⟩
    · next hcond =>
      simp only [List.mem_cons] at hr
      rcases hr with rfl | hr'
      · refine ⟨List.mem_cons_self, ?_⟩
        simp only [Bool.or_eq_true, not_or, Bool.not_eq_true] at hcond
        exact hcond.1
      · have ⟨hm, hn⟩ := ih _ r hr'
        exact ⟨List.mem_cons_of_mem _ hm, hn⟩

theorem activeNodes_sub (s : GraphState) (r : NodeRow) (h : r ∈ s.activeNodes) :
    r ∈ s.nodes ∧ s.nodeRetired r.nodeId = false :=
  activeNodes_go_sub s [] s.nodes r h

theorem activeNodes_nodeActive (s : GraphState) (r : NodeRow) (h : r ∈ s.activeNodes) :
    s.nodeActive r.nodeId = true := by
  have ⟨hm, hret⟩ := activeNodes_sub s r h
  have hex : s.nodeExists r.nodeId = true := by
    simp only [GraphState.nodeExists, List.any_eq_true, beq_iff_eq]
    exact ⟨r, hm, rfl⟩
  simp [GraphState.nodeActive, hex, hret]

private theorem activeNodes_go_length (s : GraphState) (seen : List (NodeId × Kind))
    (l : List NodeRow) : (GraphState.activeNodes.go s seen l).length ≤ l.length := by
  induction l generalizing seen with
  | nil => simp [GraphState.activeNodes.go]
  | cons x xs ih =>
    unfold GraphState.activeNodes.go
    split
    · exact Nat.le_trans (ih seen) (Nat.le_succ _)
    · exact Nat.succ_le_succ (ih _)

private theorem activeNodes_go_complete (s : GraphState) (seen : List (NodeId × Kind))
    (l : List NodeRow) (r : NodeRow) (hr : r ∈ l) (hnr : s.nodeRetired r.nodeId = false) :
    seen.contains (r.nodeId, r.kind) = true ∨
      ∃ a ∈ GraphState.activeNodes.go s seen l, a.nodeId = r.nodeId ∧ a.kind = r.kind := by
  induction l generalizing seen with
  | nil => simp at hr
  | cons x xs ih =>
    unfold GraphState.activeNodes.go
    simp only [List.mem_cons] at hr
    split
    · next hcond =>
      rcases hr with rfl | hr'
      · simp only [hnr, Bool.false_or] at hcond
        exact Or.inl hcond
      · exact ih seen hr'
    · next hcond =>
      rcases hr with rfl | hr'
      · exact Or.inr ⟨r, List.mem_cons_self, rfl, rfl⟩
      · rcases ih ((x.nodeId, x.kind) :: seen) hr' with hs | ⟨a, ha, hid, hk⟩
        · simp only [List.contains_cons, Bool.or_eq_true, beq_iff_eq, Prod.mk.injEq] at hs
          rcases hs with ⟨hid, hk⟩ | hs
          · exact Or.inr ⟨x, List.mem_cons_self, hid.symm, hk.symm⟩
          · exact Or.inl hs
        · exact Or.inr ⟨a, List.mem_cons_of_mem _ ha, hid, hk⟩

theorem carries_iff_unretired_row (s : GraphState) (nid : NodeId) (k : Kind) :
    s.carries nid k = true ↔
      s.nodeRetired nid = false ∧ ∃ r ∈ s.nodes, r.nodeId = nid ∧ r.kind = k := by
  simp only [GraphState.carries, List.any_eq_true, Bool.and_eq_true, beq_iff_eq]
  constructor
  · intro ⟨a, ha, hid, hk⟩
    have ⟨hm, hn⟩ := activeNodes_sub s a ha
    exact ⟨hid ▸ hn, a, hm, hid, hk⟩
  · intro ⟨hn, r, hm, hid, hk⟩
    rcases activeNodes_go_complete s [] s.nodes r hm (hid ▸ hn) with hs | ⟨a, ha, haid, hak⟩
    · simp at hs
    · exact ⟨a, ha, haid.trans hid, hak.trans hk⟩

theorem matchesKinds_iff (s : GraphState) (allOf noneOf : List Kind) (nid : NodeId) :
    s.matchesKinds allOf noneOf nid = true ↔
      (∀ k ∈ allOf, s.carries nid k = true) ∧ (∀ k ∈ noneOf, s.carries nid k = false) := by
  simp [GraphState.matchesKinds]

theorem nodeById_exact (s : GraphState) (nid : NodeId) (r : NodeRow) :
    r ∈ s.nodeById nid ↔ r ∈ s.activeNodes ∧ r.nodeId = nid := by
  simp [GraphState.nodeById]

theorem nodeById_ne_nil (s : GraphState) (nid : NodeId) (h : s.nodeActive nid = true) :
    s.nodeById nid ≠ [] := by
  simp only [GraphState.nodeActive, Bool.and_eq_true, Bool.not_eq_true',
             GraphState.nodeExists, List.any_eq_true, beq_iff_eq] at h
  have ⟨⟨r, hm, hid⟩, hret⟩ := h
  rcases activeNodes_go_complete s [] s.nodes r hm (hid ▸ hret) with hs | ⟨a, ha, haid, _⟩
  · simp at hs
  · exact List.ne_nil_of_mem ((nodeById_exact s nid a).mpr ⟨ha, haid.trans hid⟩)

theorem carries_iff_nodeById (s : GraphState) (nid : NodeId) (k : Kind) :
    s.carries nid k = true ↔ ∃ r ∈ s.nodeById nid, r.kind = k := by
  simp [GraphState.carries, GraphState.nodeById, and_assoc]

private theorem mem_nodesByKinds (s : GraphState) (allOf noneOf : List Kind) (limit : Nat)
    (r : NodeRow) :
    r ∈ s.nodesByKinds allOf noneOf limit ↔
      r ∈ s.activeNodes ∧
        r.nodeId ∈ (distinctIds ((s.activeNodes.filter fun a =>
          s.matchesKinds allOf noneOf a.nodeId).map (·.nodeId))).take limit := by
  simp [GraphState.nodesByKinds]

private theorem nodesByKinds_ids_length (s : GraphState) (allOf noneOf : List Kind) :
    (distinctIds ((s.activeNodes.filter fun a =>
      s.matchesKinds allOf noneOf a.nodeId).map (·.nodeId))).length ≤ s.nodes.length := by
  refine Nat.le_trans (distinctIds_length_le _) ?_
  rw [List.length_map]
  exact Nat.le_trans (List.length_filter_le _ _) (activeNodes_go_length s [] s.nodes)

theorem nodesByKinds_sound (s : GraphState) (allOf noneOf : List Kind) (limit : Nat)
    (r : NodeRow) (h : r ∈ s.nodesByKinds allOf noneOf limit) :
    r ∈ s.activeNodes ∧ s.matchesKinds allOf noneOf r.nodeId = true := by
  have ⟨ha, hid⟩ := (mem_nodesByKinds s allOf noneOf limit r).mp h
  have hid' := (mem_distinctIds _ _).mp (List.mem_of_mem_take hid)
  simp only [List.mem_map, List.mem_filter] at hid'
  have ⟨a, ⟨_, hm⟩, haid⟩ := hid'
  exact ⟨ha, haid ▸ hm⟩

theorem nodesByKinds_exact (s : GraphState) (allOf noneOf : List Kind) (limit : Nat)
    (hl : s.nodes.length ≤ limit) (r : NodeRow) :
    r ∈ s.nodesByKinds allOf noneOf limit ↔
      r ∈ s.activeNodes ∧ (∀ k ∈ allOf, s.carries r.nodeId k = true) ∧
        (∀ k ∈ noneOf, s.carries r.nodeId k = false) := by
  rw [← matchesKinds_iff]
  constructor
  · exact nodesByKinds_sound s allOf noneOf limit r
  · intro ⟨ha, hm⟩
    rw [mem_nodesByKinds,
        List.take_of_length_le (Nat.le_trans (nodesByKinds_ids_length s allOf noneOf) hl),
        mem_distinctIds]
    simp only [List.mem_map, List.mem_filter]
    exact ⟨ha, r, ⟨ha, hm⟩, rfl⟩

theorem nodesByKinds_whole_nodes (s : GraphState) (allOf noneOf : List Kind) (limit : Nat)
    (r a : NodeRow) (hr : r ∈ s.nodesByKinds allOf noneOf limit) (ha : a ∈ s.activeNodes)
    (hid : a.nodeId = r.nodeId) : a ∈ s.nodesByKinds allOf noneOf limit := by
  rw [mem_nodesByKinds] at hr ⊢
  rw [hid]
  exact ⟨ha, hr.2⟩

theorem nodesByKinds_nil (s : GraphState) (limit : Nat) (hl : s.nodes.length ≤ limit) :
    s.nodesByKinds [] [] limit = s.activeNodes := by
  have hall : ∀ r ∈ s.activeNodes, r ∈ s.nodesByKinds [] [] limit := by
    intro r hr
    rw [nodesByKinds_exact s [] [] limit hl]
    simp [hr]
  unfold GraphState.nodesByKinds at hall ⊢
  exact List.filter_eq_self.mpr fun r hr => (List.mem_filter.mp (hall r hr)).2

theorem nodesByKinds_ne_nil (s : GraphState) (allOf noneOf : List Kind) (limit : Nat)
    (hpos : 0 < limit) (r : NodeRow) (ha : r ∈ s.activeNodes)
    (hm : s.matchesKinds allOf noneOf r.nodeId = true) :
    s.nodesByKinds allOf noneOf limit ≠ [] := by
  have hbig := (mem_nodesByKinds s allOf noneOf s.nodes.length r).mp
    ((nodesByKinds_exact s allOf noneOf s.nodes.length (Nat.le_refl _) r).mpr
      ⟨ha, (matchesKinds_iff s allOf noneOf r.nodeId).mp hm⟩)
  have ⟨b, hb⟩ := exists_mem_take hpos (List.mem_of_mem_take hbig.2)
  have hb' := (mem_distinctIds _ _).mp (List.mem_of_mem_take hb)
  simp only [List.mem_map, List.mem_filter] at hb'
  have ⟨a, ⟨haa, _⟩, hab⟩ := hb'
  exact List.ne_nil_of_mem ((mem_nodesByKinds s allOf noneOf limit a).mpr ⟨haa, hab ▸ hb⟩)

theorem nodesByKinds_limit_mono (s : GraphState) (allOf noneOf : List Kind) (m n : Nat)
    (hmn : m ≤ n) (r : NodeRow) (h : r ∈ s.nodesByKinds allOf noneOf m) :
    r ∈ s.nodesByKinds allOf noneOf n := by
  rw [mem_nodesByKinds] at h ⊢
  exact ⟨h.1, mem_take_of_le hmn _ _ h.2⟩

theorem nodesByKinds_limit_count (s : GraphState) (allOf noneOf : List Kind) (limit : Nat) :
    (distinctIds ((s.nodesByKinds allOf noneOf limit).map (·.nodeId))).length ≤ limit := by
  have hsub : ∀ a ∈ distinctIds ((s.nodesByKinds allOf noneOf limit).map (·.nodeId)),
      a ∈ (distinctIds ((s.activeNodes.filter fun a =>
        s.matchesKinds allOf noneOf a.nodeId).map (·.nodeId))).take limit := by
    intro a ha
    rw [mem_distinctIds] at ha
    simp only [List.mem_map] at ha
    have ⟨r, hr, hra⟩ := ha
    exact hra ▸ ((mem_nodesByKinds s allOf noneOf limit r).mp hr).2
  exact Nat.le_trans (nodup_length_le_of_subset (distinctIds_nodup _) _ hsub)
    (List.length_take_le limit _)

theorem edgeById_some (s : GraphState) (eid : EdgeId) (r : EdgeRow)
    (h : s.edgeById eid = some r) : r ∈ s.activeEdges ∧ r.edgeId = eid := by
  have ⟨hm, hp⟩ := find?_eq_some_mem_and_pred h
  simp only [beq_iff_eq] at hp
  exact ⟨hm, hp⟩

theorem edgesFrom_exact (s : GraphState) (nid : NodeId) (e : EdgeRow) :
    e ∈ s.edgesFrom nid ↔ e ∈ s.activeEdges ∧ e.srcNodeId = nid := by
  simp [GraphState.edgesFrom]

theorem edgesTo_exact (s : GraphState) (nid : NodeId) (e : EdgeRow) :
    e ∈ s.edgesTo nid ↔ e ∈ s.activeEdges ∧ e.dstNodeId = nid := by
  simp [GraphState.edgesTo]

theorem neighbours_are_active (s : GraphState) (nid : NodeId) (e : EdgeRow)
    (h : e ∈ s.edgesFrom nid ∨ e ∈ s.edgesTo nid) :
    s.nodeActive nid = true ∧ s.nodeActive e.srcNodeId = true ∧
      s.nodeActive e.dstNodeId = true := by
  rcases h with h | h
  · have ⟨hm, hs⟩ := (edgesFrom_exact s nid e).mp h
    have ⟨h1, h2⟩ := noDangling_always s e hm
    exact ⟨hs ▸ h1, h1, h2⟩
  · have ⟨hm, hd⟩ := (edgesTo_exact s nid e).mp h
    have ⟨h1, h2⟩ := noDangling_always s e hm
    exact ⟨hd ▸ h2, h1, h2⟩

theorem leaseOn_some (s : GraphState) (nid : NodeId) (t : Timestamp) (c : ClaimRow)
    (h : s.leaseOn nid t = some c) : c ∈ s.activeClaims t ∧ c.nodeId = nid := by
  have ⟨hm, hp⟩ := find?_eq_some_mem_and_pred h
  simp only [beq_iff_eq] at hp
  exact ⟨hm, hp⟩

theorem leaseOn_none_iff (s : GraphState) (nid : NodeId) (t : Timestamp) :
    s.leaseOn nid t = none ↔ s.nodeHasActiveClaim nid t = false := by
  simp [GraphState.leaseOn, GraphState.nodeHasActiveClaim]

theorem leaseOn_is_the_active_lease (s : GraphState) (h : ActiveLeaseIsLatest s)
    (t : Timestamp) (ht : s.lastRecordedAt ≤ t) (c : ClaimRow) (hc : c ∈ s.activeClaims t) :
    s.leaseOn c.nodeId t = some c := by
  cases hl : s.leaseOn c.nodeId t with
  | none =>
    have hno := (leaseOn_none_iff s c.nodeId t).mp hl
    simp only [GraphState.nodeHasActiveClaim, List.any_eq_false, beq_iff_eq] at hno
    exact absurd rfl (hno c hc)
  | some c' =>
    have ⟨hm, hn⟩ := leaseOn_some s c.nodeId t c' hl
    rw [active_lease_unique_per_node s h t ht c' c hm hc hn]

theorem acquireClaim_ok_of_unclaimed (s : GraphState) (now : Timestamp) (nid : NodeId)
    (holder : String) (exp : Timestamp) (cid : ClaimId)
    (hactive : s.nodeActive nid = true)
    (hfree : s.nodeHasActiveClaim nid (maxTs s.lastRecordedAt now) = false)
    (hfresh : s.claimExists cid = false) (hexp : maxTs s.lastRecordedAt now < exp) :
    ∃ s', step s now (.acquireClaim nid holder exp cid) = .ok (s.lastEventId + 1, s') := by
  simp only [GraphState.nodeActive, Bool.and_eq_true, Bool.not_eq_true'] at hactive
  have hnle : ¬ exp ≤ maxTs s.lastRecordedAt now := Int.not_le.mpr hexp
  simp [step, nextEvent, hactive.1, hactive.2, hfresh, hnle, hfree]

private theorem mem_unclaimedNodes (s : GraphState) (allOf noneOf : List Kind) (t : Timestamp)
    (limit : Nat) (r : NodeRow) :
    r ∈ s.unclaimedNodes allOf noneOf t limit ↔
      r ∈ s.activeNodes ∧
        r.nodeId ∈ ((distinctIds (s.nodes.reverse.map (·.nodeId))).filter fun nid =>
          s.nodeActive nid && s.matchesKinds allOf noneOf nid &&
            !s.nodeHasActiveClaim nid t).take limit := by
  simp only [GraphState.unclaimedNodes, List.mem_flatMap, nodeById_exact]
  constructor
  · intro ⟨nid, hn, ha, hid⟩
    exact ⟨ha, hid ▸ hn⟩
  · intro ⟨ha, hn⟩
    exact ⟨r.nodeId, hn, ha, rfl⟩

theorem unclaimedNodes_sound (s : GraphState) (allOf noneOf : List Kind) (t : Timestamp)
    (limit : Nat) (r : NodeRow) (h : r ∈ s.unclaimedNodes allOf noneOf t limit) :
    r ∈ s.activeNodes ∧ s.matchesKinds allOf noneOf r.nodeId = true ∧
      s.leaseOn r.nodeId t = none := by
  have ⟨ha, hid⟩ := (mem_unclaimedNodes s allOf noneOf t limit r).mp h
  have hf := List.mem_of_mem_take hid
  simp only [List.mem_filter, Bool.and_eq_true, Bool.not_eq_true'] at hf
  exact ⟨ha, hf.2.1.2, (leaseOn_none_iff s r.nodeId t).mpr hf.2.2⟩

theorem unclaimedNodes_complete (s : GraphState) (allOf noneOf : List Kind) (t : Timestamp)
    (limit : Nat) (hl : s.nodes.length ≤ limit) (r : NodeRow) (ha : r ∈ s.activeNodes)
    (hm : s.matchesKinds allOf noneOf r.nodeId = true) (hn : s.leaseOn r.nodeId t = none) :
    r ∈ s.unclaimedNodes allOf noneOf t limit := by
  have hlen : ((distinctIds (s.nodes.reverse.map (·.nodeId))).filter fun nid =>
      s.nodeActive nid && s.matchesKinds allOf noneOf nid &&
        !s.nodeHasActiveClaim nid t).length ≤ limit := by
    refine Nat.le_trans (List.length_filter_le _ _) (Nat.le_trans (distinctIds_length_le _) ?_)
    simpa using hl
  rw [mem_unclaimedNodes, List.take_of_length_le hlen]
  refine ⟨ha, ?_⟩
  simp only [List.mem_filter, Bool.and_eq_true, Bool.not_eq_true', mem_distinctIds,
             List.mem_map, List.mem_reverse]
  exact ⟨⟨r, (activeNodes_sub s r ha).1, rfl⟩,
         ⟨activeNodes_nodeActive s r ha, hm⟩, (leaseOn_none_iff s r.nodeId t).mp hn⟩

theorem unclaimedNodes_exact (s : GraphState) (allOf noneOf : List Kind) (t : Timestamp)
    (limit : Nat) (hl : s.nodes.length ≤ limit) (r : NodeRow) :
    r ∈ s.unclaimedNodes allOf noneOf t limit ↔
      r ∈ s.nodesByKinds allOf noneOf limit ∧ s.leaseOn r.nodeId t = none := by
  rw [nodesByKinds_exact s allOf noneOf limit hl, ← matchesKinds_iff]
  constructor
  · intro h
    have ⟨ha, hm, hn⟩ := unclaimedNodes_sound s allOf noneOf t limit r h
    exact ⟨⟨ha, hm⟩, hn⟩
  · intro ⟨⟨ha, hm⟩, hn⟩
    exact unclaimedNodes_complete s allOf noneOf t limit hl r ha hm hn

theorem unclaimedNodes_whole_nodes (s : GraphState) (allOf noneOf : List Kind) (t : Timestamp)
    (limit : Nat) (r a : NodeRow) (hr : r ∈ s.unclaimedNodes allOf noneOf t limit)
    (ha : a ∈ s.activeNodes) (hid : a.nodeId = r.nodeId) :
    a ∈ s.unclaimedNodes allOf noneOf t limit := by
  rw [mem_unclaimedNodes] at hr ⊢
  rw [hid]
  exact ⟨ha, hr.2⟩

theorem unclaimedNodes_claimable (s : GraphState) (allOf noneOf : List Kind) (now : Timestamp)
    (limit : Nat) (r : NodeRow) (holder : String) (exp : Timestamp) (cid : ClaimId)
    (hr : r ∈ s.unclaimedNodes allOf noneOf (maxTs s.lastRecordedAt now) limit)
    (hfresh : s.claimExists cid = false) (hexp : maxTs s.lastRecordedAt now < exp) :
    ∃ s', step s now (.acquireClaim r.nodeId holder exp cid) = .ok (s.lastEventId + 1, s') := by
  have ⟨ha, _, hn⟩ := unclaimedNodes_sound s allOf noneOf _ limit r hr
  exact acquireClaim_ok_of_unclaimed s now r.nodeId holder exp cid
    (activeNodes_nodeActive s r ha) ((leaseOn_none_iff s r.nodeId _).mp hn) hfresh hexp

theorem unclaimedNodes_ne_nil (s : GraphState) (allOf noneOf : List Kind) (t : Timestamp)
    (limit : Nat) (hpos : 0 < limit) (r : NodeRow) (ha : r ∈ s.activeNodes)
    (hm : s.matchesKinds allOf noneOf r.nodeId = true) (hn : s.leaseOn r.nodeId t = none) :
    s.unclaimedNodes allOf noneOf t limit ≠ [] := by
  have hbig := (mem_unclaimedNodes s allOf noneOf t s.nodes.length r).mp
    (unclaimedNodes_complete s allOf noneOf t s.nodes.length (Nat.le_refl _) r ha hm hn)
  have ⟨b, hb⟩ := exists_mem_take hpos (List.mem_of_mem_take hbig.2)
  have hf := List.mem_of_mem_take hb
  simp only [List.mem_filter, Bool.and_eq_true] at hf
  have ⟨a, haa⟩ := List.exists_mem_of_ne_nil _ (nodeById_ne_nil s b hf.2.1.1)
  have ⟨hact, hab⟩ := (nodeById_exact s b a).mp haa
  exact List.ne_nil_of_mem ((mem_unclaimedNodes s allOf noneOf t limit a).mpr ⟨hact, hab ▸ hb⟩)

theorem unclaimedNodes_limit_prefix (s : GraphState) (allOf noneOf : List Kind) (t : Timestamp)
    (m n : Nat) (hmn : m ≤ n) :
    s.unclaimedNodes allOf noneOf t m <+: s.unclaimedNodes allOf noneOf t n := by
  simp only [GraphState.unclaimedNodes]
  have ⟨rest, hrest⟩ := List.take_prefix_take_left
    (l := (distinctIds (s.nodes.reverse.map (·.nodeId))).filter fun nid =>
      s.nodeActive nid && s.matchesKinds allOf noneOf nid && !s.nodeHasActiveClaim nid t) hmn
  exact ⟨rest.flatMap s.nodeById, by rw [← hrest, List.flatMap_append]⟩

theorem unclaimedNodes_limit_mono (s : GraphState) (allOf noneOf : List Kind) (t : Timestamp)
    (m n : Nat) (hmn : m ≤ n) (r : NodeRow) (h : r ∈ s.unclaimedNodes allOf noneOf t m) :
    r ∈ s.unclaimedNodes allOf noneOf t n :=
  (unclaimedNodes_limit_prefix s allOf noneOf t m n hmn).subset h

theorem unclaimedNodes_limit_count (s : GraphState) (allOf noneOf : List Kind) (t : Timestamp)
    (limit : Nat) :
    (distinctIds ((s.unclaimedNodes allOf noneOf t limit).map (·.nodeId))).length ≤ limit := by
  have hsub : ∀ a ∈ distinctIds ((s.unclaimedNodes allOf noneOf t limit).map (·.nodeId)),
      a ∈ ((distinctIds (s.nodes.reverse.map (·.nodeId))).filter fun nid =>
        s.nodeActive nid && s.matchesKinds allOf noneOf nid &&
          !s.nodeHasActiveClaim nid t).take limit := by
    intro a ha
    rw [mem_distinctIds] at ha
    simp only [List.mem_map] at ha
    have ⟨r, hr, hra⟩ := ha
    exact hra ▸ ((mem_unclaimedNodes s allOf noneOf t limit r).mp hr).2
  exact Nat.le_trans (nodup_length_le_of_subset (distinctIds_nodup _) _ hsub)
    (List.length_take_le limit _)

theorem nodeHistory_rows (s : GraphState) (nid : NodeId) :
    (s.nodeHistory nid).map (·.2) = s.nodes.filter fun r => r.nodeId == nid := by
  simp [GraphState.nodeHistory, Function.comp_def]

theorem nodeHistory_contains_active (s : GraphState) (nid : NodeId) (r : NodeRow)
    (h : r ∈ s.nodeById nid) : (s.recordedAt r.eventId, r) ∈ s.nodeHistory nid := by
  have ⟨ha, hn⟩ := (nodeById_exact s nid r).mp h
  have ⟨hm, _⟩ := activeNodes_sub s r ha
  simp only [GraphState.nodeHistory, List.mem_map, List.mem_filter, beq_iff_eq]
  exact ⟨r, ⟨hm, hn⟩, rfl⟩

theorem claimHistory_rows (s : GraphState) (nid : NodeId) :
    (s.claimHistory nid).map (·.2) = s.claims.filter fun c => c.nodeId == nid := by
  simp [GraphState.claimHistory, Function.comp_def]

theorem claimHistory_contains_lease (s : GraphState) (nid : NodeId) (t : Timestamp)
    (c : ClaimRow) (h : s.leaseOn nid t = some c) :
    (s.recordedAt c.eventId, c) ∈ s.claimHistory nid := by
  have ⟨ha, hn⟩ := leaseOn_some s nid t c h
  have hm : c ∈ s.claims := (List.mem_filter.mp ha).1
  simp only [GraphState.claimHistory, List.mem_map, List.mem_filter, beq_iff_eq]
  exact ⟨c, ⟨hm, hn⟩, rfl⟩

theorem changesAt_eventId (s : GraphState) (eid : EventId) (c : Change)
    (h : c ∈ s.changesAt eid) : c.eventId = eid := by
  simp only [GraphState.changesAt, List.mem_reverse, List.mem_append, List.mem_map,
             List.mem_filter, beq_iff_eq] at h
  rcases h with ((⟨r, ⟨_, he⟩, rfl⟩ | ⟨r, ⟨_, he⟩, rfl⟩) | ⟨r, ⟨_, he⟩, rfl⟩) | ⟨r, ⟨_, he⟩, rfl⟩ <;>
    exact he

theorem eventsAfter_is_after (s : GraphState) (after : EventId) (limit : Nat)
    (p : Timestamp × Change) (h : p ∈ s.eventsAfter after limit) : after < p.2.eventId := by
  simp only [GraphState.eventsAfter, List.mem_flatMap, List.mem_map] at h
  have ⟨e, he, c, hc, hp⟩ := h
  have hf := List.mem_of_mem_take he
  simp only [List.mem_filter, List.mem_reverse, decide_eq_true_eq] at hf
  rw [← hp]
  simp only [changesAt_eventId s e.eventId c hc]
  exact hf.2

end GraphStoreSpec
