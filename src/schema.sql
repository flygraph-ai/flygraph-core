-- flygraph-core storage schema: append-only, event-sourced graph (SQLite >= 3.45.1).
-- Source of truth for meaning: tests/flygraph-core.lean, mirrored by `step` in tests/oracle.rs.
-- Guard triggers raise the oracle's messages where it has one; the prefix (INVARIANT: / CONFLICT: /
-- NOT_FOUND:) names the StoreError variant. Guards run in the oracle's check order. Idempotent: safe to re-run.
-- Every unique key is checked in a BEFORE INSERT guard, so INSERT OR REPLACE can never displace a row.

-- ---------------------------------------------------------------- tables (x, V, n, e, c)
CREATE TABLE IF NOT EXISTS events (
  event_id    INTEGER PRIMARY KEY,
  recorded_at INTEGER NOT NULL          -- authoritative UTC epoch seconds, never moves backward
) STRICT;

CREATE TABLE IF NOT EXISTS vocabulary (  -- one row per kind ever added; FK target for every kind
  kind     TEXT PRIMARY KEY,
  event_id INTEGER NOT NULL REFERENCES events (event_id),
  version  INTEGER NOT NULL
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS vocabulary_retirements (
  kind     TEXT PRIMARY KEY REFERENCES vocabulary (kind),
  event_id INTEGER NOT NULL REFERENCES events (event_id),
  version  INTEGER NOT NULL
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS nodes (
  event_id INTEGER PRIMARY KEY REFERENCES events (event_id),
  node_id  TEXT NOT NULL,
  kind     TEXT NOT NULL REFERENCES vocabulary (kind),
  value    TEXT
) STRICT;

CREATE TABLE IF NOT EXISTS edges (
  event_id    INTEGER PRIMARY KEY REFERENCES events (event_id),
  edge_id     TEXT NOT NULL,
  src_node_id TEXT NOT NULL,
  dst_node_id TEXT NOT NULL,
  kind        TEXT NOT NULL REFERENCES vocabulary (kind)
) STRICT;

CREATE TABLE IF NOT EXISTS claims (      -- one 'lease' row, then at most one 'retired' tombstone
  event_id   INTEGER NOT NULL REFERENCES events (event_id),
  claim_id   TEXT NOT NULL,
  node_id    TEXT NOT NULL,
  holder     TEXT NOT NULL,
  kind       TEXT NOT NULL REFERENCES vocabulary (kind) CHECK (kind IN ('lease', 'retired')),
  expires_at INTEGER NOT NULL,
  PRIMARY KEY (claim_id, kind)
) STRICT, WITHOUT ROWID;

CREATE INDEX IF NOT EXISTS nodes_by_id ON nodes (node_id, kind, event_id);
CREATE INDEX IF NOT EXISTS edges_by_id ON edges (edge_id, event_id);
CREATE INDEX IF NOT EXISTS claims_by_node ON claims (node_id, kind, event_id);
CREATE INDEX IF NOT EXISTS claims_by_event ON claims (event_id);
CREATE INDEX IF NOT EXISTS vocabulary_by_event ON vocabulary (event_id, version);
CREATE INDEX IF NOT EXISTS vocabulary_retirements_by_event ON vocabulary_retirements (event_id, version);

-- ---------------------------------------------------------------- views (newest first)
-- Ties inside one event break on kind ASC, which is the oracle's order: the seed kinds sort
-- lease, link, node, retired.
CREATE VIEW IF NOT EXISTS vocabulary_version AS -- versions only rise, so each table's newest change holds its highest
SELECT MAX((SELECT version FROM vocabulary ORDER BY event_id DESC, version DESC LIMIT 1),
           COALESCE((SELECT version FROM vocabulary_retirements ORDER BY event_id DESC, version DESC LIMIT 1), 0)) AS version;

CREATE VIEW IF NOT EXISTS active_vocabulary AS
SELECT v.kind, v.event_id, v.version FROM vocabulary v
 WHERE NOT EXISTS (SELECT 1 FROM vocabulary_retirements WHERE kind = v.kind)
 ORDER BY v.event_id DESC, v.kind ASC;

CREATE VIEW IF NOT EXISTS active_nodes AS  -- latest row per (node_id, kind) of unretired nodes
SELECT n.event_id, n.node_id, n.kind, n.value FROM nodes n
 WHERE n.event_id = (SELECT MAX(event_id) FROM nodes WHERE node_id = n.node_id AND kind = n.kind)
   AND NOT EXISTS (SELECT 1 FROM nodes WHERE node_id = n.node_id AND kind = 'retired')
 ORDER BY n.event_id DESC;

CREATE VIEW IF NOT EXISTS active_edges AS  -- latest row per unretired edge, both endpoints active
-- A node is active when it has a row and no 'retired' row; asked of nodes directly, since probing active_nodes
-- walks an endpoint's whole history for every edge.
SELECT e.event_id, e.edge_id, e.src_node_id, e.dst_node_id, e.kind FROM edges e
 WHERE e.event_id = (SELECT MAX(event_id) FROM edges WHERE edge_id = e.edge_id)
   AND e.kind <> 'retired'
   AND EXISTS (SELECT 1 FROM nodes WHERE node_id = e.src_node_id) AND EXISTS (SELECT 1 FROM nodes WHERE node_id = e.dst_node_id)
   AND NOT EXISTS (SELECT 1 FROM nodes WHERE node_id IN (e.src_node_id, e.dst_node_id) AND kind = 'retired')
 ORDER BY e.event_id DESC;

CREATE VIEW IF NOT EXISTS event_clock AS   -- the latest recorded_at, which claim expiry is checked against
SELECT recorded_at FROM events ORDER BY event_id DESC LIMIT 1;

CREATE VIEW IF NOT EXISTS active_claims AS -- unretired leases unexpired on the event clock
SELECT c.event_id, c.claim_id, c.node_id, c.holder, c.kind, c.expires_at FROM claims c
 WHERE c.kind = 'lease'
   AND NOT EXISTS (SELECT 1 FROM claims WHERE claim_id = c.claim_id AND kind = 'retired')
   AND c.expires_at > (SELECT recorded_at FROM events ORDER BY event_id DESC LIMIT 1)
 ORDER BY c.event_id DESC;

-- ---------------------------------------------------------------- append-only (Invariant 1)
CREATE TRIGGER IF NOT EXISTS events_no_update BEFORE UPDATE ON events BEGIN SELECT RAISE(ABORT, 'INVARIANT: events is append-only'); END;
CREATE TRIGGER IF NOT EXISTS events_no_delete BEFORE DELETE ON events BEGIN SELECT RAISE(ABORT, 'INVARIANT: events is append-only'); END;
CREATE TRIGGER IF NOT EXISTS vocabulary_no_update BEFORE UPDATE ON vocabulary BEGIN SELECT RAISE(ABORT, 'INVARIANT: vocabulary is append-only'); END;
CREATE TRIGGER IF NOT EXISTS vocabulary_no_delete BEFORE DELETE ON vocabulary BEGIN SELECT RAISE(ABORT, 'INVARIANT: vocabulary is append-only'); END;
CREATE TRIGGER IF NOT EXISTS vocabulary_retirements_no_update BEFORE UPDATE ON vocabulary_retirements BEGIN SELECT RAISE(ABORT, 'INVARIANT: vocabulary_retirements is append-only'); END;
CREATE TRIGGER IF NOT EXISTS vocabulary_retirements_no_delete BEFORE DELETE ON vocabulary_retirements BEGIN SELECT RAISE(ABORT, 'INVARIANT: vocabulary_retirements is append-only'); END;
CREATE TRIGGER IF NOT EXISTS nodes_no_update BEFORE UPDATE ON nodes BEGIN SELECT RAISE(ABORT, 'INVARIANT: nodes is append-only'); END;
CREATE TRIGGER IF NOT EXISTS nodes_no_delete BEFORE DELETE ON nodes BEGIN SELECT RAISE(ABORT, 'INVARIANT: nodes is append-only'); END;
CREATE TRIGGER IF NOT EXISTS edges_no_update BEFORE UPDATE ON edges BEGIN SELECT RAISE(ABORT, 'INVARIANT: edges is append-only'); END;
CREATE TRIGGER IF NOT EXISTS edges_no_delete BEFORE DELETE ON edges BEGIN SELECT RAISE(ABORT, 'INVARIANT: edges is append-only'); END;
CREATE TRIGGER IF NOT EXISTS claims_no_update BEFORE UPDATE ON claims BEGIN SELECT RAISE(ABORT, 'INVARIANT: claims is append-only'); END;
CREATE TRIGGER IF NOT EXISTS claims_no_delete BEFORE DELETE ON claims BEGIN SELECT RAISE(ABORT, 'INVARIANT: claims is append-only'); END;

-- ---------------------------------------------------------------- write guards
-- One operation per event: event_payload lists what each event already carries. transfer_node is set
-- only on a claim tombstone, the one row that may be followed (by the transfer's new lease on that node).
CREATE VIEW IF NOT EXISTS event_payload AS
SELECT event_id, NULL AS transfer_node FROM vocabulary
UNION ALL SELECT event_id, NULL FROM vocabulary_retirements
UNION ALL SELECT event_id, NULL FROM nodes
UNION ALL SELECT event_id, NULL FROM edges
UNION ALL SELECT event_id, CASE kind WHEN 'retired' THEN node_id END FROM claims;

-- BEFORE, so a rejected event is never written and nothing rests on the journal undoing it. An
-- auto-assigned id is not visible here: the writer passes event_id = last + 1 itself.
CREATE TRIGGER IF NOT EXISTS events_guard BEFORE INSERT ON events BEGIN
  SELECT RAISE(ABORT, 'INVARIANT: event_id must be last + 1')
   WHERE NEW.event_id IS NOT 1 + COALESCE((SELECT MAX(event_id) FROM events), 0);
  SELECT RAISE(ABORT, 'INVARIANT: recorded_at must not move backward')
   WHERE NEW.recorded_at < (SELECT recorded_at FROM events ORDER BY event_id DESC LIMIT 1);
END;

CREATE TRIGGER IF NOT EXISTS vocabulary_guard BEFORE INSERT ON vocabulary BEGIN
  SELECT RAISE(ABORT, 'INVARIANT: write must attach to the latest event') WHERE NEW.event_id IS NOT (SELECT MAX(event_id) FROM events);
  SELECT RAISE(ABORT, 'INVARIANT: event already carries an operation') -- the four seed kinds share Event #1
   WHERE NOT (NEW.event_id = 1 AND NEW.kind IN ('retired', 'node', 'link', 'lease')) AND EXISTS (SELECT 1 FROM event_payload WHERE event_id = NEW.event_id);
  SELECT RAISE(ABORT, 'INVARIANT: cannot re-add retired kind') WHERE EXISTS (SELECT 1 FROM vocabulary_retirements WHERE kind = NEW.kind);
  SELECT RAISE(ABORT, 'INVARIANT: kind already exists') WHERE EXISTS (SELECT 1 FROM vocabulary WHERE kind = NEW.kind);
  SELECT RAISE(ABORT, 'INVARIANT: vocabulary version must increment by 1') -- seed kinds are V @ v1
   WHERE NEW.version IS NOT CASE WHEN NEW.kind IN ('retired', 'node', 'link', 'lease') THEN 1 ELSE 1 + (SELECT version FROM vocabulary_version) END;
END;

CREATE TRIGGER IF NOT EXISTS vocabulary_retirements_guard BEFORE INSERT ON vocabulary_retirements BEGIN
  SELECT RAISE(ABORT, 'INVARIANT: write must attach to the latest event') WHERE NEW.event_id IS NOT (SELECT MAX(event_id) FROM events);
  SELECT RAISE(ABORT, 'INVARIANT: event already carries an operation') WHERE EXISTS (SELECT 1 FROM event_payload WHERE event_id = NEW.event_id);
  SELECT RAISE(ABORT, 'INVARIANT: seed kind is permanently locked') WHERE NEW.kind IN ('retired', 'node', 'link', 'lease');
  SELECT RAISE(ABORT, 'NOT_FOUND: unknown kind') WHERE NOT EXISTS (SELECT 1 FROM vocabulary WHERE kind = NEW.kind);
  SELECT RAISE(ABORT, 'INVARIANT: kind already retired') WHERE EXISTS (SELECT 1 FROM vocabulary_retirements WHERE kind = NEW.kind);
  SELECT RAISE(ABORT, 'INVARIANT: vocabulary version must increment by 1') WHERE NEW.version <> 1 + (SELECT version FROM vocabulary_version);
END;

CREATE TRIGGER IF NOT EXISTS nodes_guard BEFORE INSERT ON nodes BEGIN
  SELECT RAISE(ABORT, 'INVARIANT: write must attach to the latest event') WHERE NEW.event_id IS NOT (SELECT MAX(event_id) FROM events);
  SELECT RAISE(ABORT, 'INVARIANT: event already carries an operation') WHERE EXISTS (SELECT 1 FROM event_payload WHERE event_id = NEW.event_id);
  SELECT RAISE(ABORT, 'INVARIANT: kind unknown or retired') WHERE NOT EXISTS (SELECT 1 FROM active_vocabulary WHERE kind = NEW.kind);
  SELECT RAISE(ABORT, 'INVARIANT: node is permanently retired') WHERE EXISTS (SELECT 1 FROM nodes WHERE node_id = NEW.node_id AND kind = 'retired');
  SELECT RAISE(ABORT, 'INVARIANT: node retirement value must be None') WHERE NEW.kind = 'retired' AND NEW.value IS NOT NULL;
END;

CREATE TRIGGER IF NOT EXISTS edges_guard BEFORE INSERT ON edges BEGIN
  SELECT RAISE(ABORT, 'INVARIANT: write must attach to the latest event') WHERE NEW.event_id IS NOT (SELECT MAX(event_id) FROM events);
  SELECT RAISE(ABORT, 'INVARIANT: event already carries an operation') WHERE EXISTS (SELECT 1 FROM event_payload WHERE event_id = NEW.event_id);
  SELECT RAISE(ABORT, 'INVARIANT: kind unknown or retired') WHERE NOT EXISTS (SELECT 1 FROM active_vocabulary WHERE kind = NEW.kind);
  SELECT RAISE(ABORT, 'INVARIANT: edge is permanently retired') -- nothing follows a tombstone, so only the newest row can be one
   WHERE 'retired' = (SELECT kind FROM edges WHERE edge_id = NEW.edge_id ORDER BY event_id DESC LIMIT 1);
  SELECT RAISE(ABORT, 'NOT_FOUND: edge endpoint node does not exist')
   WHERE NOT EXISTS (SELECT 1 FROM nodes WHERE node_id = NEW.src_node_id) OR NOT EXISTS (SELECT 1 FROM nodes WHERE node_id = NEW.dst_node_id);
  SELECT RAISE(ABORT, 'INVARIANT: edge endpoint node is retired')
   WHERE EXISTS (SELECT 1 FROM nodes WHERE node_id IN (NEW.src_node_id, NEW.dst_node_id) AND kind = 'retired');
  SELECT RAISE(ABORT, 'NOT_FOUND: cannot retire unknown edge')
   WHERE NEW.kind = 'retired' AND NOT EXISTS (SELECT 1 FROM edges WHERE edge_id = NEW.edge_id);
  SELECT RAISE(ABORT, 'INVARIANT: edge retirement endpoints mismatch')
   WHERE NEW.kind = 'retired' AND (NEW.src_node_id, NEW.dst_node_id)
         <> (SELECT src_node_id, dst_node_id FROM edges WHERE edge_id = NEW.edge_id ORDER BY event_id DESC LIMIT 1);
END;

-- The two guards below are gated on kind, so any other kind must be stopped here, not only by the CHECK.
CREATE TRIGGER IF NOT EXISTS claims_kind_guard BEFORE INSERT ON claims WHEN NEW.kind NOT IN ('lease', 'retired') BEGIN
  SELECT RAISE(ABORT, 'INVARIANT: claim kind must be lease or retired');
END;

-- A lease inserted on an event that already tombstones a claim on its node is the second half of a transfer.
-- On the 3.45.1 floor RAISE takes only a literal message, so each transfer-worded check sits just ahead of its acquire twin.
CREATE TRIGGER IF NOT EXISTS claims_lease_guard BEFORE INSERT ON claims WHEN NEW.kind = 'lease' BEGIN
  SELECT RAISE(ABORT, 'INVARIANT: write must attach to the latest event') WHERE NEW.event_id IS NOT (SELECT MAX(event_id) FROM events);
  SELECT RAISE(ABORT, 'INVARIANT: event already carries an operation')
   WHERE EXISTS (SELECT 1 FROM event_payload WHERE event_id = NEW.event_id AND transfer_node IS NOT NEW.node_id);
  SELECT RAISE(ABORT, 'NOT_FOUND: claim target node does not exist') WHERE NOT EXISTS (SELECT 1 FROM nodes WHERE node_id = NEW.node_id);
  SELECT RAISE(ABORT, 'INVARIANT: target node is retired')
   WHERE EXISTS (SELECT 1 FROM nodes WHERE node_id = NEW.node_id AND kind = 'retired') AND EXISTS (SELECT 1 FROM claims WHERE node_id = NEW.node_id AND kind = 'retired' AND event_id = NEW.event_id);
  SELECT RAISE(ABORT, 'INVARIANT: cannot claim retired node') WHERE EXISTS (SELECT 1 FROM nodes WHERE node_id = NEW.node_id AND kind = 'retired');
  SELECT RAISE(ABORT, 'CONFLICT: old claim expired at recorded_at')
   WHERE EXISTS (SELECT 1 FROM claims WHERE node_id = NEW.node_id AND kind = 'retired' AND event_id = NEW.event_id
                    AND expires_at <= (SELECT recorded_at FROM events WHERE event_id = NEW.event_id));
  SELECT RAISE(ABORT, 'INVARIANT: new_claim_id must be fresh')
   WHERE EXISTS (SELECT 1 FROM claims WHERE claim_id = NEW.claim_id) AND EXISTS (SELECT 1 FROM claims WHERE node_id = NEW.node_id AND kind = 'retired' AND event_id = NEW.event_id);
  SELECT RAISE(ABORT, 'INVARIANT: claim_id must be fresh') WHERE EXISTS (SELECT 1 FROM claims WHERE claim_id = NEW.claim_id);
  SELECT RAISE(ABORT, 'INVARIANT: new_expires_at must be > recorded_at')
   WHERE NEW.expires_at <= (SELECT recorded_at FROM events WHERE event_id = NEW.event_id) AND EXISTS (SELECT 1 FROM claims WHERE node_id = NEW.node_id AND kind = 'retired' AND event_id = NEW.event_id);
  SELECT RAISE(ABORT, 'INVARIANT: expires_at must be > recorded_at')
   WHERE NEW.expires_at <= (SELECT recorded_at FROM events WHERE event_id = NEW.event_id);
  -- Only the node's newest lease can be active: each lease was admitted here with every earlier one retired
  -- or expired, and the clock never moves back. Checking that one row keeps renewal cost flat.
  SELECT RAISE(ABORT, 'CONFLICT: node already holds an active lease')
   WHERE EXISTS (SELECT 1 FROM active_claims WHERE node_id = NEW.node_id
                    AND event_id = (SELECT MAX(event_id) FROM claims WHERE node_id = NEW.node_id AND kind = 'lease'));
END;

CREATE TRIGGER IF NOT EXISTS claims_retire_guard BEFORE INSERT ON claims WHEN NEW.kind = 'retired' BEGIN
  SELECT RAISE(ABORT, 'INVARIANT: write must attach to the latest event') WHERE NEW.event_id IS NOT (SELECT MAX(event_id) FROM events);
  SELECT RAISE(ABORT, 'INVARIANT: event already carries an operation') WHERE EXISTS (SELECT 1 FROM event_payload WHERE event_id = NEW.event_id);
  SELECT RAISE(ABORT, 'NOT_FOUND: unknown claim_id') WHERE NOT EXISTS (SELECT 1 FROM claims WHERE claim_id = NEW.claim_id AND kind = 'lease');
  SELECT RAISE(ABORT, 'INVARIANT: claim already retired') WHERE EXISTS (SELECT 1 FROM claims WHERE claim_id = NEW.claim_id AND kind = 'retired');
  SELECT RAISE(ABORT, 'INVARIANT: claim tombstone must echo its lease')
   WHERE NOT EXISTS (SELECT 1 FROM claims WHERE claim_id = NEW.claim_id AND kind = 'lease' AND node_id = NEW.node_id
                        AND holder = NEW.holder AND expires_at = NEW.expires_at);
END;

-- ---------------------------------------------------------------- Event #1 seed: V @ v1
-- Each WHERE keeps a re-run from offering rows at all, so the BEFORE INSERT guards stay silent.
INSERT OR IGNORE INTO events (event_id, recorded_at)
SELECT 1, unixepoch() WHERE NOT EXISTS (SELECT 1 FROM events);
WITH seed (kind) AS (VALUES ('retired'), ('node'), ('link'), ('lease'))
INSERT OR IGNORE INTO vocabulary (kind, event_id, version)
SELECT kind, 1, 1 FROM seed WHERE kind NOT IN (SELECT kind FROM vocabulary);

-- ---------------------------------------------------------------- format stamp
-- Last, so inside the opening transaction a stamped file is a fully initialised one. Setting it takes the
-- write lock even when unchanged: the store reads both first and runs this script only on an empty file.
PRAGMA application_id = 0x464C5947; -- 'FLYG'
PRAGMA user_version = 1;            -- raise whenever any object above changes

