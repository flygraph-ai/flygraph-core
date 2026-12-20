use std::fmt;
use std::io::Read;
use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant};

use rusqlite::types::{ToSql, Type};
use rusqlite::{Connection, ErrorCode, OpenFlags, Row, TransactionBehavior};
pub use uuid::Uuid;

pub const RETIRED_KIND: &str = "flygraph:retired";
pub const LEASE_KIND: &str = "flygraph:lease";

const SCHEMA: &str = include_str!("schema.sql");
const APPLICATION_ID: i64 = 0x464C_5947;
const USER_VERSION: i64 = 7;
const STATEMENT_CACHE: usize = 64;
const BUSY_TIMEOUT: Duration = Duration::from_millis(5000);
const WAL_DEADLINE: Duration = Duration::from_secs(5);
const WAL_RETRY_PAUSE: Duration = Duration::from_millis(10);
const REQUIRED_OBJECTS: i64 = 35;

const READ_STAMP: &str = "SELECT (SELECT application_id FROM pragma_application_id), \
     (SELECT user_version FROM pragma_user_version), (SELECT COUNT(*) FROM sqlite_schema)";

const READ_SCHEMA: &str = "SELECT COUNT(*) FROM sqlite_schema WHERE (type, name) IN (\
     ('table', 'events'), ('table', 'vocabulary'), ('table', 'nodes'), ('table', 'edges'), \
     ('table', 'claims'), ('index', 'nodes_by_id'), ('index', 'edges_by_id'), \
     ('index', 'edges_by_src'), ('index', 'edges_by_dst'), ('index', 'claims_by_node'), \
     ('index', 'claims_by_event'), ('index', 'vocabulary_by_event'), \
     ('view', 'vocabulary_version'), ('view', 'active_vocabulary'), ('view', 'active_nodes'), \
     ('view', 'active_edges'), ('view', 'event_clock'), ('view', 'unretired_leases'), \
     ('trigger', 'events_no_update'), ('trigger', 'events_no_delete'), \
     ('trigger', 'vocabulary_no_update'), ('trigger', 'vocabulary_no_delete'), \
     ('trigger', 'nodes_no_update'), ('trigger', 'nodes_no_delete'), \
     ('trigger', 'edges_no_update'), ('trigger', 'edges_no_delete'), \
     ('trigger', 'claims_no_update'), ('trigger', 'claims_no_delete'), \
     ('trigger', 'events_guard'), ('trigger', 'vocabulary_guard'), ('trigger', 'nodes_guard'), \
     ('trigger', 'edges_guard'), ('trigger', 'claims_lease_guard'), \
     ('trigger', 'claims_successor_guard'), ('trigger', 'claims_retire_guard'))";

const INSERT_EVENT: &str = "INSERT INTO events (event_id, recorded_at) \
     VALUES ((SELECT MAX(event_id) FROM events) + 1, MAX((SELECT recorded_at FROM event_clock), ?1)) \
     RETURNING event_id";

const INSERT_KIND: &str = "INSERT INTO vocabulary (event_id, kind, action, version) \
     VALUES (?1, ?2, 'add', 1 + (SELECT version FROM vocabulary_version))";

const INSERT_KIND_RETIREMENT: &str = "INSERT INTO vocabulary (event_id, kind, action, version) \
     VALUES (?1, ?2, 'retire', 1 + (SELECT version FROM vocabulary_version))";

const INSERT_NODE: &str =
    "INSERT INTO nodes (event_id, node_id, kind, value) VALUES (?1, ?2, ?3, ?4)";

const INSERT_EDGE: &str = "INSERT INTO edges (event_id, edge_id, src_node_id, dst_node_id, kind) \
     VALUES (?1, ?2, ?3, ?4, ?5)";

const INSERT_LEASE: &str = "INSERT INTO claims (event_id, claim_id, node_id, holder, kind, expires_at) \
     VALUES (?1, ?2, ?3, ?4, 'flygraph:lease', ?5)";

const INSERT_TOMBSTONE: &str = "INSERT INTO claims (event_id, claim_id, node_id, holder, kind, expires_at) \
     VALUES (?1, ?2, \
     (SELECT node_id FROM claims WHERE claim_id = ?2 AND kind = 'flygraph:lease'), \
     (SELECT holder FROM claims WHERE claim_id = ?2 AND kind = 'flygraph:lease'), \
     'flygraph:retired', \
     (SELECT expires_at FROM claims WHERE claim_id = ?2 AND kind = 'flygraph:lease'))";

const INSERT_SUCCESSOR_LEASE: &str = "INSERT INTO claims (event_id, claim_id, node_id, holder, kind, expires_at) \
     VALUES (?1, ?2, (SELECT node_id FROM claims WHERE claim_id = ?3 AND kind = 'flygraph:lease'), ?4, 'flygraph:lease', ?5)";

const SELECT_VERSION: &str = "SELECT version FROM vocabulary_version";

const SELECT_KINDS: &str = "SELECT kind FROM active_vocabulary ORDER BY event_id DESC, kind ASC";

const SELECT_NODES: &str = "SELECT event_id, node_id, kind, value FROM active_nodes \
     ORDER BY event_id DESC, node_id ASC, kind ASC";

const SELECT_EDGES: &str = "SELECT event_id, edge_id, src_node_id, dst_node_id, kind \
     FROM active_edges ORDER BY event_id DESC, edge_id ASC";

const SELECT_CLAIMS: &str = "SELECT event_id, claim_id, node_id, holder, kind, expires_at \
     FROM unretired_leases WHERE expires_at > MAX((SELECT recorded_at FROM event_clock), ?1) \
     ORDER BY event_id DESC, claim_id ASC";

const SELECT_CLOCK: &str = "SELECT recorded_at FROM event_clock";

const SELECT_NODE: &str = "SELECT event_id, node_id, kind, value FROM active_nodes \
     WHERE node_id = ?1 ORDER BY event_id DESC, kind ASC";

const SELECT_EDGE: &str = "SELECT event_id, edge_id, src_node_id, dst_node_id, kind \
     FROM active_edges WHERE edge_id = ?1";

const SELECT_LEASE: &str = "SELECT event_id, claim_id, node_id, holder, kind, expires_at \
     FROM unretired_leases \
     WHERE node_id = ?1 AND expires_at > MAX((SELECT recorded_at FROM event_clock), ?2) \
     ORDER BY event_id DESC, claim_id ASC LIMIT 1";

const SELECT_EDGES_FROM: &str = "SELECT event_id, edge_id, src_node_id, dst_node_id, kind \
     FROM active_edges WHERE src_node_id = ?1 ORDER BY event_id DESC, edge_id ASC";

const SELECT_EDGES_TO: &str = "SELECT event_id, edge_id, src_node_id, dst_node_id, kind \
     FROM active_edges WHERE dst_node_id = ?1 ORDER BY event_id DESC, edge_id ASC";

const SELECT_NODE_HISTORY: &str = "SELECT n.event_id, n.node_id, n.kind, n.value, x.recorded_at \
     FROM nodes n JOIN events x ON x.event_id = n.event_id \
     WHERE n.node_id = ?1 ORDER BY n.event_id DESC, n.kind ASC";

const SELECT_CLAIM_HISTORY: &str = "SELECT c.event_id, c.claim_id, c.node_id, c.holder, c.kind, c.expires_at, x.recorded_at \
     FROM claims c JOIN events x ON x.event_id = c.event_id \
     WHERE c.node_id = ?1 ORDER BY c.event_id DESC, c.kind ASC, c.claim_id ASC";

const SELECT_EVENTS_AFTER: &str = "WITH page AS (SELECT event_id, recorded_at FROM events \
     WHERE event_id > ?1 ORDER BY event_id ASC LIMIT ?2) \
     SELECT * FROM (\
     SELECT p.event_id AS event_id, p.recorded_at AS recorded_at, 'vocabulary' AS source, \
     r.kind AS kind, r.action AS detail, NULL AS extra, NULL AS more, r.version AS version \
     FROM page p CROSS JOIN vocabulary r ON r.event_id = p.event_id \
     UNION ALL SELECT p.event_id, p.recorded_at, 'nodes', r.kind, r.node_id, r.value, NULL, NULL \
     FROM page p CROSS JOIN nodes r ON r.event_id = p.event_id \
     UNION ALL SELECT p.event_id, p.recorded_at, 'edges', r.kind, r.edge_id, r.src_node_id, r.dst_node_id, NULL \
     FROM page p CROSS JOIN edges r ON r.event_id = p.event_id \
     UNION ALL SELECT p.event_id, p.recorded_at, 'claims', r.kind, r.claim_id, r.node_id, r.holder, r.expires_at \
     FROM page p CROSS JOIN claims r ON r.event_id = p.event_id) \
     ORDER BY event_id ASC, \
     CASE kind WHEN 'flygraph:retired' THEN 0 WHEN 'flygraph:lease' THEN 1 ELSE 2 END ASC, \
     kind ASC, detail ASC";

const SELECT_NODES_BY_KINDS: &str = "WITH matched AS (SELECT node_id, MIN(event_id) AS first, MAX(event_id) AS newest \
     FROM nodes GROUP BY node_id HAVING SUM(kind = 'flygraph:retired') = 0 \
     AND (SELECT COUNT(*) FROM (SELECT DISTINCT value FROM json_each(?1)) \
          WHERE value IN (SELECT kind FROM nodes AS carried WHERE carried.node_id = nodes.node_id)) \
         = (SELECT COUNT(DISTINCT value) FROM json_each(?1)) \
     AND NOT EXISTS (SELECT 1 FROM json_each(?2) \
          WHERE value IN (SELECT kind FROM nodes AS carried WHERE carried.node_id = nodes.node_id)) \
     ORDER BY newest DESC, node_id ASC LIMIT ?3) \
     SELECT n.event_id, n.node_id, n.kind, n.value \
     FROM matched m JOIN active_nodes n ON n.node_id = m.node_id \
     ORDER BY n.event_id DESC, n.node_id ASC, n.kind ASC";

const SELECT_UNCLAIMED_NODES: &str = "WITH matched AS (SELECT node_id, MIN(event_id) AS first, MAX(event_id) AS newest \
     FROM nodes GROUP BY node_id HAVING SUM(kind = 'flygraph:retired') = 0 \
     AND (SELECT COUNT(*) FROM (SELECT DISTINCT value FROM json_each(?1)) \
          WHERE value IN (SELECT kind FROM nodes AS carried WHERE carried.node_id = nodes.node_id)) \
         = (SELECT COUNT(DISTINCT value) FROM json_each(?1)) \
     AND NOT EXISTS (SELECT 1 FROM json_each(?2) \
          WHERE value IN (SELECT kind FROM nodes AS carried WHERE carried.node_id = nodes.node_id)) \
     AND NOT EXISTS (SELECT 1 FROM unretired_leases \
          WHERE node_id = nodes.node_id \
          AND expires_at > MAX((SELECT recorded_at FROM event_clock), ?3)) \
     ORDER BY first ASC, node_id ASC LIMIT ?4) \
     SELECT n.event_id, n.node_id, n.kind, n.value \
     FROM matched m JOIN active_nodes n ON n.node_id = m.node_id \
     ORDER BY m.first ASC, n.event_id DESC, n.kind ASC";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EventId(pub i64);

impl fmt::Display for EventId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum StoreError {
    InvariantViolation(String),
    ClaimConflict(String),
    NotFound(String),
    Storage(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::InvariantViolation(message)
            | StoreError::ClaimConflict(message)
            | StoreError::NotFound(message)
            | StoreError::Storage(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for StoreError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VocabState {
    pub version: i64,
    pub kinds: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeRow {
    pub event_id: EventId,
    pub node_id: String,
    pub kind: String,
    pub value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdgeRow {
    pub event_id: EventId,
    pub edge_id: String,
    pub src_node_id: String,
    pub dst_node_id: String,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimRow {
    pub event_id: EventId,
    pub claim_id: Uuid,
    pub node_id: String,
    pub holder: String,
    pub kind: String,
    pub expires_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KindRow {
    pub event_id: EventId,
    pub kind: String,
    pub version: i64,
    pub retired: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Change {
    Kind(KindRow),
    Node(NodeRow),
    Edge(EdgeRow),
    Claim(ClaimRow),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recorded<T> {
    pub event_id: EventId,
    pub recorded_at: i64,
    pub row: T,
}

#[derive(Debug)]
pub struct GraphStore {
    conn: Connection,
}

impl GraphStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let path = path.as_ref();
        refuse_incomplete_header(path)?;
        let allow_create = !existing_nonempty(path);
        let wait_for_peer = !allow_create && sqlite_header(path);
        Self::init(
            Connection::open(path).map_err(fail)?,
            allow_create,
            wait_for_peer,
        )
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        Self::init(Connection::open_in_memory().map_err(fail)?, true, false)
    }

    pub fn open_existing(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let path = path.as_ref();
        inspect_existing_path(path)?;
        refuse_incomplete_header(path)?;
        inspect_existing_path(path)?;
        let wait_for_peer = sqlite_header(path);
        let conn = open_existing_connection(path)?;
        Self::init(conn, false, wait_for_peer)
    }

    fn init(
        mut conn: Connection,
        allow_create: bool,
        wait_for_peer: bool,
    ) -> Result<Self, StoreError> {
        conn.busy_timeout(BUSY_TIMEOUT).map_err(fail)?;
        let fresh = ready_schema(&conn, allow_create, wait_for_peer)?;
        conn.pragma_update(None, "foreign_keys", "ON")
            .map_err(fail)?;
        conn.pragma_update(None, "synchronous", "FULL")
            .map_err(fail)?;
        let journal_mode = enable_wal(&conn).map_err(fail)?;
        if journal_mode != "wal" && journal_mode != "memory" {
            return Err(StoreError::Storage(format!(
                "STORAGE: journal_mode is {journal_mode}, expected wal"
            )));
        }
        if fresh {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(fail)?;
            if needs_schema(&tx)? {
                tx.execute_batch(SCHEMA).map_err(fail)?;
            }
            tx.commit().map_err(fail)?;
        }
        conn.set_prepared_statement_cache_capacity(STATEMENT_CACHE);
        Ok(Self { conn })
    }

    pub fn add_kind(&mut self, now: i64, kind: &str) -> Result<EventId, StoreError> {
        self.append(now, |conn, event_id| {
            exec(conn, INSERT_KIND, &[&event_id, &kind])
        })
    }

    pub fn retire_kind(&mut self, now: i64, kind: &str) -> Result<EventId, StoreError> {
        self.append(now, |conn, event_id| {
            exec(conn, INSERT_KIND_RETIREMENT, &[&event_id, &kind])
        })
    }

    pub fn record_node(
        &mut self,
        now: i64,
        node_id: &str,
        kind: &str,
        value: Option<&str>,
    ) -> Result<EventId, StoreError> {
        self.append(now, |conn, event_id| {
            exec(conn, INSERT_NODE, &[&event_id, &node_id, &kind, &value])
        })
    }

    pub fn record_edge(
        &mut self,
        now: i64,
        edge_id: &str,
        src_node_id: &str,
        dst_node_id: &str,
        kind: &str,
    ) -> Result<EventId, StoreError> {
        self.append(now, |conn, event_id| {
            exec(
                conn,
                INSERT_EDGE,
                &[&event_id, &edge_id, &src_node_id, &dst_node_id, &kind],
            )
        })
    }

    pub fn retire_node(&mut self, now: i64, node_id: &str) -> Result<EventId, StoreError> {
        self.record_node(now, node_id, RETIRED_KIND, None)
    }

    pub fn retire_edge(
        &mut self,
        now: i64,
        edge_id: &str,
        src_node_id: &str,
        dst_node_id: &str,
    ) -> Result<EventId, StoreError> {
        self.record_edge(now, edge_id, src_node_id, dst_node_id, RETIRED_KIND)
    }

    pub fn acquire_claim(
        &mut self,
        now: i64,
        node_id: &str,
        holder: &str,
        expires_at: i64,
        claim_id: Uuid,
    ) -> Result<EventId, StoreError> {
        let claim_id = claim_id.to_string();
        self.append(now, |conn, event_id| {
            exec(
                conn,
                INSERT_LEASE,
                &[&event_id, &claim_id, &node_id, &holder, &expires_at],
            )
        })
    }

    pub fn retire_claim(&mut self, now: i64, claim_id: Uuid) -> Result<EventId, StoreError> {
        let claim_id = claim_id.to_string();
        self.append(now, |conn, event_id| {
            exec(conn, INSERT_TOMBSTONE, &[&event_id, &claim_id])
        })
    }

    pub fn transfer_claim(
        &mut self,
        now: i64,
        old_claim_id: Uuid,
        new_holder: &str,
        new_expires_at: i64,
        new_claim_id: Uuid,
    ) -> Result<EventId, StoreError> {
        let old_claim_id = old_claim_id.to_string();
        let new_claim_id = new_claim_id.to_string();
        self.append(now, |conn, event_id| {
            exec(conn, INSERT_TOMBSTONE, &[&event_id, &old_claim_id])?;
            exec(
                conn,
                INSERT_SUCCESSOR_LEASE,
                &[
                    &event_id,
                    &new_claim_id,
                    &old_claim_id,
                    &new_holder,
                    &new_expires_at,
                ],
            )
        })
    }

    pub fn vocabulary(&self) -> Result<VocabState, StoreError> {
        let tx = self.conn.unchecked_transaction().map_err(fail)?;
        let version = tx
            .prepare_cached(SELECT_VERSION)
            .and_then(|mut statement| statement.query_row([], |row| row.get(0)))
            .map_err(fail)?;
        let kinds = select(&tx, SELECT_KINDS, &[], |row| row.get(0))?;
        tx.commit().map_err(fail)?;
        Ok(VocabState { version, kinds })
    }

    pub fn active_nodes(&self) -> Result<Vec<NodeRow>, StoreError> {
        select(&self.conn, SELECT_NODES, &[], node_row)
    }

    pub fn active_edges(&self) -> Result<Vec<EdgeRow>, StoreError> {
        select(&self.conn, SELECT_EDGES, &[], edge_row)
    }

    pub fn active_claims(&self, now: i64) -> Result<Vec<ClaimRow>, StoreError> {
        select(&self.conn, SELECT_CLAIMS, &[&now], claim_row)
    }

    pub fn last_recorded_at(&self) -> Result<i64, StoreError> {
        self.conn
            .prepare_cached(SELECT_CLOCK)
            .and_then(|mut statement| statement.query_row([], |row| row.get(0)))
            .map_err(fail)
    }

    pub fn active_node(&self, node_id: &str) -> Result<Vec<NodeRow>, StoreError> {
        select(&self.conn, SELECT_NODE, &[&node_id], node_row)
    }

    pub fn active_edge(&self, edge_id: &str) -> Result<Option<EdgeRow>, StoreError> {
        select(&self.conn, SELECT_EDGE, &[&edge_id], edge_row).map(|mut rows| rows.pop())
    }

    pub fn active_lease(&self, node_id: &str, now: i64) -> Result<Option<ClaimRow>, StoreError> {
        select(&self.conn, SELECT_LEASE, &[&node_id, &now], claim_row).map(|mut rows| rows.pop())
    }

    pub fn nodes_by_kinds(
        &self,
        all_of: &[&str],
        none_of: &[&str],
        limit: u32,
    ) -> Result<Vec<NodeRow>, StoreError> {
        let all_json = json_array(all_of);
        let none_json = json_array(none_of);
        select(
            &self.conn,
            SELECT_NODES_BY_KINDS,
            &[&all_json, &none_json, &limit],
            node_row,
        )
    }

    pub fn unclaimed_nodes(
        &self,
        all_of: &[&str],
        none_of: &[&str],
        now: i64,
        limit: u32,
    ) -> Result<Vec<NodeRow>, StoreError> {
        let all_json = json_array(all_of);
        let none_json = json_array(none_of);
        select(
            &self.conn,
            SELECT_UNCLAIMED_NODES,
            &[&all_json, &none_json, &now, &limit],
            node_row,
        )
    }

    pub fn edges_from(&self, node_id: &str) -> Result<Vec<EdgeRow>, StoreError> {
        select(&self.conn, SELECT_EDGES_FROM, &[&node_id], edge_row)
    }

    pub fn edges_to(&self, node_id: &str) -> Result<Vec<EdgeRow>, StoreError> {
        select(&self.conn, SELECT_EDGES_TO, &[&node_id], edge_row)
    }

    pub fn node_history(&self, node_id: &str) -> Result<Vec<Recorded<NodeRow>>, StoreError> {
        select(&self.conn, SELECT_NODE_HISTORY, &[&node_id], |row| {
            recorded(row, 4, node_row)
        })
    }

    pub fn claim_history(&self, node_id: &str) -> Result<Vec<Recorded<ClaimRow>>, StoreError> {
        select(&self.conn, SELECT_CLAIM_HISTORY, &[&node_id], |row| {
            recorded(row, 6, claim_row)
        })
    }

    pub fn events_after(
        &self,
        after: EventId,
        limit: u32,
    ) -> Result<Vec<Recorded<Change>>, StoreError> {
        select(
            &self.conn,
            SELECT_EVENTS_AFTER,
            &[&after.0, &limit],
            |row| recorded(row, 1, change),
        )
    }

    fn append(
        &mut self,
        now: i64,
        payload: impl Fn(&Connection, i64) -> rusqlite::Result<()>,
    ) -> Result<EventId, StoreError> {
        let event_id = write_once(&mut self.conn, now, &payload).map_err(fail)?;
        Ok(EventId(event_id))
    }
}

fn existing_nonempty(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|meta| meta.is_file() && meta.len() > 0)
        .unwrap_or(false)
}

fn missing_database() -> StoreError {
    StoreError::NotFound("NOT_FOUND: database file does not exist".into())
}

fn inspect_existing_path(path: &Path) -> Result<(), StoreError> {
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(missing_database());
        }
        Err(error) => return Err(StoreError::Storage(format!("STORAGE: {error}"))),
    };
    if meta.is_dir() {
        return Err(StoreError::Storage(
            "STORAGE: database path is a directory".into(),
        ));
    }
    if meta.is_file() && meta.len() == 0 {
        return Err(StoreError::Storage(
            "STORAGE: database file is empty".into(),
        ));
    }
    if !meta.is_file() {
        return Err(StoreError::Storage(
            "STORAGE: database path is not a file".into(),
        ));
    }
    refuse_unwritable(path)
}

fn refuse_unwritable(path: &Path) -> Result<(), StoreError> {
    match std::fs::OpenOptions::new().write(true).open(path) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(missing_database()),
        Err(error) => Err(StoreError::Storage(format!("STORAGE: {error}"))),
    }
}

fn open_existing_connection(path: &Path) -> Result<Connection, StoreError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    match Connection::open_with_flags(path, flags) {
        Ok(conn) => Ok(conn),
        Err(error) if error.sqlite_error_code() == Some(ErrorCode::CannotOpen) => {
            inspect_existing_path(path)?;
            Err(fail(error))
        }
        Err(error) => Err(fail(error)),
    }
}

fn file_len(path: &Path) -> u64 {
    std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0)
}

fn refuse_short_header(path: &Path) -> Result<(), StoreError> {
    let Ok(meta) = std::fs::metadata(path) else {
        return Ok(());
    };
    let len = meta.len();
    if meta.is_file() && len > 0 && len < 100 {
        return Err(StoreError::Storage(format!(
            "STORAGE: database file is truncated: {len} bytes"
        )));
    }
    Ok(())
}

fn refuse_incomplete_header(path: &Path) -> Result<(), StoreError> {
    let deadline = Instant::now() + WAL_DEADLINE;
    let mut last_len = 0;
    loop {
        match refuse_short_header(path) {
            Ok(()) => return Ok(()),
            Err(error) => {
                let len = file_len(path);
                if Instant::now() < deadline && len > last_len {
                    last_len = len;
                    sleep(WAL_RETRY_PAUSE);
                    continue;
                }
                return Err(error);
            }
        }
    }
}

fn sqlite_header(path: &Path) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 16];
    match file.read_exact(&mut magic) {
        Ok(()) => magic == *b"SQLite format 3\0",
        Err(_) => false,
    }
}

fn ready_schema(
    conn: &Connection,
    allow_create: bool,
    wait_for_peer: bool,
) -> Result<bool, StoreError> {
    let fresh = needs_schema(conn)?;
    if !fresh || allow_create {
        return Ok(fresh);
    }
    if !wait_for_peer {
        return Err(StoreError::Storage(
            "STORAGE: refusing to initialize a non-empty database file".into(),
        ));
    }
    let deadline = Instant::now() + WAL_DEADLINE;
    loop {
        sleep(WAL_RETRY_PAUSE);
        match needs_schema(conn) {
            Ok(false) => return Ok(false),
            Ok(true) if Instant::now() < deadline => {}
            Ok(true) => {
                return Err(StoreError::Storage(
                    "STORAGE: refusing to initialize a non-empty database file".into(),
                ));
            }
            Err(error) if Instant::now() < deadline && storage_busy(&error) => {}
            Err(error) => return Err(error),
        }
    }
}

fn storage_busy(error: &StoreError) -> bool {
    match error {
        StoreError::Storage(message) => {
            message.contains("database is locked") || message.contains("database is busy")
        }
        StoreError::InvariantViolation(_)
        | StoreError::ClaimConflict(_)
        | StoreError::NotFound(_) => false,
    }
}

fn enable_wal(conn: &Connection) -> rusqlite::Result<String> {
    let deadline = Instant::now() + WAL_DEADLINE;
    loop {
        match conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0)) {
            Err(error)
                if Instant::now() < deadline
                    && error.sqlite_error_code() == Some(ErrorCode::DatabaseBusy) =>
            {
                sleep(WAL_RETRY_PAUSE);
            }
            result => return result,
        }
    }
}

fn write_once(
    conn: &mut Connection,
    now: i64,
    payload: &impl Fn(&Connection, i64) -> rusqlite::Result<()>,
) -> rusqlite::Result<i64> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let event_id = tx
        .prepare_cached(INSERT_EVENT)
        .and_then(|mut statement| statement.query_row([now], |row| row.get(0)))?;
    payload(&tx, event_id)?;
    tx.commit()?;
    Ok(event_id)
}

fn needs_schema(conn: &Connection) -> Result<bool, StoreError> {
    let stamp: (i64, i64, i64) = conn
        .query_row(READ_STAMP, [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .map_err(fail)?;
    match stamp {
        (APPLICATION_ID, USER_VERSION, objects) => intact(conn, objects),
        (0, 0, 0) => Ok(true),
        (application_id, user_version, objects) => Err(StoreError::Storage(format!(
            "STORAGE: not a flygraph store at format {USER_VERSION}: application_id \
             {application_id:#x}, user_version {user_version}, {objects} schema objects"
        ))),
    }
}

fn intact(conn: &Connection, objects: i64) -> Result<bool, StoreError> {
    let found: i64 = conn
        .query_row(READ_SCHEMA, [], |row| row.get(0))
        .map_err(fail)?;
    if found == REQUIRED_OBJECTS {
        Ok(false)
    } else {
        Err(StoreError::Storage(format!(
            "STORAGE: flygraph store at format {USER_VERSION} is missing schema objects: \
             found {found} of {REQUIRED_OBJECTS} required names among {objects} schema objects"
        )))
    }
}

fn exec(conn: &Connection, sql: &str, params: &[&dyn ToSql]) -> rusqlite::Result<()> {
    conn.prepare_cached(sql)?.execute(params).map(drop)
}

fn select<T>(
    conn: &Connection,
    sql: &str,
    params: &[&dyn ToSql],
    map: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>, StoreError> {
    let mut statement = conn.prepare_cached(sql).map_err(fail)?;
    let rows = statement.query_map(params, map).map_err(fail)?;
    rows.collect::<rusqlite::Result<Vec<T>>>().map_err(fail)
}

fn json_array(kinds: &[&str]) -> String {
    let mut json = String::from("[");
    for (index, kind) in kinds.iter().enumerate() {
        if index > 0 {
            json.push(',');
        }
        push_json_string(&mut json, kind);
    }
    json.push(']');
    json
}

fn push_json_string(json: &mut String, text: &str) {
    json.push('"');
    for ch in text.chars() {
        push_json_char(json, ch);
    }
    json.push('"');
}

fn push_json_char(json: &mut String, ch: char) {
    match ch {
        '"' => json.push_str("\\\""),
        '\\' => json.push_str("\\\\"),
        c if c <= '\u{1f}' => json.push_str(&format!("\\u{:04x}", c as u32)),
        c => json.push(c),
    }
}

fn node_row(row: &Row<'_>) -> rusqlite::Result<NodeRow> {
    Ok(NodeRow {
        event_id: EventId(row.get(0)?),
        node_id: row.get(1)?,
        kind: row.get(2)?,
        value: row.get(3)?,
    })
}

fn edge_row(row: &Row<'_>) -> rusqlite::Result<EdgeRow> {
    Ok(EdgeRow {
        event_id: EventId(row.get(0)?),
        edge_id: row.get(1)?,
        src_node_id: row.get(2)?,
        dst_node_id: row.get(3)?,
        kind: row.get(4)?,
    })
}

fn claim_row(row: &Row<'_>) -> rusqlite::Result<ClaimRow> {
    Ok(ClaimRow {
        event_id: EventId(row.get(0)?),
        claim_id: claim_id(row, 1)?,
        node_id: row.get(2)?,
        holder: row.get(3)?,
        kind: row.get(4)?,
        expires_at: row.get(5)?,
    })
}

fn recorded<T>(
    row: &Row<'_>,
    recorded_at: usize,
    map: impl Fn(&Row<'_>) -> rusqlite::Result<T>,
) -> rusqlite::Result<Recorded<T>> {
    Ok(Recorded {
        event_id: EventId(row.get(0)?),
        recorded_at: row.get(recorded_at)?,
        row: map(row)?,
    })
}

fn change(row: &Row<'_>) -> rusqlite::Result<Change> {
    let event_id = EventId(row.get(0)?);
    let table: String = row.get(2)?;
    let kind = row.get(3)?;
    Ok(match table.as_str() {
        "vocabulary" => {
            let action: String = row.get(4)?;
            Change::Kind(KindRow {
                event_id,
                kind,
                version: row.get(7)?,
                retired: action == "retire",
            })
        }
        "nodes" => Change::Node(NodeRow {
            event_id,
            node_id: row.get(4)?,
            kind,
            value: row.get(5)?,
        }),
        "edges" => Change::Edge(EdgeRow {
            event_id,
            edge_id: row.get(4)?,
            src_node_id: row.get(5)?,
            dst_node_id: row.get(6)?,
            kind,
        }),
        _ => Change::Claim(ClaimRow {
            event_id,
            claim_id: claim_id(row, 4)?,
            node_id: row.get(5)?,
            holder: row.get(6)?,
            kind,
            expires_at: row.get(7)?,
        }),
    })
}

fn claim_id(row: &Row<'_>, index: usize) -> rusqlite::Result<Uuid> {
    let text: String = row.get(index)?;
    Uuid::parse_str(&text).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(index, Type::Text, Box::new(error))
    })
}

fn fail(error: rusqlite::Error) -> StoreError {
    let raised = match &error {
        rusqlite::Error::SqliteFailure(_, Some(message)) => message.as_str(),
        _ => "",
    };
    if raised.starts_with("INVARIANT:") {
        StoreError::InvariantViolation(raised.to_string())
    } else if raised.starts_with("CONFLICT:") {
        StoreError::ClaimConflict(raised.to_string())
    } else if raised.starts_with("NOT_FOUND:") {
        StoreError::NotFound(raised.to_string())
    } else {
        StoreError::Storage(format!("STORAGE: {error}"))
    }
}

#[cfg(test)]
mod live_pragmas {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new() -> Self {
            let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir()
                .join(format!("flygraph-s2a-pragma-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("temp dir");
            TempDir(dir)
        }

        fn db(&self) -> std::path::PathBuf {
            self.0.join("graph.db")
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn pragma_i64(conn: &Connection, name: &str) -> i64 {
        conn.query_row(&format!("PRAGMA {name}"), [], |row| row.get(0))
            .expect(name)
    }

    #[test]
    fn live_connection_pragmas_match_wal_full_and_busy_timeout() {
        let dir = TempDir::new();
        let path = dir.db();
        let store = GraphStore::open(&path).expect("open");
        let mode: String = store
            .conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .expect("journal_mode");
        assert_eq!(mode, "wal");
        assert_eq!(pragma_i64(&store.conn, "foreign_keys"), 1);
        assert_eq!(pragma_i64(&store.conn, "synchronous"), 2);
        assert_eq!(pragma_i64(&store.conn, "busy_timeout"), 5000);
        drop(store);
        let store = GraphStore::open_existing(&path).expect("open_existing");
        let mode: String = store
            .conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .expect("journal_mode");
        assert_eq!(mode, "wal");
        assert_eq!(pragma_i64(&store.conn, "foreign_keys"), 1);
        assert_eq!(pragma_i64(&store.conn, "synchronous"), 2);
        assert_eq!(pragma_i64(&store.conn, "busy_timeout"), 5000);
    }
}
