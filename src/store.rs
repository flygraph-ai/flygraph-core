use std::fmt;
use std::path::Path;
use std::thread::sleep;
use std::time::Duration;

use rusqlite::types::{ToSql, Type};
use rusqlite::{Connection, ErrorCode, Row, TransactionBehavior};
pub use uuid::Uuid;

const SCHEMA: &str = include_str!("schema.sql");
const APPLICATION_ID: i64 = 0x464C_5947;
const USER_VERSION: i64 = 5;
const STATEMENT_CACHE: usize = 64;
const WAL_ATTEMPTS: u32 = 500;
const WAL_RETRY_PAUSE: Duration = Duration::from_millis(10);

const READ_STAMP: &str = "SELECT (SELECT application_id FROM pragma_application_id), \
     (SELECT user_version FROM pragma_user_version), (SELECT COUNT(*) FROM sqlite_schema)";

const INSERT_EVENT: &str = "INSERT INTO events (event_id, recorded_at) \
     VALUES ((SELECT MAX(event_id) FROM events) + 1, MAX((SELECT recorded_at FROM event_clock), ?1)) \
     RETURNING event_id";

const INSERT_KIND: &str = "INSERT INTO vocabulary (kind, event_id, version) \
     VALUES (?2, ?1, 1 + (SELECT version FROM vocabulary_version))";

const INSERT_KIND_RETIREMENT: &str = "INSERT INTO vocabulary_retirements (kind, event_id, version) \
     VALUES (?2, ?1, 1 + (SELECT version FROM vocabulary_version))";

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

const SELECT_NODES: &str =
    "SELECT event_id, node_id, kind, value FROM active_nodes ORDER BY event_id DESC";

const SELECT_EDGES: &str = "SELECT event_id, edge_id, src_node_id, dst_node_id, kind \
     FROM active_edges ORDER BY event_id DESC";

const SELECT_CLAIMS: &str = "SELECT event_id, claim_id, node_id, holder, kind, expires_at \
     FROM unretired_leases WHERE expires_at > MAX((SELECT recorded_at FROM event_clock), ?1) \
     ORDER BY event_id DESC";

const SELECT_CLOCK: &str = "SELECT recorded_at FROM event_clock";

const SELECT_NODE: &str = "SELECT event_id, node_id, kind, value FROM active_nodes \
     WHERE node_id = ?1 ORDER BY event_id DESC";

const SELECT_EDGE: &str = "SELECT event_id, edge_id, src_node_id, dst_node_id, kind \
     FROM active_edges WHERE edge_id = ?1";

const SELECT_LEASE: &str = "SELECT event_id, claim_id, node_id, holder, kind, expires_at \
     FROM unretired_leases \
     WHERE node_id = ?1 AND expires_at > MAX((SELECT recorded_at FROM event_clock), ?2) \
     ORDER BY event_id DESC LIMIT 1";

const SELECT_EDGES_FROM: &str = "SELECT event_id, edge_id, src_node_id, dst_node_id, kind \
     FROM active_edges WHERE src_node_id = ?1 ORDER BY event_id DESC";

const SELECT_EDGES_TO: &str = "SELECT event_id, edge_id, src_node_id, dst_node_id, kind \
     FROM active_edges WHERE dst_node_id = ?1 ORDER BY event_id DESC";

const SELECT_NODE_HISTORY: &str = "SELECT n.event_id, n.node_id, n.kind, n.value, x.recorded_at \
     FROM nodes n JOIN events x ON x.event_id = n.event_id \
     WHERE n.node_id = ?1 ORDER BY n.event_id DESC";

const SELECT_CLAIM_HISTORY: &str = "SELECT c.event_id, c.claim_id, c.node_id, c.holder, c.kind, c.expires_at, x.recorded_at \
     FROM claims c JOIN events x ON x.event_id = c.event_id \
     WHERE c.node_id = ?1 ORDER BY c.event_id DESC, c.kind ASC";

const SELECT_EVENTS_AFTER: &str = "WITH page AS (SELECT event_id, recorded_at FROM events \
     WHERE event_id > ?1 ORDER BY event_id ASC LIMIT ?2) \
     SELECT p.event_id, p.recorded_at, 'vocabulary', r.kind, NULL, NULL, NULL, r.version \
     FROM page p JOIN vocabulary r ON r.event_id = p.event_id \
     UNION ALL SELECT p.event_id, p.recorded_at, 'vocabulary_retirements', r.kind, NULL, NULL, NULL, r.version \
     FROM page p JOIN vocabulary_retirements r ON r.event_id = p.event_id \
     UNION ALL SELECT p.event_id, p.recorded_at, 'nodes', r.kind, r.node_id, r.value, NULL, NULL \
     FROM page p JOIN nodes r ON r.event_id = p.event_id \
     UNION ALL SELECT p.event_id, p.recorded_at, 'edges', r.kind, r.edge_id, r.src_node_id, r.dst_node_id, NULL \
     FROM page p JOIN edges r ON r.event_id = p.event_id \
     UNION ALL SELECT p.event_id, p.recorded_at, 'claims', r.kind, r.claim_id, r.node_id, r.holder, r.expires_at \
     FROM page p JOIN claims r ON r.event_id = p.event_id \
     ORDER BY 1 ASC, 4 DESC";

const WITH_MATCHED_NODES: &str = "WITH matched AS (SELECT node_id, MIN(event_id) AS first, MAX(event_id) AS newest \
     FROM nodes GROUP BY node_id HAVING SUM(kind = 'flygraph:retired') = 0";

const AND_CARRIES: &str = " AND SUM(kind = ?) > 0";

const AND_LACKS: &str = " AND SUM(kind = ?) = 0";

const AND_UNCLAIMED: &str = " AND NOT EXISTS (SELECT 1 FROM unretired_leases \
     WHERE node_id = nodes.node_id \
     AND expires_at > MAX((SELECT recorded_at FROM event_clock), ?))";

const NEWEST_FIRST: &str = " ORDER BY newest DESC LIMIT ?) \
     SELECT n.event_id, n.node_id, n.kind, n.value \
     FROM matched m JOIN active_nodes n ON n.node_id = m.node_id \
     ORDER BY n.event_id DESC";

const OLDEST_FIRST: &str = " ORDER BY first ASC LIMIT ?) \
     SELECT n.event_id, n.node_id, n.kind, n.value \
     FROM matched m JOIN active_nodes n ON n.node_id = m.node_id \
     ORDER BY m.first ASC, n.event_id DESC";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EventId(pub i64);

#[derive(Debug, Clone, PartialEq, Eq)]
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
        Self::init(Connection::open(path).map_err(fail)?)
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        Self::init(Connection::open_in_memory().map_err(fail)?)
    }

    fn init(mut conn: Connection) -> Result<Self, StoreError> {
        let fresh = needs_schema(&conn)?;
        conn.pragma_update(None, "foreign_keys", "ON")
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
        let sql = [
            WITH_MATCHED_NODES,
            &AND_CARRIES.repeat(all_of.len()),
            &AND_LACKS.repeat(none_of.len()),
            NEWEST_FIRST,
        ]
        .concat();
        let mut params = kind_params(all_of, none_of);
        params.push(&limit);
        select(&self.conn, &sql, &params, node_row)
    }

    pub fn unclaimed_nodes(
        &self,
        all_of: &[&str],
        none_of: &[&str],
        now: i64,
        limit: u32,
    ) -> Result<Vec<NodeRow>, StoreError> {
        let sql = [
            WITH_MATCHED_NODES,
            &AND_CARRIES.repeat(all_of.len()),
            &AND_LACKS.repeat(none_of.len()),
            AND_UNCLAIMED,
            OLDEST_FIRST,
        ]
        .concat();
        let mut params = kind_params(all_of, none_of);
        params.push(&now);
        params.push(&limit);
        select(&self.conn, &sql, &params, node_row)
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
        payload: impl FnOnce(&Connection, i64) -> rusqlite::Result<()>,
    ) -> Result<EventId, StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(fail)?;
        let event_id = tx
            .prepare_cached(INSERT_EVENT)
            .and_then(|mut statement| statement.query_row([now], |row| row.get(0)))
            .map_err(fail)?;
        payload(&tx, event_id).map_err(fail)?;
        tx.commit().map_err(fail)?;
        Ok(EventId(event_id))
    }
}

fn enable_wal(conn: &Connection) -> rusqlite::Result<String> {
    let mut attempts = 0;
    loop {
        match conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0)) {
            Err(error)
                if attempts < WAL_ATTEMPTS
                    && error.sqlite_error_code() == Some(ErrorCode::DatabaseBusy) =>
            {
                attempts += 1;
                sleep(WAL_RETRY_PAUSE);
            }
            result => return result,
        }
    }
}

fn needs_schema(conn: &Connection) -> Result<bool, StoreError> {
    let stamp: (i64, i64, i64) = conn
        .query_row(READ_STAMP, [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .map_err(fail)?;
    match stamp {
        (APPLICATION_ID, USER_VERSION, _) => Ok(false),
        (0, 0, 0) => Ok(true),
        (application_id, user_version, objects) => Err(StoreError::Storage(format!(
            "STORAGE: not a flygraph store at format {USER_VERSION}: application_id \
             {application_id:#x}, user_version {user_version}, {objects} schema objects"
        ))),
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

fn kind_params<'a>(all_of: &'a [&'a str], none_of: &'a [&'a str]) -> Vec<&'a dyn ToSql> {
    all_of
        .iter()
        .chain(none_of)
        .map(|kind| kind as &dyn ToSql)
        .collect()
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
        "vocabulary" | "vocabulary_retirements" => Change::Kind(KindRow {
            event_id,
            kind,
            version: row.get(7)?,
            retired: table == "vocabulary_retirements",
        }),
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
