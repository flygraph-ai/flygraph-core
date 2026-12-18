CREATE TABLE events (
  event_id    INTEGER PRIMARY KEY,
  recorded_at INTEGER NOT NULL
) STRICT;

CREATE TABLE vocabulary (
  kind     TEXT PRIMARY KEY,
  event_id INTEGER NOT NULL REFERENCES events (event_id),
  version  INTEGER NOT NULL
) STRICT, WITHOUT ROWID;

CREATE TABLE vocabulary_retirements (
  kind     TEXT PRIMARY KEY REFERENCES vocabulary (kind),
  event_id INTEGER NOT NULL REFERENCES events (event_id),
  version  INTEGER NOT NULL
) STRICT, WITHOUT ROWID;

CREATE TABLE nodes (
  event_id INTEGER PRIMARY KEY REFERENCES events (event_id),
  node_id  TEXT NOT NULL,
  kind     TEXT NOT NULL REFERENCES vocabulary (kind),
  value    TEXT
) STRICT;

CREATE TABLE edges (
  event_id    INTEGER PRIMARY KEY REFERENCES events (event_id),
  edge_id     TEXT NOT NULL,
  src_node_id TEXT NOT NULL,
  dst_node_id TEXT NOT NULL,
  kind        TEXT NOT NULL REFERENCES vocabulary (kind)
) STRICT;

CREATE TABLE claims (
  event_id   INTEGER NOT NULL REFERENCES events (event_id),
  claim_id   TEXT NOT NULL,
  node_id    TEXT NOT NULL,
  holder     TEXT NOT NULL,
  kind       TEXT NOT NULL REFERENCES vocabulary (kind) CHECK (kind IN ('flygraph:lease', 'flygraph:retired')),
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
CREATE INDEX vocabulary_retirements_by_event ON vocabulary_retirements (event_id, version);

CREATE VIEW vocabulary_version AS
SELECT MAX((SELECT version FROM vocabulary ORDER BY event_id DESC, version DESC LIMIT 1),
           COALESCE((SELECT version FROM vocabulary_retirements ORDER BY event_id DESC, version DESC LIMIT 1), 0)) AS version;

CREATE VIEW active_vocabulary AS
SELECT v.kind, v.event_id, v.version FROM vocabulary v
 WHERE NOT EXISTS (SELECT 1 FROM vocabulary_retirements WHERE kind = v.kind)
 ORDER BY v.event_id DESC, v.kind ASC;

CREATE VIEW active_nodes AS
SELECT n.event_id, n.node_id, n.kind, n.value FROM nodes n
 WHERE n.event_id = (SELECT MAX(event_id) FROM nodes WHERE node_id = n.node_id AND kind = n.kind)
   AND NOT EXISTS (SELECT 1 FROM nodes WHERE node_id = n.node_id AND kind = 'flygraph:retired')
 ORDER BY n.event_id DESC;

CREATE VIEW active_edges AS
SELECT e.event_id, e.edge_id, e.src_node_id, e.dst_node_id, e.kind FROM edges e
 WHERE e.event_id = (SELECT MAX(event_id) FROM edges WHERE edge_id = e.edge_id)
   AND e.kind <> 'flygraph:retired'
   AND EXISTS (SELECT 1 FROM nodes WHERE node_id = e.src_node_id) AND EXISTS (SELECT 1 FROM nodes WHERE node_id = e.dst_node_id)
   AND NOT EXISTS (SELECT 1 FROM nodes WHERE node_id = e.src_node_id AND kind = 'flygraph:retired') AND NOT EXISTS (SELECT 1 FROM nodes WHERE node_id = e.dst_node_id AND kind = 'flygraph:retired')
 ORDER BY e.event_id DESC;

CREATE VIEW event_clock AS
SELECT recorded_at FROM events ORDER BY event_id DESC LIMIT 1;

CREATE VIEW unretired_leases AS
SELECT c.event_id, c.claim_id, c.node_id, c.holder, c.kind, c.expires_at FROM claims c
 WHERE c.kind = 'flygraph:lease'
   AND NOT EXISTS (SELECT 1 FROM claims WHERE claim_id = c.claim_id AND kind = 'flygraph:retired');

CREATE VIEW active_claims AS
SELECT c.event_id, c.claim_id, c.node_id, c.holder, c.kind, c.expires_at FROM unretired_leases c
 WHERE c.expires_at > (SELECT recorded_at FROM events ORDER BY event_id DESC LIMIT 1)
 ORDER BY c.event_id DESC;

CREATE TRIGGER events_no_update BEFORE UPDATE ON events BEGIN SELECT RAISE(ABORT, 'INVARIANT: events is append-only'); END;
CREATE TRIGGER events_no_delete BEFORE DELETE ON events BEGIN SELECT RAISE(ABORT, 'INVARIANT: events is append-only'); END;
CREATE TRIGGER vocabulary_no_update BEFORE UPDATE ON vocabulary BEGIN SELECT RAISE(ABORT, 'INVARIANT: vocabulary is append-only'); END;
CREATE TRIGGER vocabulary_no_delete BEFORE DELETE ON vocabulary BEGIN SELECT RAISE(ABORT, 'INVARIANT: vocabulary is append-only'); END;
CREATE TRIGGER vocabulary_retirements_no_update BEFORE UPDATE ON vocabulary_retirements BEGIN SELECT RAISE(ABORT, 'INVARIANT: vocabulary_retirements is append-only'); END;
CREATE TRIGGER vocabulary_retirements_no_delete BEFORE DELETE ON vocabulary_retirements BEGIN SELECT RAISE(ABORT, 'INVARIANT: vocabulary_retirements is append-only'); END;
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
INSERT INTO vocabulary (kind, event_id, version) VALUES ('flygraph:retired', 1, 1), ('flygraph:lease', 1, 1);

CREATE TRIGGER vocabulary_guard BEFORE INSERT ON vocabulary BEGIN
  SELECT RAISE(ABORT, 'INVARIANT: kind name is reserved') WHERE substr(NEW.kind, 1, 9) = 'flygraph:';
  SELECT RAISE(ABORT, 'INVARIANT: cannot re-add retired kind') WHERE EXISTS (SELECT 1 FROM vocabulary_retirements WHERE kind = NEW.kind);
  SELECT RAISE(ABORT, 'INVARIANT: kind already exists') WHERE EXISTS (SELECT 1 FROM vocabulary WHERE kind = NEW.kind);
END;

CREATE TRIGGER vocabulary_retirements_guard BEFORE INSERT ON vocabulary_retirements BEGIN
  SELECT RAISE(ABORT, 'INVARIANT: seed kind is permanently locked') WHERE NEW.kind = 'flygraph:retired' OR NEW.kind = 'flygraph:lease';
  SELECT RAISE(ABORT, 'NOT_FOUND: unknown kind') WHERE NOT EXISTS (SELECT 1 FROM vocabulary WHERE kind = NEW.kind);
  SELECT RAISE(ABORT, 'INVARIANT: kind already retired') WHERE EXISTS (SELECT 1 FROM vocabulary_retirements WHERE kind = NEW.kind);
END;

CREATE TRIGGER nodes_guard BEFORE INSERT ON nodes BEGIN
  SELECT RAISE(ABORT, 'INVARIANT: kind unknown or retired') WHERE NOT EXISTS (SELECT 1 FROM active_vocabulary WHERE kind = NEW.kind);
  SELECT RAISE(ABORT, 'INVARIANT: node is permanently retired') WHERE EXISTS (SELECT 1 FROM nodes WHERE node_id = NEW.node_id AND kind = 'flygraph:retired');
  SELECT RAISE(ABORT, 'INVARIANT: node retirement value must be None') WHERE NEW.kind = 'flygraph:retired' AND NEW.value IS NOT NULL;
END;

CREATE TRIGGER edges_guard BEFORE INSERT ON edges BEGIN
  SELECT RAISE(ABORT, 'INVARIANT: kind unknown or retired') WHERE NOT EXISTS (SELECT 1 FROM active_vocabulary WHERE kind = NEW.kind);
  SELECT RAISE(ABORT, 'INVARIANT: edge is permanently retired')
   WHERE 'flygraph:retired' = (SELECT kind FROM edges WHERE edge_id = NEW.edge_id ORDER BY event_id DESC LIMIT 1);
  SELECT RAISE(ABORT, 'NOT_FOUND: edge endpoint node does not exist')
   WHERE NOT EXISTS (SELECT 1 FROM nodes WHERE node_id = NEW.src_node_id) OR NOT EXISTS (SELECT 1 FROM nodes WHERE node_id = NEW.dst_node_id);
  SELECT RAISE(ABORT, 'INVARIANT: edge endpoint node is retired')
   WHERE EXISTS (SELECT 1 FROM nodes WHERE node_id = NEW.src_node_id AND kind = 'flygraph:retired') OR EXISTS (SELECT 1 FROM nodes WHERE node_id = NEW.dst_node_id AND kind = 'flygraph:retired');
  SELECT RAISE(ABORT, 'NOT_FOUND: cannot retire unknown edge')
   WHERE NEW.kind = 'flygraph:retired' AND NOT EXISTS (SELECT 1 FROM edges WHERE edge_id = NEW.edge_id);
  SELECT RAISE(ABORT, 'INVARIANT: edge retirement endpoints mismatch')
   WHERE NEW.kind = 'flygraph:retired' AND (NEW.src_node_id, NEW.dst_node_id)
         <> (SELECT src_node_id, dst_node_id FROM edges WHERE edge_id = NEW.edge_id ORDER BY event_id DESC LIMIT 1);
END;

CREATE TRIGGER claims_lease_guard BEFORE INSERT ON claims WHEN NEW.kind = 'flygraph:lease' BEGIN
  SELECT RAISE(ABORT, 'NOT_FOUND: claim target node does not exist') WHERE NOT EXISTS (SELECT 1 FROM nodes WHERE node_id = NEW.node_id);
  SELECT RAISE(ABORT, 'INVARIANT: target node is retired')
   WHERE EXISTS (SELECT 1 FROM nodes WHERE node_id = NEW.node_id AND kind = 'flygraph:retired') AND EXISTS (SELECT 1 FROM claims WHERE node_id = NEW.node_id AND kind = 'flygraph:retired' AND event_id = NEW.event_id);
  SELECT RAISE(ABORT, 'INVARIANT: cannot claim retired node') WHERE EXISTS (SELECT 1 FROM nodes WHERE node_id = NEW.node_id AND kind = 'flygraph:retired');
  SELECT RAISE(ABORT, 'CONFLICT: old claim expired at recorded_at')
   WHERE EXISTS (SELECT 1 FROM claims WHERE node_id = NEW.node_id AND kind = 'flygraph:retired' AND event_id = NEW.event_id
                    AND expires_at <= (SELECT recorded_at FROM events WHERE event_id = NEW.event_id));
  SELECT RAISE(ABORT, 'INVARIANT: new_claim_id must be fresh')
   WHERE EXISTS (SELECT 1 FROM claims WHERE claim_id = NEW.claim_id) AND EXISTS (SELECT 1 FROM claims WHERE node_id = NEW.node_id AND kind = 'flygraph:retired' AND event_id = NEW.event_id);
  SELECT RAISE(ABORT, 'INVARIANT: claim_id must be fresh') WHERE EXISTS (SELECT 1 FROM claims WHERE claim_id = NEW.claim_id);
  SELECT RAISE(ABORT, 'INVARIANT: new_expires_at must be > recorded_at')
   WHERE NEW.expires_at <= (SELECT recorded_at FROM events WHERE event_id = NEW.event_id) AND EXISTS (SELECT 1 FROM claims WHERE node_id = NEW.node_id AND kind = 'flygraph:retired' AND event_id = NEW.event_id);
  SELECT RAISE(ABORT, 'INVARIANT: expires_at must be > recorded_at')
   WHERE NEW.expires_at <= (SELECT recorded_at FROM events WHERE event_id = NEW.event_id);
  SELECT RAISE(ABORT, 'CONFLICT: node already holds an active lease')
   WHERE EXISTS (SELECT 1 FROM active_claims WHERE node_id = NEW.node_id
                    AND event_id = (SELECT MAX(event_id) FROM claims WHERE node_id = NEW.node_id AND kind = 'flygraph:lease'));
END;

CREATE TRIGGER claims_retire_guard BEFORE INSERT ON claims WHEN NEW.kind = 'flygraph:retired' BEGIN
  SELECT RAISE(ABORT, 'NOT_FOUND: unknown claim_id') WHERE NOT EXISTS (SELECT 1 FROM claims WHERE claim_id = NEW.claim_id AND kind = 'flygraph:lease');
  SELECT RAISE(ABORT, 'INVARIANT: claim already retired') WHERE EXISTS (SELECT 1 FROM claims WHERE claim_id = NEW.claim_id AND kind = 'flygraph:retired');
END;

PRAGMA application_id = 0x464C5947;
PRAGMA user_version = 5;
