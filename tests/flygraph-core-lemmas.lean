namespace GraphStoreSpec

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


end GraphStoreSpec
