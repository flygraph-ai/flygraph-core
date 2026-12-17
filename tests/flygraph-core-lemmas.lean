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

end GraphStoreSpec
