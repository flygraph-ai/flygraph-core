namespace GraphStoreSpec

abbrev EventId   := Nat
abbrev Timestamp := Int
abbrev NodeId    := String
abbrev EdgeId    := String
abbrev ClaimId   := String
abbrev Kind      := String

def maxTs (a b : Timestamp) : Timestamp :=
  if a ≤ b then b else a

def kRetired : Kind := "flygraph:retired"
def kLease   : Kind := "flygraph:lease"

def seedKinds : List Kind := [kRetired, kLease]

def isSeedKind (k : Kind) : Bool :=
  seedKinds.contains k

def reservedPrefix : String := "flygraph:"

def isReserved (k : Kind) : Bool :=
  reservedPrefix.toList.isPrefixOf k.toList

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

def GraphState.edgeEndpointsMismatch (s : GraphState) (eid : EdgeId) (src dst : NodeId) : Bool :=
  match s.edgeEndpoints eid with
  | some (esrc, edst) => esrc != src || edst != dst
  | none => false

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

def GraphState.activeClaims (s : GraphState) (now : Timestamp) : List ClaimRow :=
  s.claims.filter fun c =>
    c.kind == kLease && !s.claimRetired c.claimId && !s.nodeRetired c.nodeId &&
      maxTs s.lastRecordedAt now < c.expiresAt

def GraphState.nodeHasActiveClaim (s : GraphState) (nid : NodeId) (now : Timestamp) : Bool :=
  (s.activeClaims now).any fun c => c.nodeId == nid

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

def GraphState.leaseOn (s : GraphState) (nid : NodeId) (now : Timestamp) : Option ClaimRow :=
  (s.activeClaims now).find? fun c => c.nodeId == nid

def GraphState.nodesByKinds (s : GraphState) (allOf noneOf : List Kind) (limit : Nat) :
    List NodeRow :=
  let matching := s.activeNodes.filter fun r => s.matchesKinds allOf noneOf r.nodeId
  let ids := (distinctIds (matching.map (·.nodeId))).take limit
  s.activeNodes.filter fun r => ids.contains r.nodeId

def GraphState.unclaimedNodes (s : GraphState) (allOf noneOf : List Kind) (now : Timestamp)
    (limit : Nat) : List NodeRow :=
  let unclaimed := (distinctIds (s.nodes.reverse.map (·.nodeId))).filter fun nid =>
    s.nodeActive nid && s.matchesKinds allOf noneOf nid && !s.nodeHasActiveClaim nid now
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
    if isReserved k then
      .error (.invariantViolation "INVARIANT: kind name is reserved")
    else if s.kindRetired k then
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
    else if k == kLease then
      .error (.invariantViolation "INVARIANT: flygraph:lease cannot label a node or an edge")
    else if s.nodeRetired nid then
      .error (.invariantViolation "INVARIANT: node is permanently retired")
    else if k == kRetired && !s.nodeExists nid then
      .error (.notFound "NOT_FOUND: cannot retire unknown node")
    else if k == kRetired && val.isSome then
      .error (.invariantViolation "INVARIANT: node retirement value must be None")
    else
      let row : NodeRow := { eventId := ev.eventId, nodeId := nid, kind := k, value := val }
      .ok (ev.eventId, { s with events := ev :: s.events, nodes := row :: s.nodes })

  | .recordEdge eid src dst k =>
    if !s.kindActive k then
      .error (.invariantViolation "INVARIANT: kind unknown or retired")
    else if k == kLease then
      .error (.invariantViolation "INVARIANT: flygraph:lease cannot label a node or an edge")
    else if s.edgeRetired eid then
      .error (.invariantViolation "INVARIANT: edge is permanently retired")
    else if !s.nodeExists src || !s.nodeExists dst then
      .error (.notFound "NOT_FOUND: edge endpoint node does not exist")
    else if s.nodeRetired src || s.nodeRetired dst then
      .error (.invariantViolation "INVARIANT: edge endpoint node is retired")
    else if s.edgeEndpointsMismatch eid src dst then
      .error (.invariantViolation "INVARIANT: edge endpoints are immutable")
    else if k == kRetired && !s.edgeExists eid then
      .error (.notFound "NOT_FOUND: cannot retire unknown edge")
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
  ∀ (t : Timestamp) (c1 c2 : ClaimRow),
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

private theorem le_maxTs_right (a b : Timestamp) : b ≤ maxTs a b := by
  unfold maxTs
  split
  · exact Int.le_refl b
  · next h => exact Int.le_of_lt (Int.not_le.mp h)

private theorem maxTs_eq_right {a b : Timestamp} (h : a ≤ b) : maxTs a b = b := by
  unfold maxTs
  split
  · rfl
  · contradiction

private theorem maxTs_eq_left {a b : Timestamp} (h : b ≤ a) : maxTs a b = a := by
  unfold maxTs
  split
  · next h' => exact Int.le_antisymm h h'
  · rfl

private theorem maxTs_lt_iff (a b c : Timestamp) : maxTs a b < c ↔ a < c ∧ b < c := by
  constructor
  · intro h
    exact ⟨Int.lt_of_le_of_lt (le_maxTs_left a b) h, Int.lt_of_le_of_lt (le_maxTs_right a b) h⟩
  · intro ⟨ha, hb⟩
    unfold maxTs
    split
    · exact hb
    · exact ha

private theorem maxTs_assoc (a b c : Timestamp) :
    maxTs (maxTs a b) c = maxTs a (maxTs b c) := by
  by_cases h1 : a ≤ b <;> by_cases h2 : b ≤ c
  · rw [maxTs_eq_right h1, maxTs_eq_right h2, maxTs_eq_right (Int.le_trans h1 h2)]
  · rw [maxTs_eq_right h1, maxTs_eq_left (Int.le_of_lt (Int.not_le.mp h2)), maxTs_eq_right h1]
  · rw [maxTs_eq_left (Int.le_of_lt (Int.not_le.mp h1)), maxTs_eq_right h2]
  · rw [maxTs_eq_left (Int.le_of_lt (Int.not_le.mp h1)),
        maxTs_eq_left (Int.le_of_lt (Int.not_le.mp h2)),
        maxTs_eq_left (Int.le_of_lt (Int.not_le.mp h1)),
        maxTs_eq_left (Int.le_of_lt (Int.lt_trans (Int.not_le.mp h2) (Int.not_le.mp h1)))]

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

private theorem edgeEndpoints_eq_some (s : GraphState) (x : EdgeId) (p : NodeId × NodeId)
    (h : s.edgeEndpoints x = some p) :
    ∃ r, r ∈ s.edges ∧ r.edgeId = x ∧ (r.srcNodeId, r.dstNodeId) = p := by
  unfold GraphState.edgeEndpoints at h
  cases hf : s.edges.find? (fun e => e.edgeId == x) with
  | none => simp [hf] at h
  | some r =>
    simp [hf] at h
    have ⟨hm, hid⟩ := find?_eq_some_mem_and_pred hf
    exact ⟨r, hm, by simpa using hid, h⟩

private theorem endpointsNone_notExists (s : GraphState) (x : EdgeId)
    (h : s.edgeEndpoints x = none) : s.edgeExists x = false := by
  cases hx : s.edgeExists x with
  | false => rfl
  | true =>
    simp only [GraphState.edgeExists, List.any_eq_true, beq_iff_eq] at hx
    have ⟨e, he, hid⟩ := hx
    simp [GraphState.edgeEndpoints, List.find?_eq_none] at h
    exact absurd hid (h e he)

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

theorem activeClaims_exact (s : GraphState) (now : Timestamp) (c : ClaimRow) :
    c ∈ s.activeClaims now ↔
      c ∈ s.claims ∧ c.kind = kLease ∧ s.claimRetired c.claimId = false ∧
        s.nodeRetired c.nodeId = false ∧
        s.lastRecordedAt < c.expiresAt ∧ now < c.expiresAt := by
  simp only [GraphState.activeClaims, List.mem_filter, Bool.and_eq_true, beq_iff_eq,
    Bool.not_eq_true', decide_eq_true_eq, maxTs_lt_iff]
  exact ⟨fun ⟨h1, ⟨⟨h2, h3⟩, h4⟩, h5⟩ => ⟨h1, h2, h3, h4, h5⟩,
         fun ⟨h1, h2, h3, h4, h5⟩ => ⟨h1, ⟨⟨h2, h3⟩, h4⟩, h5⟩⟩

private theorem nodeRetired_of_nodes (s s' : GraphState) (hn : s'.nodes = s.nodes) (nid : NodeId) :
    s'.nodeRetired nid = s.nodeRetired nid := by
  simp [GraphState.nodeRetired, hn]

private theorem activeClaims_same_claims (s s' : GraphState) (now t : Timestamp)
    (hc : s'.claims = s.claims) (hn : s'.nodes = s.nodes)
    (hl : s'.lastRecordedAt = maxTs s.lastRecordedAt now) :
    s'.activeClaims t = s.activeClaims (maxTs now t) := by
  simp only [GraphState.activeClaims, GraphState.claimRetired, hc, hl, maxTs_assoc,
    nodeRetired_of_nodes s s' hn]

private theorem claimMutex_same_claims (s : GraphState) (now : Timestamp)
    (v : List VocabRow) (n : List NodeRow) (e : List EdgeRow)
    (hnodes : ∀ nid, ({ s with events := nextEvent s now :: s.events, vocab := v, nodes := n, edges := e } : GraphState).nodeRetired nid = s.nodeRetired nid)
    (hm : ClaimMutualExclusion s) :
    ClaimMutualExclusion { s with events := nextEvent s now :: s.events, vocab := v, nodes := n, edges := e } := by
  intro t c1 c2 hc1 hc2 hnode
  have heq : ({ s with events := nextEvent s now :: s.events, vocab := v, nodes := n, edges := e } : GraphState).activeClaims t =
      s.activeClaims (maxTs now t) := by
    have hclock : ({ s with events := nextEvent s now :: s.events, vocab := v, nodes := n, edges := e } : GraphState).lastRecordedAt =
        maxTs s.lastRecordedAt now := rfl
    simp only [GraphState.activeClaims, GraphState.claimRetired, hclock, maxTs_assoc]
    congr 1
    funext c
    rw [hnodes c.nodeId]
  rw [heq] at hc1 hc2
  exact hm (maxTs now t) c1 c2 hc1 hc2 hnode

private theorem nodeRetired_cons (s : GraphState) (row : NodeRow) (nid : NodeId) :
    ({ s with nodes := row :: s.nodes } : GraphState).nodeRetired nid =
      ((row.nodeId == nid && row.kind == kRetired) || s.nodeRetired nid) := by
  simp [GraphState.nodeRetired, List.any_cons]

private theorem nodeRetired_cons_kept (s : GraphState) (row : NodeRow)
    (hkept : row.kind ≠ kRetired ∨ s.nodeRetired row.nodeId = true) (nid : NodeId) :
    ({ s with nodes := row :: s.nodes } : GraphState).nodeRetired nid = s.nodeRetired nid := by
  rw [nodeRetired_cons]
  cases hk : row.kind == kRetired with
  | false => simp
  | true =>
    have hkr : row.kind = kRetired := eq_of_beq hk
    have hret : s.nodeRetired row.nodeId = true := by
      rcases hkept with hne | hret
      · exact absurd hkr hne
      · exact hret
    by_cases heq : row.nodeId = nid
    · subst heq
      simp [hret]
    · simp [heq]

theorem open_idempotent (s : GraphState) (t : Timestamp) :
    GraphState.openOrInit (some s) t = s := rfl

theorem init_wellFormed (t0 : Timestamp) : WellFormed (GraphState.init t0) := by
  refine ⟨trivial, ?_, ?_, ?_, noDangling_always _⟩
  · constructor
    · intro k hk
      simp [GraphState.init, GraphState.kindExists, GraphState.kindRetired, seedKinds] at hk ⊢
      rcases hk with rfl | rfl <;> decide
    · simp [GraphState.init, GraphState.vocabVersion, seedKinds]
  · simp [VocabIntegrity, GraphState.init]
  · intro t c1 c2 hc1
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
    split at hstep; · contradiction
    simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
    rcases hstep with ⟨rfl, rfl⟩
    refine ⟨monotonicClock_cons s now hwf.monotonicClock, ?_, ?_,
            claimMutex_same_claims s now _ _ _ (fun _ => rfl) hwf.claimMutex, noDangling_always _⟩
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
              claimMutex_same_claims s now _ _ _ (fun _ => rfl) hwf.claimMutex, noDangling_always _⟩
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
      refine ⟨monotonicClock_cons s now hwf.monotonicClock, hwf.seedLocked, ?_, ?_, noDangling_always _⟩
      · refine ⟨?_, hwf.vocabIntegrity.2.1, hwf.vocabIntegrity.2.2⟩
        intro n hn
        simp only [List.mem_cons] at hn
        rcases hn with rfl | hn'
        · exact hkex
        · exact hwf.vocabIntegrity.1 n hn'
      · intro t c1 c2 hc1 hc2 hnode
        have toOld : ∀ c,
            c ∈ ({ s with events := nextEvent s now :: s.events,
                          nodes := { eventId := (nextEvent s now).eventId, nodeId := nid,
                                     kind := k, value := val } :: s.nodes }).activeClaims t →
            c ∈ s.activeClaims (maxTs now t) := by
          intro c hc
          have hc' := (activeClaims_exact _ t c).mp hc
          have hnr : s.nodeRetired c.nodeId = false := by
            have hr := hc'.2.2.2.1
            simp only [GraphState.nodeRetired, List.any_cons, Bool.or_eq_false_iff,
              Bool.and_eq_false_iff, beq_eq_false_iff_ne] at hr
            exact hr.2
          have hlast' : ({ s with events := nextEvent s now :: s.events,
                                  nodes := { eventId := (nextEvent s now).eventId, nodeId := nid,
                                             kind := k, value := val } :: s.nodes } : GraphState).lastRecordedAt =
              maxTs s.lastRecordedAt now := rfl
          have hclock : maxTs s.lastRecordedAt now < c.expiresAt := by
            have := hc'.2.2.2.2.1
            simpa [GraphState.lastRecordedAt, nextEvent] using this
          have ht : t < c.expiresAt := hc'.2.2.2.2.2
          have hneed : maxTs now t < c.expiresAt := (maxTs_lt_iff now t c.expiresAt).mpr
            ⟨((maxTs_lt_iff _ _ _).mp hclock).2, ht⟩
          exact (activeClaims_exact s _ c).mpr
            ⟨hc'.1, hc'.2.1, hc'.2.2.1, hnr, ((maxTs_lt_iff _ _ _).mp hclock).1, hneed⟩
        exact hwf.claimMutex (maxTs now t) c1 c2 (toOld c1 hc1) (toOld c2 hc2) hnode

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
                claimMutex_same_claims s now _ _ _ (fun _ => rfl) hwf.claimMutex, noDangling_always _⟩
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
      · intro t c1 c2 hc1 hc2 hnode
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
          have hca' := (activeClaims_exact _ t c).mp hca
          have hret : s.claimRetired c.claimId = false := (hretEq c.claimId).symm.trans hca'.2.2.1
          have hnr : s.nodeRetired c.nodeId = false := hca'.2.2.2.1
          have hlast : maxTs s.lastRecordedAt now < c.expiresAt := hca'.2.2.2.2.1
          have hclock : s.lastRecordedAt < c.expiresAt := ((maxTs_lt_iff _ _ _).mp hlast).1
          exact ⟨(activeClaims_exact s t c).mpr ⟨hcm, hca'.2.1, hret, hnr, hclock, hca'.2.2.2.2.2⟩,
                 (activeClaims_exact s _ c).mpr ⟨hcm, hca'.2.1, hret, hnr, hclock, hlast⟩⟩
        have hc1' := (activeClaims_exact _ t c1).mp hc1
        have hc2' := (activeClaims_exact _ t c2).mp hc2
        rcases List.mem_cons.mp hc1'.1 with rfl | h1m <;>
          rcases List.mem_cons.mp hc2'.1 with rfl | h2m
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
          exact hwf.claimMutex t c1 c2 h1t h2t hnode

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
      · intro t c1 c2 hc1 hc2 hnode
        have toOld : ∀ c,
            c ∈ ({ s with events := nextEvent s now :: s.events,
                          claims := { eventId := (nextEvent s now).eventId, claimId := cid,
                                      nodeId := old.nodeId, holder := old.holder,
                                      kind := kRetired, expiresAt := old.expiresAt } :: s.claims }).activeClaims t →
            c ∈ s.activeClaims t := by
          intro c hc
          have hc' := (activeClaims_exact _ t c).mp hc
          have hlast : maxTs s.lastRecordedAt now < c.expiresAt := hc'.2.2.2.2.1
          rcases List.mem_cons.mp hc'.1 with rfl | hcm
          · simp [kRetired, kLease] at hc'
          · have hr := hc'.2.2.1
            simp only [GraphState.claimRetired, List.any_cons, Bool.or_eq_false_iff] at hr
            exact (activeClaims_exact s t c).mpr
              ⟨hcm, hc'.2.1, hr.2, hc'.2.2.2.1, ((maxTs_lt_iff _ _ _).mp hlast).1, hc'.2.2.2.2.2⟩
        exact hwf.claimMutex t c1 c2 (toOld c1 hc1) (toOld c2 hc2) hnode

  | transferClaim oldCid newHolder newExp newCid =>
    dsimp only at hstep
    split at hstep; · contradiction
    next old hlease =>
      split at hstep; · contradiction
      next hnotret =>
        split at hstep; · contradiction
        next hnotnode =>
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
            have holdExp : maxTs s.lastRecordedAt now < old.expiresAt := Int.not_le.mp hnotexp
            have holdActive : old ∈ s.activeClaims (nextEvent s now).recordedAt := by
              refine (activeClaims_exact s _ old).mpr
                ⟨holdMem, holdKind, ?_, Bool.eq_false_iff.mpr hnotnode,
                  ((maxTs_lt_iff _ _ _).mp holdExp).1, holdExp⟩
              rw [holdCid]
              cases hr : s.claimRetired oldCid with
              | false => rfl
              | true => exact absurd hr hnotret
            refine ⟨monotonicClock_cons s now hwf.monotonicClock, hwf.seedLocked, ?_, ?_,
              noDangling_always _⟩
            · refine ⟨hwf.vocabIntegrity.1, hwf.vocabIntegrity.2.1, ?_⟩
              intro c hc
              simp only [List.mem_cons] at hc
              rcases hc with rfl | rfl | hc'
              · exact hleaseEx
              · exact hretEx
              · exact hwf.vocabIntegrity.2.2 c hc'
            · intro t c1 c2 hc1 hc2 hnode
              let acqRow : ClaimRow :=
                { eventId := (nextEvent s now).eventId, claimId := newCid, nodeId := old.nodeId,
                  holder := newHolder, kind := kLease, expiresAt := newExp }
              let retRow : ClaimRow :=
                { eventId := (nextEvent s now).eventId, claimId := oldCid, nodeId := old.nodeId,
                  holder := old.holder, kind := kRetired, expiresAt := old.expiresAt }
              have unpack : ∀ c,
                  c ∈ ({ s with events := nextEvent s now :: s.events,
                                claims := acqRow :: retRow :: s.claims }).activeClaims t →
                  c = acqRow ∨ (c ∈ s.activeClaims t ∧
                    c ∈ s.activeClaims (nextEvent s now).recordedAt ∧ c.claimId ≠ oldCid) := by
                intro c hc
                have hc' := (activeClaims_exact _ t c).mp hc
                have hlast : maxTs s.lastRecordedAt now < c.expiresAt := hc'.2.2.2.2.1
                have hclock : s.lastRecordedAt < c.expiresAt := ((maxTs_lt_iff _ _ _).mp hlast).1
                rcases List.mem_cons.mp hc'.1 with rfl | hmem
                · exact Or.inl rfl
                · rcases List.mem_cons.mp hmem with rfl | hcm
                  · simp [retRow, kRetired, kLease] at hc'
                  · right
                    have hr := hc'.2.2.1
                    simp only [GraphState.claimRetired, List.any_cons, Bool.or_eq_false_iff,
                               acqRow, retRow, kLease, kRetired, beq_self_eq_true, Bool.and_true,
                               beq_eq_false_iff_ne] at hr
                    have hne : oldCid ≠ c.claimId := hr.2.1
                    have hsret : s.claimRetired c.claimId = false := hr.2.2
                    exact ⟨(activeClaims_exact s t c).mpr
                             ⟨hcm, hc'.2.1, hsret, hc'.2.2.2.1, hclock, hc'.2.2.2.2.2⟩,
                           (activeClaims_exact s _ c).mpr
                             ⟨hcm, hc'.2.1, hsret, hc'.2.2.2.1, hclock, hlast⟩,
                           Ne.symm hne⟩
              rcases unpack c1 hc1 with rfl | ⟨h1t, h1ev, h1ne⟩ <;>
                rcases unpack c2 hc2 with rfl | ⟨h2t, h2ev, h2ne⟩
              · rfl
              · exfalso
                have heq := hwf.claimMutex (nextEvent s now).recordedAt
                  c2 old h2ev holdActive (by simpa [acqRow] using hnode.symm)
                exact h2ne (heq.trans holdCid)
              · exfalso
                have heq := hwf.claimMutex (nextEvent s now).recordedAt
                  c1 old h1ev holdActive (by simpa [acqRow] using hnode)
                exact h1ne (heq.trans holdCid)
              · exact hwf.claimMutex t c1 c2 h1t h2t hnode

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
  ∀ t : Timestamp, ∀ c ∈ s.activeClaims t,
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
    (v : List VocabRow) (n : List NodeRow) (e : List EdgeRow)
    (hnodes : ∀ nid, ({ s with events := nextEvent s now :: s.events, vocab := v, nodes := n, edges := e } : GraphState).nodeRetired nid = s.nodeRetired nid)
    (h : ActiveLeaseIsLatest s) :
    ActiveLeaseIsLatest
      { s with events := nextEvent s now :: s.events, vocab := v, nodes := n, edges := e } := by
  intro t c hc
  have heq : ({ s with events := nextEvent s now :: s.events, vocab := v, nodes := n, edges := e } : GraphState).activeClaims t =
      s.activeClaims (maxTs now t) := by
    have hclock : ({ s with events := nextEvent s now :: s.events, vocab := v, nodes := n, edges := e } : GraphState).lastRecordedAt =
        maxTs s.lastRecordedAt now := rfl
    simp only [GraphState.activeClaims, GraphState.claimRetired, hclock, maxTs_assoc]
    congr 1
    funext x
    rw [hnodes x.nodeId]
  rw [heq] at hc
  exact h (maxTs now t) c hc

theorem init_latestRows (t0 : Timestamp) : LatestRows (GraphState.init t0) := by
  constructor
  · intro eid h
    simp [GraphState.init, GraphState.edgeRetired] at h
  · intro t c hc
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
    split at hstep; · contradiction
    simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
    rcases hstep with ⟨rfl, rfl⟩
    exact ⟨hl.edgeTombstone, activeLease_same_claims s now _ _ _ (fun _ => rfl) hl.activeLease⟩

  | retireKind k =>
    dsimp only at hstep
    split at hstep; · contradiction
    split at hstep; · contradiction
    split at hstep; · contradiction
    simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
    rcases hstep with ⟨rfl, rfl⟩
    exact ⟨hl.edgeTombstone, activeLease_same_claims s now _ _ _ (fun _ => rfl) hl.activeLease⟩

  | recordNode nid k val =>
    dsimp only at hstep
    split at hstep; · contradiction
    split at hstep; · contradiction
    split at hstep; · contradiction
    split at hstep; · contradiction
    split at hstep; · contradiction
    simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
    rcases hstep with ⟨rfl, rfl⟩
    refine ⟨hl.edgeTombstone, ?_⟩
    intro t c hc
    have hc' := (activeClaims_exact _ t c).mp hc
    have hnr : s.nodeRetired c.nodeId = false := by
      have hr := hc'.2.2.2.1
      simp only [GraphState.nodeRetired, List.any_cons, Bool.or_eq_false_iff,
        Bool.and_eq_false_iff, beq_eq_false_iff_ne] at hr
      exact hr.2
    have hclock : maxTs s.lastRecordedAt now < c.expiresAt := by
      have := hc'.2.2.2.2.1
      simpa [GraphState.lastRecordedAt, nextEvent] using this
    have ht : t < c.expiresAt := hc'.2.2.2.2.2
    have hneed : maxTs now t < c.expiresAt := (maxTs_lt_iff now t c.expiresAt).mpr
      ⟨((maxTs_lt_iff _ _ _).mp hclock).2, ht⟩
    have hfind := hl.activeLease (maxTs now t) c
      ((activeClaims_exact s _ c).mpr
        ⟨hc'.1, hc'.2.1, hc'.2.2.1, hnr, ((maxTs_lt_iff _ _ _).mp hclock).1, hneed⟩)
    exact hfind

  | recordEdge edge src dst k =>
    dsimp only at hstep
    split at hstep; · contradiction
    split at hstep; · contradiction
    split at hstep; · contradiction
    next hnotret =>
      repeat (any_goals (first | contradiction | split at hstep))
      all_goals
        simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
        rcases hstep with ⟨rfl, rfl⟩
        exact ⟨edgeTombstone_cons s _ _ hnotret hl.edgeTombstone,
               activeLease_same_claims s now _ _ _ (fun _ => rfl) hl.activeLease⟩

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
      intro t c hc
      have hc' := (activeClaims_exact _ t c).mp hc
      have hlast : maxTs s.lastRecordedAt now < c.expiresAt := hc'.2.2.2.2.1
      have hclock : s.lastRecordedAt < c.expiresAt := ((maxTs_lt_iff _ _ _).mp hlast).1
      rcases List.mem_cons.mp hc'.1 with rfl | hcm
      · exact List.find?_cons_of_pos (by simp)
      · have hret : s.claimRetired c.claimId = false := by
          have hr := hc'.2.2.1
          simp only [GraphState.claimRetired, List.any_cons, Bool.or_eq_false_iff] at hr
          exact hr.2
        have hfind := hl.activeLease t c
          ((activeClaims_exact s t c).mpr ⟨hcm, hc'.2.1, hret, hc'.2.2.2.1, hclock, hc'.2.2.2.2.2⟩)
        by_cases hn : nid = c.nodeId
        · exfalso
          apply hnoact
          simp only [GraphState.nodeHasActiveClaim, List.any_eq_true]
          exact ⟨c, (activeClaims_exact s _ c).mpr ⟨hcm, hc'.2.1, hret, hc'.2.2.2.1, hclock, hlast⟩,
                 by simp [hn]⟩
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
      intro t c hc
      have hc' := (activeClaims_exact _ t c).mp hc
      have hlast : maxTs s.lastRecordedAt now < c.expiresAt := hc'.2.2.2.2.1
      rcases List.mem_cons.mp hc'.1 with rfl | hcm
      · simp [kRetired, kLease] at hc'
      · have hret : s.claimRetired c.claimId = false := by
          have hr := hc'.2.2.1
          simp only [GraphState.claimRetired, List.any_cons, Bool.or_eq_false_iff] at hr
          exact hr.2
        have hfind := hl.activeLease t c
          ((activeClaims_exact s t c).mpr
            ⟨hcm, hc'.2.1, hret, hc'.2.2.2.1, ((maxTs_lt_iff _ _ _).mp hlast).1, hc'.2.2.2.2.2⟩)
        rw [List.find?_cons_of_neg (by simp [kRetired, kLease])]
        exact hfind

  | transferClaim oldCid newHolder newExp newCid =>
    dsimp only at hstep
    split at hstep; · contradiction
    next old hlease =>
      split at hstep; · contradiction
      next hnotret =>
        split at hstep; · contradiction
        next hnotnode =>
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
            have holdExp : maxTs s.lastRecordedAt now < old.expiresAt := Int.not_le.mp hnotexp
            have holdActive : old ∈ s.activeClaims (nextEvent s now).recordedAt := by
              refine (activeClaims_exact s _ old).mpr
                ⟨holdMem, holdKind, ?_, Bool.eq_false_iff.mpr hnotnode,
                  ((maxTs_lt_iff _ _ _).mp holdExp).1, holdExp⟩
              rw [holdCid]
              cases hr : s.claimRetired oldCid with
              | false => rfl
              | true => exact absurd hr hnotret
            have holdFind := hl.activeLease (nextEvent s now).recordedAt old holdActive
            refine ⟨hl.edgeTombstone, ?_⟩
            intro t c hc
            have hc' := (activeClaims_exact _ t c).mp hc
            have hlast : maxTs s.lastRecordedAt now < c.expiresAt := hc'.2.2.2.2.1
            rcases List.mem_cons.mp hc'.1 with rfl | hmem
            · exact List.find?_cons_of_pos (by simp)
            · rcases List.mem_cons.mp hmem with rfl | hcm
              · simp [kRetired, kLease] at hc'
              · have hr := hc'.2.2.1
                simp only [GraphState.claimRetired, List.any_cons, Bool.or_eq_false_iff,
                           kLease, kRetired, beq_self_eq_true, Bool.and_true,
                           beq_eq_false_iff_ne] at hr
                have hne : oldCid ≠ c.claimId := hr.2.1
                have hret : s.claimRetired c.claimId = false := hr.2.2
                have hfind := hl.activeLease t c
                  ((activeClaims_exact s t c).mpr
                    ⟨hcm, hc'.2.1, hret, hc'.2.2.2.1, ((maxTs_lt_iff _ _ _).mp hlast).1,
                      hc'.2.2.2.2.2⟩)
                by_cases hn : old.nodeId = c.nodeId
                · exfalso
                  rw [hn, hfind] at holdFind
                  exact hne
                    ((congrArg ClaimRow.claimId (Option.some.inj holdFind)).trans holdCid).symm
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
    (nid : NodeId) (t : Timestamp) :
    s.nodeHasActiveClaim nid t = true ↔
      ∃ c, s.claims.find? (fun r => r.nodeId == nid && r.kind == kLease) = some c ∧
        c ∈ s.activeClaims t := by
  constructor
  · intro hact
    simp only [GraphState.nodeHasActiveClaim, List.any_eq_true, beq_iff_eq] at hact
    have ⟨c, hc, hn⟩ := hact
    have hfind := h t c hc
    rw [hn] at hfind
    exact ⟨c, hfind, hc⟩
  · intro ⟨c, hfind, hc⟩
    have ⟨_, hp⟩ := find?_eq_some_mem_and_pred hfind
    simp only [Bool.and_eq_true, beq_iff_eq] at hp
    simp only [GraphState.nodeHasActiveClaim, List.any_eq_true, beq_iff_eq]
    exact ⟨c, hc, hp.1⟩

theorem active_lease_unique_per_node (s : GraphState) (h : ActiveLeaseIsLatest s)
    (t : Timestamp) (c1 c2 : ClaimRow)
    (h1 : c1 ∈ s.activeClaims t) (h2 : c2 ∈ s.activeClaims t)
    (hnode : c1.nodeId = c2.nodeId) : c1 = c2 := by
  have f1 := h t c1 h1
  have f2 := h t c2 h2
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

private theorem distinctIds_filter_ne (a : NodeId) (l : List NodeId) (h : a ∉ l) :
    (distinctIds l).filter (fun y => y != a) = distinctIds l := by
  apply List.filter_eq_self.mpr
  intro y hy
  have hy' := (mem_distinctIds l y).mp hy
  simp only [bne_iff_ne, ne_eq]
  intro heq
  exact h (heq ▸ hy')

private theorem distinctIds_block (a : NodeId) (xs ys : List NodeId) (hne : xs ≠ [])
    (hall : ∀ x ∈ xs, x = a) (hnot : a ∉ ys) :
    distinctIds (xs ++ ys) = a :: distinctIds ys := by
  induction xs with
  | nil => exact absurd rfl hne
  | cons x xs' ih =>
    have hx : x = a := hall x List.mem_cons_self
    subst hx
    simp only [List.cons_append, distinctIds]
    congr 1
    cases xs' with
    | nil => simpa using distinctIds_filter_ne x ys hnot
    | cons z zs =>
      rw [ih (by simp) (fun y hy => hall y (List.mem_cons_of_mem _ hy))]
      simp only [List.filter_cons, bne_self_eq_false, Bool.false_eq_true, ite_false]
      exact distinctIds_filter_ne x ys hnot

private theorem distinctIds_flatMap (f : NodeId → List NodeRow) (l : List NodeId) (hn : l.Nodup)
    (hf : ∀ a ∈ l, f a ≠ [] ∧ ∀ r ∈ f a, r.nodeId = a) :
    distinctIds ((l.flatMap f).map (·.nodeId)) = l := by
  induction l with
  | nil => simp [distinctIds]
  | cons a l ih =>
    have ⟨ha, hl⟩ := List.nodup_cons.mp hn
    have ⟨hne, hids⟩ := hf a List.mem_cons_self
    rw [List.flatMap_cons, List.map_append,
        distinctIds_block a _ _ (by simpa using hne) (by
          intro x hx
          simp only [List.mem_map] at hx
          have ⟨r, hr, hrx⟩ := hx
          exact hrx ▸ hids r hr) (by
          intro hmem
          simp only [List.mem_map, List.mem_flatMap] at hmem
          have ⟨r, ⟨b, hb, hrb⟩, hra⟩ := hmem
          have := (hf b (List.mem_cons_of_mem _ hb)).2 r hrb
          exact ha (hra ▸ this ▸ hb)),
        ih hl (fun b hb => hf b (List.mem_cons_of_mem _ hb))]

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

private theorem activeNodes_go_latest (s : GraphState) (seen : List (NodeId × Kind))
    (l : List NodeRow) :
    ∀ r ∈ GraphState.activeNodes.go s seen l,
      seen.contains (r.nodeId, r.kind) = false ∧
      l.find? (fun x => x.nodeId == r.nodeId && x.kind == r.kind) = some r := by
  induction l generalizing seen with
  | nil =>
    intro r hr
    simp [GraphState.activeNodes.go] at hr
  | cons x xs ih =>
    intro r hr
    have hsub := activeNodes_go_sub s seen (x :: xs) r hr
    unfold GraphState.activeNodes.go at hr
    split at hr
    · next hcond =>
      have ⟨hs, hf⟩ := ih seen r hr
      refine ⟨hs, ?_⟩
      rw [List.find?_cons_of_neg]
      · exact hf
      · simp only [Bool.and_eq_true, beq_iff_eq, not_and]
        intro hid hk
        simp only [Bool.or_eq_true] at hcond
        rcases hcond with hret | hseen
        · rw [hid, hsub.2] at hret
          contradiction
        · rw [hid, hk, hs] at hseen
          contradiction
    · next hcond =>
      simp only [Bool.or_eq_true, not_or, Bool.not_eq_true] at hcond
      simp only [List.mem_cons] at hr
      rcases hr with rfl | hr'
      · exact ⟨hcond.2, List.find?_cons_of_pos (by simp)⟩
      · have ⟨hs, hf⟩ := ih _ r hr'
        simp only [List.contains_cons, Bool.or_eq_false_iff, beq_eq_false_iff_ne, ne_eq,
          Prod.mk.injEq, not_and] at hs
        refine ⟨hs.2, ?_⟩
        rw [List.find?_cons_of_neg]
        · exact hf
        · simp only [Bool.and_eq_true, beq_iff_eq, not_and]
          intro hid hk
          exact hs.1 hid.symm hk.symm

theorem activeNodes_latest (s : GraphState) (r : NodeRow) (h : r ∈ s.activeNodes) :
    s.nodes.find? (fun x => x.nodeId == r.nodeId && x.kind == r.kind) = some r :=
  (activeNodes_go_latest s [] s.nodes r h).2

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

theorem activeNodes_exact (s : GraphState) (r : NodeRow) :
    r ∈ s.activeNodes ↔
      s.nodes.find? (fun x => x.nodeId == r.nodeId && x.kind == r.kind) = some r ∧
        s.nodeRetired r.nodeId = false := by
  constructor
  · intro h
    exact ⟨activeNodes_latest s r h, (activeNodes_sub s r h).2⟩
  · intro ⟨hf, hret⟩
    have ⟨hm, _⟩ := find?_eq_some_mem_and_pred hf
    rcases activeNodes_go_complete s [] s.nodes r hm hret with hs | ⟨a, ha, haid, hak⟩
    · simp at hs
    · have hfa := activeNodes_latest s a ha
      rw [haid, hak, hf] at hfa
      exact Option.some.inj hfa ▸ ha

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

theorem nodeById_eq_nil_iff (s : GraphState) (nid : NodeId) :
    s.nodeById nid = [] ↔ s.nodeActive nid = false := by
  constructor
  · intro h
    cases hact : s.nodeActive nid with
    | false => rfl
    | true => exact absurd h (nodeById_ne_nil s nid hact)
  · intro h
    cases hl : s.nodeById nid with
    | nil => rfl
    | cons r rs =>
      have hr : r ∈ s.nodeById nid := by
        rw [hl]
        exact List.mem_cons_self
      have ⟨ha, hid⟩ := (nodeById_exact s nid r).mp hr
      have := activeNodes_nodeActive s r ha
      rw [hid, h] at this
      contradiction

theorem nodeById_one_per_kind (s : GraphState) (nid : NodeId) (r1 r2 : NodeRow)
    (h1 : r1 ∈ s.nodeById nid) (h2 : r2 ∈ s.nodeById nid) (hk : r1.kind = r2.kind) :
    r1 = r2 := by
  have ⟨a1, i1⟩ := (nodeById_exact s nid r1).mp h1
  have ⟨a2, i2⟩ := (nodeById_exact s nid r2).mp h2
  have f1 := activeNodes_latest s r1 a1
  have f2 := activeNodes_latest s r2 a2
  rw [i1, hk] at f1
  rw [i2] at f2
  exact Option.some.inj (f1.symm.trans f2)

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
    (t : Timestamp) (c : ClaimRow) (hc : c ∈ s.activeClaims t) :
    s.leaseOn c.nodeId t = some c := by
  cases hl : s.leaseOn c.nodeId t with
  | none =>
    have hno := (leaseOn_none_iff s c.nodeId t).mp hl
    simp only [GraphState.nodeHasActiveClaim, List.any_eq_false, beq_iff_eq] at hno
    exact absurd rfl (hno c hc)
  | some c' =>
    have ⟨hm, hn⟩ := leaseOn_some s c.nodeId t c' hl
    rw [active_lease_unique_per_node s h t c' c hm hc hn]

theorem nodeHasActiveClaim_mono (s : GraphState) (nid : NodeId) (t t' : Timestamp) (h : t ≤ t')
    (hf : s.nodeHasActiveClaim nid t = false) : s.nodeHasActiveClaim nid t' = false := by
  simp only [GraphState.nodeHasActiveClaim, List.any_eq_false, beq_iff_eq] at hf ⊢
  intro c hc
  have hc' := (activeClaims_exact s t' c).mp hc
  exact hf c ((activeClaims_exact s t c).mpr
    ⟨hc'.1, hc'.2.1, hc'.2.2.1, hc'.2.2.2.1, hc'.2.2.2.2.1, Int.lt_of_le_of_lt h hc'.2.2.2.2.2⟩)

private theorem filter_sublist_filter {α : Type} (p q : α → Bool)
    (h : ∀ a, p a = true → q a = true) (l : List α) : (l.filter p).Sublist (l.filter q) := by
  induction l with
  | nil => exact List.Sublist.refl []
  | cons x xs ih =>
    cases hp : p x with
    | true =>
      rw [List.filter_cons_of_pos hp, List.filter_cons_of_pos (h x hp)]
      exact List.Sublist.cons_cons x ih
    | false =>
      rw [List.filter_cons_of_neg (Bool.eq_false_iff.mp hp)]
      cases hq : q x with
      | true =>
        rw [List.filter_cons_of_pos hq]
        exact List.Sublist.cons x ih
      | false =>
        rw [List.filter_cons_of_neg (Bool.eq_false_iff.mp hq)]
        exact ih

theorem activeClaims_mono (s : GraphState) (t t' : Timestamp) (h : t ≤ t') :
    (s.activeClaims t').Sublist (s.activeClaims t) := by
  unfold GraphState.activeClaims
  apply filter_sublist_filter
  intro c hc
  simp only [Bool.and_eq_true, decide_eq_true_eq, maxTs_lt_iff] at hc ⊢
  exact ⟨hc.1, hc.2.1, Int.lt_of_le_of_lt h hc.2.2⟩

theorem activeClaims_clamp (s : GraphState) (now : Timestamp) :
    s.activeClaims now = s.activeClaims (maxTs s.lastRecordedAt now) := by
  simp only [GraphState.activeClaims, maxTs_eq_right (le_maxTs_left s.lastRecordedAt now)]

theorem activeClaims_below_clock (s : GraphState) (now : Timestamp)
    (h : now ≤ s.lastRecordedAt) : s.activeClaims now = s.activeClaims s.lastRecordedAt := by
  rw [activeClaims_clamp s now, maxTs_eq_left h]

theorem nodeHasActiveClaim_clamp (s : GraphState) (nid : NodeId) (now : Timestamp) :
    s.nodeHasActiveClaim nid now = s.nodeHasActiveClaim nid (maxTs s.lastRecordedAt now) := by
  simp only [GraphState.nodeHasActiveClaim, ← activeClaims_clamp]

theorem nodeHasActiveClaim_below_clock (s : GraphState) (nid : NodeId) (now : Timestamp)
    (h : now ≤ s.lastRecordedAt) :
    s.nodeHasActiveClaim nid now = s.nodeHasActiveClaim nid s.lastRecordedAt := by
  rw [nodeHasActiveClaim_clamp s nid now, maxTs_eq_left h]

theorem leaseOn_clamp (s : GraphState) (nid : NodeId) (now : Timestamp) :
    s.leaseOn nid now = s.leaseOn nid (maxTs s.lastRecordedAt now) := by
  simp only [GraphState.leaseOn, ← activeClaims_clamp]

theorem leaseOn_below_clock (s : GraphState) (nid : NodeId) (now : Timestamp)
    (h : now ≤ s.lastRecordedAt) : s.leaseOn nid now = s.leaseOn nid s.lastRecordedAt := by
  rw [leaseOn_clamp s nid now, maxTs_eq_left h]

theorem unclaimedNodes_clamp (s : GraphState) (allOf noneOf : List Kind) (now : Timestamp)
    (limit : Nat) :
    s.unclaimedNodes allOf noneOf now limit =
      s.unclaimedNodes allOf noneOf (maxTs s.lastRecordedAt now) limit := by
  simp only [GraphState.unclaimedNodes, ← nodeHasActiveClaim_clamp]

theorem unclaimedNodes_below_clock (s : GraphState) (allOf noneOf : List Kind)
    (now : Timestamp) (limit : Nat) (h : now ≤ s.lastRecordedAt) :
    s.unclaimedNodes allOf noneOf now limit =
      s.unclaimedNodes allOf noneOf s.lastRecordedAt limit := by
  rw [unclaimedNodes_clamp s allOf noneOf now limit, maxTs_eq_left h]

theorem acquireClaim_ok_of_unclaimed (s : GraphState) (t now : Timestamp) (nid : NodeId)
    (holder : String) (exp : Timestamp) (cid : ClaimId)
    (ht : t ≤ maxTs s.lastRecordedAt now)
    (hactive : s.nodeActive nid = true) (hfree : s.nodeHasActiveClaim nid t = false)
    (hfresh : s.claimExists cid = false) (hexp : maxTs s.lastRecordedAt now < exp) :
    ∃ s', step s now (.acquireClaim nid holder exp cid) = .ok (s.lastEventId + 1, s') := by
  simp only [GraphState.nodeActive, Bool.and_eq_true, Bool.not_eq_true'] at hactive
  have hnle : ¬ exp ≤ maxTs s.lastRecordedAt now := Int.not_le.mpr hexp
  have hfree' := nodeHasActiveClaim_mono s nid t _ ht hfree
  simp [step, nextEvent, hactive.1, hactive.2, hfresh, hnle, hfree']

theorem acquireClaim_ok_of_unclaimed_now (s : GraphState) (now : Timestamp) (nid : NodeId)
    (holder : String) (exp : Timestamp) (cid : ClaimId)
    (hactive : s.nodeActive nid = true) (hfree : s.nodeHasActiveClaim nid now = false)
    (hfresh : s.claimExists cid = false) (hexp : maxTs s.lastRecordedAt now < exp) :
    ∃ s', step s now (.acquireClaim nid holder exp cid) = .ok (s.lastEventId + 1, s') :=
  acquireClaim_ok_of_unclaimed s now now nid holder exp cid
    (le_maxTs_right s.lastRecordedAt now) hactive hfree hfresh hexp

theorem leaseOn_none_iff_acquire_ok (s : GraphState) (now : Timestamp) (nid : NodeId)
    (holder : String) (exp : Timestamp) (cid : ClaimId)
    (hactive : s.nodeActive nid = true) (hfresh : s.claimExists cid = false)
    (hexp : maxTs s.lastRecordedAt now < exp) :
    s.leaseOn nid now = none ↔
      ∃ s', step s now (.acquireClaim nid holder exp cid) = .ok (s.lastEventId + 1, s') := by
  constructor
  · intro hnone
    exact acquireClaim_ok_of_unclaimed_now s now nid holder exp cid hactive
      ((leaseOn_none_iff s nid now).mp hnone) hfresh hexp
  · intro ⟨s', hs'⟩
    rw [leaseOn_none_iff, nodeHasActiveClaim_clamp]
    unfold step at hs'
    dsimp only at hs'
    repeat (any_goals (first | contradiction | split at hs'))
    next hheld =>
      cases hf : s.nodeHasActiveClaim nid (maxTs s.lastRecordedAt now) with
      | false => rfl
      | true => exact absurd hf hheld

theorem acquireClaim_conflict_of_leaseOn (s : GraphState) (now : Timestamp) (nid : NodeId)
    (holder : String) (exp : Timestamp) (cid : ClaimId) (c : ClaimRow)
    (hactive : s.nodeActive nid = true) (hfresh : s.claimExists cid = false)
    (hexp : maxTs s.lastRecordedAt now < exp) (h : s.leaseOn nid now = some c) :
    step s now (.acquireClaim nid holder exp cid) =
      .error (.claimConflict "CONFLICT: node already holds an active lease") := by
  simp only [GraphState.nodeActive, Bool.and_eq_true, Bool.not_eq_true'] at hactive
  have hnle : ¬ exp ≤ maxTs s.lastRecordedAt now := Int.not_le.mpr hexp
  have hheld : s.nodeHasActiveClaim nid (maxTs s.lastRecordedAt now) = true := by
    rw [← nodeHasActiveClaim_clamp]
    cases hf : s.nodeHasActiveClaim nid now with
    | true => rfl
    | false =>
      rw [(leaseOn_none_iff s nid now).mpr hf] at h
      contradiction
  simp [step, nextEvent, hactive.1, hactive.2, hfresh, hnle, hheld]

theorem acquireClaim_ok_iff (s : GraphState) (now : Timestamp) (nid : NodeId)
    (holder : String) (exp : Timestamp) (cid : ClaimId) :
    (∃ s', step s now (.acquireClaim nid holder exp cid) = .ok (s.lastEventId + 1, s')) ↔
      s.nodeActive nid = true ∧ s.claimExists cid = false ∧
        maxTs s.lastRecordedAt now < exp ∧ s.leaseOn nid now = none := by
  constructor
  · intro ⟨s', h⟩
    have hok := h
    unfold step at h
    dsimp only at h
    split at h; · contradiction
    next hex =>
      split at h; · contradiction
      next hret =>
        split at h; · contradiction
        next hfresh =>
          split at h; · contradiction
          next hexp =>
            have hactive : s.nodeActive nid = true := by
              simp only [GraphState.nodeActive, Bool.and_eq_true, Bool.not_eq_true']
              exact ⟨by simpa using hex, Bool.eq_false_iff.mpr hret⟩
            have hfresh' : s.claimExists cid = false := Bool.eq_false_iff.mpr hfresh
            have hexp' : maxTs s.lastRecordedAt now < exp := Int.not_le.mp hexp
            exact ⟨hactive, hfresh', hexp',
              (leaseOn_none_iff_acquire_ok s now nid holder exp cid hactive hfresh' hexp').mpr
                ⟨s', hok⟩⟩
  · intro ⟨hactive, hfresh, hexp, hnone⟩
    exact (leaseOn_none_iff_acquire_ok s now nid holder exp cid hactive hfresh hexp).mp hnone

theorem retireClaim_ok_of_active (s : GraphState) (now t : Timestamp) (c : ClaimRow)
    (hc : c ∈ s.activeClaims t) :
    ∃ s', step s now (.retireClaim c.claimId) = .ok (s.lastEventId + 1, s') := by
  have ha := (activeClaims_exact s t c).mp hc
  cases hl : s.claimLease c.claimId with
  | none =>
    simp only [GraphState.claimLease, List.find?_eq_none, Bool.and_eq_true, beq_iff_eq,
      not_and] at hl
    exact absurd ha.2.1 (hl c ha.1 rfl)
  | some old => simp [step, nextEvent, hl, ha.2.2.1]

theorem transferClaim_ok_iff_active (s : GraphState) (now : Timestamp) (oldCid : ClaimId)
    (newHolder : String) (newExp : Timestamp) (newCid : ClaimId)
    (hfresh : s.claimExists newCid = false) (hexp : maxTs s.lastRecordedAt now < newExp) :
    (∃ c, s.claimLease oldCid = some c ∧ c ∈ s.activeClaims now ∧
        s.nodeRetired c.nodeId = false) ↔
      ∃ s', step s now (.transferClaim oldCid newHolder newExp newCid) =
        .ok (s.lastEventId + 1, s') := by
  have hnle : ¬ newExp ≤ maxTs s.lastRecordedAt now := Int.not_le.mpr hexp
  constructor
  · intro ⟨c, hlease, hact, hnode⟩
    have ⟨hmem, hpred⟩ := find?_eq_some_mem_and_pred hlease
    simp only [Bool.and_eq_true, beq_iff_eq] at hpred
    have ha := (activeClaims_exact s now c).mp hact
    have hret : s.claimRetired oldCid = false := hpred.1 ▸ ha.2.2.1
    have hlive : ¬ c.expiresAt ≤ maxTs s.lastRecordedAt now :=
      Int.not_le.mpr ((maxTs_lt_iff _ _ _).mpr ha.2.2.2.2)
    have hne : newCid ≠ oldCid := by
      intro heq
      simp only [GraphState.claimExists, List.any_eq_false, beq_iff_eq] at hfresh
      exact hfresh c hmem (hpred.1.trans heq.symm)
    simp [step, nextEvent, hlease, hret, hnode, hlive, hfresh, hne, hnle]
  · intro ⟨s', hs'⟩
    unfold step at hs'
    dsimp only at hs'
    split at hs'; · contradiction
    next old hlease =>
      split at hs'; · contradiction
      next hnotret =>
        split at hs'; · contradiction
        next hnotnode =>
          split at hs'; · contradiction
          next hnotexp =>
            have ⟨hmem, hpred⟩ := find?_eq_some_mem_and_pred hlease
            simp only [Bool.and_eq_true, beq_iff_eq] at hpred
            have hexpOld : maxTs s.lastRecordedAt now < old.expiresAt := Int.not_le.mp hnotexp
            have hret : s.claimRetired old.claimId = false := by
              rw [hpred.1]
              exact Bool.eq_false_iff.mpr hnotret
            exact ⟨old, hlease, (activeClaims_exact s now old).mpr
              ⟨hmem, hpred.2, hret, Bool.eq_false_iff.mpr hnotnode,
                (maxTs_lt_iff _ _ _).mp hexpOld⟩,
              Bool.eq_false_iff.mpr hnotnode⟩

theorem acquire_then_claimed (s s' : GraphState) (now : Timestamp) (nid : NodeId)
    (holder : String) (exp : Timestamp) (cid : ClaimId) (eid : EventId)
    (h : step s now (.acquireClaim nid holder exp cid) = .ok (eid, s'))
    (t : Timestamp) (ht : t < exp) : s'.nodeHasActiveClaim nid t = true := by
  unfold step at h
  dsimp only at h
  repeat (any_goals (first | contradiction | split at h))
  next h1 h2 h3 h4 h5 =>
    simp only [Except.ok.injEq, Prod.mk.injEq] at h
    rcases h with ⟨_, rfl⟩
    have hfresh : s.claimExists cid = false := by simpa using h3
    simp only [GraphState.claimExists, List.any_eq_false, beq_iff_eq] at hfresh
    simp only [GraphState.nodeHasActiveClaim, List.any_eq_true, beq_iff_eq]
    refine ⟨_, (activeClaims_exact _ t _).mpr
      ⟨List.mem_cons_self, rfl, ?_, ?_, Int.not_le.mp h4, ht⟩, rfl⟩
    · simp only [GraphState.claimRetired, List.any_cons, Bool.or_eq_false_iff]
      refine ⟨by simp [kLease, kRetired], ?_⟩
      simp only [List.any_eq_false, Bool.and_eq_true, beq_iff_eq, not_and]
      intro c hc hcid
      exact absurd hcid (hfresh c hc)
    · exact Bool.eq_false_iff.mpr h2

theorem transfer_then_leaseOn (s s' : GraphState) (now : Timestamp) (oldCid : ClaimId)
    (newHolder : String) (newExp : Timestamp) (newCid : ClaimId) (eid : EventId)
    (old : ClaimRow)
    (h : step s now (.transferClaim oldCid newHolder newExp newCid) = .ok (eid, s'))
    (hold : s.claimLease oldCid = some old) (t : Timestamp) (ht : t < newExp) :
    s'.leaseOn old.nodeId t =
      some { eventId := eid, claimId := newCid, nodeId := old.nodeId, holder := newHolder,
             kind := kLease, expiresAt := newExp } := by
  unfold step at h
  dsimp only at h
  split at h; · contradiction
  next old' hlease =>
    have hsame : old' = old := Option.some.inj (hlease.symm.trans hold)
    subst hsame
    split at h; · contradiction
    split at h; · contradiction
    next hnotnode =>
      split at h; · contradiction
      split at h; · contradiction
      next hfresh =>
        split at h; · contradiction
        next hexp =>
          simp only [Except.ok.injEq, Prod.mk.injEq] at h
          rcases h with ⟨rfl, rfl⟩
          simp only [Bool.or_eq_true, beq_iff_eq, not_or] at hfresh
          have hnone : ∀ c ∈ s.claims, c.claimId ≠ newCid := by
            have hex := Bool.eq_false_iff.mpr hfresh.1
            simp only [GraphState.claimExists, List.any_eq_false, beq_iff_eq] at hex
            exact hex
          unfold GraphState.leaseOn GraphState.activeClaims
          rw [List.filter_cons_of_pos, List.find?_cons_of_pos]
          · exact beq_self_eq_true old'.nodeId
          · simp only [Bool.and_eq_true, Bool.not_eq_true', decide_eq_true_eq, beq_self_eq_true,
              true_and, maxTs_lt_iff]
            refine ⟨⟨?_, Bool.eq_false_iff.mpr hnotnode⟩, Int.not_le.mp hexp, ht⟩
            simp only [GraphState.claimRetired, List.any_cons, Bool.or_eq_false_iff,
              Bool.and_eq_false_iff, beq_eq_false_iff_ne, List.any_eq_false, Bool.and_eq_true,
              beq_iff_eq, not_and]
            exact ⟨Or.inr (by decide), Or.inl (Ne.symm hfresh.2),
              fun c hc hid => absurd hid (hnone c hc)⟩

theorem transfer_then_old_inactive (s s' : GraphState) (now : Timestamp) (oldCid : ClaimId)
    (newHolder : String) (newExp : Timestamp) (newCid : ClaimId) (eid : EventId)
    (h : step s now (.transferClaim oldCid newHolder newExp newCid) = .ok (eid, s'))
    (t : Timestamp) (c : ClaimRow) (hc : c ∈ s'.activeClaims t) : c.claimId ≠ oldCid := by
  intro hid
  have hlive := ((activeClaims_exact s' t c).mp hc).2.2.1
  unfold step at h
  dsimp only at h
  repeat (any_goals (first | contradiction | split at h))
  all_goals
    simp only [Except.ok.injEq, Prod.mk.injEq] at h
    rcases h with ⟨_, rfl⟩
    simp [GraphState.claimRetired, hid] at hlive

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

theorem unclaimedNodes_claimable (s : GraphState) (allOf noneOf : List Kind) (t now : Timestamp)
    (limit : Nat) (r : NodeRow) (holder : String) (exp : Timestamp) (cid : ClaimId)
    (ht : t ≤ maxTs s.lastRecordedAt now)
    (hr : r ∈ s.unclaimedNodes allOf noneOf t limit)
    (hfresh : s.claimExists cid = false) (hexp : maxTs s.lastRecordedAt now < exp) :
    ∃ s', step s now (.acquireClaim r.nodeId holder exp cid) = .ok (s.lastEventId + 1, s') := by
  have ⟨ha, _, hn⟩ := unclaimedNodes_sound s allOf noneOf t limit r hr
  exact acquireClaim_ok_of_unclaimed s t now r.nodeId holder exp cid ht
    (activeNodes_nodeActive s r ha) ((leaseOn_none_iff s r.nodeId t).mp hn) hfresh hexp

theorem unclaimedNodes_claimable_now (s : GraphState) (allOf noneOf : List Kind)
    (now : Timestamp) (limit : Nat) (r : NodeRow) (holder : String) (exp : Timestamp)
    (cid : ClaimId) (hr : r ∈ s.unclaimedNodes allOf noneOf now limit)
    (hfresh : s.claimExists cid = false) (hexp : maxTs s.lastRecordedAt now < exp) :
    ∃ s', step s now (.acquireClaim r.nodeId holder exp cid) = .ok (s.lastEventId + 1, s') :=
  unclaimedNodes_claimable s allOf noneOf now now limit r holder exp cid
    (le_maxTs_right s.lastRecordedAt now) hr hfresh hexp

theorem acquire_then_not_unclaimed (s s' : GraphState) (now : Timestamp) (nid : NodeId)
    (holder : String) (exp : Timestamp) (cid : ClaimId) (eid : EventId)
    (h : step s now (.acquireClaim nid holder exp cid) = .ok (eid, s'))
    (t : Timestamp) (ht : t < exp) (allOf noneOf : List Kind) (limit : Nat) (r : NodeRow)
    (hr : r ∈ s'.unclaimedNodes allOf noneOf t limit) : r.nodeId ≠ nid := by
  intro hid
  have ⟨_, _, hn⟩ := unclaimedNodes_sound s' allOf noneOf t limit r hr
  have := (leaseOn_none_iff s' r.nodeId t).mp hn
  rw [hid, acquire_then_claimed s s' now nid holder exp cid eid h t ht] at this
  contradiction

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

theorem unclaimedNodes_ids (s : GraphState) (allOf noneOf : List Kind) (t : Timestamp)
    (limit : Nat) :
    distinctIds ((s.unclaimedNodes allOf noneOf t limit).map (·.nodeId)) =
      ((distinctIds (s.nodes.reverse.map (·.nodeId))).filter fun nid =>
        s.nodeActive nid && s.matchesKinds allOf noneOf nid &&
          !s.nodeHasActiveClaim nid t).take limit := by
  unfold GraphState.unclaimedNodes
  apply distinctIds_flatMap
  · exact ((distinctIds_nodup _).sublist List.filter_sublist).sublist (List.take_sublist _ _)
  · intro a ha
    have hf := List.mem_of_mem_take ha
    simp only [List.mem_filter, Bool.and_eq_true] at hf
    exact ⟨nodeById_ne_nil s a hf.2.1.1, fun r hr => ((nodeById_exact s a r).mp hr).2⟩

theorem unclaimedNodes_limit_count (s : GraphState) (allOf noneOf : List Kind) (t : Timestamp)
    (limit : Nat) :
    (distinctIds ((s.unclaimedNodes allOf noneOf t limit).map (·.nodeId))).length ≤ limit := by
  rw [unclaimedNodes_ids]
  exact List.length_take_le limit _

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

def GraphState.hasChange (s : GraphState) : Change → Prop
  | .vocab r => r ∈ s.vocab
  | .node r  => r ∈ s.nodes
  | .edge r  => r ∈ s.edges
  | .claim r => r ∈ s.claims

def RowsHaveEvents (s : GraphState) : Prop :=
  ∀ c : Change, s.hasChange c → ∃ e ∈ s.events, e.eventId = c.eventId

def EventsHaveRows (s : GraphState) : Prop :=
  ∀ e ∈ s.events, ∃ c : Change, s.hasChange c ∧ c.eventId = e.eventId

structure EventsMatchRows (s : GraphState) : Prop where
  rowsHaveEvents : RowsHaveEvents s
  eventsHaveRows : EventsHaveRows s

private theorem eventsMatchRows_append (s s' : GraphState) (ev : EventRow)
    (hev : s'.events = ev :: s.events)
    (hnew : ∀ c, s'.hasChange c → s.hasChange c ∨ c.eventId = ev.eventId)
    (hold : ∀ c, s.hasChange c → s'.hasChange c)
    (hrow : ∃ c, s'.hasChange c ∧ c.eventId = ev.eventId)
    (h : EventsMatchRows s) : EventsMatchRows s' := by
  constructor
  · intro c hc
    rw [hev]
    rcases hnew c hc with hc' | hid
    · have ⟨e, he, heid⟩ := h.rowsHaveEvents c hc'
      exact ⟨e, List.mem_cons_of_mem _ he, heid⟩
    · exact ⟨ev, List.mem_cons_self, hid.symm⟩
  · intro e he
    rw [hev] at he
    rcases List.mem_cons.mp he with rfl | he'
    · exact hrow
    · have ⟨c, hc, hid⟩ := h.eventsHaveRows e he'
      exact ⟨c, hold c hc, hid⟩

theorem init_eventsMatchRows (t0 : Timestamp) : EventsMatchRows (GraphState.init t0) := by
  constructor
  · intro c hc
    cases c with
    | vocab r =>
      simp only [GraphState.hasChange, GraphState.init, List.mem_map] at hc
      have ⟨k, _, hk⟩ := hc
      exact ⟨_, List.mem_cons_self, by rw [← hk]; rfl⟩
    | node r => simp [GraphState.hasChange, GraphState.init] at hc
    | edge r => simp [GraphState.hasChange, GraphState.init] at hc
    | claim r => simp [GraphState.hasChange, GraphState.init] at hc
  · intro e he
    simp only [GraphState.init, List.mem_singleton] at he
    subst he
    exact ⟨.vocab { eventId := 1, kind := kRetired, action := .add, version := 1 },
      by simp [GraphState.hasChange, GraphState.init, seedKinds], rfl⟩

private theorem step_changes (s s' : GraphState) (now : Timestamp) (op : WriteOp) (eid : EventId)
    (hstep : step s now op = .ok (eid, s')) :
    (∀ c, s'.hasChange c → s.hasChange c ∨ c.eventId = s.lastEventId + 1) ∧
    (∀ c, s.hasChange c → s'.hasChange c) ∧
    (∃ c, s'.hasChange c ∧ c.eventId = s.lastEventId + 1) := by
  unfold step at hstep
  cases op <;> dsimp only at hstep <;>
    repeat (any_goals (first | contradiction | split at hstep))
  all_goals
    simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
    rcases hstep with ⟨rfl, rfl⟩
    refine ⟨?_, ?_, ?_⟩
    · intro c hc
      cases c <;> simp only [GraphState.hasChange, List.mem_cons] at hc ⊢ <;>
        first
        | exact Or.inl hc
        | (rcases hc with rfl | hc
           · exact Or.inr rfl
           · exact Or.inl hc)
        | (rcases hc with rfl | rfl | hc
           · exact Or.inr rfl
           · exact Or.inr rfl
           · exact Or.inl hc)
    · intro c hc
      cases c <;> simp only [GraphState.hasChange, List.mem_cons] at hc ⊢ <;>
        first | exact hc | exact Or.inr hc | exact Or.inr (Or.inr hc)
    · first
      | exact ⟨.vocab _, List.mem_cons_self, rfl⟩
      | exact ⟨.node _, List.mem_cons_self, rfl⟩
      | exact ⟨.edge _, List.mem_cons_self, rfl⟩
      | exact ⟨.claim _, List.mem_cons_self, rfl⟩

theorem step_preserves_eventsMatchRows
    (s s' : GraphState) (now : Timestamp) (op : WriteOp) (eid : EventId)
    (hl : EventsMatchRows s) (hstep : step s now op = .ok (eid, s')) : EventsMatchRows s' := by
  have ⟨_, hev⟩ := step_event_id_and_clock s s' now op eid hstep
  have ⟨hnew, hold, hrow⟩ := step_changes s s' now op eid hstep
  exact eventsMatchRows_append s s' (nextEvent s now) hev hnew hold hrow hl

structure NoDuplicateRows (s : GraphState) : Prop where
  bounded : ∀ c : Change, s.hasChange c → c.eventId ≤ s.lastEventId
  vocab   : s.vocab.Nodup
  nodes   : s.nodes.Nodup
  edges   : s.edges.Nodup
  claims  : s.claims.Nodup

theorem init_noDuplicateRows (t0 : Timestamp) : NoDuplicateRows (GraphState.init t0) := by
  refine ⟨?_, ?_, ?_, ?_, ?_⟩
  · intro c hc
    cases c with
    | vocab r =>
      simp only [GraphState.hasChange, GraphState.init, List.mem_map] at hc
      have ⟨k, _, hk⟩ := hc
      rw [← hk]
      exact Nat.le_refl _
    | node r => simp [GraphState.hasChange, GraphState.init] at hc
    | edge r => simp [GraphState.hasChange, GraphState.init] at hc
    | claim r => simp [GraphState.hasChange, GraphState.init] at hc
  · simp [GraphState.init, seedKinds, kRetired, kLease]
  · simp [GraphState.init]
  · simp [GraphState.init]
  · simp [GraphState.init]

theorem step_preserves_noDuplicateRows
    (s s' : GraphState) (now : Timestamp) (op : WriteOp) (eid : EventId)
    (hn : NoDuplicateRows s) (hstep : step s now op = .ok (eid, s')) : NoDuplicateRows s' := by
  have hfresh : ∀ c : Change, s.hasChange c → c.eventId ≠ s.lastEventId + 1 := by
    intro c hc heq
    exact Nat.not_succ_le_self _ (heq ▸ hn.bounded c hc)
  have ⟨hnew, _, _⟩ := step_changes s s' now op eid hstep
  have hlast : s'.lastEventId = s.lastEventId + 1 := by
    rw [(step_clock s s' now op eid hstep).1, (step_event_id_and_clock s s' now op eid hstep).1]
  have hb : ∀ c : Change, s'.hasChange c → c.eventId ≤ s'.lastEventId := by
    intro c hc
    rw [hlast]
    rcases hnew c hc with h | h
    · exact Nat.le_succ_of_le (hn.bounded c h)
    · exact Nat.le_of_eq h
  unfold step at hstep
  cases op <;> dsimp only at hstep <;>
    repeat (any_goals (first | contradiction | split at hstep))
  all_goals
    simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
    rcases hstep with ⟨rfl, rfl⟩
    refine ⟨hb, ?_, ?_, ?_, ?_⟩
    · first
      | exact hn.vocab
      | exact List.nodup_cons.mpr ⟨fun hmem => hfresh (.vocab _) hmem rfl, hn.vocab⟩
    · first
      | exact hn.nodes
      | exact List.nodup_cons.mpr ⟨fun hmem => hfresh (.node _) hmem rfl, hn.nodes⟩
    · first
      | exact hn.edges
      | exact List.nodup_cons.mpr ⟨fun hmem => hfresh (.edge _) hmem rfl, hn.edges⟩
    · first
      | exact hn.claims
      | exact List.nodup_cons.mpr ⟨fun hmem => hfresh (.claim _) hmem rfl, hn.claims⟩
      | (refine List.nodup_cons.mpr ⟨?_, List.nodup_cons.mpr
           ⟨fun hmem => hfresh (.claim _) hmem rfl, hn.claims⟩⟩
         intro hmem
         rcases List.mem_cons.mp hmem with heq | hmem'
         · simp [kLease, kRetired] at heq
         · exact hfresh (.claim _) hmem' rfl)

private theorem events_pairwise (l : List EventRow) (h : MonotonicClock l) :
    l.Pairwise fun a b => b.eventId < a.eventId ∧ b.recordedAt ≤ a.recordedAt := by
  induction l with
  | nil => exact List.Pairwise.nil
  | cons x xs ih =>
    cases xs with
    | nil => simp
    | cons y ys =>
      have ⟨h1, h2, h3⟩ := h
      have ihp := ih h3
      refine List.pairwise_cons.mpr ⟨?_, ihp⟩
      intro b hb
      rcases List.mem_cons.mp hb with rfl | hb'
      · exact ⟨h1, h2⟩
      · have ⟨q1, q2⟩ := (List.pairwise_cons.mp ihp).1 b hb'
        exact ⟨Nat.lt_trans q1 h1, Int.le_trans q2 h2⟩

private theorem find?_event_of_pairwise (l : List EventRow)
    (hp : l.Pairwise fun a b => b.eventId < a.eventId ∧ b.recordedAt ≤ a.recordedAt)
    (e : EventRow) (he : e ∈ l) : l.find? (fun x => x.eventId == e.eventId) = some e := by
  induction l with
  | nil => simp at he
  | cons x xs ih =>
    rw [List.pairwise_cons] at hp
    rcases List.mem_cons.mp he with rfl | he'
    · exact List.find?_cons_of_pos (by simp)
    · rw [List.find?_cons_of_neg]
      · exact ih hp.2 he'
      · simp only [beq_iff_eq]
        exact Nat.ne_of_gt (hp.1 e he').1

theorem recordedAt_of_event (s : GraphState) (hm : MonotonicClock s.events) (e : EventRow)
    (he : e ∈ s.events) : s.recordedAt e.eventId = e.recordedAt := by
  simp [GraphState.recordedAt, find?_event_of_pairwise s.events (events_pairwise s.events hm) e he]

theorem recordedAt_of_row (s : GraphState) (hr : RowsHaveEvents s) (c : Change)
    (hc : s.hasChange c) :
    ∃ e ∈ s.events, e.eventId = c.eventId ∧ e.recordedAt = s.recordedAt c.eventId := by
  have ⟨e0, he0, hid0⟩ := hr c hc
  cases hf : s.events.find? (fun x => x.eventId == c.eventId) with
  | none =>
    rw [List.find?_eq_none] at hf
    exact absurd (by simp [hid0]) (hf e0 he0)
  | some e =>
    have ⟨hm, hp⟩ := find?_eq_some_mem_and_pred hf
    simp only [beq_iff_eq] at hp
    exact ⟨e, hm, hp, by simp [GraphState.recordedAt, hf]⟩

theorem nodeHistory_times (s : GraphState) (hr : RowsHaveEvents s) (nid : NodeId)
    (p : Timestamp × NodeRow) (hp : p ∈ s.nodeHistory nid) :
    ∃ e ∈ s.events, e.eventId = p.2.eventId ∧ e.recordedAt = p.1 := by
  simp only [GraphState.nodeHistory, List.mem_map, List.mem_filter] at hp
  have ⟨r, ⟨hm, _⟩, hpr⟩ := hp
  rw [← hpr]
  exact recordedAt_of_row s hr (.node r) hm

theorem claimHistory_times (s : GraphState) (hr : RowsHaveEvents s) (nid : NodeId)
    (p : Timestamp × ClaimRow) (hp : p ∈ s.claimHistory nid) :
    ∃ e ∈ s.events, e.eventId = p.2.eventId ∧ e.recordedAt = p.1 := by
  simp only [GraphState.claimHistory, List.mem_map, List.mem_filter] at hp
  have ⟨r, ⟨hm, _⟩, hpr⟩ := hp
  rw [← hpr]
  exact recordedAt_of_row s hr (.claim r) hm

theorem changesAt_exact (s : GraphState) (eid : EventId) (c : Change) :
    c ∈ s.changesAt eid ↔ s.hasChange c ∧ c.eventId = eid := by
  cases c <;> simp [GraphState.changesAt, GraphState.hasChange, Change.eventId]

private theorem changesAt_nodup (s : GraphState) (hn : NoDuplicateRows s) (eid : EventId) :
    (s.changesAt eid).Nodup := by
  have hv : ((s.vocab.filter fun r => r.eventId == eid).map Change.vocab).Nodup :=
    List.Pairwise.map _ (fun _ _ h heq => h (Change.vocab.inj heq))
      (hn.vocab.sublist List.filter_sublist)
  have hnd : ((s.nodes.filter fun r => r.eventId == eid).map Change.node).Nodup :=
    List.Pairwise.map _ (fun _ _ h heq => h (Change.node.inj heq))
      (hn.nodes.sublist List.filter_sublist)
  have he : ((s.edges.filter fun r => r.eventId == eid).map Change.edge).Nodup :=
    List.Pairwise.map _ (fun _ _ h heq => h (Change.edge.inj heq))
      (hn.edges.sublist List.filter_sublist)
  have hc : ((s.claims.filter fun r => r.eventId == eid).map Change.claim).Nodup :=
    List.Pairwise.map _ (fun _ _ h heq => h (Change.claim.inj heq))
      (hn.claims.sublist List.filter_sublist)
  unfold GraphState.changesAt
  refine List.pairwise_reverse.mpr (List.Pairwise.imp Ne.symm ?_)
  refine List.nodup_append.mpr ⟨List.nodup_append.mpr ⟨List.nodup_append.mpr ⟨hv, hnd, ?_⟩,
    he, ?_⟩, hc, ?_⟩
  all_goals
    intro a ha b hb heq
    subst heq
    simp only [List.mem_append, List.mem_map] at ha hb
    have ⟨r, _, hr⟩ := hb
    subst hr
    simp at ha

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

private theorem mem_eventsAfter (s : GraphState) (after : EventId) (limit : Nat)
    (p : Timestamp × Change) :
    p ∈ s.eventsAfter after limit ↔
      ∃ e ∈ (s.events.reverse.filter fun e => after < e.eventId).take limit,
        p.1 = e.recordedAt ∧ s.hasChange p.2 ∧ p.2.eventId = e.eventId := by
  simp only [GraphState.eventsAfter, List.mem_flatMap, List.mem_map]
  constructor
  · intro ⟨e, he, c, hc, hp⟩
    have hx := (changesAt_exact s e.eventId c).mp hc
    rw [← hp]
    exact ⟨e, he, rfl, hx.1, hx.2⟩
  · intro ⟨e, he, h1, h2, h3⟩
    exact ⟨e, he, p.2, (changesAt_exact s e.eventId p.2).mpr ⟨h2, h3⟩, by rw [← h1]⟩

private theorem eventsAfter_page_sorted (s : GraphState) (hm : MonotonicClock s.events)
    (after : EventId) :
    (s.events.reverse.filter fun e => after < e.eventId).Pairwise
      fun a b => a.eventId < b.eventId ∧ a.recordedAt ≤ b.recordedAt :=
  (List.pairwise_reverse.mpr (events_pairwise s.events hm)).sublist List.filter_sublist

private theorem mem_page (s : GraphState) (after : EventId) (limit : Nat) (e : EventRow)
    (he : e ∈ (s.events.reverse.filter fun e => after < e.eventId).take limit) :
    e ∈ s.events ∧ after < e.eventId := by
  have hf := List.mem_of_mem_take he
  simp only [List.mem_filter, List.mem_reverse, decide_eq_true_eq] at hf
  exact hf

theorem eventsAfter_times (s : GraphState) (after : EventId) (limit : Nat)
    (p : Timestamp × Change) (h : p ∈ s.eventsAfter after limit) :
    ∃ e ∈ s.events, e.eventId = p.2.eventId ∧ e.recordedAt = p.1 := by
  have ⟨e, he, h1, _, h3⟩ := (mem_eventsAfter s after limit p).mp h
  exact ⟨e, (mem_page s after limit e he).1, h3.symm, h1.symm⟩

theorem eventsAfter_recordedAt (s : GraphState) (hm : MonotonicClock s.events) (after : EventId)
    (limit : Nat) (p : Timestamp × Change) (h : p ∈ s.eventsAfter after limit) :
    p.1 = s.recordedAt p.2.eventId := by
  have ⟨e, he, hid, ht⟩ := eventsAfter_times s after limit p h
  rw [← hid, recordedAt_of_event s hm e he, ht]

theorem eventsAfter_oldest_first (s : GraphState) (hm : MonotonicClock s.events)
    (after : EventId) (limit : Nat) :
    (s.eventsAfter after limit).Pairwise
      fun p q => p.2.eventId ≤ q.2.eventId ∧ p.1 ≤ q.1 := by
  have hsorted := (eventsAfter_page_sorted s hm after).sublist (List.take_sublist limit _)
  unfold GraphState.eventsAfter
  rw [List.pairwise_flatMap]
  constructor
  · intro e _
    apply List.pairwise_of_forall_mem_list
    intro a ha b hb
    simp only [List.mem_map] at ha hb
    have ⟨ca, hca, hae⟩ := ha
    have ⟨cb, hcb, hbe⟩ := hb
    rw [← hae, ← hbe]
    simp only [changesAt_eventId s e.eventId ca hca, changesAt_eventId s e.eventId cb hcb]
    exact ⟨Nat.le_refl _, Int.le_refl _⟩
  · refine hsorted.imp ?_
    intro e1 e2 hlt x hx y hy
    simp only [List.mem_map] at hx hy
    have ⟨cx, hcx, hxe⟩ := hx
    have ⟨cy, hcy, hye⟩ := hy
    rw [← hxe, ← hye]
    simp only [changesAt_eventId s e1.eventId cx hcx, changesAt_eventId s e2.eventId cy hcy]
    exact ⟨Nat.le_of_lt hlt.1, hlt.2⟩

theorem eventsAfter_nodup (s : GraphState) (hm : MonotonicClock s.events)
    (hn : NoDuplicateRows s) (after : EventId) (limit : Nat) :
    (s.eventsAfter after limit).Nodup := by
  have hsorted := (eventsAfter_page_sorted s hm after).sublist (List.take_sublist limit _)
  unfold GraphState.eventsAfter
  refine List.pairwise_flatMap.mpr ⟨?_, ?_⟩
  · intro e _
    exact List.Pairwise.map _ (fun _ _ h heq => h (Prod.mk.inj heq).2)
      (changesAt_nodup s hn e.eventId)
  · refine hsorted.imp ?_
    intro e1 e2 hlt x hx y hy heq
    simp only [List.mem_map] at hx hy
    have ⟨cx, hcx, hxe⟩ := hx
    have ⟨cy, hcy, hye⟩ := hy
    have h1 := changesAt_eventId s e1.eventId cx hcx
    have h2 := changesAt_eventId s e2.eventId cy hcy
    rw [← hxe, ← hye] at heq
    have hc : cx = cy := (Prod.mk.inj heq).2
    rw [hc, h2] at h1
    exact Nat.lt_irrefl _ (h1 ▸ hlt.1)

theorem eventsAfter_whole_events (s : GraphState) (after : EventId) (limit : Nat)
    (p : Timestamp × Change) (h : p ∈ s.eventsAfter after limit) (c : Change)
    (hc : s.hasChange c) (hid : c.eventId = p.2.eventId) :
    (p.1, c) ∈ s.eventsAfter after limit := by
  have ⟨e, he, h1, _, h3⟩ := (mem_eventsAfter s after limit p).mp h
  exact (mem_eventsAfter s after limit (p.1, c)).mpr ⟨e, he, h1, hc, hid.trans h3⟩

theorem eventsAfter_limit_count (s : GraphState) (after : EventId) (limit : Nat) :
    ∃ ids : List EventId, ids.length ≤ limit ∧
      ∀ p ∈ s.eventsAfter after limit, p.2.eventId ∈ ids := by
  refine ⟨((s.events.reverse.filter fun e => after < e.eventId).take limit).map (·.eventId),
    ?_, ?_⟩
  · rw [List.length_map]
    exact List.length_take_le limit _
  · intro p hp
    have ⟨e, he, _, _, h3⟩ := (mem_eventsAfter s after limit p).mp hp
    exact List.mem_map.mpr ⟨e, he, h3.symm⟩

theorem eventsAfter_complete (s : GraphState) (hr : RowsHaveEvents s) (after : EventId)
    (limit : Nat) (hl : s.events.length ≤ limit) (c : Change) (hc : s.hasChange c)
    (ha : after < c.eventId) : (s.recordedAt c.eventId, c) ∈ s.eventsAfter after limit := by
  have ⟨e, he, hid, ht⟩ := recordedAt_of_row s hr c hc
  refine (mem_eventsAfter s after limit _).mpr ⟨e, ?_, ht.symm, hc, hid.symm⟩
  rw [List.take_of_length_le
    (Nat.le_trans (List.length_filter_le _ _) (by simpa using hl))]
  simp only [List.mem_filter, List.mem_reverse, decide_eq_true_eq]
  exact ⟨he, hid ▸ ha⟩

private theorem mem_take_of_sorted (X : List EventRow) (limit : Nat)
    (hs : X.Pairwise fun a b => a.eventId < b.eventId ∧ a.recordedAt ≤ b.recordedAt)
    (e e' : EventRow) (he : e ∈ X.take limit) (he' : e' ∈ X) (hle : e'.eventId ≤ e.eventId) :
    e' ∈ X.take limit := by
  rw [← List.take_append_drop limit X] at hs he'
  rcases List.mem_append.mp he' with h | h
  · exact h
  · exact absurd ((List.pairwise_append.mp hs).2.2 e he e' h).1 (Nat.not_lt.mpr hle)

theorem eventsAfter_nothing_skipped (s : GraphState) (hm : MonotonicClock s.events)
    (hr : RowsHaveEvents s) (after : EventId) (limit : Nat) (p : Timestamp × Change)
    (h : p ∈ s.eventsAfter after limit) (c : Change) (hc : s.hasChange c)
    (hlo : after < c.eventId) (hhi : c.eventId ≤ p.2.eventId) :
    (s.recordedAt c.eventId, c) ∈ s.eventsAfter after limit := by
  have ⟨e, he, _, _, h3⟩ := (mem_eventsAfter s after limit p).mp h
  have ⟨e', he', hid', ht'⟩ := recordedAt_of_row s hr c hc
  refine (mem_eventsAfter s after limit _).mpr ⟨e', ?_, ht'.symm, hc, hid'.symm⟩
  refine mem_take_of_sorted _ limit (eventsAfter_page_sorted s hm after) e e' he ?_ ?_
  · simp only [List.mem_filter, List.mem_reverse, decide_eq_true_eq]
    exact ⟨he', hid' ▸ hlo⟩
  · rw [hid', ← h3]
    exact hhi

theorem eventsAfter_exhausted (s : GraphState) (he : EventsHaveRows s) (after : EventId)
    (m : Nat) (hpos : 0 < m) (hnil : s.eventsAfter after m = []) (k : Nat) :
    s.eventsAfter after k = [] := by
  have hX : (s.events.reverse.filter fun e => after < e.eventId) = [] := by
    cases hc : (s.events.reverse.filter fun e => after < e.eventId) with
    | nil => rfl
    | cons x xs =>
      exfalso
      have hx : x ∈ (s.events.reverse.filter fun e => after < e.eventId).take m := by
        rw [hc]
        cases m with
        | zero => omega
        | succ j => simp
      have ⟨c, hcc, hid⟩ := he x (mem_page s after m x hx).1
      have hmem := (mem_eventsAfter s after m (x.recordedAt, c)).mpr ⟨x, hx, rfl, hcc, hid⟩
      rw [hnil] at hmem
      simp at hmem
  simp [GraphState.eventsAfter, hX]

theorem eventsAfter_continue (s : GraphState) (hm : MonotonicClock s.events)
    (he : EventsHaveRows s) (after : EventId) (m n : Nat) (p : Timestamp × Change)
    (hp : p ∈ s.eventsAfter after m)
    (hmax : ∀ q ∈ s.eventsAfter after m, q.2.eventId ≤ p.2.eventId) :
    s.eventsAfter after (m + n) = s.eventsAfter after m ++ s.eventsAfter p.2.eventId n := by
  have ⟨e, heT, _, _, h3⟩ := (mem_eventsAfter s after m p).mp hp
  have hsorted := eventsAfter_page_sorted s hm after
  have hbelow : ∀ a ∈ (s.events.reverse.filter fun e => after < e.eventId).take m,
      a.eventId ≤ e.eventId := by
    intro a ha
    have ⟨c, hc, hid⟩ := he a (mem_page s after m a ha).1
    have hq := hmax _ ((mem_eventsAfter s after m (a.recordedAt, c)).mpr ⟨a, ha, rfl, hc, hid⟩)
    rw [← hid, ← h3]
    exact hq
  have habove : ∀ b ∈ (s.events.reverse.filter fun e => after < e.eventId).drop m,
      e.eventId < b.eventId := by
    intro b hb
    rw [← List.take_append_drop m (s.events.reverse.filter fun e => after < e.eventId)]
      at hsorted
    exact ((List.pairwise_append.mp hsorted).2.2 e heT b hb).1
  have hrest : (s.events.reverse.filter fun x => e.eventId < x.eventId) =
      (s.events.reverse.filter fun e => after < e.eventId).drop m := by
    have hsame : (s.events.reverse.filter fun x => e.eventId < x.eventId) =
        (s.events.reverse.filter fun e => after < e.eventId).filter
          fun x => e.eventId < x.eventId := by
      rw [List.filter_filter]
      apply List.filter_congr
      intro x _
      have hae := (mem_page s after m e heT).2
      by_cases hx : e.eventId < x.eventId
      · have : after < x.eventId := Nat.lt_trans hae hx
        simp [hx, this]
      · simp [hx]
    rw [hsame]
    conv => lhs; rw [← List.take_append_drop m (s.events.reverse.filter fun e => after < e.eventId)]
    rw [List.filter_append]
    have h1 : ((s.events.reverse.filter fun e => after < e.eventId).take m).filter
        (fun x => e.eventId < x.eventId) = [] := by
      rw [List.filter_eq_nil_iff]
      intro a ha
      simp only [decide_eq_true_eq]
      exact Nat.not_lt.mpr (hbelow a ha)
    have h2 : ((s.events.reverse.filter fun e => after < e.eventId).drop m).filter
        (fun x => e.eventId < x.eventId) =
        (s.events.reverse.filter fun e => after < e.eventId).drop m := by
      rw [List.filter_eq_self]
      intro b hb
      simp only [decide_eq_true_eq]
      exact habove b hb
    rw [h1, h2, List.nil_append]
  simp only [GraphState.eventsAfter]
  rw [h3, hrest, List.take_add, List.flatMap_append]

theorem eventsAfter_paging (s : GraphState) (hm : MonotonicClock s.events)
    (he : EventsHaveRows s) (after : EventId) (m n : Nat) (p : Timestamp × Change)
    (hlast : (s.eventsAfter after m).getLast? = some p) :
    s.eventsAfter after (m + n) = s.eventsAfter after m ++ s.eventsAfter p.2.eventId n := by
  refine eventsAfter_continue s hm he after m n p (List.mem_of_getLast? hlast) ?_
  intro q hq
  have ⟨ys, hys⟩ := List.getLast?_eq_some_iff.mp hlast
  have hsorted := eventsAfter_oldest_first s hm after m
  rw [hys] at hsorted hq
  rcases List.mem_append.mp hq with h | h
  · exact ((List.pairwise_append.mp hsorted).2.2 q h p List.mem_cons_self).1
  · rw [List.mem_singleton.mp h]
    exact Nat.le_refl _
private theorem activeEdges_go_latest (s : GraphState) (seen : List EdgeId) (l : List EdgeRow) :
    ∀ r ∈ GraphState.activeEdges.go s seen l,
      seen.contains r.edgeId = false ∧
      l.find? (fun x => x.edgeId == r.edgeId) = some r ∧ s.edgeRetired r.edgeId = false := by
  induction l generalizing seen with
  | nil =>
    intro r hr
    simp [GraphState.activeEdges.go] at hr
  | cons x xs ih =>
    intro r hr
    unfold GraphState.activeEdges.go at hr
    split at hr
    · next hcond =>
      have ⟨hs, hf, hret⟩ := ih seen r hr
      refine ⟨hs, ?_, hret⟩
      rw [List.find?_cons_of_neg]
      · exact hf
      · simp only [beq_iff_eq]
        intro hid
        simp only [Bool.or_eq_true] at hcond
        rcases hcond with h | h
        · rw [hid, hret] at h
          contradiction
        · rw [hid, hs] at h
          contradiction
    · next hcond =>
      simp only [Bool.or_eq_true, not_or, Bool.not_eq_true] at hcond
      have htail : ∀ r ∈ GraphState.activeEdges.go s (x.edgeId :: seen) xs,
          seen.contains r.edgeId = false ∧
          (x :: xs).find? (fun y => y.edgeId == r.edgeId) = some r ∧
          s.edgeRetired r.edgeId = false := by
        intro r hr'
        have ⟨hs, hf, hret⟩ := ih _ r hr'
        simp only [List.contains_cons, Bool.or_eq_false_iff, beq_eq_false_iff_ne, ne_eq] at hs
        refine ⟨hs.2, ?_, hret⟩
        rw [List.find?_cons_of_neg]
        · exact hf
        · simp only [beq_iff_eq]
          exact fun hid => hs.1 hid.symm
      split at hr
      · simp only [List.mem_cons] at hr
        rcases hr with rfl | hr'
        · exact ⟨hcond.2, List.find?_cons_of_pos (by simp), hcond.1⟩
        · exact htail r hr'
      · exact htail r hr

private theorem activeEdges_go_complete (s : GraphState) (seen : List EdgeId) (l : List EdgeRow)
    (r : EdgeRow) (hs : seen.contains r.edgeId = false)
    (hf : l.find? (fun x => x.edgeId == r.edgeId) = some r)
    (hret : s.edgeRetired r.edgeId = false)
    (hsrc : s.nodeActive r.srcNodeId = true) (hdst : s.nodeActive r.dstNodeId = true) :
    r ∈ GraphState.activeEdges.go s seen l := by
  induction l generalizing seen with
  | nil => simp at hf
  | cons x xs ih =>
    have hnot : r.edgeId ∉ seen := by simpa using hs
    unfold GraphState.activeEdges.go
    by_cases hid : x.edgeId = r.edgeId
    · rw [List.find?_cons_of_pos (by simp [hid])] at hf
      have hx : x = r := Option.some.inj hf
      subst hx
      simp [hret, hnot, hsrc, hdst]
    · rw [List.find?_cons_of_neg (by simp [hid])] at hf
      have hs' : (x.edgeId :: seen).contains r.edgeId = false := by
        simp [hnot, Ne.symm hid]
      split
      · exact ih seen hs hf
      · split
        · exact List.mem_cons_of_mem _ (ih _ hs' hf)
        · exact ih _ hs' hf

theorem activeEdges_exact (s : GraphState) (r : EdgeRow) :
    r ∈ s.activeEdges ↔
      s.edges.find? (fun e => e.edgeId == r.edgeId) = some r ∧
        s.edgeRetired r.edgeId = false ∧
        s.nodeActive r.srcNodeId = true ∧ s.nodeActive r.dstNodeId = true := by
  constructor
  · intro h
    have ⟨_, hf, hret⟩ := activeEdges_go_latest s [] s.edges r h
    have ⟨h1, h2⟩ := noDangling_always s r h
    exact ⟨hf, hret, h1, h2⟩
  · intro ⟨hf, hret, h1, h2⟩
    exact activeEdges_go_complete s [] s.edges r (by simp) hf hret h1 h2

theorem activeEdges_one_per_edge (s : GraphState) (r1 r2 : EdgeRow) (h1 : r1 ∈ s.activeEdges)
    (h2 : r2 ∈ s.activeEdges) (hid : r1.edgeId = r2.edgeId) : r1 = r2 := by
  have f1 := ((activeEdges_exact s r1).mp h1).1
  have f2 := ((activeEdges_exact s r2).mp h2).1
  rw [hid] at f1
  exact Option.some.inj (f1.symm.trans f2)

theorem edgeById_exact (s : GraphState) (eid : EdgeId) (r : EdgeRow) :
    s.edgeById eid = some r ↔ r ∈ s.activeEdges ∧ r.edgeId = eid := by
  constructor
  · exact edgeById_some s eid r
  · intro ⟨hm, hid⟩
    cases hf : s.edgeById eid with
    | none =>
      simp only [GraphState.edgeById, List.find?_eq_none] at hf
      exact absurd (by simp [hid]) (hf r hm)
    | some r' =>
      have ⟨hm', hid'⟩ := edgeById_some s eid r' hf
      rw [activeEdges_one_per_edge s r' r hm' hm (hid'.trans hid.symm)]

theorem edgeById_eq_none_iff (s : GraphState) (eid : EdgeId) :
    s.edgeById eid = none ↔ ∀ r ∈ s.activeEdges, r.edgeId ≠ eid := by
  simp [GraphState.edgeById]

theorem isSeedKind_iff (k : Kind) : isSeedKind k = true ↔ k = kRetired ∨ k = kLease := by
  simp [isSeedKind, seedKinds]

theorem isReserved_iff (k : Kind) :
    isReserved k = true ↔ ∃ rest : String, k = reservedPrefix ++ rest := by
  simp only [isReserved, List.isPrefixOf_iff_prefix]
  constructor
  · intro ⟨t, ht⟩
    refine ⟨String.ofList t, String.toList_inj.mp ?_⟩
    rw [String.toList_append, String.toList_ofList, ht]
  · intro ⟨rest, h⟩
    exact ⟨rest.toList, by rw [h, String.toList_append]⟩

theorem seedKinds_reserved (k : Kind) (h : isSeedKind k = true) : isReserved k = true := by
  rcases (isSeedKind_iff k).mp h with rfl | rfl <;> decide

theorem not_reserved_not_seed (k : Kind) (h : isReserved k = false) :
    isSeedKind k = false ∧ k ≠ kRetired ∧ k ≠ kLease := by
  have hs : isSeedKind k = false := by
    cases hk : isSeedKind k with
    | false => rfl
    | true =>
      rw [seedKinds_reserved k hk] at h
      contradiction
  refine ⟨hs, ?_, ?_⟩ <;>
    · intro heq
      rw [(isSeedKind_iff k).mpr (by simp [heq])] at hs
      contradiction

theorem init_vocab (t0 : Timestamp) :
    (GraphState.init t0).vocab =
      [{ eventId := 1, kind := kLease, action := .add, version := 1 },
       { eventId := 1, kind := kRetired, action := .add, version := 1 }] ∧
    (GraphState.init t0).vocabVersion = 1 ∧
    (GraphState.init t0).activeVocabulary = [kLease, kRetired] ∧
    (GraphState.init t0).changesAt 1 =
      [.vocab { eventId := 1, kind := kRetired, action := .add, version := 1 },
       .vocab { eventId := 1, kind := kLease, action := .add, version := 1 }] :=
  ⟨rfl, rfl, rfl, rfl⟩

theorem addKind_reserved_fails (s : GraphState) (now : Timestamp) (k : Kind)
    (h : isReserved k = true) :
    step s now (.addKind k) =
      .error (.invariantViolation "INVARIANT: kind name is reserved") := by
  simp [step, h]

theorem addKind_ok_iff (s : GraphState) (now : Timestamp) (k : Kind) :
    (∃ eid s', step s now (.addKind k) = .ok (eid, s')) ↔
      isReserved k = false ∧ s.kindExists k = false := by
  constructor
  · intro ⟨eid, s', h⟩
    unfold step at h
    dsimp only at h
    split at h; · contradiction
    next hres =>
      split at h; · contradiction
      split at h; · contradiction
      next hex =>
        exact ⟨by simpa using hres, by simpa using hex⟩
  · intro ⟨hres, hex⟩
    have hret : s.kindRetired k = false := by
      simp only [GraphState.kindExists, List.any_eq_false, beq_iff_eq] at hex
      simp only [GraphState.kindRetired, List.any_eq_false, Bool.and_eq_true, beq_iff_eq, not_and]
      exact fun v hv hk => absurd hk (hex v hv)
    simp [step, hres, hex, hret]

theorem addKind_ok_not_reserved (s s' : GraphState) (now : Timestamp) (k : Kind) (eid : EventId)
    (h : step s now (.addKind k) = .ok (eid, s')) :
    isReserved k = false ∧ isSeedKind k = false ∧ k ≠ kRetired ∧ k ≠ kLease := by
  have hres := ((addKind_ok_iff s now k).mp ⟨eid, s', h⟩).1
  exact ⟨hres, not_reserved_not_seed k hres⟩

def ReservedIsSeed (s : GraphState) : Prop :=
  ∀ v ∈ s.vocab, (isReserved v.kind = true ↔ isSeedKind v.kind = true)

theorem init_reservedIsSeed (t0 : Timestamp) : ReservedIsSeed (GraphState.init t0) := by
  intro v hv
  rw [(init_vocab t0).1] at hv
  simp only [List.mem_cons, List.not_mem_nil, or_false] at hv
  rcases hv with rfl | rfl <;> decide

theorem step_preserves_reservedIsSeed
    (s s' : GraphState) (now : Timestamp) (op : WriteOp) (eid : EventId)
    (hr : ReservedIsSeed s) (hstep : step s now op = .ok (eid, s')) : ReservedIsSeed s' := by
  cases op with
  | addKind k =>
    have ⟨hres, hseed, _, _⟩ := addKind_ok_not_reserved s s' now k eid hstep
    rw [ReservedIsSeed, (vocab_version_addKind s s' now k eid hstep).2.2]
    intro v hv
    rcases List.mem_cons.mp hv with rfl | hv'
    · simp [hres, hseed]
    · exact hr v hv'
  | retireKind k =>
    rw [ReservedIsSeed, (vocab_version_retireKind s s' now k eid hstep).2.2]
    intro v hv
    rcases List.mem_cons.mp hv with rfl | hv'
    · unfold step at hstep
      dsimp only at hstep
      split at hstep; · contradiction
      split at hstep; · contradiction
      next hex =>
        simp only [Bool.not_eq_true', Bool.not_eq_false, GraphState.kindExists, List.any_eq_true,
                   beq_iff_eq] at hex
        have ⟨w, hw, hwk⟩ := hex
        exact hwk ▸ hr w hw
    · exact hr v hv'
  | _ =>
    rw [ReservedIsSeed,
        vocab_untouched s s' now _ eid (by constructor <;> intro _ h <;> cases h) hstep]
    exact hr

theorem kindExists_reserved_iff_seed (s : GraphState) (hr : ReservedIsSeed s) (k : Kind)
    (h : s.kindExists k = true) : isReserved k = true ↔ isSeedKind k = true := by
  simp only [GraphState.kindExists, List.any_eq_true, beq_iff_eq] at h
  have ⟨v, hv, hk⟩ := h
  exact hk ▸ hr v hv

theorem reserved_kindActive_iff_seed (s : GraphState) (hwf : WellFormed s)
    (hr : ReservedIsSeed s) (k : Kind) (h : isReserved k = true) :
    s.kindActive k = true ↔ isSeedKind k = true := by
  constructor
  · intro hact
    simp only [GraphState.kindActive, Bool.and_eq_true] at hact
    exact (kindExists_reserved_iff_seed s hr k hact.1).mp h
  · intro hseed
    have ⟨hex, hret⟩ := hwf.seedLocked.1 k (by simpa [isSeedKind] using hseed)
    simp [GraphState.kindActive, hex, hret]

theorem retireKind_reserved_fails (s : GraphState) (hr : ReservedIsSeed s) (now : Timestamp)
    (k : Kind) (h : isReserved k = true) :
    step s now (.retireKind k) =
      .error (if isSeedKind k then .invariantViolation "INVARIANT: seed kind is permanently locked"
              else .notFound "NOT_FOUND: unknown kind") := by
  cases hseed : isSeedKind k with
  | true => simp [step, hseed]
  | false =>
    have hex : s.kindExists k = false := by
      cases hex : s.kindExists k with
      | false => rfl
      | true =>
        rw [(kindExists_reserved_iff_seed s hr k hex).mp h] at hseed
        contradiction
    simp [step, hseed, hex]

theorem step_keeps_reserved_rows
    (s s' : GraphState) (now : Timestamp) (op : WriteOp) (eid : EventId)
    (hr : ReservedIsSeed s) (hstep : step s now op = .ok (eid, s')) :
    (s'.vocab.filter fun v => isReserved v.kind) = s.vocab.filter fun v => isReserved v.kind := by
  cases op with
  | addKind k =>
    have hres := (addKind_ok_not_reserved s s' now k eid hstep).1
    rw [(vocab_version_addKind s s' now k eid hstep).2.2]
    exact List.filter_cons_of_neg (by simp [hres])
  | retireKind k =>
    have hres : isReserved k = false := by
      cases hres : isReserved k with
      | false => rfl
      | true =>
        rw [retireKind_reserved_fails s hr now k hres] at hstep
        contradiction
    rw [(vocab_version_retireKind s s' now k eid hstep).2.2]
    exact List.filter_cons_of_neg (by simp [hres])
  | _ =>
    rw [vocab_untouched s s' now _ eid (by constructor <;> intro _ h <;> cases h) hstep]

theorem recordNode_ok_iff (s s' : GraphState) (now : Timestamp) (nid : NodeId) (k : Kind)
    (val : Option String) (eid : EventId) :
    step s now (.recordNode nid k val) = .ok (eid, s') ↔
      s.kindActive k = true ∧ k ≠ kLease ∧ s.nodeRetired nid = false ∧
      (k = kRetired → s.nodeExists nid = true) ∧ (k = kRetired → val = none) ∧
      eid = s.lastEventId + 1 ∧
      s' = { s with
        events := nextEvent s now :: s.events
        nodes := { eventId := s.lastEventId + 1, nodeId := nid, kind := k, value := val }
          :: s.nodes } := by
  constructor
  · intro h
    unfold step at h
    dsimp only at h
    split at h; · contradiction
    next hact =>
      split at h; · contradiction
      next hlease =>
        split at h; · contradiction
        next hret =>
          split at h; · contradiction
          next hexists =>
            split at h; · contradiction
            next hval =>
              simp only [Except.ok.injEq, Prod.mk.injEq] at h
              rcases h with ⟨rfl, rfl⟩
              refine ⟨by simpa using hact, ?_, by simpa using hret, ?_, ?_, rfl, rfl⟩
              · intro hk
                exact hlease (by simp [hk])
              · intro hk
                subst hk
                cases hexn : s.nodeExists nid with
                | true => rfl
                | false =>
                  exact absurd (by simp [hexn]) hexists
              · intro hk
                simpa [hk] using hval
  · intro ⟨hact, hlease, hret, hexists, hval, he, hs⟩
    subst he hs
    by_cases hk : k = kRetired
    · subst hk
      have hnex : s.nodeExists nid = true := hexists rfl
      have hvaln : val = none := hval rfl
      have hnl : kRetired ≠ kLease := by decide
      simp [step, nextEvent, hact, hnl, hret, hnex, hvaln]
    · simp [step, nextEvent, hact, hlease, hret, hk]

theorem recordNode_user_kind_ok (s : GraphState) (now : Timestamp) (nid : NodeId) (k : Kind)
    (val : Option String) (hact : s.kindActive k = true) (hres : isReserved k = false)
    (hret : s.nodeRetired nid = false) :
    ∃ s', step s now (.recordNode nid k val) = .ok (s.lastEventId + 1, s') :=
  ⟨_, (recordNode_ok_iff s _ now nid k val _).mpr
    ⟨hact, (not_reserved_not_seed k hres).2.2, hret,
      fun hk => absurd hk (not_reserved_not_seed k hres).2.1,
      fun hk => absurd hk (not_reserved_not_seed k hres).2.1, rfl, rfl⟩⟩

theorem recordNode_lease_fails (s : GraphState) (now : Timestamp) (nid : NodeId)
    (val : Option String) (hact : s.kindActive kLease = true) :
    step s now (.recordNode nid kLease val) =
      .error (.invariantViolation "INVARIANT: flygraph:lease cannot label a node or an edge") := by
  simp [step, hact]

theorem recordNode_retire_unknown_fails (s : GraphState) (now : Timestamp) (nid : NodeId)
    (hact : s.kindActive kRetired = true) (hret : s.nodeRetired nid = false)
    (hex : s.nodeExists nid = false) :
    step s now (.recordNode nid kRetired none) =
      .error (.notFound "NOT_FOUND: cannot retire unknown node") := by
  have hlease : (kRetired == kLease) = false := by decide
  simp [step, hact, hlease, hret, hex]

theorem recordEdge_unretired_ok_iff (s s' : GraphState) (now : Timestamp) (x : EdgeId)
    (src dst : NodeId) (k : Kind) (eid : EventId) (hk : k ≠ kRetired) :
    step s now (.recordEdge x src dst k) = .ok (eid, s') ↔
      s.kindActive k = true ∧ k ≠ kLease ∧ s.edgeRetired x = false ∧
      s.nodeActive src = true ∧ s.nodeActive dst = true ∧
      (s.edgeExists x = false ∨ s.edgeEndpoints x = some (src, dst)) ∧
      eid = s.lastEventId + 1 ∧
      s' = { s with
        events := nextEvent s now :: s.events
        edges := { eventId := s.lastEventId + 1, edgeId := x, srcNodeId := src,
                   dstNodeId := dst, kind := k } :: s.edges } := by
  constructor
  · intro h
    unfold step at h
    dsimp only at h
    split at h; · contradiction
    next hact =>
      split at h; · contradiction
      next hlease =>
        split at h; · contradiction
        next hret =>
          split at h; · contradiction
          next hex =>
            split at h; · contradiction
            next hnr =>
              split at h; · contradiction
              next himm =>
                split at h
                · next hkr =>
                  simp only [Bool.and_eq_true, beq_iff_eq] at hkr
                  exact absurd hkr.1 hk
                · simp only [Except.ok.injEq, Prod.mk.injEq] at h
                  rcases h with ⟨rfl, rfl⟩
                  simp only [Bool.or_eq_true, Bool.not_eq_true', not_or, Bool.not_eq_false] at hex hnr
                  have hends : s.edgeExists x = false ∨ s.edgeEndpoints x = some (src, dst) := by
                    cases hf : s.edgeEndpoints x with
                    | none =>
                      left
                      cases hexists : s.edgeExists x with
                      | false => rfl
                      | true =>
                        simp only [GraphState.edgeExists, List.any_eq_true, beq_iff_eq] at hexists
                        have ⟨e, he, hid⟩ := hexists
                        simp [GraphState.edgeEndpoints, List.find?_eq_none] at hf
                        exact absurd hid (hf e he)
                    | some p =>
                      right
                      have hkeep : s.edgeEndpointsMismatch x src dst = false :=
                        Bool.eq_false_iff.mpr himm
                      simp [GraphState.edgeEndpointsMismatch, hf] at hkeep
                      cases p with
                      | mk esrc edst =>
                        cases hkeep with
                        | intro hsrc hdst =>
                          simp at hsrc hdst
                          simp [hsrc, hdst]
                  refine ⟨by simpa using hact, ?_, by simpa using hret, ?_, ?_, hends, rfl, rfl⟩
                  · intro heq
                    exact hlease (by simp [heq])
                  · simp [GraphState.nodeActive, hex.1, hnr.1]
                  · simp [GraphState.nodeActive, hex.2, hnr.2]
  · intro ⟨hact, hlease, hret, hsrc, hdst, hends, he, hs⟩
    subst he hs
    simp only [GraphState.nodeActive, Bool.and_eq_true, Bool.not_eq_true'] at hsrc hdst
    have himm : s.edgeEndpointsMismatch x src dst = false := by
      cases hf : s.edgeEndpoints x with
      | none => simp [GraphState.edgeEndpointsMismatch, hf]
      | some p =>
        cases p with
        | mk esrc edst =>
          rcases hends with hex | heq
          · have hnone : s.edgeEndpoints x = none := by
              simp only [GraphState.edgeEndpoints, GraphState.edgeExists, List.any_eq_false,
                beq_iff_eq] at hex ⊢
              simp [List.find?_eq_none]
              exact hex
            simp [hnone] at hf
          · have hp : (esrc, edst) = (src, dst) := Option.some.inj (hf.symm.trans heq)
            simp [Prod.mk.injEq] at hp
            simp [GraphState.edgeEndpointsMismatch, hf, hp.1, hp.2]
    have hunk : (k == kRetired && !s.edgeExists x) = false := by
      simp [hk]
    simp [step, nextEvent, hact, hlease, hret, hsrc.1, hsrc.2, hdst.1, hdst.2, himm, hunk]

theorem recordEdge_user_kind_ok (s : GraphState) (now : Timestamp) (x : EdgeId)
    (src dst : NodeId) (k : Kind) (hact : s.kindActive k = true) (hres : isReserved k = false)
    (hret : s.edgeRetired x = false) (hsrc : s.nodeActive src = true)
    (hdst : s.nodeActive dst = true)
    (hends : s.edgeExists x = false ∨ s.edgeEndpoints x = some (src, dst)) :
    ∃ s', step s now (.recordEdge x src dst k) = .ok (s.lastEventId + 1, s') :=
  ⟨_, (recordEdge_unretired_ok_iff s _ now x src dst k _ (not_reserved_not_seed k hres).2.1).mpr
    ⟨hact, (not_reserved_not_seed k hres).2.2, hret, hsrc, hdst, hends, rfl, rfl⟩⟩

theorem recordEdge_lease_fails (s : GraphState) (now : Timestamp) (eid : EdgeId)
    (src dst : NodeId) (hact : s.kindActive kLease = true) :
    step s now (.recordEdge eid src dst kLease) =
      .error (.invariantViolation "INVARIANT: flygraph:lease cannot label a node or an edge") := by
  simp [step, hact]

theorem addKind_then_recordNode (s s' : GraphState) (now now' : Timestamp) (k : Kind)
    (eid : EventId) (h : step s now (.addKind k) = .ok (eid, s')) (nid : NodeId)
    (val : Option String) (hret : s'.nodeRetired nid = false) :
    ∃ s'', step s' now' (.recordNode nid k val) = .ok (eid + 1, s'') := by
  have ⟨hres, _⟩ := addKind_ok_not_reserved s s' now k eid h
  have hex := ((addKind_ok_iff s now k).mp ⟨eid, s', h⟩).2
  have hvocab := (vocab_version_addKind s s' now k eid h).2.2
  have hact : s'.kindActive k = true := by
    simp only [GraphState.kindExists, List.any_eq_false, beq_iff_eq] at hex
    simp only [GraphState.kindActive, GraphState.kindExists, GraphState.kindRetired, hvocab,
               List.any_cons, beq_self_eq_true, Bool.true_or, Bool.true_and, Bool.not_eq_true',
               Bool.or_eq_false_iff, List.any_eq_false, Bool.and_eq_true,
               beq_iff_eq, not_and]
    exact ⟨by decide, fun v hv hk => absurd hk (hex v hv)⟩
  have ⟨s'', hs''⟩ := recordNode_user_kind_ok s' now' nid k val hact hres hret
  rw [(step_clock s s' now (.addKind k) eid h).1] at hs''
  exact ⟨s'', hs''⟩

def KeepsActive (s s' : GraphState) : Prop :=
  (∀ n, s.nodeActive n = true → s'.nodeActive n = true) ∧
  (∀ r ∈ s.activeNodes, r ∈ s'.activeNodes ∨
    ∃ r' ∈ s'.activeNodes, r'.nodeId = r.nodeId ∧ r'.kind = r.kind ∧ s'.nodes = r' :: s.nodes) ∧
  (∀ e ∈ s.activeEdges, e ∈ s'.activeEdges ∨
    ∃ e' ∈ s'.activeEdges, e'.edgeId = e.edgeId ∧ s'.edges = e' :: s.edges)

private theorem activeNodes_go_congr (s s' : GraphState)
    (h : ∀ n, s'.nodeRetired n = s.nodeRetired n) (seen : List (NodeId × Kind))
    (l : List NodeRow) :
    GraphState.activeNodes.go s' seen l = GraphState.activeNodes.go s seen l := by
  induction l generalizing seen with
  | nil => simp [GraphState.activeNodes.go]
  | cons x xs ih => simp only [GraphState.activeNodes.go, h, ih]

private theorem activeNodes_cons (s s' : GraphState) (row : NodeRow)
    (hn : s'.nodes = row :: s.nodes) (hret : ∀ n, s'.nodeRetired n = s.nodeRetired n)
    (hrow : s.nodeRetired row.nodeId = false) (r : NodeRow) :
    r ∈ s'.activeNodes ↔
      r = row ∨ (r ∈ s.activeNodes ∧ ¬(r.nodeId = row.nodeId ∧ r.kind = row.kind)) := by
  rw [activeNodes_exact, activeNodes_exact, hn, hret]
  by_cases hm : row.nodeId = r.nodeId ∧ row.kind = r.kind
  · rw [List.find?_cons_of_pos (by simp [hm])]
    constructor
    · intro ⟨h1, _⟩
      exact Or.inl (Option.some.inj h1).symm
    · intro h
      rcases h with rfl | ⟨_, hne⟩
      · exact ⟨rfl, hrow⟩
      · exact absurd ⟨hm.1.symm, hm.2.symm⟩ hne
  · rw [List.find?_cons_of_neg (by simpa using hm)]
    constructor
    · intro h
      exact Or.inr ⟨h, fun hc => hm ⟨hc.1.symm, hc.2.symm⟩⟩
    · intro h
      rcases h with rfl | ⟨h, _⟩
      · exact absurd ⟨rfl, rfl⟩ hm
      · exact h

private theorem activeEdges_mono (s s' : GraphState) (he : s'.edges = s.edges)
    (hna : ∀ n, s.nodeActive n = true → s'.nodeActive n = true) (r : EdgeRow)
    (h : r ∈ s.activeEdges) : r ∈ s'.activeEdges := by
  have ⟨hf, hret, hsrc, hdst⟩ := (activeEdges_exact s r).mp h
  refine (activeEdges_exact s' r).mpr ⟨he ▸ hf, ?_, hna _ hsrc, hna _ hdst⟩
  simpa [GraphState.edgeRetired, he] using hret

private theorem activeEdges_cons (s s' : GraphState) (row : EdgeRow)
    (he : s'.edges = row :: s.edges) (hk : row.kind ≠ kRetired)
    (hna : ∀ n, s'.nodeActive n = s.nodeActive n)
    (hret : s.edgeRetired row.edgeId = false)
    (hsrc : s.nodeActive row.srcNodeId = true) (hdst : s.nodeActive row.dstNodeId = true)
    (r : EdgeRow) :
    r ∈ s'.activeEdges ↔ r = row ∨ (r ∈ s.activeEdges ∧ r.edgeId ≠ row.edgeId) := by
  have hre : ∀ y, s'.edgeRetired y = s.edgeRetired y := by
    intro y
    simp [GraphState.edgeRetired, he, hk]
  rw [activeEdges_exact, activeEdges_exact, he, hre, hna, hna]
  by_cases hm : row.edgeId = r.edgeId
  · rw [List.find?_cons_of_pos (by simp [hm])]
    constructor
    · intro ⟨h1, _⟩
      exact Or.inl (Option.some.inj h1).symm
    · intro h
      rcases h with rfl | ⟨_, hne⟩
      · exact ⟨rfl, hret, hsrc, hdst⟩
      · exact absurd hm.symm hne
  · rw [List.find?_cons_of_neg (by simpa using hm)]
    constructor
    · intro h
      exact Or.inr ⟨h, fun hc => hm hc.symm⟩
    · intro h
      rcases h with rfl | ⟨h, _⟩
      · exact absurd rfl hm
      · exact h

theorem recordNode_unretired_activeNodes (s s' : GraphState) (now : Timestamp) (nid : NodeId)
    (k : Kind) (val : Option String) (eid : EventId)
    (h : step s now (.recordNode nid k val) = .ok (eid, s')) (hk : k ≠ kRetired) (r : NodeRow) :
    r ∈ s'.activeNodes ↔
      r = { eventId := eid, nodeId := nid, kind := k, value := val } ∨
      (r ∈ s.activeNodes ∧ ¬(r.nodeId = nid ∧ r.kind = k)) := by
  have ⟨_, _, hret, _, _, he, hs⟩ := (recordNode_ok_iff s s' now nid k val eid).mp h
  subst he hs
  exact activeNodes_cons s _ _ rfl (fun n => by simp [GraphState.nodeRetired, hk]) hret r

theorem recordNode_unretired_nodeActive (s s' : GraphState) (now : Timestamp) (nid : NodeId)
    (k : Kind) (val : Option String) (eid : EventId)
    (h : step s now (.recordNode nid k val) = .ok (eid, s')) (hk : k ≠ kRetired) :
    s'.nodeActive nid = true ∧ (∀ n, s'.nodeRetired n = s.nodeRetired n) ∧
      ∀ n, s.nodeActive n = true → s'.nodeActive n = true := by
  have ⟨_, _, hret, _, _, he, hs⟩ := (recordNode_ok_iff s s' now nid k val eid).mp h
  subst he hs
  have hre : ∀ n, ({ s with
      events := nextEvent s now :: s.events
      nodes := { eventId := s.lastEventId + 1, nodeId := nid, kind := k, value := val }
        :: s.nodes } : GraphState).nodeRetired n = s.nodeRetired n := by
    intro n
    simp [GraphState.nodeRetired, hk]
  refine ⟨?_, hre, ?_⟩
  · simp [GraphState.nodeActive, hre, hret, GraphState.nodeExists]
  · intro n hn
    simp only [GraphState.nodeActive, hre, Bool.and_eq_true] at hn ⊢
    refine ⟨?_, hn.2⟩
    simp only [GraphState.nodeExists, List.any_cons, Bool.or_eq_true]
    exact Or.inr hn.1

theorem recordNode_unretired_activeEdges (s s' : GraphState) (now : Timestamp) (nid : NodeId)
    (k : Kind) (val : Option String) (eid : EventId)
    (h : step s now (.recordNode nid k val) = .ok (eid, s')) (hk : k ≠ kRetired) (e : EdgeRow)
    (he : e ∈ s.activeEdges) : e ∈ s'.activeEdges := by
  have hna := (recordNode_unretired_nodeActive s s' now nid k val eid h hk).2.2
  have ⟨_, _, _, _, _, _, hs⟩ := (recordNode_ok_iff s s' now nid k val eid).mp h
  exact activeEdges_mono s s' (by rw [hs]) hna e he

theorem recordEdge_nodes_unchanged (s s' : GraphState) (now : Timestamp) (x : EdgeId)
    (src dst : NodeId) (k : Kind) (eid : EventId)
    (h : step s now (.recordEdge x src dst k) = .ok (eid, s')) :
    s'.nodes = s.nodes ∧ s'.activeNodes = s.activeNodes ∧
      ∀ n, s'.nodeActive n = s.nodeActive n := by
  have hn : s'.nodes = s.nodes := by
    unfold step at h
    dsimp only at h
    repeat (any_goals (first | contradiction | split at h))
    all_goals
      simp only [Except.ok.injEq, Prod.mk.injEq] at h
      rcases h with ⟨_, rfl⟩
      rfl
  have hre : ∀ n, s'.nodeRetired n = s.nodeRetired n := by
    intro n
    simp [GraphState.nodeRetired, hn]
  refine ⟨hn, ?_, ?_⟩
  · unfold GraphState.activeNodes
    rw [hn]
    exact activeNodes_go_congr s s' hre [] s.nodes
  · intro n
    simp [GraphState.nodeActive, GraphState.nodeExists, hre, hn]

theorem recordEdge_unretired_activeEdges (s s' : GraphState) (now : Timestamp) (x : EdgeId)
    (src dst : NodeId) (k : Kind) (eid : EventId)
    (h : step s now (.recordEdge x src dst k) = .ok (eid, s')) (hk : k ≠ kRetired) (r : EdgeRow) :
    r ∈ s'.activeEdges ↔
      r = { eventId := eid, edgeId := x, srcNodeId := src, dstNodeId := dst, kind := k } ∨
      (r ∈ s.activeEdges ∧ r.edgeId ≠ x) := by
  have hna := (recordEdge_nodes_unchanged s s' now x src dst k eid h).2.2
  have ⟨_, _, hret, hsrc, hdst, _, he, hs⟩ :=
    (recordEdge_unretired_ok_iff s s' now x src dst k eid hk).mp h
  subst he
  exact activeEdges_cons s s' _ (by rw [hs]) hk hna hret hsrc hdst r

theorem recordEdge_unretired_edgeById (s s' : GraphState) (now : Timestamp) (x : EdgeId)
    (src dst : NodeId) (k : Kind) (eid : EventId)
    (h : step s now (.recordEdge x src dst k) = .ok (eid, s')) (hk : k ≠ kRetired) :
    s'.edgeById x =
      some { eventId := eid, edgeId := x, srcNodeId := src, dstNodeId := dst, kind := k } :=
  (edgeById_exact s' x _).mpr
    ⟨(recordEdge_unretired_activeEdges s s' now x src dst k eid h hk _).mpr (Or.inl rfl), rfl⟩

theorem recordNode_unretired_keepsActive (s s' : GraphState) (now : Timestamp) (nid : NodeId)
    (k : Kind) (val : Option String) (eid : EventId)
    (h : step s now (.recordNode nid k val) = .ok (eid, s')) (hk : k ≠ kRetired) :
    KeepsActive s s' := by
  have ⟨_, _, hna⟩ := recordNode_unretired_nodeActive s s' now nid k val eid h hk
  have ⟨_, _, _, _, _, heid, hs⟩ := (recordNode_ok_iff s s' now nid k val eid).mp h
  refine ⟨hna, ?_, ?_⟩
  · intro r hr
    by_cases hm : r.nodeId = nid ∧ r.kind = k
    · exact Or.inr ⟨{ eventId := eid, nodeId := nid, kind := k, value := val },
        (recordNode_unretired_activeNodes s s' now nid k val eid h hk _).mpr (Or.inl rfl),
        hm.1.symm, hm.2.symm, by rw [hs, heid]⟩
    · exact Or.inl ((recordNode_unretired_activeNodes s s' now nid k val eid h hk r).mpr
        (Or.inr ⟨hr, hm⟩))
  · intro e he
    exact Or.inl (recordNode_unretired_activeEdges s s' now nid k val eid h hk e he)

theorem recordEdge_unretired_keepsActive (s s' : GraphState) (now : Timestamp) (x : EdgeId)
    (src dst : NodeId) (k : Kind) (eid : EventId)
    (h : step s now (.recordEdge x src dst k) = .ok (eid, s')) (hk : k ≠ kRetired) :
    KeepsActive s s' := by
  have ⟨_, han, hna⟩ := recordEdge_nodes_unchanged s s' now x src dst k eid h
  have ⟨_, _, _, _, _, _, heid, hs⟩ := (recordEdge_unretired_ok_iff s s' now x src dst k eid hk).mp h
  refine ⟨fun n hn => (hna n).trans hn, fun r hr => Or.inl (han ▸ hr), ?_⟩
  intro e he
  by_cases hid : e.edgeId = x
  · exact Or.inr ⟨{ eventId := eid, edgeId := x, srcNodeId := src, dstNodeId := dst, kind := k },
      (recordEdge_unretired_activeEdges s s' now x src dst k eid h hk _).mpr (Or.inl rfl),
      hid.symm, by rw [hs, heid]⟩
  · exact Or.inl ((recordEdge_unretired_activeEdges s s' now x src dst k eid h hk e).mpr
      (Or.inr ⟨he, hid⟩))

theorem recordNode_user_kind_keepsActive (s s' : GraphState) (now : Timestamp) (nid : NodeId)
    (k : Kind) (val : Option String) (eid : EventId)
    (h : step s now (.recordNode nid k val) = .ok (eid, s')) (hres : isReserved k = false) :
    KeepsActive s s' :=
  recordNode_unretired_keepsActive s s' now nid k val eid h (not_reserved_not_seed k hres).2.1

theorem recordEdge_user_kind_keepsActive (s s' : GraphState) (now : Timestamp) (x : EdgeId)
    (src dst : NodeId) (k : Kind) (eid : EventId)
    (h : step s now (.recordEdge x src dst k) = .ok (eid, s')) (hres : isReserved k = false) :
    KeepsActive s s' :=
  recordEdge_unretired_keepsActive s s' now x src dst k eid h (not_reserved_not_seed k hres).2.1

theorem recordNode_tombstones_iff (s s' : GraphState) (now : Timestamp) (nid : NodeId)
    (k : Kind) (val : Option String) (eid : EventId)
    (h : step s now (.recordNode nid k val) = .ok (eid, s')) :
    s'.nodeActive nid = false ↔ k = kRetired := by
  constructor
  · intro hna
    by_cases hk : k = kRetired
    · exact hk
    · rw [(recordNode_unretired_nodeActive s s' now nid k val eid h hk).1] at hna
      contradiction
  · intro hk
    have ⟨_, _, _, _, _, _, hs⟩ := (recordNode_ok_iff s s' now nid k val eid).mp h
    simp [GraphState.nodeActive, GraphState.nodeRetired, hs, hk]

theorem recordEdge_tombstones_iff (s s' : GraphState) (now : Timestamp) (x : EdgeId)
    (src dst : NodeId) (k : Kind) (eid : EventId)
    (h : step s now (.recordEdge x src dst k) = .ok (eid, s')) :
    s'.edgeById x = none ↔ k = kRetired := by
  constructor
  · intro hnone
    by_cases hk : k = kRetired
    · exact hk
    · rw [recordEdge_unretired_edgeById s s' now x src dst k eid h hk] at hnone
      contradiction
  · intro hk
    have hedges : s'.edges =
        { eventId := eid, edgeId := x, srcNodeId := src, dstNodeId := dst, kind := k }
          :: s.edges := by
      unfold step at h
      dsimp only at h
      repeat (any_goals (first | contradiction | split at h))
      all_goals
        simp only [Except.ok.injEq, Prod.mk.injEq] at h
        rcases h with ⟨rfl, rfl⟩
        rfl
    have hret : s'.edgeRetired x = true := by
      simp [GraphState.edgeRetired, hedges, hk]
    rw [edgeById_eq_none_iff]
    intro r hr hid
    rw [← hid, ((activeEdges_exact s' r).mp hr).2.1] at hret
    contradiction

theorem keepsActive_carries (s s' : GraphState) (h : KeepsActive s s') (n : NodeId) (k : Kind)
    (hc : s.carries n k = true) : s'.carries n k = true := by
  simp only [GraphState.carries, List.any_eq_true, Bool.and_eq_true, beq_iff_eq] at hc ⊢
  have ⟨r, hr, hid, hk⟩ := hc
  rcases h.2.1 r hr with hr' | ⟨r', hr', hid', hk', _⟩
  · exact ⟨r, hr', hid, hk⟩
  · exact ⟨r', hr', hid'.trans hid, hk'.trans hk⟩

theorem keepsActive_edge_ids (s s' : GraphState) (h : KeepsActive s s') (e : EdgeRow)
    (he : e ∈ s.activeEdges) : ∃ e' ∈ s'.activeEdges, e'.edgeId = e.edgeId := by
  rcases h.2.2 e he with he' | ⟨e', he', hid, _⟩
  · exact ⟨e, he', rfl⟩
  · exact ⟨e', he', hid⟩

theorem keepsActive_unwritten (s s' : GraphState) (h : KeepsActive s s') :
    (s'.nodes = s.nodes → ∀ r ∈ s.activeNodes, r ∈ s'.activeNodes) ∧
    (s'.edges = s.edges → ∀ e ∈ s.activeEdges, e ∈ s'.activeEdges) := by
  constructor
  · intro hn r hr
    rcases h.2.1 r hr with hr' | ⟨r', _, _, _, hcons⟩
    · exact hr'
    · exact absurd (hcons.symm.trans hn) (List.cons_ne_self r' s.nodes)
  · intro he e hm
    rcases h.2.2 e hm with hm' | ⟨e', _, _, hcons⟩
    · exact hm'
    · exact absurd (hcons.symm.trans he) (List.cons_ne_self e' s.edges)

private theorem keepsActive_of_same_rows (s s' : GraphState) (hn : s'.nodes = s.nodes)
    (he : s'.edges = s.edges) : KeepsActive s s' := by
  have hre : ∀ n, s'.nodeRetired n = s.nodeRetired n := by
    intro n
    simp [GraphState.nodeRetired, hn]
  have hna : ∀ n, s'.nodeActive n = s.nodeActive n := by
    intro n
    simp [GraphState.nodeActive, GraphState.nodeExists, hre, hn]
  have han : s'.activeNodes = s.activeNodes := by
    unfold GraphState.activeNodes
    rw [hn]
    exact activeNodes_go_congr s s' hre [] s.nodes
  exact ⟨fun n h => (hna n).trans h, fun r hr => Or.inl (han ▸ hr),
    fun e hm => Or.inl (activeEdges_mono s s' he (fun n h => (hna n).trans h) e hm)⟩

theorem step_keepsActive (s s' : GraphState) (now : Timestamp) (op : WriteOp) (eid : EventId)
    (hop : (∀ nid val, op ≠ .recordNode nid kRetired val) ∧
      (∀ x src dst, op ≠ .recordEdge x src dst kRetired))
    (h : step s now op = .ok (eid, s')) : KeepsActive s s' := by
  cases op with
  | recordNode nid k val =>
    exact recordNode_unretired_keepsActive s s' now nid k val eid h
      (fun hk => hop.1 nid val (by rw [hk]))
  | recordEdge x src dst k =>
    exact recordEdge_unretired_keepsActive s s' now x src dst k eid h
      (fun hk => hop.2 x src dst (by rw [hk]))
  | _ =>
    apply keepsActive_of_same_rows
    all_goals
      unfold step at h
      dsimp only at h
      repeat (any_goals (first | contradiction | split at h))
      all_goals
        simp only [Except.ok.injEq, Prod.mk.injEq] at h
        rcases h with ⟨_, rfl⟩
        rfl

theorem recordEdge_unretired_neighbours (s s' : GraphState) (now : Timestamp) (x : EdgeId)
    (src dst : NodeId) (k : Kind) (eid : EventId)
    (h : step s now (.recordEdge x src dst k) = .ok (eid, s')) (hk : k ≠ kRetired) (n : NodeId)
    (r : EdgeRow) :
    (r ∈ s'.edgesFrom n ↔
      (r = { eventId := eid, edgeId := x, srcNodeId := src, dstNodeId := dst, kind := k } ∧
        src = n) ∨ (r ∈ s.edgesFrom n ∧ r.edgeId ≠ x)) ∧
    (r ∈ s'.edgesTo n ↔
      (r = { eventId := eid, edgeId := x, srcNodeId := src, dstNodeId := dst, kind := k } ∧
        dst = n) ∨ (r ∈ s.edgesTo n ∧ r.edgeId ≠ x)) := by
  have hex := recordEdge_unretired_activeEdges s s' now x src dst k eid h hk r
  simp only [edgesFrom_exact, edgesTo_exact, hex]
  constructor
  · constructor
    · intro ⟨hm, hn⟩
      rcases hm with rfl | ⟨hm, hid⟩
      · exact Or.inl ⟨rfl, hn⟩
      · exact Or.inr ⟨⟨hm, hn⟩, hid⟩
    · intro hm
      rcases hm with ⟨rfl, hn⟩ | ⟨⟨hm, hn⟩, hid⟩
      · exact ⟨Or.inl rfl, hn⟩
      · exact ⟨Or.inr ⟨hm, hid⟩, hn⟩
  · constructor
    · intro ⟨hm, hn⟩
      rcases hm with rfl | ⟨hm, hid⟩
      · exact Or.inl ⟨rfl, hn⟩
      · exact Or.inr ⟨⟨hm, hn⟩, hid⟩
    · intro hm
      rcases hm with ⟨rfl, hn⟩ | ⟨⟨hm, hn⟩, hid⟩
      · exact ⟨Or.inl rfl, hn⟩
      · exact ⟨Or.inr ⟨hm, hid⟩, hn⟩

theorem step_keeps_lease_reads (s s' : GraphState) (now : Timestamp) (op : WriteOp)
    (eid : EventId) (h : step s now op = .ok (eid, s')) (hc : s'.claims = s.claims)
    (hn : s'.nodes = s.nodes) :
    (∀ t, s'.activeClaims t = s.activeClaims (maxTs now t)) ∧
    (∀ n t, s'.leaseOn n t = s.leaseOn n (maxTs now t)) ∧
    (∀ n t, s'.nodeHasActiveClaim n t = s.nodeHasActiveClaim n (maxTs now t)) ∧
    s'.activeClaims s'.lastRecordedAt = s.activeClaims (maxTs s.lastRecordedAt now) := by
  have hclock := (step_clock s s' now op eid h).2
  have hact : ∀ t, s'.activeClaims t = s.activeClaims (maxTs now t) :=
    fun t => activeClaims_same_claims s s' now t hc hn hclock
  refine ⟨hact, ?_, ?_, ?_⟩
  · intro n t
    simp only [GraphState.leaseOn, hact]
  · intro n t
    simp only [GraphState.nodeHasActiveClaim, hact]
  · rw [hact, hclock, maxTs_eq_right (le_maxTs_right s.lastRecordedAt now)]

theorem step_keeps_lease_reads_at_or_after (s s' : GraphState) (now : Timestamp)
    (op : WriteOp) (eid : EventId) (h : step s now op = .ok (eid, s'))
    (hc : s'.claims = s.claims) (hnodes : s'.nodes = s.nodes) (t : Timestamp) (ht : now ≤ t) :
    s'.activeClaims t = s.activeClaims t ∧
    (∀ n, s'.leaseOn n t = s.leaseOn n t) ∧
    (∀ n, s'.nodeHasActiveClaim n t = s.nodeHasActiveClaim n t) := by
  have ⟨ha, hl, hn, _⟩ := step_keeps_lease_reads s s' now op eid h hc hnodes
  have hmax : maxTs now t = t := maxTs_eq_right ht
  refine ⟨?_, ?_, ?_⟩
  · rw [ha t, hmax]
  · intro n
    rw [hl n t, hmax]
  · intro n
    rw [hn n t, hmax]

theorem step_keeps_lease_reads_of_clock_kept (s s' : GraphState) (now : Timestamp)
    (op : WriteOp) (eid : EventId) (h : step s now op = .ok (eid, s'))
    (hc : s'.claims = s.claims) (hnodes : s'.nodes = s.nodes) (hnow : now ≤ s.lastRecordedAt) :
    (∀ t, s'.activeClaims t = s.activeClaims t) ∧
    (∀ n t, s'.leaseOn n t = s.leaseOn n t) ∧
    (∀ n t, s'.nodeHasActiveClaim n t = s.nodeHasActiveClaim n t) := by
  have ⟨ha, _, _, _⟩ := step_keeps_lease_reads s s' now op eid h hc hnodes
  have hact : ∀ t, s'.activeClaims t = s.activeClaims t := by
    intro t
    rw [ha t, activeClaims_clamp s (maxTs now t), ← maxTs_assoc, maxTs_eq_left hnow,
      ← activeClaims_clamp]
  refine ⟨hact, ?_, ?_⟩
  · intro n t
    simp only [GraphState.leaseOn, hact]
  · intro n t
    simp only [GraphState.nodeHasActiveClaim, hact]

theorem step_keeps_unclaimedNodes (s s' : GraphState) (now : Timestamp) (op : WriteOp)
    (eid : EventId) (h : step s now op = .ok (eid, s')) (hn : s'.nodes = s.nodes)
    (hc : s'.claims = s.claims) (allOf noneOf : List Kind) (t : Timestamp) (limit : Nat) :
    s'.unclaimedNodes allOf noneOf t limit =
      s.unclaimedNodes allOf noneOf (maxTs now t) limit := by
  have hheld := (step_keeps_lease_reads s s' now op eid h hc hn).2.2.1
  have hre : ∀ n, s'.nodeRetired n = s.nodeRetired n := by
    intro n
    simp only [GraphState.nodeRetired, hn]
  have hna : ∀ n, s'.nodeActive n = s.nodeActive n := by
    intro n
    simp only [GraphState.nodeActive, GraphState.nodeExists, hre, hn]
  have han : s'.activeNodes = s.activeNodes := by
    unfold GraphState.activeNodes
    rw [hn]
    exact activeNodes_go_congr s s' hre [] s.nodes
  have hcar : ∀ n, s'.carries n = s.carries n := by
    intro n
    funext k
    simp only [GraphState.carries, han]
  have hby : s'.nodeById = s.nodeById := by
    funext n
    simp only [GraphState.nodeById, han]
  simp only [GraphState.unclaimedNodes, GraphState.matchesKinds, hn, hna, hcar, hheld, hby]

theorem recordNode_untouched (s s' : GraphState) (now : Timestamp) (nid : NodeId) (k : Kind)
    (val : Option String) (eid : EventId)
    (h : step s now (.recordNode nid k val) = .ok (eid, s')) :
    s'.vocab = s.vocab ∧ s'.edges = s.edges ∧ s'.claims = s.claims := by
  have ⟨_, _, _, _, _, _, hs⟩ := (recordNode_ok_iff s s' now nid k val eid).mp h
  exact ⟨by rw [hs], by rw [hs], by rw [hs]⟩

theorem recordEdge_untouched (s s' : GraphState) (now : Timestamp) (x : EdgeId)
    (src dst : NodeId) (k : Kind) (eid : EventId)
    (h : step s now (.recordEdge x src dst k) = .ok (eid, s')) :
    s'.vocab = s.vocab ∧ s'.nodes = s.nodes ∧ s'.claims = s.claims ∧
    (∀ t, s'.activeClaims t = s.activeClaims (maxTs now t)) ∧
    (∀ n t, s'.leaseOn n t = s.leaseOn n (maxTs now t)) ∧
    (∀ n t, s'.nodeHasActiveClaim n t = s.nodeHasActiveClaim n (maxTs now t)) ∧
    s'.activeClaims s'.lastRecordedAt = s.activeClaims (maxTs s.lastRecordedAt now) := by
  have hrows : s'.vocab = s.vocab ∧ s'.nodes = s.nodes ∧ s'.claims = s.claims := by
    have h' := h
    unfold step at h'
    dsimp only at h'
    repeat (any_goals (first | contradiction | split at h'))
    all_goals
      simp only [Except.ok.injEq, Prod.mk.injEq] at h'
      rcases h' with ⟨_, rfl⟩
      exact ⟨rfl, rfl, rfl⟩
  exact ⟨hrows.1, hrows.2.1, hrows.2.2,
    step_keeps_lease_reads s s' now _ eid h hrows.2.2 hrows.2.1⟩

theorem recordEdge_unclaimedNodes (s s' : GraphState) (now : Timestamp) (x : EdgeId)
    (src dst : NodeId) (k : Kind) (eid : EventId)
    (h : step s now (.recordEdge x src dst k) = .ok (eid, s')) (allOf noneOf : List Kind)
    (t : Timestamp) (limit : Nat) :
    s'.unclaimedNodes allOf noneOf t limit =
      s.unclaimedNodes allOf noneOf (maxTs now t) limit :=
  have hrows := recordEdge_untouched s s' now x src dst k eid h
  step_keeps_unclaimedNodes s s' now _ eid h hrows.2.1 hrows.2.2.1 allOf noneOf t limit

theorem step_keeps_recordedAt (s s' : GraphState) (now : Timestamp) (op : WriteOp)
    (eid : EventId) (hn : NoDuplicateRows s) (h : step s now op = .ok (eid, s')) (c : Change)
    (hc : s.hasChange c) : s'.recordedAt c.eventId = s.recordedAt c.eventId := by
  have ⟨_, hev⟩ := step_event_id_and_clock s s' now op eid h
  have hfind : (nextEvent s now :: s.events).find? (fun e => e.eventId == c.eventId) =
      s.events.find? (fun e => e.eventId == c.eventId) := by
    apply List.find?_cons_of_neg
    simp only [nextEvent, beq_iff_eq]
    exact fun heq => Nat.not_succ_le_self _ (heq ▸ hn.bounded c hc)
  simp only [GraphState.recordedAt, hev, hfind]

theorem step_keeps_claimHistory (s s' : GraphState) (now : Timestamp) (op : WriteOp)
    (eid : EventId) (hn : NoDuplicateRows s) (h : step s now op = .ok (eid, s'))
    (hc : s'.claims = s.claims) (n : NodeId) : s'.claimHistory n = s.claimHistory n := by
  simp only [GraphState.claimHistory, hc]
  apply List.map_congr_left
  intro c hm
  have hrec : s'.recordedAt c.eventId = s.recordedAt c.eventId :=
    step_keeps_recordedAt s s' now op eid hn h (.claim c) (List.mem_filter.mp hm).1
  rw [hrec]

def LeaseIdsUnique (s : GraphState) : Prop :=
  ∀ c ∈ s.claims, c.kind = kLease → s.claimLease c.claimId = some c

theorem init_leaseIdsUnique (t0 : Timestamp) : LeaseIdsUnique (GraphState.init t0) := by
  intro c hc
  simp [GraphState.init] at hc

theorem step_preserves_leaseIdsUnique
    (s s' : GraphState) (now : Timestamp) (op : WriteOp) (eid : EventId)
    (hu : LeaseIdsUnique s) (hstep : step s now op = .ok (eid, s')) : LeaseIdsUnique s' := by
  unfold step at hstep
  cases op with

  | acquireClaim nid holder exp cid =>
    dsimp only at hstep
    split at hstep; · contradiction
    split at hstep; · contradiction
    split at hstep; · contradiction
    next hfresh =>
      split at hstep; · contradiction
      split at hstep; · contradiction
      simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
      rcases hstep with ⟨rfl, rfl⟩
      intro c hc hk
      unfold GraphState.claimLease
      rcases List.mem_cons.mp hc with rfl | hcm
      · exact List.find?_cons_of_pos (by simp [kLease])
      · have hne : cid ≠ c.claimId := by
          intro heq
          apply hfresh
          simp only [GraphState.claimExists, List.any_eq_true, beq_iff_eq]
          exact ⟨c, hcm, heq.symm⟩
        rw [List.find?_cons_of_neg (by simp [hne])]
        exact hu c hcm hk

  | retireClaim cid =>
    dsimp only at hstep
    split at hstep; · contradiction
    split at hstep; · contradiction
    simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
    rcases hstep with ⟨rfl, rfl⟩
    intro c hc hk
    unfold GraphState.claimLease
    rcases List.mem_cons.mp hc with rfl | hcm
    · simp [kRetired, kLease] at hk
    · rw [List.find?_cons_of_neg (by simp [kRetired, kLease])]
      exact hu c hcm hk

  | transferClaim oldCid newHolder newExp newCid =>
    dsimp only at hstep
    split at hstep; · contradiction
    split at hstep; · contradiction
    split at hstep; · contradiction
    split at hstep; · contradiction
    split at hstep; · contradiction
    next hfresh =>
      split at hstep; · contradiction
      simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
      rcases hstep with ⟨rfl, rfl⟩
      intro c hc hk
      unfold GraphState.claimLease
      rcases List.mem_cons.mp hc with rfl | hmem
      · exact List.find?_cons_of_pos (by simp [kLease])
      · rcases List.mem_cons.mp hmem with rfl | hcm
        · simp [kRetired, kLease] at hk
        · have hne : newCid ≠ c.claimId := by
            intro heq
            apply hfresh
            simp only [Bool.or_eq_true, GraphState.claimExists, List.any_eq_true, beq_iff_eq]
            exact Or.inl ⟨c, hcm, heq.symm⟩
          rw [List.find?_cons_of_neg (by simp [hne]),
              List.find?_cons_of_neg (by simp [kRetired, kLease])]
          exact hu c hcm hk

  | _ =>
    dsimp only at hstep
    repeat (any_goals (first | contradiction | split at hstep))
    all_goals
      simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
      rcases hstep with ⟨rfl, rfl⟩
      exact hu

theorem activeClaims_iff_transfer_ok (s : GraphState) (hu : LeaseIdsUnique s)
    (now : Timestamp) (c : ClaimRow) (newHolder : String) (newExp : Timestamp)
    (newCid : ClaimId) (hrow : c ∈ s.claims) (hkind : c.kind = kLease)
    (hnode : s.nodeRetired c.nodeId = false) (hfresh : s.claimExists newCid = false)
    (hexp : maxTs s.lastRecordedAt now < newExp) :
    c ∈ s.activeClaims now ↔
      ∃ s', step s now (.transferClaim c.claimId newHolder newExp newCid) =
        .ok (s.lastEventId + 1, s') := by
  rw [← transferClaim_ok_iff_active s now c.claimId newHolder newExp newCid hfresh hexp]
  have hlease := hu c hrow hkind
  constructor
  · intro hact
    exact ⟨c, hlease, hact, hnode⟩
  · intro ⟨c', hlease', hact, _⟩
    rw [hlease] at hlease'
    exact Option.some.inj hlease' ▸ hact

inductive Reachable : GraphState → Prop where
  | init (t0 : Timestamp) : Reachable (GraphState.init t0)
  | step (s s' : GraphState) (now : Timestamp) (op : WriteOp) (eid : EventId)
      (hs : Reachable s) (hstep : step s now op = .ok (eid, s')) : Reachable s'

theorem reachable_wellFormed (s : GraphState) (h : Reachable s) : WellFormed s := by
  induction h with
  | init t0 => exact init_wellFormed t0
  | step s s' now op eid _ hstep ih => exact step_preserves_wellFormed s s' now op eid ih hstep

theorem reachable_latestRows (s : GraphState) (h : Reachable s) : LatestRows s := by
  induction h with
  | init t0 => exact init_latestRows t0
  | step s s' now op eid _ hstep ih => exact step_preserves_latestRows s s' now op eid ih hstep

theorem reachable_leaseIdsUnique (s : GraphState) (h : Reachable s) : LeaseIdsUnique s := by
  induction h with
  | init t0 => exact init_leaseIdsUnique t0
  | step s s' now op eid _ hstep ih =>
    exact step_preserves_leaseIdsUnique s s' now op eid ih hstep

theorem reachable_one_lease_per_node (s : GraphState) (h : Reachable s) (now : Timestamp)
    (c1 c2 : ClaimRow) (h1 : c1 ∈ s.activeClaims now) (h2 : c2 ∈ s.activeClaims now)
    (hnode : c1.nodeId = c2.nodeId) : c1 = c2 :=
  active_lease_unique_per_node s (reachable_latestRows s h).activeLease now c1 c2 h1 h2 hnode

theorem reachable_leaseOn_iff_active (s : GraphState) (h : Reachable s) (now : Timestamp)
    (c : ClaimRow) : s.leaseOn c.nodeId now = some c ↔ c ∈ s.activeClaims now :=
  ⟨fun hl => (leaseOn_some s c.nodeId now c hl).1,
   leaseOn_is_the_active_lease s (reachable_latestRows s h).activeLease now c⟩

theorem reachable_activeClaims_iff_transfer_ok (s : GraphState) (h : Reachable s)
    (now : Timestamp) (c : ClaimRow) (newHolder : String) (newExp : Timestamp)
    (newCid : ClaimId) (hrow : c ∈ s.claims) (hkind : c.kind = kLease)
    (hnode : s.nodeRetired c.nodeId = false) (hfresh : s.claimExists newCid = false)
    (hexp : maxTs s.lastRecordedAt now < newExp) :
    c ∈ s.activeClaims now ↔
      ∃ s', step s now (.transferClaim c.claimId newHolder newExp newCid) =
        .ok (s.lastEventId + 1, s') :=
  activeClaims_iff_transfer_ok s (reachable_leaseIdsUnique s h) now c newHolder newExp newCid
    hrow hkind hnode hfresh hexp

theorem reachable_transfer_ok_iff (s : GraphState) (h : Reachable s) (now : Timestamp)
    (oldCid : ClaimId) (newHolder : String) (newExp : Timestamp) (newCid : ClaimId)
    (hfresh : s.claimExists newCid = false) (hexp : maxTs s.lastRecordedAt now < newExp) :
    (∃ c, c ∈ s.activeClaims now ∧ c.claimId = oldCid ∧ s.nodeRetired c.nodeId = false) ↔
      ∃ s', step s now (.transferClaim oldCid newHolder newExp newCid) =
        .ok (s.lastEventId + 1, s') := by
  rw [← transferClaim_ok_iff_active s now oldCid newHolder newExp newCid hfresh hexp]
  constructor
  · intro ⟨c, hact, hid, hnode⟩
    have ha := (activeClaims_exact s now c).mp hact
    have hlease := reachable_leaseIdsUnique s h c ha.1 ha.2.1
    rw [hid] at hlease
    exact ⟨c, hlease, hact, hnode⟩
  · intro ⟨c, hlease, hact, hnode⟩
    have ⟨_, hpred⟩ := find?_eq_some_mem_and_pred hlease
    simp only [Bool.and_eq_true, beq_iff_eq] at hpred
    exact ⟨c, hact, hpred.1, hnode⟩

theorem reachable_eventsMatchRows (s : GraphState) (h : Reachable s) : EventsMatchRows s := by
  induction h with
  | init t0 => exact init_eventsMatchRows t0
  | step s s' now op eid _ hstep ih =>
    exact step_preserves_eventsMatchRows s s' now op eid ih hstep

theorem reachable_noDuplicateRows (s : GraphState) (h : Reachable s) : NoDuplicateRows s := by
  induction h with
  | init t0 => exact init_noDuplicateRows t0
  | step s s' now op eid _ hstep ih =>
    exact step_preserves_noDuplicateRows s s' now op eid ih hstep

theorem reachable_reservedIsSeed (s : GraphState) (h : Reachable s) : ReservedIsSeed s := by
  induction h with
  | init t0 => exact init_reservedIsSeed t0
  | step s s' now op eid _ hstep ih =>
    exact step_preserves_reservedIsSeed s s' now op eid ih hstep

theorem reachable_kindExists_reserved_iff_seed (s : GraphState) (h : Reachable s) (k : Kind)
    (hk : s.kindExists k = true) : isReserved k = true ↔ isSeedKind k = true :=
  kindExists_reserved_iff_seed s (reachable_reservedIsSeed s h) k hk

theorem reachable_reserved_kindActive_iff_seed (s : GraphState) (h : Reachable s) (k : Kind)
    (hk : isReserved k = true) : s.kindActive k = true ↔ isSeedKind k = true :=
  reserved_kindActive_iff_seed s (reachable_wellFormed s h) (reachable_reservedIsSeed s h) k hk

theorem reachable_reserved_rows (s : GraphState) (h : Reachable s) :
    (s.vocab.filter fun v => isReserved v.kind) =
      [{ eventId := 1, kind := kLease, action := .add, version := 1 },
       { eventId := 1, kind := kRetired, action := .add, version := 1 }] := by
  induction h with
  | init t0 => rfl
  | step s s' now op eid hs hstep ih =>
    rw [step_keeps_reserved_rows s s' now op eid (reachable_reservedIsSeed s hs) hstep]
    exact ih

theorem addKind_result (s : GraphState) (now : Timestamp) (k : Kind) :
    step s now (.addKind k) =
      if isReserved k then
        .error (.invariantViolation "INVARIANT: kind name is reserved")
      else if s.kindRetired k then
        .error (.invariantViolation "INVARIANT: cannot re-add retired kind")
      else if s.kindExists k then
        .error (.invariantViolation "INVARIANT: kind already exists")
      else
        .ok (s.lastEventId + 1, { s with
          events := nextEvent s now :: s.events
          vocab := { eventId := s.lastEventId + 1, kind := k, action := .add,
                     version := s.vocabVersion + 1 } :: s.vocab }) :=
  rfl

theorem addKind_retired_fails (s : GraphState) (now : Timestamp) (k : Kind)
    (hres : isReserved k = false) (hret : s.kindRetired k = true) :
    step s now (.addKind k) =
      .error (.invariantViolation "INVARIANT: cannot re-add retired kind") := by
  simp [addKind_result, hres, hret]

theorem addKind_existing_fails (s : GraphState) (now : Timestamp) (k : Kind)
    (hres : isReserved k = false) (hret : s.kindRetired k = false)
    (hex : s.kindExists k = true) :
    step s now (.addKind k) =
      .error (.invariantViolation "INVARIANT: kind already exists") := by
  simp [addKind_result, hres, hret, hex]

theorem retireKind_ok_iff (s : GraphState) (now : Timestamp) (k : Kind) :
    (∃ eid s', step s now (.retireKind k) = .ok (eid, s')) ↔
      isSeedKind k = false ∧ s.kindExists k = true ∧ s.kindRetired k = false := by
  constructor
  · intro ⟨eid, s', h⟩
    unfold step at h
    dsimp only at h
    split at h; · contradiction
    next hseed =>
      split at h; · contradiction
      next hex =>
        split at h; · contradiction
        next hret =>
          refine ⟨Bool.eq_false_iff.mpr hseed, ?_, Bool.eq_false_iff.mpr hret⟩
          cases hx : s.kindExists k with
          | true => rfl
          | false => exact absurd hx (by simpa using hex)
  · intro ⟨hseed, hex, hret⟩
    simp [step, nextEvent, hseed, hex, hret]

theorem retireClaim_ok_iff (s : GraphState) (now : Timestamp) (cid : ClaimId) :
    (∃ eid s', step s now (.retireClaim cid) = .ok (eid, s')) ↔
      (∃ old, s.claimLease cid = some old) ∧ s.claimRetired cid = false := by
  constructor
  · intro ⟨eid, s', h⟩
    unfold step at h
    dsimp only at h
    split at h; · contradiction
    next old hlease =>
      split at h; · contradiction
      next hret =>
        exact ⟨⟨old, hlease⟩, Bool.eq_false_iff.mpr hret⟩
  · intro ⟨⟨old, hlease⟩, hret⟩
    simp [step, nextEvent, hlease, hret]

theorem recordEdge_retire_ok_iff (s s' : GraphState) (now : Timestamp) (x : EdgeId)
    (src dst : NodeId) (eid : EventId) :
    step s now (.recordEdge x src dst kRetired) = .ok (eid, s') ↔
      s.kindActive kRetired = true ∧ s.edgeRetired x = false ∧
      s.nodeActive src = true ∧ s.nodeActive dst = true ∧
      s.edgeExists x = true ∧ s.edgeEndpoints x = some (src, dst) ∧
      eid = s.lastEventId + 1 ∧
      s' = { s with
        events := nextEvent s now :: s.events
        edges := { eventId := s.lastEventId + 1, edgeId := x, srcNodeId := src,
                   dstNodeId := dst, kind := kRetired } :: s.edges } := by
  constructor
  · intro h
    unfold step at h
    dsimp only at h
    split at h; · contradiction
    next hact =>
      split at h; · contradiction
      split at h; · contradiction
      next hret =>
        split at h; · contradiction
        next hex =>
          split at h; · contradiction
          next hnr =>
            split at h; · contradiction
            next himm =>
              split at h; · contradiction
              next hexists =>
                simp only [Except.ok.injEq, Prod.mk.injEq] at h
                rcases h with ⟨rfl, rfl⟩
                simp only [Bool.or_eq_true, Bool.not_eq_true', not_or, Bool.not_eq_false] at hex hnr
                have hEnds : s.edgeEndpoints x = some (src, dst) := by
                  cases hf : s.edgeEndpoints x with
                  | none =>
                    have : s.edgeExists x = false := by
                      cases hx : s.edgeExists x with
                      | false => rfl
                      | true =>
                        simp only [GraphState.edgeExists, List.any_eq_true, beq_iff_eq] at hx
                        have ⟨e, he, hid⟩ := hx
                        simp [GraphState.edgeEndpoints, List.find?_eq_none] at hf
                        exact absurd hid (hf e he)
                    simp [this] at hexists
                  | some p =>
                    have hkeep : s.edgeEndpointsMismatch x src dst = false :=
                      Bool.eq_false_iff.mpr himm
                    simp [GraphState.edgeEndpointsMismatch, hf] at hkeep
                    cases p with
                    | mk esrc edst =>
                      cases hkeep with
                      | intro hs hd =>
                        simp at hs hd
                        simp [hs, hd]
                have hEx : s.edgeExists x = true := by
                  cases hx : s.edgeExists x with
                  | true => rfl
                  | false =>
                    simp [hx] at hexists
                refine ⟨by simpa using hact, by simpa using hret, ?_, ?_, hEx, hEnds, rfl, rfl⟩
                · simp [GraphState.nodeActive, hex.1, hnr.1]
                · simp [GraphState.nodeActive, hex.2, hnr.2]
  · intro ⟨hact, hret, hsrc, hdst, hexists, hends, he, hs⟩
    subst he hs
    simp only [GraphState.nodeActive, Bool.and_eq_true, Bool.not_eq_true'] at hsrc hdst
    have hlease : (kRetired == kLease) = false := by decide
    have himm : s.edgeEndpointsMismatch x src dst = false := by
      simp [GraphState.edgeEndpointsMismatch, hends]
    have hunk : (kRetired == kRetired && !s.edgeExists x) = false := by
      simp [hexists]
    simp [step, nextEvent, hact, hlease, hret, hsrc.1, hsrc.2, hdst.1, hdst.2, himm, hexists]

theorem recordEdge_endpoint_mismatch_fails (s : GraphState) (now : Timestamp) (x : EdgeId)
    (src dst : NodeId) (k : Kind) (esrc edst : NodeId)
    (hact : s.kindActive k = true) (hlease : k ≠ kLease) (hret : s.edgeRetired x = false)
    (hsrc : s.nodeExists src = true) (hdst : s.nodeExists dst = true)
    (hns : s.nodeRetired src = false) (hnd : s.nodeRetired dst = false)
    (hends : s.edgeEndpoints x = some (esrc, edst))
    (hmm : esrc ≠ src ∨ edst ≠ dst) :
    step s now (.recordEdge x src dst k) =
      .error (.invariantViolation "INVARIANT: edge endpoints are immutable") := by
  have hlease' : (k == kLease) = false := by simp [hlease]
  have hex : (!s.nodeExists src || !s.nodeExists dst) = false := by simp [hsrc, hdst]
  have hnr : (s.nodeRetired src || s.nodeRetired dst) = false := by simp [hns, hnd]
  have himm : s.edgeEndpointsMismatch x src dst = true := by
    simp [GraphState.edgeEndpointsMismatch, hends]
    cases hmm with
    | inl h => simp [h]
    | inr h => simp [h]
  simp [step, hact, hlease', hret, hex, hnr, himm]

def ClaimsOnExistingNodes (s : GraphState) : Prop :=
  ∀ c ∈ s.claims, s.nodeExists c.nodeId = true

def NodesAreNotLeases (s : GraphState) : Prop :=
  ∀ n ∈ s.nodes, n.kind ≠ kLease

def EdgesAreNotLeases (s : GraphState) : Prop :=
  ∀ e ∈ s.edges, e.kind ≠ kLease

def EdgeEndpointsImmutable (s : GraphState) : Prop :=
  ∀ e1 ∈ s.edges, ∀ e2 ∈ s.edges, e1.edgeId = e2.edgeId →
    e1.srcNodeId = e2.srcNodeId ∧ e1.dstNodeId = e2.dstNodeId

theorem init_claimsOnExistingNodes (t0 : Timestamp) :
    ClaimsOnExistingNodes (GraphState.init t0) := by
  intro c hc
  simp [GraphState.init] at hc

theorem init_nodesAreNotLeases (t0 : Timestamp) :
    NodesAreNotLeases (GraphState.init t0) := by
  intro n hn
  simp [GraphState.init] at hn

theorem init_edgesAreNotLeases (t0 : Timestamp) :
    EdgesAreNotLeases (GraphState.init t0) := by
  intro e he
  simp [GraphState.init] at he

theorem init_edgeEndpointsImmutable (t0 : Timestamp) :
    EdgeEndpointsImmutable (GraphState.init t0) := by
  intro e1 he1
  simp [GraphState.init] at he1

theorem step_preserves_claimsOnExistingNodes
    (s s' : GraphState) (now : Timestamp) (op : WriteOp) (eid : EventId)
    (hc : ClaimsOnExistingNodes s) (hstep : step s now op = .ok (eid, s')) :
    ClaimsOnExistingNodes s' := by
  unfold step at hstep
  cases op with
  | recordNode nid k val =>
    dsimp only at hstep
    repeat (any_goals (first | contradiction | split at hstep))
    all_goals
      simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
      rcases hstep with ⟨rfl, rfl⟩
      intro c hcm
      have hex : s.nodeExists c.nodeId = true := hc c hcm
      simp only [GraphState.nodeExists, List.any_cons, Bool.or_eq_true]
      exact Or.inr hex
  | acquireClaim nid holder exp cid =>
    dsimp only at hstep
    split at hstep; · contradiction
    next hex =>
      split at hstep; · contradiction
      split at hstep; · contradiction
      split at hstep; · contradiction
      split at hstep; · contradiction
      simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
      rcases hstep with ⟨rfl, rfl⟩
      intro c hcm
      simp only [List.mem_cons] at hcm
      rcases hcm with rfl | hcm'
      · have hx : s.nodeExists nid = true := by simpa using hex
        simpa [GraphState.nodeExists] using hx
      · exact hc c hcm'
  | transferClaim oldCid newHolder newExp newCid =>
    dsimp only at hstep
    split at hstep; · contradiction
    next old hlease =>
      split at hstep; · contradiction
      split at hstep; · contradiction
      split at hstep; · contradiction
      split at hstep; · contradiction
      split at hstep; · contradiction
      simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
      rcases hstep with ⟨rfl, rfl⟩
      have ⟨holdMem, _⟩ := find?_eq_some_mem_and_pred hlease
      have hex : s.nodeExists old.nodeId = true := hc old holdMem
      intro c hcm
      simp only [List.mem_cons] at hcm
      rcases hcm with rfl | rfl | hcm'
      · exact hex
      · exact hex
      · exact hc c hcm'
  | retireClaim cid =>
    dsimp only at hstep
    split at hstep; · contradiction
    next old hlease =>
      split at hstep; · contradiction
      simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
      rcases hstep with ⟨rfl, rfl⟩
      have ⟨holdMem, _⟩ := find?_eq_some_mem_and_pred hlease
      intro c hcm
      simp only [List.mem_cons] at hcm
      rcases hcm with rfl | hcm'
      · exact hc old holdMem
      · exact hc c hcm'
  | _ =>
    dsimp only at hstep
    repeat (any_goals (first | contradiction | split at hstep))
    all_goals
      simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
      rcases hstep with ⟨rfl, rfl⟩
      exact hc

theorem step_preserves_nodesAreNotLeases
    (s s' : GraphState) (now : Timestamp) (op : WriteOp) (eid : EventId)
    (hn : NodesAreNotLeases s) (hstep : step s now op = .ok (eid, s')) :
    NodesAreNotLeases s' := by
  unfold step at hstep
  cases op with
  | recordNode nid k val =>
    dsimp only at hstep
    split at hstep; · contradiction
    split at hstep; · contradiction
    next hlease =>
      repeat (any_goals (first | contradiction | split at hstep))
      all_goals
        simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
        rcases hstep with ⟨rfl, rfl⟩
        intro n hnm
        simp only [List.mem_cons] at hnm
        rcases hnm with rfl | hnm'
        · intro hk
          exact hlease (by simp [show k = kLease from hk])
        · exact hn n hnm'
  | _ =>
    dsimp only at hstep
    repeat (any_goals (first | contradiction | split at hstep))
    all_goals
      simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
      rcases hstep with ⟨rfl, rfl⟩
      exact hn

theorem step_preserves_edgesAreNotLeases
    (s s' : GraphState) (now : Timestamp) (op : WriteOp) (eid : EventId)
    (he : EdgesAreNotLeases s) (hstep : step s now op = .ok (eid, s')) :
    EdgesAreNotLeases s' := by
  unfold step at hstep
  cases op with
  | recordEdge x src dst k =>
    dsimp only at hstep
    split at hstep; · contradiction
    split at hstep; · contradiction
    next hlease =>
      repeat (any_goals (first | contradiction | split at hstep))
      all_goals
        simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
        rcases hstep with ⟨rfl, rfl⟩
        intro e hem
        simp only [List.mem_cons] at hem
        rcases hem with rfl | hem'
        · intro hk
          exact hlease (by simp [show k = kLease from hk])
        · exact he e hem'
  | _ =>
    dsimp only at hstep
    repeat (any_goals (first | contradiction | split at hstep))
    all_goals
      simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
      rcases hstep with ⟨rfl, rfl⟩
      exact he

theorem step_preserves_edgeEndpointsImmutable
    (s s' : GraphState) (now : Timestamp) (op : WriteOp) (eid : EventId)
    (hi : EdgeEndpointsImmutable s) (hstep : step s now op = .ok (eid, s')) :
    EdgeEndpointsImmutable s' := by
  unfold step at hstep
  cases op with
  | recordEdge x src dst k =>
    dsimp only at hstep
    split at hstep; · contradiction
    split at hstep; · contradiction
    split at hstep; · contradiction
    split at hstep; · contradiction
    split at hstep; · contradiction
    split at hstep; · contradiction
    next himm =>
      split at hstep; · contradiction
      simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
      rcases hstep with ⟨rfl, rfl⟩
      intro e1 he1 e2 he2 hid
      simp only [List.mem_cons] at he1 he2
      rcases he1 with rfl | he1' <;> rcases he2 with rfl | he2'
      · exact ⟨rfl, rfl⟩
      · have hkeep : s.edgeEndpointsMismatch x src dst = false := Bool.eq_false_iff.mpr himm
        cases hf : s.edgeEndpoints x with
        | none =>
          have hxfalse := endpointsNone_notExists s x hf
          have hne : e2.edgeId ≠ x := by
            intro hx
            have : s.edgeExists x = true := by
              simp only [GraphState.edgeExists, List.any_eq_true, beq_iff_eq]
              exact ⟨e2, he2', hx⟩
            simp [hxfalse] at this
          exact absurd hid.symm hne
        | some p =>
          have ⟨r, hr, hrid, hp⟩ := edgeEndpoints_eq_some s x p hf
          have hends := hi r hr e2 he2' (hrid.trans hid)
          simp [GraphState.edgeEndpointsMismatch, hf] at hkeep
          cases p with
          | mk a b =>
            cases hkeep with
            | intro ha hb =>
              simp at ha hb
              have hrends : r.srcNodeId = a ∧ r.dstNodeId = b := by
                simpa using hp
              exact ⟨ha.symm.trans (hrends.1.symm.trans hends.1),
                     hb.symm.trans (hrends.2.symm.trans hends.2)⟩
      · have hkeep : s.edgeEndpointsMismatch x src dst = false := Bool.eq_false_iff.mpr himm
        cases hf : s.edgeEndpoints x with
        | none =>
          have hxfalse := endpointsNone_notExists s x hf
          have hne : e1.edgeId ≠ x := by
            intro hx
            have : s.edgeExists x = true := by
              simp only [GraphState.edgeExists, List.any_eq_true, beq_iff_eq]
              exact ⟨e1, he1', hx⟩
            simp [hxfalse] at this
          exact absurd hid hne
        | some p =>
          have ⟨r, hr, hrid, hp⟩ := edgeEndpoints_eq_some s x p hf
          have hends := hi e1 he1' r hr (hid.trans hrid.symm)
          simp [GraphState.edgeEndpointsMismatch, hf] at hkeep
          cases p with
          | mk a b =>
            cases hkeep with
            | intro ha hb =>
              simp at ha hb
              have hrends : r.srcNodeId = a ∧ r.dstNodeId = b := by
                simpa using hp
              exact ⟨hends.1.trans (hrends.1.trans ha),
                     hends.2.trans (hrends.2.trans hb)⟩
      · exact hi e1 he1' e2 he2' hid
  | _ =>
    dsimp only at hstep
    repeat (any_goals (first | contradiction | split at hstep))
    all_goals
      simp only [Except.ok.injEq, Prod.mk.injEq] at hstep
      rcases hstep with ⟨rfl, rfl⟩
      exact hi

theorem reachable_claims_on_existing_nodes (s : GraphState) (h : Reachable s) :
    ClaimsOnExistingNodes s := by
  induction h with
  | init t0 => exact init_claimsOnExistingNodes t0
  | step s s' now op eid _ hstep ih =>
    exact step_preserves_claimsOnExistingNodes s s' now op eid ih hstep

theorem reachable_no_node_lease (s : GraphState) (h : Reachable s) :
    NodesAreNotLeases s := by
  induction h with
  | init t0 => exact init_nodesAreNotLeases t0
  | step s s' now op eid _ hstep ih =>
    exact step_preserves_nodesAreNotLeases s s' now op eid ih hstep

theorem reachable_no_edge_lease (s : GraphState) (h : Reachable s) :
    EdgesAreNotLeases s := by
  induction h with
  | init t0 => exact init_edgesAreNotLeases t0
  | step s s' now op eid _ hstep ih =>
    exact step_preserves_edgesAreNotLeases s s' now op eid ih hstep

theorem reachable_retired_no_active_lease (s : GraphState) (_h : Reachable s)
    (nid : NodeId) (now : Timestamp) (hret : s.nodeRetired nid = true) :
    s.nodeHasActiveClaim nid now = false := by
  simp only [GraphState.nodeHasActiveClaim, List.any_eq_false, beq_iff_eq]
  intro c hc hn
  have ha := (activeClaims_exact s now c).mp hc
  rw [hn, hret] at ha
  exact absurd ha.2.2.2.1 (by decide)

theorem reachable_edge_endpoints_immutable (s : GraphState) (h : Reachable s) :
    EdgeEndpointsImmutable s := by
  induction h with
  | init t0 => exact init_edgeEndpointsImmutable t0
  | step s s' now op eid _ hstep ih =>
    exact step_preserves_edgeEndpointsImmutable s s' now op eid ih hstep

end GraphStoreSpec
