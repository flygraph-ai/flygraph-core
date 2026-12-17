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

def renderReads (s : GraphState) (probe : Int) : List String :=
  let clock := s.lastRecordedAt
  [s!"head {s.lastEventId} {clock} {s.vocabVersion}",
   s!"kinds {" ".intercalate s.activeVocabulary}"]
    ++ s.activeNodes.map (fun r => s!"active {renderNode r}")
    ++ s.activeEdges.map (fun r => s!"active {renderEdge r}")
    ++ (s.activeClaims clock).map (fun r => s!"active {clock} {renderClaim r}")
    ++ (s.activeClaims (clock + probe)).map (fun r => s!"active {clock + probe} {renderClaim r}")

def renderState (s : GraphState) : List String :=
  s.events.map renderEvent
    ++ s.vocab.map renderVocab
    ++ s.nodes.map renderNode
    ++ s.edges.map renderEdge
    ++ s.claims.map renderClaim

def traceFrom (s : GraphState) : List (Bool × Timestamp × Int × WriteOp) → List String
  | [] => renderState s ++ ["end"]
  | (reopen, now, probe, op) :: rest =>
    let opened := if reopen then GraphState.openOrInit (some s) now else s
    match step opened now op with
    | .ok (eid, next) => s!"ok {eid}" :: (renderReads next probe ++ traceFrom next rest)
    | .error e        => renderError e :: (renderReads opened probe ++ traceFrom opened rest)

def trace (t0 : Timestamp) (steps : List (Bool × Timestamp × Int × WriteOp)) : List String :=
  let s := GraphState.openOrInit none t0
  renderReads s 0 ++ traceFrom s steps

end GraphStoreSpec
