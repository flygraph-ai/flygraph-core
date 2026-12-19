CREATE TABLE events (
  event_id    INTEGER PRIMARY KEY,
  recorded_at INTEGER NOT NULL
) STRICT;

CREATE TABLE vocabulary (
  event_id INTEGER NOT NULL REFERENCES events (event_id),
  kind     TEXT NOT NULL,
  action   TEXT NOT NULL CHECK (action IN ('add', 'retire')),
  version  INTEGER NOT NULL,
  PRIMARY KEY (kind, action)
) STRICT, WITHOUT ROWID;

CREATE TABLE nodes (
  event_id INTEGER PRIMARY KEY REFERENCES events (event_id),
  node_id  TEXT NOT NULL,
  kind     TEXT NOT NULL,
  value    TEXT
) STRICT;

CREATE TABLE edges (
  event_id    INTEGER PRIMARY KEY REFERENCES events (event_id),
  edge_id     TEXT NOT NULL,
  src_node_id TEXT NOT NULL,
  dst_node_id TEXT NOT NULL,
  kind        TEXT NOT NULL
) STRICT;

CREATE TABLE claims (
  event_id   INTEGER NOT NULL REFERENCES events (event_id),
  claim_id   TEXT NOT NULL,
  node_id    TEXT NOT NULL,
  holder     TEXT NOT NULL,
  kind       TEXT NOT NULL CHECK (kind IN ('flygraph:lease', 'flygraph:retired')),
  expires_at INTEGER NOT NULL,
  PRIMARY KEY (claim_id, kind)
) STRICT, WITHOUT ROWID;

CREATE INDEX nodes_by_id ON nodes (node_id, kind, event_id);
CREATE INDEX edges_by_id ON edges (edge_id, event_id);
CREATE INDEX edges_by_src ON edges (src_node_id);
CREATE INDEX edges_by_dst ON edges (dst_node_id);
CREATE INDEX claims_by_node ON claims (node_id, kind, event_id);
CREATE INDEX claims_by_event ON claims (event_id);
CREATE INDEX vocabulary_by_event ON vocabulary (event_id, version);

CREATE VIEW vocabulary_version AS
SELECT version FROM vocabulary ORDER BY event_id DESC, version DESC LIMIT 1;

CREATE VIEW active_vocabulary AS
SELECT v.kind, v.event_id, v.version FROM vocabulary v
 WHERE v.action = 'add'
   AND NOT EXISTS (SELECT 1 FROM vocabulary r WHERE r.kind = v.kind AND r.action = 'retire')
 ORDER BY v.event_id DESC, v.kind ASC;

CREATE VIEW active_nodes AS
SELECT n.event_id, n.node_id, n.kind, n.value FROM nodes n
 WHERE n.event_id = (SELECT MAX(event_id) FROM nodes WHERE node_id = n.node_id AND kind = n.kind)
   AND NOT EXISTS (SELECT 1 FROM nodes WHERE node_id = n.node_id AND kind = 'flygraph:retired')
 ORDER BY n.event_id DESC, n.node_id ASC, n.kind ASC;

CREATE VIEW active_edges AS
SELECT e.event_id, e.edge_id, e.src_node_id, e.dst_node_id, e.kind FROM edges e
 WHERE e.event_id = (SELECT MAX(event_id) FROM edges WHERE edge_id = e.edge_id)
   AND e.kind <> 'flygraph:retired'
   AND EXISTS (SELECT 1 FROM nodes WHERE node_id = e.src_node_id) AND EXISTS (SELECT 1 FROM nodes WHERE node_id = e.dst_node_id)
   AND NOT EXISTS (SELECT 1 FROM nodes WHERE node_id = e.src_node_id AND kind = 'flygraph:retired') AND NOT EXISTS (SELECT 1 FROM nodes WHERE node_id = e.dst_node_id AND kind = 'flygraph:retired')
 ORDER BY e.event_id DESC, e.edge_id ASC;

CREATE VIEW event_clock AS
SELECT recorded_at FROM events ORDER BY event_id DESC LIMIT 1;

CREATE VIEW unretired_leases AS
SELECT c.event_id, c.claim_id, c.node_id, c.holder, c.kind, c.expires_at FROM claims c
 WHERE c.kind = 'flygraph:lease'
   AND NOT EXISTS (SELECT 1 FROM claims WHERE claim_id = c.claim_id AND kind = 'flygraph:retired')
   AND NOT EXISTS (SELECT 1 FROM nodes WHERE node_id = c.node_id AND kind = 'flygraph:retired')
 ORDER BY c.event_id DESC, c.claim_id ASC;

CREATE TRIGGER events_no_update BEFORE UPDATE ON events BEGIN SELECT RAISE(ABORT, 'INVARIANT: events is append-only'); END;
CREATE TRIGGER events_no_delete BEFORE DELETE ON events BEGIN SELECT RAISE(ABORT, 'INVARIANT: events is append-only'); END;
CREATE TRIGGER vocabulary_no_update BEFORE UPDATE ON vocabulary BEGIN SELECT RAISE(ABORT, 'INVARIANT: vocabulary is append-only'); END;
CREATE TRIGGER vocabulary_no_delete BEFORE DELETE ON vocabulary BEGIN SELECT RAISE(ABORT, 'INVARIANT: vocabulary is append-only'); END;
CREATE TRIGGER nodes_no_update BEFORE UPDATE ON nodes BEGIN SELECT RAISE(ABORT, 'INVARIANT: nodes is append-only'); END;
CREATE TRIGGER nodes_no_delete BEFORE DELETE ON nodes BEGIN SELECT RAISE(ABORT, 'INVARIANT: nodes is append-only'); END;
CREATE TRIGGER edges_no_update BEFORE UPDATE ON edges BEGIN SELECT RAISE(ABORT, 'INVARIANT: edges is append-only'); END;
CREATE TRIGGER edges_no_delete BEFORE DELETE ON edges BEGIN SELECT RAISE(ABORT, 'INVARIANT: edges is append-only'); END;
CREATE TRIGGER claims_no_update BEFORE UPDATE ON claims BEGIN SELECT RAISE(ABORT, 'INVARIANT: claims is append-only'); END;
CREATE TRIGGER claims_no_delete BEFORE DELETE ON claims BEGIN SELECT RAISE(ABORT, 'INVARIANT: claims is append-only'); END;

CREATE TRIGGER events_guard BEFORE INSERT ON events BEGIN
  SELECT RAISE(ABORT, 'INVARIANT: event_id must be last + 1')
   WHERE NEW.event_id IS NOT 1 + COALESCE((SELECT MAX(event_id) FROM events), 0);
  SELECT RAISE(ABORT, 'INVARIANT: recorded_at must not move backward')
   WHERE NEW.recorded_at < (SELECT recorded_at FROM events ORDER BY event_id DESC LIMIT 1);
END;

INSERT INTO events (event_id, recorded_at) VALUES (1, 0);
INSERT INTO vocabulary (event_id, kind, action, version) VALUES (1, 'flygraph:retired', 'add', 1), (1, 'flygraph:lease', 'add', 1);

CREATE TRIGGER vocabulary_guard BEFORE INSERT ON vocabulary BEGIN
  SELECT RAISE(ABORT, 'INVARIANT: kind name is reserved')
   WHERE NEW.action = 'add' AND substr(NEW.kind, 1, 9) = 'flygraph:';
  SELECT RAISE(ABORT, 'INVARIANT: cannot re-add retired kind')
   WHERE NEW.action = 'add' AND EXISTS (SELECT 1 FROM vocabulary WHERE kind = NEW.kind AND action = 'retire');
  SELECT RAISE(ABORT, 'INVARIANT: kind already exists')
   WHERE NEW.action = 'add' AND EXISTS (SELECT 1 FROM vocabulary WHERE kind = NEW.kind AND action = 'add');
  SELECT RAISE(ABORT, 'INVARIANT: seed kind is permanently locked')
   WHERE NEW.action = 'retire' AND (NEW.kind = 'flygraph:retired' OR NEW.kind = 'flygraph:lease');
  SELECT RAISE(ABORT, 'NOT_FOUND: unknown kind')
   WHERE NEW.action = 'retire' AND NOT EXISTS (SELECT 1 FROM vocabulary WHERE kind = NEW.kind AND action = 'add');
  SELECT RAISE(ABORT, 'INVARIANT: kind already retired')
   WHERE NEW.action = 'retire' AND EXISTS (SELECT 1 FROM vocabulary WHERE kind = NEW.kind AND action = 'retire');
END;

CREATE TRIGGER nodes_guard BEFORE INSERT ON nodes BEGIN
  SELECT RAISE(ABORT, 'INVARIANT: kind unknown or retired') WHERE NOT EXISTS (SELECT 1 FROM active_vocabulary WHERE kind = NEW.kind);
  SELECT RAISE(ABORT, 'INVARIANT: flygraph:lease cannot label a node or an edge') WHERE NEW.kind = 'flygraph:lease';
  SELECT RAISE(ABORT, 'INVARIANT: node is permanently retired') WHERE EXISTS (SELECT 1 FROM nodes WHERE node_id = NEW.node_id AND kind = 'flygraph:retired');
  SELECT RAISE(ABORT, 'NOT_FOUND: cannot retire unknown node')
   WHERE NEW.kind = 'flygraph:retired' AND NOT EXISTS (SELECT 1 FROM nodes WHERE node_id = NEW.node_id);
  SELECT RAISE(ABORT, 'INVARIANT: node retirement value must be None') WHERE NEW.kind = 'flygraph:retired' AND NEW.value IS NOT NULL;
END;

CREATE TRIGGER edges_guard BEFORE INSERT ON edges BEGIN
  SELECT RAISE(ABORT, 'INVARIANT: kind unknown or retired') WHERE NOT EXISTS (SELECT 1 FROM active_vocabulary WHERE kind = NEW.kind);
  SELECT RAISE(ABORT, 'INVARIANT: flygraph:lease cannot label a node or an edge') WHERE NEW.kind = 'flygraph:lease';
  SELECT RAISE(ABORT, 'INVARIANT: edge is permanently retired')
   WHERE 'flygraph:retired' = (SELECT kind FROM edges WHERE edge_id = NEW.edge_id ORDER BY event_id DESC LIMIT 1);
  SELECT RAISE(ABORT, 'NOT_FOUND: edge endpoint node does not exist')
   WHERE NOT EXISTS (SELECT 1 FROM nodes WHERE node_id = NEW.src_node_id) OR NOT EXISTS (SELECT 1 FROM nodes WHERE node_id = NEW.dst_node_id);
  SELECT RAISE(ABORT, 'INVARIANT: edge endpoint node is retired')
   WHERE EXISTS (SELECT 1 FROM nodes WHERE node_id = NEW.src_node_id AND kind = 'flygraph:retired') OR EXISTS (SELECT 1 FROM nodes WHERE node_id = NEW.dst_node_id AND kind = 'flygraph:retired');
  SELECT RAISE(ABORT, 'INVARIANT: edge endpoints are immutable')
   WHERE EXISTS (SELECT 1 FROM edges WHERE edge_id = NEW.edge_id)
     AND (NEW.src_node_id, NEW.dst_node_id)
         <> (SELECT src_node_id, dst_node_id FROM edges WHERE edge_id = NEW.edge_id ORDER BY event_id DESC LIMIT 1);
  SELECT RAISE(ABORT, 'NOT_FOUND: cannot retire unknown edge')
   WHERE NEW.kind = 'flygraph:retired' AND NOT EXISTS (SELECT 1 FROM edges WHERE edge_id = NEW.edge_id);
END;

CREATE TRIGGER claims_lease_guard BEFORE INSERT ON claims
WHEN NEW.kind = 'flygraph:lease'
 AND NOT EXISTS (SELECT 1 FROM claims WHERE event_id = NEW.event_id AND kind = 'flygraph:retired' AND node_id = NEW.node_id) BEGIN
  SELECT RAISE(ABORT, 'NOT_FOUND: claim target node does not exist') WHERE NOT EXISTS (SELECT 1 FROM nodes WHERE node_id = NEW.node_id);
  SELECT RAISE(ABORT, 'INVARIANT: cannot claim retired node') WHERE EXISTS (SELECT 1 FROM nodes WHERE node_id = NEW.node_id AND kind = 'flygraph:retired');
  SELECT RAISE(ABORT, 'INVARIANT: claim_id must be fresh') WHERE EXISTS (SELECT 1 FROM claims WHERE claim_id = NEW.claim_id);
  SELECT RAISE(ABORT, 'INVARIANT: expires_at must be > recorded_at')
   WHERE NEW.expires_at <= (SELECT recorded_at FROM events WHERE event_id = NEW.event_id);
  SELECT RAISE(ABORT, 'CONFLICT: node already holds an active lease')
   WHERE EXISTS (SELECT 1 FROM unretired_leases WHERE node_id = NEW.node_id
                    AND expires_at > (SELECT recorded_at FROM events WHERE event_id = NEW.event_id));
END;

CREATE TRIGGER claims_successor_guard BEFORE INSERT ON claims
WHEN NEW.kind = 'flygraph:lease'
 AND EXISTS (SELECT 1 FROM claims WHERE event_id = NEW.event_id AND kind = 'flygraph:retired' AND node_id = NEW.node_id) BEGIN
  SELECT RAISE(ABORT, 'NOT_FOUND: claim target node does not exist') WHERE NOT EXISTS (SELECT 1 FROM nodes WHERE node_id = NEW.node_id);
  SELECT RAISE(ABORT, 'INVARIANT: target node is retired')
   WHERE EXISTS (SELECT 1 FROM nodes WHERE node_id = NEW.node_id AND kind = 'flygraph:retired');
  SELECT RAISE(ABORT, 'CONFLICT: old claim expired at recorded_at')
   WHERE EXISTS (SELECT 1 FROM claims WHERE event_id = NEW.event_id AND kind = 'flygraph:retired' AND node_id = NEW.node_id
                    AND expires_at <= (SELECT recorded_at FROM events WHERE event_id = NEW.event_id));
  SELECT RAISE(ABORT, 'INVARIANT: new_claim_id must be fresh') WHERE EXISTS (SELECT 1 FROM claims WHERE claim_id = NEW.claim_id);
  SELECT RAISE(ABORT, 'INVARIANT: new_expires_at must be > recorded_at')
   WHERE NEW.expires_at <= (SELECT recorded_at FROM events WHERE event_id = NEW.event_id);
  SELECT RAISE(ABORT, 'CONFLICT: node already holds an active lease')
   WHERE EXISTS (SELECT 1 FROM unretired_leases WHERE node_id = NEW.node_id
                    AND expires_at > (SELECT recorded_at FROM events WHERE event_id = NEW.event_id));
END;

CREATE TRIGGER claims_retire_guard BEFORE INSERT ON claims WHEN NEW.kind = 'flygraph:retired' BEGIN
  SELECT RAISE(ABORT, 'NOT_FOUND: unknown claim_id') WHERE NOT EXISTS (SELECT 1 FROM claims WHERE claim_id = NEW.claim_id AND kind = 'flygraph:lease');
  SELECT RAISE(ABORT, 'INVARIANT: claim already retired') WHERE EXISTS (SELECT 1 FROM claims WHERE claim_id = NEW.claim_id AND kind = 'flygraph:retired');
  SELECT RAISE(ABORT, 'INVARIANT: claim retirement node_id mismatch') WHERE NEW.node_id <> (SELECT node_id FROM claims WHERE claim_id = NEW.claim_id AND kind = 'flygraph:lease');
END;

PRAGMA application_id = 0x464C5947;
PRAGMA user_version = 7;
