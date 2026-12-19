#[path = "../tests/oracle/mod.rs"]
mod oracle;

use oracle::{GraphState, StoreError, VocabAction, WriteOp};
use rusqlite::{Connection, params};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

const SCHEMA: &str = include_str!("../src/schema.sql");

fn db_dir() -> String {
    std::env::var("FUZZ_DB_DIR").unwrap_or_else(|_| {
        std::env::temp_dir()
            .join("flygraph-fuzzer")
            .display()
            .to_string()
    })
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E3779B97F4A7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + (self.below((hi - lo + 1) as u64) as i64)
    }
    fn pick<'a, T>(&mut self, xs: &'a [T]) -> &'a T {
        &xs[self.below(xs.len() as u64) as usize]
    }
    fn chance(&mut self, pct: u64) -> bool {
        self.below(100) < pct
    }
}

#[derive(Debug, PartialEq, Eq, Clone, Default)]
struct Full {
    events: Vec<(i64, i64)>,
    vocab: Vec<(i64, String, bool, i64)>,
    version: i64,
    active_vocab: Vec<(String, i64, i64)>,
    nodes: Vec<(i64, String, String, Option<String>)>,
    edges: Vec<(i64, String, String, String, String)>,
    claims: Vec<(i64, String, String, String, String, i64)>,
    active_nodes: Vec<(i64, String, String, Option<String>)>,
    active_edges: Vec<(i64, String, String, String, String)>,
    active_claims: Vec<(i64, String, String, String, String, i64)>,
    clock: i64,
}

fn q<T, F: FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>>(
    c: &Connection,
    sql: &str,
    f: F,
) -> Vec<T> {
    let mut st = c.prepare_cached(sql).expect("prepare");
    let rows = st.query_map([], f).expect("query");
    rows.map(|r| r.expect("row")).collect()
}

fn db_full(c: &Connection) -> Full {
    Full {
        events: q(
            c,
            "SELECT event_id, recorded_at FROM events ORDER BY event_id DESC",
            |r| Ok((r.get(0)?, r.get(1)?)),
        ),
        vocab: q(
            c,
            "SELECT event_id, kind, 0, version FROM vocabulary UNION ALL SELECT event_id, kind, 1, version FROM vocabulary_retirements ORDER BY 1 DESC, 2 ASC",
            |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? == 1, r.get(3)?)),
        ),
        version: q(c, "SELECT version FROM vocabulary_version", |r| r.get(0))[0],
        active_vocab: q(
            c,
            "SELECT kind, event_id, version FROM active_vocabulary",
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        ),
        nodes: q(
            c,
            "SELECT event_id, node_id, kind, value FROM nodes ORDER BY event_id DESC",
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        ),
        edges: q(
            c,
            "SELECT event_id, edge_id, src_node_id, dst_node_id, kind FROM edges ORDER BY event_id DESC",
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        ),
        claims: q(
            c,
            "SELECT event_id, claim_id, node_id, holder, kind, expires_at FROM claims ORDER BY event_id DESC, kind ASC",
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        ),
        active_nodes: q(
            c,
            "SELECT event_id, node_id, kind, value FROM active_nodes",
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        ),
        active_edges: q(
            c,
            "SELECT event_id, edge_id, src_node_id, dst_node_id, kind FROM active_edges",
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        ),
        active_claims: q(
            c,
            "SELECT event_id, claim_id, node_id, holder, kind, expires_at FROM active_claims",
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        ),
        clock: q(c, "SELECT recorded_at FROM event_clock", |r| r.get(0))[0],
    }
}

fn oracle_full(s: &GraphState) -> Full {
    let clock = s.last_recorded_at();
    Full {
        events: s
            .events
            .iter()
            .map(|e| (e.event_id, e.recorded_at))
            .collect(),
        vocab: s
            .vocab
            .iter()
            .map(|v| {
                (
                    v.event_id,
                    v.kind.clone(),
                    v.action == VocabAction::Retire,
                    v.version as i64,
                )
            })
            .collect(),
        version: s.vocab_version() as i64,
        active_vocab: s
            .vocab
            .iter()
            .filter(|v| v.action == VocabAction::Add && !s.kind_retired(&v.kind))
            .map(|v| (v.kind.clone(), v.event_id, v.version as i64))
            .collect(),
        nodes: s
            .nodes
            .iter()
            .map(|n| {
                (
                    n.event_id,
                    n.node_id.clone(),
                    n.kind.clone(),
                    n.value.clone(),
                )
            })
            .collect(),
        edges: s
            .edges
            .iter()
            .map(|e| {
                (
                    e.event_id,
                    e.edge_id.clone(),
                    e.src_node_id.clone(),
                    e.dst_node_id.clone(),
                    e.kind.clone(),
                )
            })
            .collect(),
        claims: s
            .claims
            .iter()
            .map(|c| {
                (
                    c.event_id,
                    c.claim_id.clone(),
                    c.node_id.clone(),
                    c.holder.clone(),
                    c.kind.clone(),
                    c.expires_at,
                )
            })
            .collect(),
        active_nodes: s
            .active_nodes()
            .into_iter()
            .map(|n| (n.event_id, n.node_id, n.kind, n.value))
            .collect(),
        active_edges: s
            .active_edges()
            .into_iter()
            .map(|e| (e.event_id, e.edge_id, e.src_node_id, e.dst_node_id, e.kind))
            .collect(),
        active_claims: s
            .active_claims(clock)
            .into_iter()
            .map(|c| {
                (
                    c.event_id,
                    c.claim_id,
                    c.node_id,
                    c.holder,
                    c.kind,
                    c.expires_at,
                )
            })
            .collect(),
        clock,
    }
}

fn diff_full(a: &Full, b: &Full) -> String {
    let mut out = String::new();
    macro_rules! f {
        ($n:ident) => {
            if a.$n != b.$n {
                out.push_str(&format!(
                    "  field {}:\n    sqlite: {:?}\n    oracle: {:?}\n",
                    stringify!($n),
                    a.$n,
                    b.$n
                ));
            }
        };
    }
    f!(events);
    f!(vocab);
    f!(version);
    f!(active_vocab);
    f!(nodes);
    f!(edges);
    f!(claims);
    f!(active_nodes);
    f!(active_edges);
    f!(active_claims);
    f!(clock);
    out
}

type ClaimTuple = (i64, String, String, String, String, i64);
type NodeTuple = (i64, String, String, Option<String>);

const READ_CLAIMS: &str = "SELECT event_id, claim_id, node_id, holder, kind, expires_at \
     FROM unretired_leases WHERE expires_at > MAX((SELECT recorded_at FROM event_clock), ?1) \
     ORDER BY event_id DESC";

const READ_LEASE: &str = "SELECT event_id, claim_id, node_id, holder, kind, expires_at \
     FROM unretired_leases \
     WHERE node_id = ?1 AND expires_at > MAX((SELECT recorded_at FROM event_clock), ?2) \
     ORDER BY event_id DESC LIMIT 1";

const WITH_MATCHED_NODES: &str = "WITH matched AS (SELECT node_id, MIN(event_id) AS first, MAX(event_id) AS newest \
     FROM nodes GROUP BY node_id HAVING SUM(kind = 'flygraph:retired') = 0";

const AND_CARRIES: &str = " AND SUM(kind = ?) > 0";

const AND_LACKS: &str = " AND SUM(kind = ?) = 0";

const AND_UNCLAIMED: &str = " AND NOT EXISTS (SELECT 1 FROM unretired_leases \
     WHERE node_id = nodes.node_id \
     AND expires_at > MAX((SELECT recorded_at FROM event_clock), ?))";

const OLDEST_FIRST: &str = " ORDER BY first ASC LIMIT ?) \
     SELECT n.event_id, n.node_id, n.kind, n.value \
     FROM matched m JOIN active_nodes n ON n.node_id = m.node_id \
     ORDER BY m.first ASC, n.event_id DESC";

const READS: [&str; 7] = [
    READ_CLAIMS,
    READ_LEASE,
    WITH_MATCHED_NODES,
    AND_CARRIES,
    AND_LACKS,
    AND_UNCLAIMED,
    OLDEST_FIRST,
];

fn check_reads_match_store() {
    let store: String = include_str!("../src/store.rs")
        .split("\\\n")
        .map(str::trim_start)
        .collect();
    for sql in READS {
        assert!(
            store.contains(&format!("\"{sql}\"")),
            "src/store.rs has no statement {sql:?}"
        );
    }
}

fn rows<T>(
    c: &Connection,
    sql: &str,
    p: &[&dyn rusqlite::ToSql],
    f: fn(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> Vec<T> {
    let mut st = c.prepare_cached(sql).expect("prepare");
    let rows = st.query_map(p, f).expect("query");
    rows.map(|r| r.expect("row")).collect()
}

fn claim_tuple(r: &rusqlite::Row<'_>) -> rusqlite::Result<ClaimTuple> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
    ))
}

fn node_tuple(r: &rusqlite::Row<'_>) -> rusqlite::Result<NodeTuple> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
}

fn oracle_claim(c: oracle::ClaimRow) -> ClaimTuple {
    (
        c.event_id,
        c.claim_id,
        c.node_id,
        c.holder,
        c.kind,
        c.expires_at,
    )
}

fn read_times(s: &GraphState) -> Vec<i64> {
    let clock = s.last_recorded_at();
    let mut ts = vec![
        i64::MIN,
        0,
        clock.saturating_sub(1),
        clock,
        clock.saturating_add(1),
        i64::MAX,
    ];
    for c in s
        .claims
        .iter()
        .filter(|c| !s.claim_retired(&c.claim_id))
        .take(3)
    {
        ts.push(c.expires_at.saturating_sub(1));
        ts.push(c.expires_at);
    }
    ts.sort();
    ts.dedup();
    ts
}

fn read_filters(s: &GraphState) -> Vec<(Vec<String>, Vec<String>, u32)> {
    let oldest: Vec<String> = s.nodes.last().map(|n| n.kind.clone()).into_iter().collect();
    let newest: Vec<String> = s
        .nodes
        .first()
        .map(|n| n.kind.clone())
        .into_iter()
        .collect();
    vec![
        (vec![], vec![], u32::MAX),
        (oldest.clone(), vec![], 2),
        (oldest, newest, 1),
    ]
}

fn db_unclaimed(
    c: &Connection,
    all_of: &[String],
    none_of: &[String],
    now: i64,
    limit: u32,
) -> Vec<NodeTuple> {
    let sql = [
        WITH_MATCHED_NODES,
        &AND_CARRIES.repeat(all_of.len()),
        &AND_LACKS.repeat(none_of.len()),
        AND_UNCLAIMED,
        OLDEST_FIRST,
    ]
    .concat();
    let mut p: Vec<&dyn rusqlite::ToSql> = Vec::new();
    for k in all_of.iter().chain(none_of) {
        p.push(k);
    }
    p.push(&now);
    p.push(&limit);
    rows(c, &sql, &p, node_tuple)
}

fn diff_reads(c: &Connection, s: &GraphState) -> String {
    let mut out = String::new();
    let clock = s.last_recorded_at();
    let mut ids: Vec<String> = s.nodes.iter().map(|n| n.node_id.clone()).collect();
    ids.push("absent".into());
    let ids = oracle::distinct_ids(&ids);
    let filters = read_filters(s);
    for (i, now) in read_times(s).into_iter().enumerate() {
        let got = rows(c, READ_CLAIMS, &[&now], claim_tuple);
        let want: Vec<ClaimTuple> = s.active_claims(now).into_iter().map(oracle_claim).collect();
        if got != want {
            out.push_str(&format!(
                "  active_claims now={now} clock={clock}:\n    sqlite: {got:?}\n    oracle: {want:?}\n"
            ));
        }
        for id in &ids {
            let got = rows(c, READ_LEASE, &[id, &now], claim_tuple).pop();
            let want = s.lease_on(id, now).map(oracle_claim);
            if got != want {
                out.push_str(&format!(
                    "  active_lease {id:?} now={now} clock={clock}:\n    sqlite: {got:?}\n    oracle: {want:?}\n"
                ));
            }
        }
        let (all_of, none_of, limit) = &filters[i % filters.len()];
        let got = db_unclaimed(c, all_of, none_of, now, *limit);
        let want: Vec<NodeTuple> = s
            .unclaimed_nodes(all_of, none_of, now, *limit as usize)
            .into_iter()
            .map(|n| (n.event_id, n.node_id, n.kind, n.value))
            .collect();
        if got != want {
            out.push_str(&format!(
                "  unclaimed_nodes {all_of:?} {none_of:?} limit={limit} now={now} clock={clock}:\n    sqlite: {got:?}\n    oracle: {want:?}\n"
            ));
        }
    }
    out
}

fn payload(c: &Connection, eid: i64, op: &WriteOp) -> rusqlite::Result<()> {
    match op {
        WriteOp::AddKind { kind } => {
            c.prepare_cached("INSERT INTO vocabulary (kind, event_id, version) VALUES (?1, ?2, 1 + (SELECT version FROM vocabulary_version))")?
                .execute(params![kind, eid])?;
        }
        WriteOp::RetireKind { kind } => {
            c.prepare_cached("INSERT INTO vocabulary_retirements (kind, event_id, version) VALUES (?1, ?2, 1 + (SELECT version FROM vocabulary_version))")?
                .execute(params![kind, eid])?;
        }
        WriteOp::RecordNode {
            node_id,
            kind,
            value,
        } => {
            c.prepare_cached(
                "INSERT INTO nodes (event_id, node_id, kind, value) VALUES (?1, ?2, ?3, ?4)",
            )?
            .execute(params![eid, node_id, kind, value])?;
        }
        WriteOp::RecordEdge {
            edge_id,
            src,
            dst,
            kind,
        } => {
            c.prepare_cached("INSERT INTO edges (event_id, edge_id, src_node_id, dst_node_id, kind) VALUES (?1, ?2, ?3, ?4, ?5)")?
                .execute(params![eid, edge_id, src, dst, kind])?;
        }
        WriteOp::AcquireClaim {
            node_id,
            holder,
            expires_at,
            claim_id,
        } => {
            c.prepare_cached("INSERT INTO claims (event_id, claim_id, node_id, holder, kind, expires_at) VALUES (?1, ?2, ?3, ?4, 'flygraph:lease', ?5)")?
                .execute(params![eid, claim_id, node_id, holder, expires_at])?;
        }
        WriteOp::RetireClaim { claim_id } => {
            tombstone(c, eid, claim_id)?;
        }
        WriteOp::TransferClaim {
            old_claim_id,
            new_holder,
            new_expires_at,
            new_claim_id,
        } => {
            tombstone(c, eid, old_claim_id)?;
            c.prepare_cached(
                "INSERT INTO claims (event_id, claim_id, node_id, holder, kind, expires_at) VALUES (?1, ?2, \
                 (SELECT node_id FROM claims WHERE claim_id = ?3 AND kind = 'flygraph:lease'), ?4, 'flygraph:lease', ?5)",
            )?
            .execute(params![eid, new_claim_id, old_claim_id, new_holder, new_expires_at])?;
        }
    }
    Ok(())
}

fn tombstone(c: &Connection, eid: i64, cid: &str) -> rusqlite::Result<()> {
    c.prepare_cached(
        "INSERT INTO claims (event_id, claim_id, node_id, holder, kind, expires_at) VALUES (?1, ?2, \
         (SELECT node_id FROM claims WHERE claim_id = ?2 AND kind = 'flygraph:lease'), \
         (SELECT holder FROM claims WHERE claim_id = ?2 AND kind = 'flygraph:lease'), 'flygraph:retired', \
         (SELECT expires_at FROM claims WHERE claim_id = ?2 AND kind = 'flygraph:lease'))",
    )?
    .execute(params![eid, cid])?;
    Ok(())
}

fn apply_sql(c: &Connection, now: i64, op: &WriteOp) -> Result<i64, String> {
    c.execute_batch("BEGIN IMMEDIATE")
        .map_err(|e| format!("BEGIN failed: {e}"))?;
    let r = (|| -> rusqlite::Result<i64> {
        let eid: i64 = c
            .prepare_cached(
                "INSERT INTO events (event_id, recorded_at) VALUES ((SELECT MAX(event_id) FROM events) + 1, \
                 MAX((SELECT recorded_at FROM event_clock), ?1)) RETURNING event_id",
            )?
            .query_row(params![now], |r| r.get(0))?;
        payload(c, eid, op)?;
        Ok(eid)
    })();
    match r {
        Ok(eid) => {
            c.execute_batch("COMMIT")
                .map_err(|e| format!("COMMIT failed: {e}"))?;
            Ok(eid)
        }
        Err(e) => {
            c.execute_batch("ROLLBACK")
                .map_err(|e| format!("ROLLBACK failed: {e}"))?;
            Err(match e {
                rusqlite::Error::SqliteFailure(code, Some(m)) => {
                    format!("[{}] {}", code.extended_code, m)
                }
                other => format!("[?] {other}"),
            })
        }
    }
}

fn map_err(raw: &str) -> Option<StoreError> {
    let m = raw.split_once("] ")?.1;
    if m.starts_with("INVARIANT:") {
        Some(StoreError::InvariantViolation(m.to_string()))
    } else if m.starts_with("CONFLICT:") {
        Some(StoreError::ClaimConflict(m.to_string()))
    } else if m.starts_with("NOT_FOUND:") {
        Some(StoreError::NotFound(m.to_string()))
    } else {
        None
    }
}

#[derive(Default)]
struct Stats {
    steps: u64,
    ok: u64,
    err: u64,
    msgs: BTreeMap<String, u64>,
    ok_by_op: BTreeMap<&'static str, u64>,
    mismatches: Vec<String>,
    mismatch_count: u64,
}
impl Stats {
    fn merge(&mut self, o: Stats) {
        self.steps += o.steps;
        self.ok += o.ok;
        self.err += o.err;
        for (k, v) in o.msgs {
            *self.msgs.entry(k).or_default() += v;
        }
        for (k, v) in o.ok_by_op {
            *self.ok_by_op.entry(k).or_default() += v;
        }
        self.mismatch_count += o.mismatch_count;
        for m in o.mismatches {
            if self.mismatches.len() < 12 {
                self.mismatches.push(m);
            }
        }
    }
}

fn op_name(op: &WriteOp) -> &'static str {
    match op {
        WriteOp::AddKind { .. } => "add_kind",
        WriteOp::RetireKind { .. } => "retire_kind",
        WriteOp::RecordNode { .. } => "record_node",
        WriteOp::RecordEdge { .. } => "record_edge",
        WriteOp::AcquireClaim { .. } => "acquire_claim",
        WriteOp::RetireClaim { .. } => "retire_claim",
        WriteOp::TransferClaim { .. } => "transfer_claim",
    }
}

fn open_db(schema: &str, disk: Option<&str>) -> Connection {
    let c = match disk {
        Some(p) => {
            let _ = std::fs::remove_file(p);
            let _ = std::fs::remove_file(format!("{p}-wal"));
            let _ = std::fs::remove_file(format!("{p}-shm"));
            Connection::open(p).expect("open")
        }
        None => Connection::open_in_memory().expect("open"),
    };
    c.set_prepared_statement_cache_capacity(64);
    c.execute_batch("PRAGMA foreign_keys = ON;").expect("fk");
    if disk.is_some() {
        let _: String = c
            .query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))
            .expect("wal");
        c.execute_batch("PRAGMA synchronous = OFF;").expect("sync");
    }
    c.execute_batch(&format!("BEGIN IMMEDIATE;\n{schema}\nCOMMIT;"))
        .expect("schema");
    c
}

fn step_both(
    c: &Connection,
    s: &mut GraphState,
    now: i64,
    op: &WriteOp,
    st: &mut Stats,
) -> Option<String> {
    st.steps += 1;
    let before_counts = table_counts(c);
    let sql_r = apply_sql(c, now, op);
    let ora_r = oracle::step(s, now, op.clone());
    let mut problem = String::new();
    let mut applied = false;
    match (&sql_r, ora_r) {
        (Ok(eid), Ok((oeid, next))) => {
            applied = true;
            st.ok += 1;
            *st.ok_by_op.entry(op_name(op)).or_default() += 1;
            if *eid != oeid {
                problem.push_str(&format!("  event id: sqlite {eid} oracle {oeid}\n"));
            }
            *s = next;
        }
        (Err(raw), Err(oe)) => {
            st.err += 1;
            *st.msgs.entry(oe.to_string()).or_default() += 1;
            if table_counts(c) != before_counts {
                problem.push_str("  rejected op changed row counts\n");
            }
            match map_err(raw) {
                None => problem.push_str(&format!(
                    "  unprefixed sqlite error {raw:?}, oracle {oe:?}\n"
                )),
                Some(se) => {
                    if !raw.starts_with("[1811] ") {
                        problem.push_str(&format!("  unexpected extended code: {raw}\n"));
                    }
                    if se != oe {
                        problem
                            .push_str(&format!("  error differs: sqlite {se:?} oracle {oe:?}\n"));
                    }
                }
            }
        }
        (Ok(eid), Err(oe)) => {
            problem.push_str(&format!("  sqlite Ok({eid}) but oracle Err({oe:?})\n"));
        }
        (Err(raw), Ok((oeid, next))) => {
            problem.push_str(&format!("  sqlite Err({raw}) but oracle Ok({oeid})\n"));
            *s = next;
        }
    }
    let d = diff_full(&db_full(c), &oracle_full(s));
    problem.push_str(&d);
    if applied {
        problem.push_str(&diff_reads(c, s));
    }
    if problem.is_empty() {
        None
    } else {
        Some(problem)
    }
}

fn table_counts(c: &Connection) -> [i64; 7] {
    let mut st = c
        .prepare_cached(
            "SELECT (SELECT COUNT(*) FROM events), (SELECT COUNT(*) FROM vocabulary), (SELECT COUNT(*) FROM vocabulary_retirements), \
             (SELECT COUNT(*) FROM nodes), (SELECT COUNT(*) FROM edges), (SELECT COUNT(*) FROM claims), (SELECT COALESCE(MAX(event_id),0) FROM events)",
        )
        .expect("prep");
    st.query_row([], |r| {
        Ok([
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
            r.get(6)?,
        ])
    })
    .expect("counts")
}

struct Pools {
    nodes: Vec<String>,
    edges: Vec<String>,
    kinds: Vec<String>,
    holders: Vec<String>,
    claims: Vec<String>,
    values: Vec<Option<String>>,
}

fn pools(weird: bool, rng: &mut Rng) -> Pools {
    let sv = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    if !weird {
        let nn = rng.range(2, 6) as usize;
        let ne = rng.range(1, 5) as usize;
        let nk = rng.range(0, 4) as usize;
        let nr = rng.range(0, 6) as usize;
        let nc = rng.range(2, 8) as usize;
        let mut kinds = sv(&[oracle::K_RETIRED, "node", "link", oracle::K_LEASE]);
        kinds.extend(sv(&["task", "bug", "owns", "ghost"]).into_iter().take(nk));
        let near = sv(&[
            "retired",
            "flygraph:x",
            "lease",
            "Flygraph:x",
            "flygraph:",
            "flygraph",
        ]);
        kinds.extend(near.into_iter().take(nr));
        Pools {
            nodes: (0..nn).map(|i| format!("n{i}")).collect(),
            edges: (0..ne).map(|i| format!("e{i}")).collect(),
            kinds,
            holders: sv(&["alice", "bob", "carol"]),
            claims: (0..nc).map(|i| format!("c{i}")).collect(),
            values: vec![
                None,
                Some("v".into()),
                Some("w".into()),
                Some(String::new()),
            ],
        }
    } else {
        Pools {
            nodes: sv(&[
                "", "a", "A", "a ", "1", "1.0", "01", "a\0b", "a\0", "\u{e9}", "e\u{301}",
                "retired", "%", "_", "n'x", "NULL",
            ]),
            edges: sv(&["", "e", "E", "1", "1e0", "e\0", "retired", "\u{1F600}"]),
            kinds: sv(&[
                oracle::K_RETIRED,
                oracle::K_LEASE,
                "flygraph:",
                "flygraph:x",
                "flygraph:retired\0",
                "flygraph:\0",
                "flygraph\0:x",
                "flygraph",
                "Flygraph:x",
                "FLYGRAPH:retired",
                " flygraph:x",
                "retired",
                "node",
                "link",
                "lease",
                "Retired",
                "retired ",
                " retired",
                "",
                "NODE",
                "lease\0",
                "1",
                "k\u{e9}",
                "retire\u{64}\0x",
            ]),
            holders: sv(&["", "h", "H", "h\0", "1"]),
            claims: sv(&[
                "", "c", "C", "c ", "1", "1.0", "c\0", "c\0d", "lease", "retired",
            ]),
            values: vec![
                None,
                Some(String::new()),
                Some("1".into()),
                Some("1.0".into()),
                Some("x\0y".into()),
                Some("\u{e9}".into()),
                Some("z".repeat(3000)),
            ],
        }
    }
}

fn gen_op(
    rng: &mut Rng,
    p0: &Pools,
    s: &GraphState,
    next_rec: i64,
    fresh: &mut u64,
    bias: bool,
) -> WriteOp {
    let biased;
    let p = if bias && rng.chance(85) {
        let av = s.active_vocabulary();
        let mut ns: Vec<String> = Vec::new();
        for n in &s.nodes {
            if !ns.contains(&n.node_id) && (!s.node_retired(&n.node_id) || rng.chance(15)) {
                ns.push(n.node_id.clone());
            }
        }
        biased = Pools {
            nodes: if ns.is_empty() { p0.nodes.clone() } else { ns },
            edges: p0.edges.clone(),
            kinds: av,
            holders: p0.holders.clone(),
            claims: p0.claims.clone(),
            values: p0.values.clone(),
        };
        &biased
    } else {
        p0
    };
    let exp = |rng: &mut Rng| -> i64 {
        match rng.below(100) {
            0..=54 => next_rec.saturating_add(rng.range(-2, 4)),
            55..=79 => next_rec.saturating_add(rng.range(1, 30)),
            80..=89 => next_rec.saturating_add(rng.range(-50, 0)),
            90..=93 => i64::MAX,
            94..=95 => i64::MIN,
            96..=97 => 0,
            _ => next_rec.saturating_add(rng.range(100, 100000)),
        }
    };
    let cid = |rng: &mut Rng, fresh: &mut u64, want_existing: bool| -> String {
        if want_existing && !s.claims.is_empty() && rng.chance(75) {
            let n = s.claims.len() as u64;
            let i = if rng.chance(60) {
                rng.below(n.min(4))
            } else {
                rng.below(n)
            };
            s.claims[i as usize].claim_id.clone()
        } else if rng.chance(55) {
            rng.pick(&p.claims).clone()
        } else {
            *fresh += 1;
            format!("f{}", *fresh)
        }
    };
    match rng.below(100) {
        0..=7 => WriteOp::AddKind {
            kind: rng.pick(&p.kinds).clone(),
        },
        8..=13 => WriteOp::RetireKind {
            kind: rng.pick(&p.kinds).clone(),
        },
        14..=35 => {
            let kind = if rng.chance(7) {
                oracle::K_RETIRED.to_string()
            } else {
                rng.pick(&p.kinds).clone()
            };
            WriteOp::RecordNode {
                node_id: rng.pick(&p.nodes).clone(),
                kind,
                value: rng.pick(&p.values).clone(),
            }
        }
        36..=55 => {
            let edge_id = rng.pick(&p.edges).clone();
            let kind = if rng.chance(15) {
                oracle::K_RETIRED.to_string()
            } else {
                rng.pick(&p.kinds).clone()
            };
            let (src, dst) = match s.edge_endpoints(&edge_id) {
                Some(ep) if rng.chance(55) => ep,
                _ => (rng.pick(&p.nodes).clone(), rng.pick(&p.nodes).clone()),
            };
            WriteOp::RecordEdge {
                edge_id,
                src,
                dst,
                kind,
            }
        }
        56..=73 => WriteOp::AcquireClaim {
            node_id: rng.pick(&p.nodes).clone(),
            holder: rng.pick(&p.holders).clone(),
            expires_at: exp(rng),
            claim_id: cid(rng, fresh, false),
        },
        74..=83 => WriteOp::RetireClaim {
            claim_id: cid(rng, fresh, true),
        },
        _ => {
            let old = cid(rng, fresh, true);
            let we = rng.chance(10);
            let new = if rng.chance(6) {
                old.clone()
            } else {
                cid(rng, fresh, we)
            };
            WriteOp::TransferClaim {
                old_claim_id: old,
                new_holder: rng.pick(&p.holders).clone(),
                new_expires_at: exp(rng),
                new_claim_id: new,
            }
        }
    }
}

fn gen_now(rng: &mut Rng, last: i64, extreme: bool) -> i64 {
    match rng.below(1000) {
        0..=299 => last,
        300..=699 => last.saturating_add(rng.range(1, 3)),
        700..=849 => last.saturating_sub(rng.range(1, 1000)),
        850..=949 => last.saturating_add(rng.range(4, 40)),
        950..=969 => 0,
        970..=979 => i64::MIN,
        980..=989 => -1,
        990..=997 => last.saturating_add(rng.range(1000, 1_000_000)),
        _ => {
            if extreme {
                if rng.chance(50) {
                    i64::MAX
                } else {
                    i64::MAX - rng.range(0, 3)
                }
            } else {
                last.saturating_add(1)
            }
        }
    }
}

fn run_seed(
    seed: u64,
    seqs: u64,
    max_len: u64,
    weird: bool,
    disk: Option<String>,
    schema: &str,
) -> Stats {
    let mut st = Stats::default();
    let mut rng = Rng(seed.wrapping_mul(0xD1B54A32D192ED03) ^ 0xABCDEF);
    for seq in 0..seqs {
        let c = open_db(schema, disk.as_deref());
        let t0: i64 = c
            .query_row("SELECT recorded_at FROM event_clock", [], |r| r.get(0))
            .expect("t0");
        let mut s = GraphState::init(t0);
        let p = pools(weird, &mut rng);
        let len = rng.range((max_len / 4).max(1) as i64, max_len as i64) as u64;
        let extreme = rng.chance(10);
        let bias = rng.chance(50);
        let mut fresh = 0u64;
        let mut hist: Vec<(i64, WriteOp)> = Vec::new();
        if let Some(d) = {
            let d = diff_full(&db_full(&c), &oracle_full(&s));
            if d.is_empty() { None } else { Some(d) }
        } {
            st.mismatch_count += 1;
            st.mismatches
                .push(format!("seed {seed} seq {seq}: INIT mismatch\n{d}"));
            continue;
        }
        if rng.chance(80) {
            let warm = ["node", "link"].map(|k| WriteOp::AddKind { kind: k.into() });
            let probs: Vec<String> = warm
                .iter()
                .filter_map(|op| step_both(&c, &mut s, t0, op, &mut st))
                .collect();
            if !probs.is_empty() {
                st.mismatch_count += 1;
                st.mismatches.push(format!(
                    "seed {seed} seq {seq}: WARM-UP mismatch\n{}",
                    probs.join("\n")
                ));
                continue;
            }
        }
        for i in 0..len {
            let last = s.last_recorded_at();
            let now = gen_now(&mut rng, last, extreme);
            let next_rec = oracle::max_ts(last, now);
            let op = gen_op(&mut rng, &p, &s, next_rec, &mut fresh, bias);
            hist.push((now, op.clone()));
            if let Some(prob) = step_both(&c, &mut s, now, &op, &mut st) {
                st.mismatch_count += 1;
                if st.mismatches.len() < 12 {
                    let tail: Vec<String> = hist
                        .iter()
                        .map(|(n, o)| format!("    now={} (t0{:+}) {:?}", n, n.wrapping_sub(t0), o))
                        .collect();
                    st.mismatches.push(format!(
                        "seed {seed} seq {seq} step {i} (t0={t0}):\n{prob}  history ({} ops):\n{}",
                        hist.len(),
                        tail.join("\n")
                    ));
                }
                break;
            }
        }
    }
    st
}

fn run_parallel(
    seed0: u64,
    nseeds: u64,
    seqs: u64,
    max_len: u64,
    weird: bool,
    disk: bool,
    schema: &str,
    threads: usize,
) -> Stats {
    let total = Arc::new(Mutex::new(Stats::default()));
    let next = Arc::new(Mutex::new(seed0));
    let schema: Arc<String> = Arc::new(schema.to_string());
    let mut hs = Vec::new();
    for t in 0..threads {
        let total = total.clone();
        let next = next.clone();
        let schema = schema.clone();
        hs.push(std::thread::spawn(move || {
            loop {
                let seed = {
                    let mut n = next.lock().expect("lock");
                    if *n >= seed0 + nseeds {
                        break;
                    }
                    *n += 1;
                    *n - 1
                };
                let d = if disk {
                    Some(format!("{}/p{}-t{t}.db", db_dir(), std::process::id()))
                } else {
                    None
                };
                let st = run_seed(seed, seqs, max_len, weird, d, &schema);
                total.lock().expect("lock").merge(st);
            }
        }));
    }
    for h in hs {
        h.join().expect("join");
    }
    Arc::try_unwrap(total)
        .ok()
        .expect("arc")
        .into_inner()
        .expect("mutex")
}

fn report(label: &str, st: &Stats, verbose: bool) {
    println!(
        "== {label}: steps={} ok={} err={} MISMATCHES={}",
        st.steps, st.ok, st.err, st.mismatch_count
    );
    if verbose {
        println!("  ok by op: {:?}", st.ok_by_op);
        println!("  oracle error messages reached ({}):", st.msgs.len());
        for (k, v) in &st.msgs {
            println!("    {v:>9}  {k}");
        }
    }
    for m in &st.mismatches {
        println!("--- MISMATCH ---\n{m}");
    }
}

fn mutations() -> Vec<(&'static str, &'static str, &'static str)> {
    vec![
        (
            "active_claims >= clock",
            "WHERE c.expires_at > (SELECT recorded_at FROM events ORDER BY event_id DESC LIMIT 1)",
            "WHERE c.expires_at >= (SELECT recorded_at FROM events ORDER BY event_id DESC LIMIT 1)",
        ),
        (
            "active_nodes order ASC",
            " ORDER BY n.event_id DESC;",
            " ORDER BY n.event_id ASC;",
        ),
        (
            "active_edges keeps tombstone",
            "   AND e.kind <> 'flygraph:retired'\n",
            "\n",
        ),
        (
            "acquire expiry < instead of <=",
            "   WHERE NEW.expires_at <= (SELECT recorded_at FROM events WHERE event_id = NEW.event_id);",
            "   WHERE NEW.expires_at < (SELECT recorded_at FROM events WHERE event_id = NEW.event_id);",
        ),
        (
            "transfer expired < instead of <=",
            "                    AND expires_at <= (SELECT recorded_at FROM events WHERE event_id = NEW.event_id));",
            "                    AND expires_at < (SELECT recorded_at FROM events WHERE event_id = NEW.event_id));",
        ),
        (
            "active_nodes ignores retirement",
            "   AND NOT EXISTS (SELECT 1 FROM nodes WHERE node_id = n.node_id AND kind = 'flygraph:retired')\n ORDER BY n.event_id DESC;",
            " ORDER BY n.event_id DESC;",
        ),
        (
            "vocab active order by kind DESC",
            " ORDER BY v.event_id DESC, v.kind ASC;",
            " ORDER BY v.event_id DESC, v.kind DESC;",
        ),
        (
            "edge retire mismatch only src",
            "WHERE NEW.kind = 'flygraph:retired' AND (NEW.src_node_id, NEW.dst_node_id)\n         <> (SELECT src_node_id, dst_node_id FROM edges",
            "WHERE NEW.kind = 'flygraph:retired' AND (NEW.src_node_id, NEW.src_node_id)\n         <> (SELECT src_node_id, src_node_id FROM edges",
        ),
        (
            "lease conflict check dropped",
            "  SELECT RAISE(ABORT, 'CONFLICT: node already holds an active lease')\n   WHERE EXISTS (SELECT 1 FROM active_claims WHERE node_id = NEW.node_id\n",
            "  SELECT RAISE(ABORT, 'CONFLICT: node already holds an active lease')\n   WHERE 0 AND EXISTS (SELECT 1 FROM active_claims WHERE node_id = NEW.node_id\n",
        ),
        (
            "reserved rule dropped",
            "  SELECT RAISE(ABORT, 'INVARIANT: kind name is reserved') WHERE substr(NEW.kind, 1, 9) = 'flygraph:';\n",
            "",
        ),
        (
            "reserved rule after the exists rule",
            "  SELECT RAISE(ABORT, 'INVARIANT: kind name is reserved') WHERE substr(NEW.kind, 1, 9) = 'flygraph:';\n  SELECT RAISE(ABORT, 'INVARIANT: cannot re-add retired kind') WHERE EXISTS (SELECT 1 FROM vocabulary_retirements WHERE kind = NEW.kind);\n  SELECT RAISE(ABORT, 'INVARIANT: kind already exists') WHERE EXISTS (SELECT 1 FROM vocabulary WHERE kind = NEW.kind);\n",
            "  SELECT RAISE(ABORT, 'INVARIANT: cannot re-add retired kind') WHERE EXISTS (SELECT 1 FROM vocabulary_retirements WHERE kind = NEW.kind);\n  SELECT RAISE(ABORT, 'INVARIANT: kind already exists') WHERE EXISTS (SELECT 1 FROM vocabulary WHERE kind = NEW.kind);\n  SELECT RAISE(ABORT, 'INVARIANT: kind name is reserved') WHERE substr(NEW.kind, 1, 9) = 'flygraph:';\n",
        ),
        (
            "reserved prefix matched without case",
            "WHERE substr(NEW.kind, 1, 9) = 'flygraph:';",
            "WHERE NEW.kind LIKE 'flygraph:%';",
        ),
        (
            "reserved prefix without the colon",
            "WHERE substr(NEW.kind, 1, 9) = 'flygraph:';",
            "WHERE substr(NEW.kind, 1, 8) = 'flygraph';",
        ),
        (
            "seed lock by prefix",
            "WHERE NEW.kind = 'flygraph:retired' OR NEW.kind = 'flygraph:lease';",
            "WHERE substr(NEW.kind, 1, 9) = 'flygraph:';",
        ),
        (
            "node tombstone is the bare word",
            "WHERE EXISTS (SELECT 1 FROM nodes WHERE node_id = NEW.node_id AND kind = 'flygraph:retired');\n  SELECT RAISE(ABORT, 'INVARIANT: node retirement value must be None')",
            "WHERE EXISTS (SELECT 1 FROM nodes WHERE node_id = NEW.node_id AND kind = 'retired');\n  SELECT RAISE(ABORT, 'INVARIANT: node retirement value must be None')",
        ),
        (
            "re-add retired kind wording order",
            "  SELECT RAISE(ABORT, 'INVARIANT: cannot re-add retired kind') WHERE EXISTS (SELECT 1 FROM vocabulary_retirements WHERE kind = NEW.kind);\n",
            "",
        ),
        (
            "node retired check on edge uses src only",
            "WHERE EXISTS (SELECT 1 FROM nodes WHERE node_id = NEW.src_node_id AND kind = 'flygraph:retired') OR EXISTS (SELECT 1 FROM nodes WHERE node_id = NEW.dst_node_id AND kind = 'flygraph:retired');",
            "WHERE EXISTS (SELECT 1 FROM nodes WHERE node_id = NEW.src_node_id AND kind = 'flygraph:retired');",
        ),
        (
            "events clock guard dropped + no clamp irrelevant: active_edges endpoint dst only",
            "AND NOT EXISTS (SELECT 1 FROM nodes WHERE node_id = e.src_node_id AND kind = 'flygraph:retired') AND NOT EXISTS (SELECT 1 FROM nodes WHERE node_id = e.dst_node_id AND kind = 'flygraph:retired')",
            "AND NOT EXISTS (SELECT 1 FROM nodes WHERE node_id = e.dst_node_id AND kind = 'flygraph:retired')",
        ),
    ]
}

fn hand(schema: &str) -> Stats {
    use WriteOp::*;
    let n = |id: &str, k: &str, v: Option<&str>| RecordNode {
        node_id: id.into(),
        kind: k.into(),
        value: v.map(|x| x.to_string()),
    };
    let e = |id: &str, a: &str, b: &str, k: &str| RecordEdge {
        edge_id: id.into(),
        src: a.into(),
        dst: b.into(),
        kind: k.into(),
    };
    let acq = |nid: &str, h: &str, exp: i64, cid: &str| AcquireClaim {
        node_id: nid.into(),
        holder: h.into(),
        expires_at: exp,
        claim_id: cid.into(),
    };
    let ret = |cid: &str| RetireClaim {
        claim_id: cid.into(),
    };
    let tr = |old: &str, h: &str, exp: i64, new: &str| TransferClaim {
        old_claim_id: old.into(),
        new_holder: h.into(),
        new_expires_at: exp,
        new_claim_id: new.into(),
    };
    let ak = |k: &str| AddKind { kind: k.into() };
    let rk = |k: &str| RetireKind { kind: k.into() };
    const M: i64 = i64::MAX;
    #[derive(Clone)]
    enum T {
        Rel(i64),
        Abs(i64),
    }
    use T::*;
    type Case = (&'static str, Vec<(T, Box<dyn Fn(i64) -> WriteOp>)>);
    macro_rules! c {
        ($t:expr, $op:expr) => {
            (
                $t,
                Box::new(move |_t0: i64| $op) as Box<dyn Fn(i64) -> WriteOp>,
            )
        };
    }
    macro_rules! ct {
        ($t:expr, |$t0:ident| $op:expr) => {
            (
                $t,
                Box::new(move |$t0: i64| $op) as Box<dyn Fn(i64) -> WriteOp>,
            )
        };
    }
    let cases: Vec<Case> = vec![
        (
            "vocab lifecycle",
            vec![
                c!(Rel(0), ak("task")),
                c!(Rel(0), ak("task")),
                c!(Rel(0), rk("task")),
                c!(Rel(0), rk("task")),
                c!(Rel(0), ak("task")),
                c!(Rel(0), rk("nope")),
                c!(Rel(0), rk("flygraph:retired")),
                c!(Rel(0), rk("node")),
                c!(Rel(0), rk("link")),
                c!(Rel(0), rk("flygraph:lease")),
                c!(Rel(0), ak("flygraph:retired")),
                c!(Rel(0), ak("flygraph:lease")),
                c!(Rel(0), rk("retired")),
                c!(Rel(0), ak("retired")),
                c!(Rel(0), ak("lease")),
                c!(Rel(0), ak("node")),
                c!(Rel(0), rk("retired")),
                c!(Rel(0), rk("lease")),
                c!(Rel(0), rk("node")),
                c!(Rel(0), ak("retired")),
                c!(Rel(0), ak("")),
                c!(Rel(0), rk("")),
                c!(Rel(0), ak("")),
                c!(Rel(0), ak("Task")),
                c!(Rel(0), ak("task ")),
            ],
        ),
        (
            "reserved names, near misses and the bare words",
            vec![
                c!(Rel(0), ak("flygraph:")),
                c!(Rel(0), ak("flygraph:x")),
                c!(Rel(0), ak("flygraph:retired")),
                c!(Rel(0), ak("flygraph:lease")),
                c!(Rel(0), ak("flygraph:retired\0")),
                c!(Rel(0), ak("flygraph:\0")),
                c!(Rel(0), ak("flygraph:\u{e9}")),
                c!(Rel(0), rk("flygraph:")),
                c!(Rel(0), rk("flygraph:x")),
                c!(Rel(0), rk("flygraph:retired")),
                c!(Rel(0), rk("flygraph:lease")),
                c!(Rel(0), rk("flygraph:retired\0")),
                c!(Rel(0), ak("flygraph")),
                c!(Rel(0), ak("Flygraph:x")),
                c!(Rel(0), ak("FLYGRAPH:x")),
                c!(Rel(0), ak("xflygraph:y")),
                c!(Rel(0), ak(" flygraph:x")),
                c!(Rel(0), ak("flygraph\0:x")),
                c!(Rel(0), ak("flygrap")),
                c!(Rel(0), ak("\u{e9}flygraph:")),
                c!(Rel(0), ak("flygraph")),
                c!(Rel(0), rk("Flygraph:x")),
                c!(Rel(0), ak("Flygraph:x")),
                c!(Rel(0), rk("Flygraph:x")),
                c!(Rel(0), n("a", "flygraph:x", None)),
                c!(Rel(0), n("a", "flygraph:", None)),
                c!(Rel(0), n("a", "Flygraph:x", None)),
                c!(Rel(0), n("a", "flygraph:lease", Some("v"))),
                c!(Rel(0), n("a", "flygraph", Some("v"))),
                c!(Rel(0), e("e", "a", "a", "flygraph:lease")),
                c!(Rel(0), e("e", "a", "a", "flygraph:x")),
                c!(Rel(0), n("a", "retired", None)),
                c!(Rel(0), ak("retired")),
                c!(Rel(0), ak("lease")),
                c!(Rel(0), n("a", "retired", Some("v"))),
                c!(Rel(0), n("a", "retired", None)),
                c!(Rel(0), n("a", "flygraph", None)),
                c!(Rel(0), n("b", "lease", None)),
                c!(Rel(0), e("f", "a", "b", "flygraph:retired")),
                c!(Rel(0), e("f", "a", "b", "retired")),
                c!(Rel(0), e("f", "b", "a", "retired")),
                c!(Rel(0), e("f", "a", "b", "flygraph:retired")),
                c!(Rel(0), e("f", "b", "a", "flygraph:retired")),
                c!(Rel(0), e("f", "b", "a", "retired")),
                c!(Rel(0), e("e", "a", "a", "retired")),
                ct!(Rel(0), |t| acq("a", "al", t + 5, "c1")),
                ct!(Rel(0), |t| tr("c1", "bo", t + 6, "c2")),
                c!(Rel(0), ret("c2")),
                c!(Rel(0), rk("retired")),
                c!(Rel(0), n("b", "retired", None)),
                c!(Rel(0), n("a", "flygraph:retired", Some("x"))),
                c!(Rel(0), n("a", "flygraph:retired", None)),
                c!(Rel(0), n("a", "lease", None)),
                c!(Rel(0), e("e", "a", "a", "lease")),
                ct!(Rel(0), |t| acq("a", "al", t + 5, "c3")),
                ct!(Rel(0), |t| acq("b", "al", t + 5, "c3")),
                c!(Rel(0), n("b", "flygraph:retired", None)),
                c!(Rel(0), ret("c3")),
            ],
        ),
        (
            "node kinds, grandfathering, retire",
            vec![
                c!(Rel(0), n("a", "node", None)),
                c!(Rel(0), ak("node")),
                c!(Rel(0), ak("link")),
                c!(Rel(0), n("a", "ghost", None)),
                c!(Rel(0), ak("task")),
                c!(Rel(1), n("a", "task", Some("1"))),
                c!(Rel(1), n("a", "node", None)),
                c!(Rel(1), n("a", "flygraph:lease", Some("x"))),
                c!(Rel(1), n("a", "link", Some(""))),
                c!(Rel(2), rk("task")),
                c!(Rel(2), n("a", "task", Some("2"))),
                c!(Rel(2), n("a", "node", Some("v2"))),
                c!(Rel(2), n("a", "flygraph:retired", Some("why"))),
                c!(Rel(2), n("a", "flygraph:retired", None)),
                c!(Rel(2), n("a", "flygraph:retired", None)),
                c!(Rel(2), n("a", "node", None)),
                c!(Rel(2), n("a", "flygraph:retired", Some("x"))),
                c!(Rel(2), n("a", "ghost", None)),
                c!(Rel(2), n("brandnew", "flygraph:retired", None)),
                c!(Rel(2), n("brandnew", "node", None)),
                c!(Rel(2), n("b2", "flygraph:retired", Some("v"))),
                c!(Rel(2), n("", "node", None)),
                c!(Rel(2), n("", "flygraph:retired", None)),
            ],
        ),
        (
            "edges: rerecord, retire, endpoints, dangling",
            vec![
                c!(Rel(0), e("e", "a", "b", "link")),
                c!(Rel(0), ak("node")),
                c!(Rel(0), ak("link")),
                c!(Rel(0), e("e", "a", "b", "link")),
                c!(Rel(0), n("a", "node", None)),
                c!(Rel(0), e("e", "a", "b", "link")),
                c!(Rel(0), e("e", "b", "a", "link")),
                c!(Rel(0), n("b", "node", None)),
                c!(Rel(0), e("e", "a", "b", "flygraph:retired")),
                c!(Rel(0), e("e", "a", "b", "ghost")),
                c!(Rel(0), e("e", "a", "b", "link")),
                c!(Rel(0), e("e", "b", "a", "node")),
                c!(Rel(0), e("e", "a", "b", "flygraph:retired")),
                c!(Rel(0), e("e", "b", "b", "flygraph:retired")),
                c!(Rel(0), e("e", "a", "a", "flygraph:retired")),
                c!(Rel(0), e("e2", "a", "a", "flygraph:lease")),
                c!(Rel(0), e("e3", "b", "a", "link")),
                c!(Rel(0), e("e", "b", "a", "flygraph:retired")),
                c!(Rel(0), e("e", "b", "a", "link")),
                c!(Rel(0), e("e", "b", "a", "flygraph:retired")),
                c!(Rel(0), e("e", "zz", "a", "flygraph:retired")),
                c!(Rel(0), n("c", "node", None)),
                c!(Rel(0), e("e4", "c", "a", "link")),
                c!(Rel(0), n("a", "flygraph:retired", None)),
                c!(Rel(0), e("e3", "b", "a", "flygraph:retired")),
                c!(Rel(0), e("e3", "b", "c", "link")),
                c!(Rel(0), e("e3", "b", "c", "flygraph:retired")),
                c!(Rel(0), e("e2", "a", "a", "flygraph:retired")),
                c!(Rel(0), e("e9", "zz", "a", "link")),
                c!(Rel(0), e("e9", "a", "zz", "link")),
                c!(Rel(0), e("e9", "zz", "a", "ghost")),
                c!(Rel(0), e("e4", "c", "a", "flygraph:retired")),
                c!(Rel(0), e("e4", "c", "c", "link")),
                c!(Rel(0), e("e4", "c", "c", "flygraph:retired")),
            ],
        ),
        (
            "edge kind retired after use; vocabulary retire while rows live",
            vec![
                c!(Rel(0), ak("node")),
                c!(Rel(0), ak("link")),
                c!(Rel(0), ak("owns")),
                c!(Rel(0), n("a", "node", None)),
                c!(Rel(0), n("b", "owns", Some("x"))),
                c!(Rel(0), e("e", "a", "b", "owns")),
                c!(Rel(0), rk("owns")),
                c!(Rel(0), e("e", "a", "b", "owns")),
                c!(Rel(0), e("e", "b", "a", "link")),
                c!(Rel(0), e("f", "a", "b", "owns")),
                c!(Rel(0), n("b", "owns", Some("y"))),
                c!(Rel(0), n("b", "node", None)),
                c!(Rel(0), e("e", "b", "a", "flygraph:retired")),
            ],
        ),
        (
            "claims: boundaries",
            vec![
                c!(Rel(0), ak("node")),
                ct!(Rel(0), |t| acq("a", "al", t + 10, "c1")),
                c!(Rel(0), n("a", "node", None)),
                ct!(Rel(0), |t| acq("a", "al", t, "c1")),
                ct!(Rel(0), |t| acq("a", "al", t - 1, "c1")),
                ct!(Rel(0), |t| acq("a", "al", t + 1, "c1")),
                ct!(Rel(0), |t| acq("a", "bo", t + 5, "c2")),
                ct!(Rel(0), |t| acq("a", "bo", t + 5, "c1")),
                ct!(Rel(0), |t| acq("a", "bo", t, "c1")),
                ct!(Rel(1), |t| acq("a", "bo", t + 5, "c2")),
                ct!(Rel(1), |t| acq("a", "bo", t + 5, "c3")),
                ct!(Rel(1), |t| tr("c1", "x", t + 9, "c4")),
                c!(Rel(1), ret("c1")),
                c!(Rel(1), ret("c1")),
                ct!(Rel(1), |t| tr("c1", "x", t + 9, "c4")),
                ct!(Rel(4), |t| tr("c2", "x", t + 9, "c2")),
                ct!(Rel(4), |t| tr("c2", "x", t + 9, "c1")),
                ct!(Rel(4), |t| tr("c2", "x", t + 4, "c4")),
                ct!(Rel(4), |t| tr("c2", "x", t + 3, "c4")),
                ct!(Rel(4), |t| tr("c2", "x", t + 5, "c4")),
                ct!(Rel(4), |t| tr("c2", "x", t + 5, "c5")),
                ct!(Rel(3), |t| tr("c4", "y", t + 6, "c5")),
                ct!(Rel(0), |t| tr("c5", "y", t + 5, "c6")),
                ct!(Rel(5), |t| tr("c5", "y", t + 7, "c6")),
                ct!(Rel(6), |t| tr("c5", "y", t + 7, "c7")),
                ct!(Rel(6), |t| tr("c5", "y", t + 7, "c7")),
                ct!(Rel(6), |t| tr("zz", "y", t + 7, "c8")),
                ct!(Rel(6), |t| tr("zz", "y", t - 7, "c1")),
                c!(Rel(6), ret("zz")),
                c!(Rel(6), ret("c7")),
                ct!(Rel(6), |t| acq("a", "q", t + 7, "c9")),
                ct!(Rel(6), |t| acq("a", "q", t + 7, "c7")),
                ct!(Rel(6), |t| acq("zz", "q", t - 7, "c7")),
            ],
        ),
        (
            "claims on retired node; transfer after node retired",
            vec![
                c!(Rel(0), ak("node")),
                c!(Rel(0), n("a", "node", None)),
                ct!(Rel(0), |t| acq("a", "al", t + 100, "c1")),
                c!(Rel(0), n("a", "flygraph:retired", None)),
                ct!(Rel(0), |t| tr("c1", "bo", t + 200, "c2")),
                ct!(Rel(0), |t| tr("c1", "bo", t - 5, "c1")),
                ct!(Rel(0), |t| acq("a", "bo", t + 200, "c2")),
                ct!(Rel(0), |t| acq("a", "bo", t - 200, "c1")),
                ct!(Rel(200), |t| tr("c1", "bo", t + 300, "c2")),
                c!(Rel(200), ret("c1")),
                c!(Rel(200), ret("c1")),
                ct!(Rel(200), |t| tr("c1", "bo", t + 300, "c2")),
            ],
        ),
        (
            "retired lease id reuse; lease expired then retired; two nodes",
            vec![
                c!(Rel(0), ak("node")),
                c!(Rel(0), n("a", "node", None)),
                c!(Rel(0), n("b", "node", None)),
                ct!(Rel(0), |t| acq("a", "al", t + 2, "c1")),
                ct!(Rel(0), |t| acq("b", "al", t + 2, "c2")),
                ct!(Rel(0), |t| acq("b", "al", t + 2, "c1")),
                c!(Rel(0), ret("c1")),
                ct!(Rel(0), |t| acq("a", "al", t + 2, "c1")),
                ct!(Rel(0), |t| acq("a", "al", t + 2, "c3")),
                ct!(Rel(0), |t| tr("c3", "bo", t + 9, "c2")),
                ct!(Rel(0), |t| tr("c2", "bo", t + 9, "c3")),
                ct!(Rel(0), |t| tr("c2", "bo", t + 9, "c4")),
                ct!(Rel(3), |t| acq("a", "x", t + 4, "c5")),
                ct!(Rel(3), |t| acq("a", "x", t + 4, "c6")),
                c!(Rel(3), ret("c3")),
                c!(Rel(3), ret("c5")),
                ct!(Rel(3), |t| acq("a", "x", t + 4, "c6")),
            ],
        ),
        (
            "clock: backward clamped, extremes",
            vec![
                c!(Rel(-100), ak("node")),
                c!(Rel(-100), n("a", "node", None)),
                c!(Abs(0), n("a", "node", Some("1"))),
                c!(Abs(i64::MIN), n("a", "node", Some("2"))),
                ct!(Abs(-1), |t| acq("a", "al", t + 1, "c1")),
                c!(Rel(10), ak("k")),
                c!(Rel(5), rk("k")),
                c!(Rel(10), ret("c1")),
                c!(Rel(10), acq("a", "al", M, "c2")),
                c!(Abs(M - 1), n("a", "node", Some("3"))),
                c!(Abs(M - 1), tr("c2", "bo", M, "c3")),
                c!(Abs(M - 1), tr("c3", "bo", M - 1, "c4")),
                c!(Abs(M), tr("c3", "bo", M, "c4")),
                c!(Abs(M), acq("a", "al", M, "c5")),
                c!(Abs(M), ret("c3")),
                c!(Abs(0), acq("a", "al", M, "c5")),
                c!(Abs(0), n("a", "flygraph:retired", None)),
                c!(Abs(0), ak("late")),
                c!(Rel(0), acq("a", "al", i64::MIN, "c6")),
            ],
        ),
        (
            "same id across namespaces and weird strings",
            vec![
                c!(Rel(0), ak("node")),
                c!(Rel(0), ak("link")),
                c!(Rel(0), n("x", "node", None)),
                c!(Rel(0), e("x", "x", "x", "link")),
                ct!(Rel(0), |t| acq("x", "x", t + 5, "x")),
                c!(Rel(0), ak("x")),
                c!(Rel(0), n("x", "x", Some("x"))),
                c!(Rel(0), e("x", "x", "x", "x")),
                c!(Rel(0), rk("x")),
                ct!(Rel(0), |t| tr("x", "x", t + 6, "X")),
                c!(Rel(0), n("a\0b", "node", None)),
                c!(Rel(0), n("a", "flygraph:retired", None)),
                c!(Rel(0), n("a\0b", "node", Some("s"))),
                c!(Rel(0), e("q", "a\0b", "x", "link")),
                c!(Rel(0), n("a\0", "flygraph:retired", None)),
                c!(Rel(0), e("q", "a\0b", "x", "flygraph:retired")),
                c!(Rel(0), n("1", "node", None)),
                c!(Rel(0), n("1.0", "flygraph:retired", None)),
                c!(Rel(0), n("01", "node", None)),
                c!(Rel(0), e("1", "1", "01", "link")),
                c!(Rel(0), e("1.0", "1", "01", "flygraph:retired")),
                c!(Rel(0), e("1", "1", "1.0", "link")),
                ct!(Rel(0), |t| acq("1", "h", t + 5, "1")),
                ct!(Rel(0), |t| acq("01", "h", t + 5, "1.0")),
                c!(Rel(0), ret("01")),
                c!(Rel(0), ret("1.0")),
                c!(Rel(0), ak("Retired")),
                c!(Rel(0), n("1", "Retired", Some("not a tombstone"))),
                c!(Rel(0), e("1", "1", "01", "Retired")),
                c!(Rel(0), e("1", "1", "01", "link")),
                c!(Rel(0), ak("retired\0")),
                c!(Rel(0), n("1", "retired\0", Some("v"))),
                c!(Rel(0), e("1", "1", "01", "retired\0")),
                c!(Rel(0), ak("flygraph:retired\0")),
                c!(Rel(0), n("1", "flygraph:retired\0", None)),
                c!(Rel(0), e("1", "1", "01", "flygraph:retired\0")),
                c!(Rel(0), ak("retired")),
                c!(Rel(0), n("1", "retired", Some("not a tombstone either"))),
                c!(Rel(0), e("1", "01", "1", "retired")),
                c!(Rel(0), n("01", "node", Some("still"))),
            ],
        ),
    ];
    let mut st = Stats::default();
    for (name, ops) in cases {
        for disk in [false, true] {
            let p = &format!("{}/hand.db.{}", db_dir(), std::process::id());
            let c = open_db(schema, if disk { Some(p) } else { None });
            let t0: i64 = c
                .query_row("SELECT recorded_at FROM event_clock", [], |r| r.get(0))
                .expect("t0");
            let mut s = GraphState::init(t0);
            let mut trace = Vec::new();
            for (i, (t, mk)) in ops.iter().enumerate() {
                let now = match t {
                    Rel(d) => t0 + d,
                    Abs(a) => *a,
                };
                let op = mk(t0);
                let before = s.clone();
                let r = step_both(&c, &mut s, now, &op, &mut st);
                let res = oracle::step(&before, now, op.clone()).map(|x| x.0);
                trace.push(format!("    [{i}] now={now} {op:?} -> oracle {res:?}"));
                if let Some(prob) = r {
                    st.mismatch_count += 1;
                    st.mismatches.push(format!(
                        "hand case '{name}' (disk={disk}) step {i} t0={t0}:\n{prob}{}",
                        trace.join("\n")
                    ));
                    break;
                }
            }
            if std::env::var("HAND_TRACE").is_ok() && !disk {
                println!("case '{name}':\n{}", trace.join("\n"));
            }
        }
    }
    st
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let c = Connection::open_in_memory().expect("open");
    let ver: String = c
        .query_row("SELECT sqlite_version()", [], |r| r.get(0))
        .expect("ver");
    println!(
        "sqlite_version() = {ver}; rusqlite bundled; schema lines = {}",
        SCHEMA.lines().count()
    );
    assert_eq!(ver, "3.55.0", "expected bundled SQLite 3.55.0");
    check_reads_match_store();
    let _ = uuid::Uuid::new_v4();
    std::fs::create_dir_all(db_dir()).expect("mkdir");
    let threads = std::env::var("THREADS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1usize);
    let geti = |i: usize, d: u64| args.get(i).and_then(|s| s.parse().ok()).unwrap_or(d);
    let schema_owned = match std::env::var("SEED_T0") {
        Ok(v) => {
            assert!(
                SCHEMA
                    .matches("INSERT INTO events (event_id, recorded_at) VALUES (1, 0);")
                    .count()
                    == 1
            );
            SCHEMA.replacen(
                "INSERT INTO events (event_id, recorded_at) VALUES (1, 0);",
                &format!("INSERT INTO events (event_id, recorded_at) VALUES (1, {v});"),
                1,
            )
        }
        Err(_) => SCHEMA.to_string(),
    };
    let sch: &str = &schema_owned;
    match args.get(1).map(|s| s.as_str()) {
        Some("hand") => {
            let st = hand(sch);
            report("hand-written cases (memory + on-disk WAL)", &st, true);
        }
        Some("fuzz") => {
            let mode = args.get(6).map(|s| s.as_str()).unwrap_or("plain");
            let st = run_parallel(
                geti(2, 1),
                geti(3, 16),
                geti(4, 1000),
                geti(5, 80),
                mode.contains("weird"),
                mode.contains("disk"),
                sch,
                threads,
            );
            report(
                &format!(
                    "fuzz mode={mode} seeds={}..+{} seqs/seed={} max_len={}",
                    geti(2, 1),
                    geti(3, 16),
                    geti(4, 1000),
                    geti(5, 80)
                ),
                &st,
                true,
            );
        }
        Some("mutate") => {
            for (name, from, to) in mutations() {
                assert!(
                    sch.matches(from).count() == 1,
                    "mutation '{name}' pattern must match exactly once (got {})",
                    sch.matches(from).count()
                );
                let m = sch.replacen(from, to, 1);
                let mut st = run_parallel(9000, 16, geti(2, 100), 80, false, false, &m, threads);
                let hst = hand(&m);
                let hand_caught = hst.mismatch_count;
                st.mismatches.truncate(0);
                println!(
                    "mutation '{name}': fuzz steps={} mismatching sequences={} ; hand cases caught={}  => {}",
                    st.steps,
                    st.mismatch_count,
                    hand_caught,
                    if st.mismatch_count > 0 {
                        "CAUGHT"
                    } else {
                        "NOT CAUGHT BY FUZZ"
                    }
                );
            }
        }
        _ => println!("usage: hand | fuzz seed0 nseeds seqs max_len mode | mutate [seqs]"),
    }
}
