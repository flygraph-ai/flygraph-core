namespace GraphStoreSpec

def renderValue : Option String → String
  | some v => s!"some {v}"
  | none   => "none"

def renderEvent (r : EventRow) : String :=
  s!"event {r.eventId} {r.recordedAt}"

def renderVocab (r : VocabRow) : String :=
  let action := match r.action with
    | .add    => "add"
    | .retire => "retire"
  s!"vocab {r.eventId} {r.kind} {action} {r.version}"

def renderNode (r : NodeRow) : String :=
  s!"node {r.eventId} {r.nodeId} {r.kind} {renderValue r.value}"

def renderEdge (r : EdgeRow) : String :=
  s!"edge {r.eventId} {r.edgeId} {r.srcNodeId} {r.dstNodeId} {r.kind}"

def renderClaim (r : ClaimRow) : String :=
  s!"claim {r.eventId} {r.claimId} {r.nodeId} {r.holder} {r.kind} {r.expiresAt}"

def renderError : StoreError → String
  | .invariantViolation m => s!"error InvariantViolation {m}"
  | .claimConflict m      => s!"error ClaimConflict {m}"
  | .notFound m           => s!"error NotFound {m}"
  | .storage m            => s!"error Storage {m}"

structure Query where
  node   : NodeId
  edge   : EdgeId
  allOf  : List Kind
  noneOf : List Kind
  limit  : Nat
  after  : EventId

def firstQuery : Query :=
  { node := "n1", edge := "e1", allOf := [], noneOf := [], limit := 4294967295, after := 0 }

def renderChange : Change → String
  | .vocab r => renderVocab r
  | .node r  => renderNode r
  | .edge r  => renderEdge r
  | .claim r => renderClaim r

def renderFound (render : α → String) : Option α → String
  | some r => render r
  | none   => "none"

def renderQueryAt (s : GraphState) (q : Query) (asOf : Timestamp) : List String :=
  s!"lease-on {asOf} {renderFound renderClaim (s.leaseOn q.node asOf)}"
    :: (s.unclaimedNodes q.allOf q.noneOf asOf q.limit).map
         (fun r => s!"unclaimed-nodes {asOf} {renderNode r}")

def renderQuery (s : GraphState) (probe : Int) (q : Query) : List String :=
  let clock := s.lastRecordedAt
  (s.nodeById q.node).map (fun r => s!"node-by-id {renderNode r}")
    ++ [s!"edge-by-id {renderFound renderEdge (s.edgeById q.edge)}"]
    ++ (s.nodesByKinds q.allOf q.noneOf q.limit).map (fun r => s!"nodes-by-kinds {renderNode r}")
    ++ (s.edgesFrom q.node).map (fun r => s!"edges-from {renderEdge r}")
    ++ (s.edgesTo q.node).map (fun r => s!"edges-to {renderEdge r}")
    ++ (s.nodeHistory q.node).map (fun p => s!"node-history {p.1} {renderNode p.2}")
    ++ (s.claimHistory q.node).map (fun p => s!"claim-history {p.1} {renderClaim p.2}")
    ++ (s.eventsAfter q.after q.limit).map (fun p => s!"events-after {p.1} {renderChange p.2}")
    ++ renderQueryAt s q clock
    ++ renderQueryAt s q (clock + probe)

def renderReads (s : GraphState) (probe : Int) (q : Query) : List String :=
  let clock := s.lastRecordedAt
  [s!"head {s.lastEventId} {clock} {s.vocabVersion}",
   s!"kinds {" ".intercalate s.activeVocabulary}"]
    ++ s.activeNodes.map (fun r => s!"active {renderNode r}")
    ++ s.activeEdges.map (fun r => s!"active {renderEdge r}")
    ++ (s.activeClaims clock).map (fun r => s!"active {clock} {renderClaim r}")
    ++ (s.activeClaims (clock + probe)).map (fun r => s!"active {clock + probe} {renderClaim r}")
    ++ renderQuery s probe q

def renderState (s : GraphState) : List String :=
  s.events.map renderEvent
    ++ s.vocab.map renderVocab
    ++ s.nodes.map renderNode
    ++ s.edges.map renderEdge
    ++ s.claims.map renderClaim

def traceFrom (s : GraphState) : List (Bool × Timestamp × Int × WriteOp × Query) → List String
  | [] => renderState s ++ ["end"]
  | (reopen, now, probe, op, q) :: rest =>
    let opened := if reopen then GraphState.openOrInit (some s) now else s
    match step opened now op with
    | .ok (eid, next) => s!"ok {eid}" :: (renderReads next probe q ++ traceFrom next rest)
    | .error e        => renderError e :: (renderReads opened probe q ++ traceFrom opened rest)

def trace (t0 : Timestamp) (steps : List (Bool × Timestamp × Int × WriteOp × Query)) :
    List String :=
  let s := GraphState.openOrInit none t0
  renderReads s 0 firstQuery ++ traceFrom s steps

end GraphStoreSpec
