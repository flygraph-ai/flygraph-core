use std::fmt;
use std::path::Path;
use std::thread::sleep;
use std::time::Duration;

use rusqlite::types::{ToSql, Type};
use rusqlite::{Connection, ErrorCode, Row, TransactionBehavior};
pub use uuid::Uuid;

const SCHEMA: &str = include_str!("schema.sql");
const APPLICATION_ID: i64 = 0x464C_5947;
const USER_VERSION: i64 = 3;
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
     VALUES (?1, ?2, ?3, ?4, 'lease', ?5)";

const INSERT_TOMBSTONE: &str = "INSERT INTO claims (event_id, claim_id, node_id, holder, kind, expires_at) \
     VALUES (?1, ?2, \
     (SELECT node_id FROM claims WHERE claim_id = ?2 AND kind = 'lease'), \
     (SELECT holder FROM claims WHERE claim_id = ?2 AND kind = 'lease'), \
     'retired', \
     (SELECT expires_at FROM claims WHERE claim_id = ?2 AND kind = 'lease'))";

const INSERT_SUCCESSOR_LEASE: &str = "INSERT INTO claims (event_id, claim_id, node_id, holder, kind, expires_at) \
     VALUES (?1, ?2, (SELECT node_id FROM claims WHERE claim_id = ?3 AND kind = 'lease'), ?4, 'lease', ?5)";

const SELECT_VERSION: &str = "SELECT version FROM vocabulary_version";

const SELECT_KINDS: &str = "SELECT kind FROM active_vocabulary ORDER BY event_id DESC, kind ASC";

const SELECT_NODES: &str =
    "SELECT event_id, node_id, kind, value FROM active_nodes ORDER BY event_id DESC";

const SELECT_EDGES: &str = "SELECT event_id, edge_id, src_node_id, dst_node_id, kind \
     FROM active_edges ORDER BY event_id DESC";

const SELECT_CLAIMS: &str = "SELECT event_id, claim_id, node_id, holder, kind, expires_at \
     FROM unretired_leases WHERE expires_at > ?1 ORDER BY event_id DESC";

const SELECT_CLOCK: &str = "SELECT recorded_at FROM event_clock";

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
        select(&self.conn, SELECT_NODES, &[], |row| {
            Ok(NodeRow {
                event_id: EventId(row.get(0)?),
                node_id: row.get(1)?,
                kind: row.get(2)?,
                value: row.get(3)?,
            })
        })
    }

    pub fn active_edges(&self) -> Result<Vec<EdgeRow>, StoreError> {
        select(&self.conn, SELECT_EDGES, &[], |row| {
            Ok(EdgeRow {
                event_id: EventId(row.get(0)?),
                edge_id: row.get(1)?,
                src_node_id: row.get(2)?,
                dst_node_id: row.get(3)?,
                kind: row.get(4)?,
            })
        })
    }

    pub fn active_claims(&self, as_of: i64) -> Result<Vec<ClaimRow>, StoreError> {
        select(&self.conn, SELECT_CLAIMS, &[&as_of], |row| {
            Ok(ClaimRow {
                event_id: EventId(row.get(0)?),
                claim_id: claim_id(row, 1)?,
                node_id: row.get(2)?,
                holder: row.get(3)?,
                kind: row.get(4)?,
                expires_at: row.get(5)?,
            })
        })
    }

    pub fn last_recorded_at(&self) -> Result<i64, StoreError> {
        self.conn
            .prepare_cached(SELECT_CLOCK)
            .and_then(|mut statement| statement.query_row([], |row| row.get(0)))
            .map_err(fail)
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
