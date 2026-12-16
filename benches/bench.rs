//! Reference latency baseline for src/schema.sql: raw SQL through rusqlite, no store layer.
//!
//! Every write is the minimum a correct writer must do:
//!   BEGIN IMMEDIATE; read last event; INSERT event (explicit id = last + 1); payload row(s); COMMIT
//! with cached prepared statements. The workload is deterministic (fixed seed, pinned clock).
//!
//!   cargo run --release -- --run 1            one full run, appends to ../tests/results/*.csv
//!   cargo run --release -- --summarize        merge the runs into ../tests/results/summary.csv and guard_cost.csv
//! Options: --schema PATH (default <crate>/../src/schema.sql, or $FGBENCH_SCHEMA), --out-dir DIR (../tests/results),
//! --data-dir DIR (target/bench-data; put it on the disk you want measured), --samples N (100000),
//! --sizes 1000,100000,1000000, --configs memory,wal_normal,wal_full, --full-budget-secs S (10),
//! --sections write,notrigger,decomp,reject,read,batch,open,storage.
//! storage.csv is not a timing: it is where each history's bytes sit, per table and index, read from dbstat.
use rusqlite::{backup::Backup, params, Connection, Error};
use std::io::Write;
use std::time::{Duration, Instant};

static SCHEMA: std::sync::OnceLock<String> = std::sync::OnceLock::new();
fn schema() -> &'static str {
    SCHEMA.get().expect("schema loaded")
}
const SEED: u64 = 0x464C_5947_2026_1215;
const T0: i64 = 3_000_000_000; // pinned clock start (Event #1 is at time 0)

extern "C" {
    fn mallopt(param: i32, value: i32) -> i32;
}

// ------------------------------------------------------------------ rng / ids
#[derive(Clone)]
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        mix(self.0)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}
fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}
/// Deterministic UUID-v4-shaped text id (lowercase hyphenated), as a store would hold.
fn uuid(i: u64, salt: u64) -> String {
    let a = mix(i ^ salt);
    let b = mix(a ^ 0xA5A5_5A5A_DEAD_BEEF);
    format!(
        "{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}",
        a >> 32,
        (a >> 16) & 0xffff,
        a & 0xfff,
        0x8000 | ((b >> 48) & 0x3fff),
        b & 0xffff_ffff_ffff
    )
}
fn nid(i: u32) -> String {
    uuid(i as u64, 0x1111)
}
fn eid(i: u32) -> String {
    uuid(i as u64, 0x2222)
}
fn cid(i: u64) -> String {
    uuid(i, 0x3333)
}

// ------------------------------------------------------------------ ops
#[derive(Clone, Copy, PartialEq, Debug)]
enum K {
    AddKind,
    RetireKind,
    NodeNew,
    NodeAgain,
    NodeRetire,
    EdgeNew,
    EdgeAgain,
    EdgeRetire,
    Acquire,
    RetireClaim,
    Transfer,
}
const ALL: [(K, &str, &str); 11] = [
    (K::AddKind, "add_kind", ""),
    (K::RetireKind, "retire_kind", ""),
    (K::NodeNew, "record_node", "new node"),
    (K::NodeAgain, "record_node", "re-record"),
    (K::NodeRetire, "record_node", "retire"),
    (K::EdgeNew, "record_edge", "new edge"),
    (K::EdgeAgain, "record_edge", "re-record"),
    (K::EdgeRetire, "record_edge", "retire"),
    (K::Acquire, "acquire_claim", ""),
    (K::RetireClaim, "retire_claim", ""),
    (K::Transfer, "transfer_claim", ""),
];

enum Op {
    AddKind(String),
    RetireKind(String),
    Node(String, String, Option<String>),
    Edge(String, String, String, String),
    Acquire(String, String, i64, String),
    RetireClaim(String),
    Transfer(String, String, i64, String),
}

/// Harness-side picture of the history, only to pick valid targets. Not part of what is measured.
#[derive(Clone)]
struct World {
    rng: Rng,
    now: i64,
    tick: u32,
    n_kinds: u32,
    kinds_alive: Vec<u32>,
    node_alive: Vec<bool>,
    node_exp: Vec<i64>,
    edges: Vec<(u32, u32)>,
    edge_alive: Vec<bool>,
    claims: Vec<(u64, u32, i64)>,
    n_claims: u64,
}
impl World {
    fn new() -> Self {
        World {
            rng: Rng(SEED),
            now: T0,
            tick: 0,
            n_kinds: 0,
            kinds_alive: vec![],
            node_alive: vec![],
            node_exp: vec![],
            edges: vec![],
            edge_alive: vec![],
            claims: vec![],
            n_claims: 0,
        }
    }
    fn kind(&mut self, seed: &str) -> String {
        if self.kinds_alive.is_empty() || self.rng.below(10) < 7 {
            seed.to_string()
        } else {
            format!(
                "kind-{}",
                self.kinds_alive[self.rng.below(self.kinds_alive.len())]
            )
        }
    }
    fn node(&mut self, setup: &mut Vec<Op>) -> u32 {
        for _ in 0..64 {
            if self.node_alive.is_empty() {
                break;
            }
            let i = self.rng.below(self.node_alive.len());
            if self.node_alive[i] {
                return i as u32;
            }
        }
        let op = self.gen(K::NodeNew, setup);
        setup.push(op);
        (self.node_alive.len() - 1) as u32
    }
    /// Next op of kind `k`; ops that must run first (untimed) are pushed to `setup`.
    fn gen(&mut self, k: K, setup: &mut Vec<Op>) -> Op {
        self.tick += 1;
        if self.tick % 64 == 0 {
            self.now += 1;
        }
        match k {
            K::AddKind => {
                self.n_kinds += 1;
                self.kinds_alive.push(self.n_kinds - 1);
                Op::AddKind(format!("kind-{}", self.n_kinds - 1))
            }
            K::RetireKind => {
                if self.kinds_alive.is_empty() {
                    let op = self.gen(K::AddKind, setup);
                    setup.push(op);
                }
                let i = self.rng.below(self.kinds_alive.len());
                Op::RetireKind(format!("kind-{}", self.kinds_alive.swap_remove(i)))
            }
            K::NodeNew => {
                self.node_alive.push(true);
                self.node_exp.push(0);
                let v = format!("value-{:016x}", self.rng.next());
                Op::Node(
                    nid(self.node_alive.len() as u32 - 1),
                    self.kind("node"),
                    Some(v),
                )
            }
            K::NodeAgain => {
                let i = self.node(setup);
                let v = format!("value-{:016x}", self.rng.next());
                Op::Node(nid(i), self.kind("node"), Some(v))
            }
            K::NodeRetire => {
                let op = self.gen(K::NodeNew, setup); // keeps the live population constant
                setup.push(op);
                let i = self.node(setup);
                self.node_alive[i as usize] = false;
                Op::Node(nid(i), "retired".into(), None)
            }
            K::EdgeNew => {
                let (a, b) = (self.node(setup), self.node(setup));
                self.edges.push((a, b));
                self.edge_alive.push(true);
                Op::Edge(
                    eid(self.edges.len() as u32 - 1),
                    nid(a),
                    nid(b),
                    self.kind("link"),
                )
            }
            K::EdgeAgain => {
                let mut pick = None;
                for _ in 0..32 {
                    if self.edges.is_empty() {
                        break;
                    }
                    let i = self.rng.below(self.edges.len());
                    if self.edge_alive[i] {
                        pick = Some(i);
                        break;
                    }
                }
                let i = match pick {
                    Some(i) => i,
                    None => {
                        let op = self.gen(K::EdgeNew, setup);
                        setup.push(op);
                        self.edges.len() - 1
                    }
                };
                let (a, b) = (self.node(setup), self.node(setup));
                self.edges[i] = (a, b);
                Op::Edge(eid(i as u32), nid(a), nid(b), self.kind("link"))
            }
            K::EdgeRetire => {
                let op = self.gen(K::EdgeNew, setup);
                setup.push(op);
                let mut i = self.edges.len() - 1;
                for _ in 0..32 {
                    let j = self.rng.below(self.edges.len());
                    let (a, b) = self.edges[j];
                    if self.edge_alive[j]
                        && self.node_alive[a as usize]
                        && self.node_alive[b as usize]
                    {
                        i = j;
                        break;
                    }
                }
                self.edge_alive[i] = false;
                let (a, b) = self.edges[i];
                Op::Edge(eid(i as u32), nid(a), nid(b), "retired".into())
            }
            K::Acquire => {
                let mut pick = None;
                for _ in 0..16 {
                    let i = self.node(setup);
                    if self.node_exp[i as usize] <= self.now {
                        pick = Some(i);
                        break;
                    }
                }
                let i = match pick {
                    Some(i) => i,
                    None => {
                        let op = self.gen(K::NodeNew, setup);
                        setup.push(op);
                        self.node_alive.len() as u32 - 1
                    }
                };
                let dur = if self.rng.below(5) == 0 {
                    5 + self.rng.below(60) as i64
                } else {
                    3600
                };
                let exp = self.now + dur;
                self.node_exp[i as usize] = exp;
                self.n_claims += 1;
                self.claims.push((self.n_claims - 1, i, exp));
                Op::Acquire(
                    nid(i),
                    format!("worker-{}", self.rng.below(16)),
                    exp,
                    cid(self.n_claims - 1),
                )
            }
            K::RetireClaim => {
                if self.claims.is_empty() {
                    let op = self.gen(K::Acquire, setup);
                    setup.push(op);
                }
                let i = self.rng.below(self.claims.len());
                let (c, n, e) = self.claims.swap_remove(i);
                if self.node_exp[n as usize] == e {
                    self.node_exp[n as usize] = 0;
                }
                Op::RetireClaim(cid(c))
            }
            K::Transfer => {
                let mut pick = None;
                for _ in 0..32 {
                    if self.claims.is_empty() {
                        break;
                    }
                    let i = self.rng.below(self.claims.len());
                    let (_, n, e) = self.claims[i];
                    if e <= self.now || !self.node_alive[n as usize] {
                        self.claims.swap_remove(i); // expired or orphaned: stays unretired in the history
                        continue;
                    }
                    pick = Some(i);
                    break;
                }
                let i = match pick {
                    Some(i) => i,
                    None => {
                        let op = self.gen(K::Acquire, setup);
                        setup.push(op);
                        self.claims.len() - 1
                    }
                };
                let (c, n, _) = self.claims[i];
                let exp = self.now + 3600;
                self.n_claims += 1;
                self.claims[i] = (self.n_claims - 1, n, exp);
                self.node_exp[n as usize] = exp;
                Op::Transfer(
                    cid(c),
                    format!("worker-{}", self.rng.below(16)),
                    exp,
                    cid(self.n_claims - 1),
                )
            }
        }
    }
    /// Mixed "realistic" history: mostly node/edge re-records and claim churn.
    fn history_kind(&mut self) -> K {
        if self.node_alive.len() < 16 {
            return K::NodeNew;
        }
        match self.rng.below(2000) {
            0..=3 => K::AddKind,
            4 => K::RetireKind,
            5..=364 => K::NodeNew,
            365..=804 => K::NodeAgain,
            805..=834 => K::NodeRetire,
            835..=1134 => K::EdgeNew,
            1135..=1294 => K::EdgeAgain,
            1295..=1334 => K::EdgeRetire,
            1335..=1574 => K::Acquire,
            1575..=1859 => K::Transfer,
            _ => K::RetireClaim,
        }
    }
}

// ------------------------------------------------------------------ the writer
const Q_BEGIN: &str = "BEGIN IMMEDIATE";
const Q_COMMIT: &str = "COMMIT";
const Q_LAST: &str = "SELECT event_id, recorded_at FROM events ORDER BY event_id DESC LIMIT 1";
const Q_EVENT: &str = "INSERT INTO events (event_id, recorded_at) VALUES (?1, ?2)";
const Q_EVENT1: &str = "INSERT INTO events (event_id, recorded_at) SELECT e.event_id + 1, MAX(e.recorded_at, ?1) \
     FROM (SELECT event_id, recorded_at FROM events ORDER BY event_id DESC LIMIT 1) e RETURNING event_id";
const Q_ADDK: &str = "INSERT INTO vocabulary (kind, event_id, version) VALUES (?1, ?2, 1 + (SELECT version FROM vocabulary_version))";
const Q_RETK: &str = "INSERT INTO vocabulary_retirements (kind, event_id, version) VALUES (?1, ?2, 1 + (SELECT version FROM vocabulary_version))";
const Q_NODE: &str = "INSERT INTO nodes (event_id, node_id, kind, value) VALUES (?1, ?2, ?3, ?4)";
const Q_EDGE: &str = "INSERT INTO edges (event_id, edge_id, src_node_id, dst_node_id, kind) VALUES (?1, ?2, ?3, ?4, ?5)";
const Q_LEASE: &str = "INSERT INTO claims (event_id, claim_id, node_id, holder, kind, expires_at) VALUES (?1, ?2, ?3, ?4, 'lease', ?5)";
// Always offer a row, echoing the lease through scalar subqueries.
const Q_TOMB: &str =
    "INSERT INTO claims (event_id, claim_id, node_id, holder, kind, expires_at) VALUES (?1, ?2, \
     (SELECT node_id FROM claims WHERE claim_id = ?2 AND kind = 'lease'), \
     (SELECT holder FROM claims WHERE claim_id = ?2 AND kind = 'lease'), 'retired', \
     (SELECT expires_at FROM claims WHERE claim_id = ?2 AND kind = 'lease'))";
const Q_XLEASE: &str =
    "INSERT INTO claims (event_id, claim_id, node_id, holder, kind, expires_at) VALUES (?1, ?2, \
     (SELECT node_id FROM claims WHERE claim_id = ?3 AND kind = 'lease'), ?4, 'lease', ?5)";

fn ns(t: Instant) -> u32 {
    t.elapsed().as_nanos().min(u32::MAX as u128) as u32
}

fn event(c: &Connection, now: i64, one_stmt: bool) -> Result<i64, Error> {
    if one_stmt {
        return c.prepare_cached(Q_EVENT1)?.query_row([now], |r| r.get(0));
    }
    let (last, at): (i64, i64) = c
        .prepare_cached(Q_LAST)?
        .query_row([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    c.prepare_cached(Q_EVENT)?
        .execute(params![last + 1, at.max(now)])?;
    Ok(last + 1)
}

fn payload(c: &Connection, e: i64, op: &Op) -> Result<(), Error> {
    match op {
        Op::AddKind(k) => c.prepare_cached(Q_ADDK)?.execute(params![k, e])?,
        Op::RetireKind(k) => c.prepare_cached(Q_RETK)?.execute(params![k, e])?,
        Op::Node(n, k, v) => c.prepare_cached(Q_NODE)?.execute(params![e, n, k, v])?,
        Op::Edge(i, a, b, k) => c.prepare_cached(Q_EDGE)?.execute(params![e, i, a, b, k])?,
        Op::Acquire(n, h, x, i) => c.prepare_cached(Q_LEASE)?.execute(params![e, i, n, h, x])?,
        Op::RetireClaim(i) => c.prepare_cached(Q_TOMB)?.execute(params![e, i])?,
        Op::Transfer(old, h, x, new) => {
            c.prepare_cached(Q_TOMB)?.execute(params![e, old])?;
            c.prepare_cached(Q_XLEASE)?
                .execute(params![e, new, old, h, x])?
        }
    };
    Ok(())
}

/// One full write. seg = [begin, event (read last + insert), payload, commit] in ns.
fn write(
    c: &Connection,
    now: i64,
    op: Option<&Op>,
    one_stmt: bool,
    seg: &mut [u32; 4],
) -> Result<i64, Error> {
    let t = Instant::now();
    c.prepare_cached(Q_BEGIN)?.execute([])?;
    seg[0] = ns(t);
    let r = (|| {
        let t = Instant::now();
        let e = event(c, now, one_stmt)?;
        seg[1] = ns(t);
        let t = Instant::now();
        if let Some(op) = op {
            payload(c, e, op)?;
        }
        seg[2] = ns(t);
        Ok(e)
    })();
    let t = Instant::now();
    c.prepare_cached(if r.is_ok() { Q_COMMIT } else { "ROLLBACK" })?
        .execute([])?;
    seg[3] = ns(t);
    r
}

// ------------------------------------------------------------------ environments
#[derive(Clone, Copy, PartialEq)]
enum Cfg {
    Mem,
    WalNormal,
    WalFull,
}
impl Cfg {
    fn name(self) -> &'static str {
        match self {
            Cfg::Mem => "memory",
            Cfg::WalNormal => "wal_normal",
            Cfg::WalFull => "wal_full",
        }
    }
}

struct Env<'a> {
    cfg: Cfg,
    base: &'a Connection, // in-memory history
    base_file: String,    // page-identical copy on disk
    work: String,
}
fn rm(p: &str) {
    for s in ["", "-wal", "-shm", "-journal"] {
        let _ = std::fs::remove_file(format!("{p}{s}"));
    }
}
fn pragmas(c: &Connection, cfg: Cfg) {
    c.execute_batch("PRAGMA foreign_keys = ON").unwrap();
    if cfg != Cfg::Mem {
        let m: String = c
            .query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))
            .unwrap();
        assert_eq!(m, "wal");
        c.execute_batch(if cfg == Cfg::WalFull {
            "PRAGMA synchronous = FULL"
        } else {
            "PRAGMA synchronous = NORMAL"
        })
        .unwrap();
    }
    c.set_prepared_statement_cache_capacity(64);
}
impl Env<'_> {
    /// A fresh copy of the base history under this configuration.
    fn fresh(&self, drop_triggers: bool) -> Connection {
        let c = if self.cfg == Cfg::Mem {
            let mut c = Connection::open_in_memory().unwrap();
            Backup::new(self.base, &mut c)
                .unwrap()
                .run_to_completion(1 << 30, Duration::ZERO, None)
                .unwrap();
            c
        } else {
            rm(&self.work);
            std::fs::copy(&self.base_file, &self.work).unwrap();
            std::fs::File::open(&self.work).unwrap().sync_all().unwrap(); // keep copy writeback out of the timings
            Connection::open(&self.work).unwrap()
        };
        pragmas(&c, self.cfg);
        if drop_triggers {
            let names: Vec<String> = c
                .prepare("SELECT name FROM sqlite_schema WHERE type = 'trigger'")
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            for n in names {
                c.execute_batch(&format!("DROP TRIGGER {n}")).unwrap();
            }
        }
        c
    }
}

// ------------------------------------------------------------------ output
struct Out {
    lat: std::fs::File,
    dec: std::fs::File,
    run: u32,
    cfg: &'static str,
    size: i64,
}
const LAT_HEADER: &str = "run,config,prior_events,section,op,variant,samples,min_ns,p50_ns,p90_ns,p99_ns,p999_ns,max_ns,mean_ns,ops_per_sec,rows_returned,ns_per_row";
const DEC_HEADER: &str = "run,config,prior_events,schema,op,variant,part,samples,min_ns,p50_ns,p90_ns,p99_ns,p999_ns,max_ns,mean_ns";
fn stats(v: &mut [u32]) -> (String, u32, f64) {
    v.sort_unstable();
    let n = v.len();
    let q = |p: f64| v[((n as f64 * p) as usize).min(n - 1)];
    let mean = v.iter().map(|&x| x as f64).sum::<f64>() / n as f64;
    (
        format!(
            "{},{},{},{},{},{},{},{:.0}",
            n,
            v[0],
            q(0.5),
            q(0.9),
            q(0.99),
            q(0.999),
            v[n - 1],
            mean
        ),
        q(0.5),
        mean,
    )
}
fn open_csv(path: &str, header: &str) -> std::fs::File {
    let new = !std::path::Path::new(path).exists();
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    if new {
        writeln!(f, "{header}").unwrap();
    }
    f
}
impl Out {
    /// latency.csv: whole-operation latencies.
    fn lat(&mut self, section: &str, op: &str, variant: &str, v: &mut [u32], rows: Option<usize>) {
        if v.is_empty() {
            return;
        }
        let (s, p50, mean) = stats(v);
        let (r, per) = match rows {
            Some(r) => (
                r.to_string(),
                format!("{:.1}", p50 as f64 / r.max(1) as f64),
            ),
            None => (String::new(), String::new()),
        };
        let line = format!(
            "{},{},{},{},{},{},{},{:.0},{},{}",
            self.run,
            self.cfg,
            self.size,
            section,
            op,
            variant,
            s,
            1e9 / mean,
            r,
            per
        );
        println!("{line}");
        writeln!(self.lat, "{line}").unwrap();
    }
    /// decomposition.csv: per-statement parts, and the same writes with every trigger dropped.
    fn dec(&mut self, schema: &str, op: &str, variant: &str, part: &str, v: &mut [u32]) {
        if v.is_empty() {
            return;
        }
        let (s, _, _) = stats(v);
        writeln!(
            self.dec,
            "{},{},{},{},{},{},{},{}",
            self.run, self.cfg, self.size, schema, op, variant, part, s
        )
        .unwrap();
    }
}

// ------------------------------------------------------------------ measurements
struct Plan {
    samples: usize,
    budget: Duration, // per op, measured time only
}

fn run_setup(c: &Connection, w: &World, setup: &mut Vec<Op>) {
    let mut seg = [0u32; 4];
    for s in setup.drain(..) {
        write(c, w.now, Some(&s), false, &mut seg).unwrap();
    }
}

/// Seven writes (11 variants), one txn per op, on fresh copies of the base. Returns total + 4 segments.
fn measure_write(
    env: &Env,
    world: &World,
    k: K,
    ki: u64,
    plan: &Plan,
    no_trig: bool,
    size: i64,
) -> [Vec<u32>; 5] {
    let mut out: [Vec<u32>; 5] = Default::default();
    let chunk = ((size / 4).max(250) as usize).min(plan.samples);
    let warm = (chunk / 5).min(200);
    let (mut c_idx, mut spent) = (0u64, Duration::ZERO);
    let mut setup = Vec::new();
    while out[0].len() < plan.samples && spent < plan.budget {
        let c = env.fresh(no_trig);
        let mut w = world.clone();
        w.rng = Rng(mix(SEED ^ (ki << 32) ^ c_idx));
        let mut seg = [0u32; 4];
        let n = chunk.min(plan.samples - out[0].len());
        for i in 0..warm + n {
            let op = w.gen(k, &mut setup);
            run_setup(&c, &w, &mut setup);
            let t = Instant::now();
            write(&c, w.now, Some(&op), false, &mut seg).unwrap();
            let d = t.elapsed();
            if i >= warm {
                out[0].push(d.as_nanos() as u32);
                for j in 0..4 {
                    out[j + 1].push(seg[j]);
                }
                spent += d;
                if spent >= plan.budget {
                    break;
                }
            }
        }
        c_idx += 1;
    }
    out
}

/// Informational ceiling: `b` ops per transaction. Sample = (BEGIN + sum of the ops + COMMIT) / b.
fn measure_batch(
    env: &Env,
    world: &World,
    k: K,
    ki: u64,
    batches: usize,
    b: usize,
    budget: Duration,
) -> Vec<u32> {
    let c = env.fresh(false);
    let mut w = world.clone();
    w.rng = Rng(mix(SEED ^ (ki << 32) ^ 0xBA7C));
    let mut out = Vec::new();
    let mut setup = Vec::new();
    let mut spent = Duration::ZERO;
    for i in 0..batches + 2 {
        let t = Instant::now();
        c.prepare_cached(Q_BEGIN).unwrap().execute([]).unwrap();
        let mut d = t.elapsed();
        for _ in 0..b {
            let op = w.gen(k, &mut setup);
            for s in setup.drain(..) {
                let e = event(&c, w.now, false).unwrap(); // prerequisite, inside the txn but untimed
                payload(&c, e, &s).unwrap();
            }
            let t = Instant::now();
            let e = event(&c, w.now, false).unwrap();
            payload(&c, e, &op).unwrap();
            d += t.elapsed();
        }
        let t = Instant::now();
        c.prepare_cached(Q_COMMIT).unwrap().execute([]).unwrap();
        d += t.elapsed();
        if i >= 2 {
            out.push((d.as_nanos() / b as u128) as u32);
            spent += d;
            if spent >= budget {
                break;
            }
        }
    }
    out
}

fn expect_reject(c: &Connection, now: i64, op: &Op, msg: &str, n: usize, v: &mut Vec<u32>) {
    let mut seg = [0u32; 4];
    for i in 0..n + 200 {
        let t = Instant::now();
        let r = write(c, now, Some(op), false, &mut seg);
        let d = ns(t);
        match r {
            Err(e) if e.to_string().contains(msg) => {}
            other => panic!("expected rejection {msg:?}, got {other:?}"),
        }
        if i >= 200 {
            v.push(d);
        }
    }
}

/// One representative guard rejection per operation: BEGIN IMMEDIATE; event; payload raises; ROLLBACK.
fn measure_rejects(env: &Env, world: &World, n: usize, out: &mut Out) {
    let c = env.fresh(false);
    let mut w = world.clone();
    let mut seg = [0u32; 4];
    let mut go = |op: Op| write(&c, w.now, Some(&op), false, &mut seg).unwrap();
    // fixtures: one user kind, a retired node, a leased node, a retired claim
    go(Op::AddKind("bench-kind".into()));
    go(Op::Node("bench-dead".into(), "node".into(), None));
    go(Op::Node("bench-dead".into(), "retired".into(), None));
    go(Op::Node("bench-live".into(), "node".into(), None));
    go(Op::Node("bench-live2".into(), "node".into(), None));
    go(Op::Acquire(
        "bench-live".into(),
        "w".into(),
        w.now + 1_000_000,
        "bench-claim-live".into(),
    ));
    go(Op::Acquire(
        "bench-live2".into(),
        "w".into(),
        w.now + 1_000_000,
        "bench-claim-gone".into(),
    ));
    go(Op::RetireClaim("bench-claim-gone".into()));
    go(Op::Edge(
        "bench-edge".into(),
        "bench-live".into(),
        "bench-live2".into(),
        "link".into(),
    ));
    go(Op::Edge(
        "bench-edge".into(),
        "bench-live".into(),
        "bench-live2".into(),
        "retired".into(),
    ));
    w.now += 1;
    let far = w.now + 1_000_000;
    let s = |x: &str| x.to_string();
    let cases: Vec<(&str, &str, Op, &str)> = vec![
        (
            "add_kind",
            "rejected: kind already exists",
            Op::AddKind(s("bench-kind")),
            "INVARIANT: kind already exists",
        ),
        (
            "retire_kind",
            "rejected: seed kind",
            Op::RetireKind(s("node")),
            "INVARIANT: seed kind is permanently locked",
        ),
        (
            "retire_kind",
            "rejected: unknown kind",
            Op::RetireKind(s("bench-nope")),
            "NOT_FOUND: unknown kind",
        ),
        (
            "record_node",
            "rejected: unknown kind",
            Op::Node(s("bench-live"), s("bench-nope"), None),
            "INVARIANT: kind unknown or retired",
        ),
        (
            "record_node",
            "rejected: node retired",
            Op::Node(s("bench-dead"), s("node"), None),
            "INVARIANT: node is permanently retired",
        ),
        (
            "record_edge",
            "rejected: endpoint missing",
            Op::Edge(s("bench-e2"), s("bench-live"), s("bench-ghost"), s("link")),
            "NOT_FOUND: edge endpoint node does not exist",
        ),
        (
            "record_edge",
            "rejected: edge retired",
            Op::Edge(
                s("bench-edge"),
                s("bench-live"),
                s("bench-live2"),
                s("link"),
            ),
            "INVARIANT: edge is permanently retired",
        ),
        (
            "acquire_claim",
            "rejected: node missing",
            Op::Acquire(s("bench-ghost"), s("w"), far, s("bench-c2")),
            "NOT_FOUND: claim target node does not exist",
        ),
        (
            "acquire_claim",
            "rejected: active lease conflict",
            Op::Acquire(s("bench-live"), s("w"), far, s("bench-c2")),
            "CONFLICT: node already holds an active lease",
        ),
        (
            "retire_claim",
            "rejected: unknown id",
            Op::RetireClaim(s("bench-nope")),
            "NOT_FOUND: unknown claim_id",
        ),
        (
            "retire_claim",
            "rejected: already retired",
            Op::RetireClaim(s("bench-claim-gone")),
            "INVARIANT: claim already retired",
        ),
        (
            "transfer_claim",
            "rejected: old already retired",
            Op::Transfer(s("bench-claim-gone"), s("w"), far, s("bench-c2")),
            "INVARIANT: claim already retired",
        ),
        (
            "transfer_claim",
            "rejected: new id not fresh",
            Op::Transfer(s("bench-claim-live"), s("w"), far, s("bench-claim-gone")),
            "INVARIANT: new_claim_id must be fresh",
        ),
    ];
    for (name, why, op, msg) in cases {
        let mut v = Vec::with_capacity(n);
        expect_reject(&c, w.now, &op, msg, n, &mut v);
        out.lat("reject", name, why, &mut v, None);
    }
}

fn measure_reads(env: &Env, out: &mut Out) {
    let c = env.fresh(false);
    type Q = (&'static str, &'static [&'static str]);
    let qs: [Q; 5] = [
        ("vocabulary", &["SELECT version FROM vocabulary_version", "SELECT kind FROM active_vocabulary ORDER BY event_id DESC, kind ASC"]),
        ("active_nodes", &["SELECT event_id, node_id, kind, value FROM active_nodes ORDER BY event_id DESC"]),
        ("active_edges", &["SELECT event_id, edge_id, src_node_id, dst_node_id, kind FROM active_edges ORDER BY event_id DESC"]),
        ("active_claims", &["SELECT event_id, claim_id, node_id, holder, kind, expires_at FROM active_claims ORDER BY event_id DESC"]),
        ("last_recorded_at", &["SELECT recorded_at FROM event_clock"]),
    ];
    for (name, sqls) in qs {
        let mut v = Vec::new();
        let mut rows = 0usize;
        let start = Instant::now();
        let mut i = 0;
        while i < 3
            || (v.len() < 100_000 && (start.elapsed() < Duration::from_secs(3) || v.len() < 10))
        {
            let t = Instant::now();
            rows = 0;
            for sql in sqls {
                let mut st = c.prepare_cached(sql).unwrap();
                let n = st.column_count();
                let mut r = st.query([]).unwrap();
                // materialise every column the way a row struct would (owned String / i64 / Option<String>)
                let mut got: Vec<Vec<rusqlite::types::Value>> = Vec::new();
                while let Some(row) = r.next().unwrap() {
                    got.push(
                        (0..n)
                            .map(|j| row.get::<_, rusqlite::types::Value>(j).unwrap())
                            .collect(),
                    );
                }
                rows = got.len();
                std::hint::black_box(&got);
            }
            let d = ns(t);
            if i >= 3 {
                v.push(d);
            }
            i += 1;
        }
        out.lat("read", name, "", &mut v, Some(rows));
    }
}

fn measure_open(cfg: Cfg, dir: &str, stamped: &str, out: &mut Out) {
    let (mut fresh, mut reopen, mut reopen_q) = (vec![], vec![], vec![]);
    let stamp = |c: &Connection| -> (i64, i64) {
        (
            c.query_row("PRAGMA application_id", [], |r| r.get(0))
                .unwrap(),
            c.query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap(),
        )
    };
    let p = format!("{dir}/open.db");
    for i in 0..(if cfg == Cfg::Mem { 2020 } else { 320 }) {
        if cfg != Cfg::Mem {
            rm(&p);
        }
        let t = Instant::now();
        let c = if cfg == Cfg::Mem {
            Connection::open_in_memory().unwrap()
        } else {
            Connection::open(&p).unwrap()
        };
        pragmas(&c, cfg);
        assert_eq!(stamp(&c), (0, 0));
        c.execute_batch("BEGIN IMMEDIATE").unwrap();
        c.execute_batch(schema()).unwrap();
        c.execute_batch("COMMIT").unwrap();
        let d = ns(t);
        if i >= 20 {
            fresh.push(d);
        }
    }
    out.lat(
        "open",
        "open",
        "empty file: full schema script",
        &mut fresh,
        None,
    );
    if cfg == Cfg::Mem {
        return;
    }
    let copy = format!("{dir}/stamped.db");
    rm(&copy);
    std::fs::copy(stamped, &copy).unwrap();
    pragmas(&Connection::open(&copy).unwrap(), cfg); // leave it in WAL mode, closed cleanly
    for i in 0..2100 {
        let t = Instant::now();
        let c = Connection::open(&copy).unwrap();
        pragmas(&c, cfg);
        assert_eq!(stamp(&c), (0x464C5947, 1));
        let d = ns(t);
        let _: i64 = c
            .query_row("SELECT recorded_at FROM event_clock", [], |r| r.get(0))
            .unwrap();
        let d2 = ns(t);
        if i >= 100 {
            reopen.push(d);
            reopen_q.push(d2);
        }
    }
    rm(&copy);
    out.lat(
        "open",
        "open",
        "stamped file: script skipped",
        &mut reopen,
        None,
    );
    out.lat(
        "open",
        "open",
        "stamped file + first query (schema parse)",
        &mut reopen_q,
        None,
    );
}

fn build_history(size: i64) -> (Connection, World) {
    let c = Connection::open_in_memory().unwrap();
    pragmas(&c, Cfg::Mem);
    c.execute_batch("BEGIN IMMEDIATE").unwrap();
    c.execute_batch(schema()).unwrap();
    c.execute_batch("COMMIT").unwrap();
    let mut w = World::new();
    let mut seg = [0u32; 4];
    let mut setup = Vec::new();
    let mut last = 1;
    while last < size {
        let k = w.history_kind();
        let op = w.gen(k, &mut setup);
        setup.push(op);
        for s in setup.drain(..) {
            last = write(&c, w.now, Some(&s), false, &mut seg).unwrap();
        }
    }
    (c, w)
}

// ------------------------------------------------------------------ storage.csv
const STO_HEADER: &str = "run,prior_events,object,type,rows,pages,bytes,payload_bytes,unused_bytes,bytes_per_row,pct_of_file";
/// Bytes per table and index of one history, from the dbstat virtual table (a read: it adds nothing to the
/// schema). The history is as the writes left it, not vacuumed. `TOTAL` is the whole file, free pages included,
/// and its rows are events, so its bytes_per_row is bytes per event.
fn storage_report(c: &Connection, f: &mut std::fs::File, run: u32, size: i64) {
    let one = |sql: &str| -> i64 { c.query_row(sql, [], |r| r.get(0)).unwrap() };
    let file = one("SELECT page_count * page_size FROM pragma_page_count, pragma_page_size");
    let mut line =
        |name: &str, ty: &str, rows: i64, pages: i64, bytes: i64, payload: i64, unused: i64| {
            writeln!(
                f,
                "{run},{size},{name},{ty},{rows},{pages},{bytes},{payload},{unused},{:.1},{:.2}",
                bytes as f64 / rows.max(1) as f64,
                100.0 * bytes as f64 / file as f64
            )
            .unwrap();
        };
    let mut q = c
        .prepare(
            "SELECT d.name, COALESCE(s.type, 'schema'), COALESCE(s.tbl_name, d.name), COUNT(*), SUM(d.pgsize), \
                    SUM(d.payload), SUM(d.unused) \
               FROM dbstat d LEFT JOIN sqlite_schema s ON s.name = d.name \
              GROUP BY d.name ORDER BY SUM(d.pgsize) DESC, d.name",
        )
        .unwrap();
    type Row = (String, String, String, i64, i64, i64, i64);
    let rows: Vec<Row> = q
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let (mut pages, mut payload, mut unused) = (0, 0, 0);
    for (name, ty, table, pg, bytes, pay, un) in &rows {
        let n = one(&format!("SELECT COUNT(*) FROM \"{table}\""));
        line(name, ty, n, *pg, *bytes, *pay, *un);
        pages += pg;
        payload += pay;
        unused += un;
    }
    line(
        "TOTAL",
        "file",
        one("SELECT COUNT(*) FROM events"),
        pages,
        file,
        payload,
        unused,
    );
}

// ------------------------------------------------------------------ environment.csv
fn sh(cmd: &str) -> String {
    std::process::Command::new("sh")
        .args(["-c", cmd])
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .trim()
                .replace('\n', " | ")
        })
        .unwrap_or_default()
}
fn env_row(f: &mut std::fs::File, run: u32, k: &str, v: &str) {
    writeln!(f, "{run},{k},\"{}\"", v.replace('"', "\"\"")).unwrap();
}
fn write_environment(
    f: &mut std::fs::File,
    run: u32,
    schema_path: &str,
    data_dir: &str,
    samples: usize,
    full_budget: f64,
) {
    let c = Connection::open_in_memory().unwrap();
    let one = |q: &str| -> String {
        c.query_row(q, [], |r| r.get::<_, rusqlite::types::Value>(0))
            .map(|v| match v {
                rusqlite::types::Value::Integer(i) => i.to_string(),
                rusqlite::types::Value::Text(s) => s,
                o => format!("{o:?}"),
            })
            .unwrap()
    };
    let opts: Vec<String> = c
        .prepare("PRAGMA compile_options")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    let rows: Vec<(&str, String)> = vec![
        ("date_utc", sh("date -u +%FT%TZ")),
        ("schema_path", schema_path.to_string()),
        ("schema_sha256", sh(&format!("sha256sum '{schema_path}' | cut -d' ' -f1"))),
        ("schema_bytes", schema().len().to_string()),
        ("schema_lines", schema().lines().count().to_string()),
        ("sqlite_version", rusqlite::version().to_string()),
        ("sqlite_source_id", one("SELECT sqlite_source_id()")),
        ("sqlite_compile_options", opts.join(" ")),
        ("page_size", one("PRAGMA page_size")),
        ("cache_size", one("PRAGMA cache_size")),
        ("wal_autocheckpoint", one("PRAGMA wal_autocheckpoint")),
        ("foreign_keys", "ON in every connection".into()),
        ("rustc", sh("rustc -V")),
        ("cargo_profile", if cfg!(debug_assertions) { "debug (NOT a valid baseline)".into() } else { "release".into() }),
        ("kernel", sh("uname -srm")),
        ("cpu_models", sh("lscpu | grep -E 'Model name|^CPU\\(s\\)|max MHz' | sed -E 's/ +/ /g'")),
        ("cpu_affinity", sh("taskset -p $PPID 2>/dev/null | sed 's/.*: //'")),
        ("mem_total", sh("grep MemTotal /proc/meminfo | sed -E 's/ +/ /g'")),
        ("loadavg_at_start", sh("cat /proc/loadavg")),
        ("data_dir", sh(&format!("cd '{data_dir}' && pwd"))),
        ("data_dir_filesystem", sh(&format!("findmnt -n -T '{data_dir}' -o SOURCE,FSTYPE,OPTIONS"))),
        ("data_dir_device", sh(&format!("lsblk -dn -o NAME,MODEL,ROTA,TRAN $(findmnt -n -T '{data_dir}' -o SOURCE | sed -E 's/p?[0-9]+$//') 2>/dev/null | sed -E 's/ +/ /g'"))),
        ("seed", format!("{SEED:#x}")),
        ("samples_per_write_op", format!("{samples} (wal_full: as many as fit in {full_budget}s of measured time per op; see samples column)")),
        ("malloc", "glibc mallopt(M_TRIM_THRESHOLD=1GiB, M_TOP_PAD=64MiB) unless --no-mallopt".into()),
    ];
    for (k, v) in rows {
        env_row(f, run, k, &v);
    }
}

// ------------------------------------------------------------------ summary across runs
fn median(v: &mut Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[v.len() / 2]
}
fn summarize(dir: &str) {
    use std::collections::BTreeMap;
    let read = |name: &str| -> Vec<Vec<String>> {
        std::fs::read_to_string(format!("{dir}/{name}"))
            .unwrap()
            .lines()
            .skip(1)
            .map(|l| l.split(',').map(|s| s.to_string()).collect())
            .collect()
    };
    // latency.csv -> summary.csv (median of the per-run percentiles, with the run-to-run spread of p50)
    let mut order = Vec::new();
    let mut groups: BTreeMap<String, Vec<Vec<String>>> = BTreeMap::new();
    for r in read("latency.csv") {
        let key = r[1..6].join(",");
        if !groups.contains_key(&key) {
            order.push(key.clone());
        }
        groups.entry(key).or_default().push(r);
    }
    let mut f = std::fs::File::create(format!("{dir}/summary.csv")).unwrap();
    writeln!(f, "config,prior_events,section,op,variant,runs,samples_per_run,min_ns,p50_ns,p90_ns,p99_ns,p999_ns,max_ns,mean_ns,ops_per_sec,rows_returned,ns_per_row,p50_lowest_run,p50_highest_run,p50_spread_pct,p99_lowest_run,p99_highest_run,noisy").unwrap();
    for key in &order {
        let rs = &groups[key];
        let col =
            |i: usize| -> Vec<f64> { rs.iter().map(|r| r[i].parse::<f64>().unwrap()).collect() };
        let (p50, p99) = (col(8), col(10));
        let lo = |v: &Vec<f64>| v.iter().cloned().fold(f64::MAX, f64::min);
        let hi = |v: &Vec<f64>| v.iter().cloned().fold(0.0, f64::max);
        let m50 = median(&mut p50.clone());
        let spread = 100.0 * (hi(&p50) - lo(&p50)) / m50;
        writeln!(
            f,
            "{key},{},{},{:.0},{:.0},{:.0},{:.0},{:.0},{:.0},{:.0},{:.0},{},{},{:.0},{:.0},{:.1},{:.0},{:.0},{}",
            rs.len(),
            rs[0][6],
            lo(&col(7)),
            m50,
            median(&mut col(9)),
            median(&mut p99.clone()),
            median(&mut col(11)),
            hi(&col(12)),
            median(&mut col(13)),
            median(&mut col(14)),
            rs[0][15],
            if rs[0][16].is_empty() { String::new() } else { format!("{:.1}", median(&mut col(16))) },
            lo(&p50),
            hi(&p50),
            spread,
            lo(&p99),
            hi(&p99),
            if spread > 5.0 && hi(&p50) - lo(&p50) > 100.0 { "NOISY" } else { "" }
        )
        .unwrap();
    }
    // decomposition.csv -> guard_cost.csv (guarded minus trigger-free, median-of-runs p50 of the whole write)
    let mut tot: BTreeMap<String, BTreeMap<String, Vec<f64>>> = BTreeMap::new();
    let mut order = Vec::new();
    for r in read("decomposition.csv") {
        let key = format!("{},{},{},{},{}", r[1], r[2], r[4], r[5], r[6]);
        if !tot.contains_key(&key) {
            order.push(key.clone());
        }
        tot.entry(key)
            .or_default()
            .entry(r[3].clone())
            .or_default()
            .push(r[9].parse().unwrap());
    }
    let mut f = std::fs::File::create(format!("{dir}/guard_cost.csv")).unwrap();
    writeln!(f, "config,prior_events,op,variant,part,guarded_p50_ns,no_triggers_p50_ns,guard_cost_ns,guard_share_pct").unwrap();
    for key in &order {
        let m = &tot[key];
        if let (Some(g), Some(n)) = (m.get("guarded"), m.get("no-triggers")) {
            let (g, n) = (median(&mut g.clone()), median(&mut n.clone()));
            writeln!(
                f,
                "{key},{g:.0},{n:.0},{:.0},{:.1}",
                g - n,
                100.0 * (g - n) / g
            )
            .unwrap();
        }
    }
    eprintln!("wrote {dir}/summary.csv and {dir}/guard_cost.csv");
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let arg = |k: &str, d: &str| {
        a.iter()
            .position(|x| x == k)
            .map(|i| a[i + 1].clone())
            .unwrap_or(d.to_string())
    };
    let flag = |k: &str| a.iter().any(|x| x == k);
    let out_dir = arg("--out-dir", "../tests/results");
    if flag("--summarize") {
        return summarize(&out_dir);
    }
    let default_schema = std::env::var("FGBENCH_SCHEMA")
        .unwrap_or(concat!(env!("CARGO_MANIFEST_DIR"), "/../src/schema.sql").to_string());
    let schema_path = arg("--schema", &default_schema);
    SCHEMA
        .set(
            std::fs::read_to_string(&schema_path)
                .unwrap_or_else(|e| panic!("cannot read schema {schema_path}: {e}")),
        )
        .unwrap();
    let run: u32 = arg("--run", "1").parse().unwrap();
    let dir = arg("--data-dir", "target/bench-data");
    let samples: usize = arg("--samples", "100000").parse().unwrap();
    let full_budget: f64 = arg("--full-budget-secs", "10").parse().unwrap();
    let sizes: Vec<i64> = arg("--sizes", "1000,100000,1000000")
        .split(',')
        .map(|s| s.parse().unwrap())
        .collect();
    let cfgs: Vec<Cfg> = arg("--configs", "memory,wal_normal,wal_full")
        .split(',')
        .map(|s| match s {
            "memory" => Cfg::Mem,
            "wal_normal" => Cfg::WalNormal,
            "wal_full" => Cfg::WalFull,
            _ => panic!("config?"),
        })
        .collect();
    let sections = arg(
        "--sections",
        "write,notrigger,decomp,reject,read,batch,open,storage",
    );
    let want = |s: &str| sections.split(',').any(|x| x == s);
    if !flag("--no-mallopt") {
        // glibc: stop heap trim/grow ping-pong (brk per transaction), which can double latency in phases.
        unsafe {
            mallopt(-1, 1 << 30); // M_TRIM_THRESHOLD
            mallopt(-2, 64 << 20); // M_TOP_PAD
        }
    }
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(&out_dir).unwrap();
    let mut out = Out {
        lat: open_csv(&format!("{out_dir}/latency.csv"), LAT_HEADER),
        dec: open_csv(&format!("{out_dir}/decomposition.csv"), DEC_HEADER),
        run,
        cfg: "",
        size: 0,
    };
    let mut envf = open_csv(&format!("{out_dir}/environment.csv"), "run,key,value");
    write_environment(&mut envf, run, &schema_path, &dir, samples, full_budget);
    let mut stof = want("storage").then(|| open_csv(&format!("{out_dir}/storage.csv"), STO_HEADER));
    println!("{LAT_HEADER}");
    let on_disk = cfgs.iter().any(|c| *c != Cfg::Mem);

    for &size in &sizes {
        let t = Instant::now();
        let (base, world) = build_history(size);
        let base_file = format!("{dir}/base_{size}.db");
        rm(&base_file);
        if on_disk {
            let mut f = Connection::open(&base_file).unwrap();
            Backup::new(&base, &mut f)
                .unwrap()
                .run_to_completion(1 << 30, Duration::ZERO, None)
                .unwrap();
        }
        let cnt = |t: &str| -> i64 {
            base.query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get(0))
                .unwrap()
        };
        let bytes: i64 = base
            .query_row(
                "SELECT page_count * page_size FROM pragma_page_count, pragma_page_size",
                [],
                |r| r.get(0),
            )
            .unwrap();
        env_row(
            &mut envf,
            run,
            &format!("history_{size}"),
            &format!(
                "events={} kinds={} kind_retirements={} node_rows={} edge_rows={} claim_rows={} active_nodes={} active_edges={} active_claims={} db_bytes={} build_secs={:.1}",
                cnt("events"), cnt("vocabulary"), cnt("vocabulary_retirements"), cnt("nodes"), cnt("edges"), cnt("claims"),
                cnt("active_nodes"), cnt("active_edges"), cnt("active_claims"), bytes, t.elapsed().as_secs_f64()
            ),
        );
        if let Some(f) = stof.as_mut() {
            storage_report(&base, f, run, size);
        }
        for &cfg in &cfgs {
            out.cfg = cfg.name();
            out.size = size;
            let env = Env {
                cfg,
                base: &base,
                base_file: base_file.clone(),
                work: format!("{dir}/work.db"),
            };
            let full = cfg == Cfg::WalFull;
            let plan = Plan {
                samples,
                budget: if full {
                    Duration::from_secs_f64(full_budget)
                } else {
                    Duration::from_secs(3600)
                },
            };
            let parts = ["begin", "event", "payload", "commit"];

            // 1. the seven writes on the real schema, with per-statement parts
            for (i, (k, op, var)) in ALL.iter().enumerate() {
                if !want("write") {
                    break;
                }
                let mut r = measure_write(&env, &world, *k, i as u64, &plan, false, size);
                out.dec("guarded", op, var, "total", &mut r[0].clone());
                out.lat("write", op, var, &mut r[0], None);
                for (j, p) in parts.iter().enumerate() {
                    out.dec("guarded", op, var, p, &mut r[j + 1]);
                }
            }
            // 2. the same statements with every trigger dropped (same tables, indexes, FKs): the price of the guards
            if !full && want("notrigger") {
                for (i, (k, op, var)) in ALL.iter().enumerate() {
                    let mut r = measure_write(&env, &world, *k, i as u64, &plan, true, size);
                    out.dec("no-triggers", op, var, "total", &mut r[0]);
                    for (j, p) in parts.iter().enumerate() {
                        out.dec("no-triggers", op, var, p, &mut r[j + 1]);
                    }
                }
            }
            // 3. empty transaction, and the event row alone (both ways of taking last + 1)
            for no_trig in [false, true] {
                if (full && no_trig) || !want("decomp") {
                    continue;
                }
                let sch = if no_trig { "no-triggers" } else { "guarded" };
                let c = env.fresh(no_trig);
                let n = if full { 2000 } else { samples };
                let mut v = Vec::with_capacity(n);
                for i in 0..n + 200 {
                    let t = Instant::now();
                    c.prepare_cached(Q_BEGIN).unwrap().execute([]).unwrap();
                    c.prepare_cached(Q_COMMIT).unwrap().execute([]).unwrap();
                    if i >= 200 {
                        v.push(ns(t));
                    }
                }
                out.dec(sch, "empty_txn", "BEGIN IMMEDIATE; COMMIT", "total", &mut v);
                for (one, name) in [
                    (false, "SELECT last; INSERT VALUES"),
                    (true, "INSERT..SELECT RETURNING"),
                ] {
                    let c = env.fresh(no_trig);
                    let mut tot = Vec::with_capacity(n);
                    let mut segs: [Vec<u32>; 4] = Default::default();
                    let mut seg = [0u32; 4];
                    for i in 0..n + 200 {
                        let t = Instant::now();
                        write(&c, world.now, None, one, &mut seg).unwrap();
                        if i >= 200 {
                            tot.push(ns(t));
                            for j in 0..4 {
                                segs[j].push(seg[j]);
                            }
                        }
                    }
                    out.dec(sch, "event_only", name, "total", &mut tot);
                    for j in [0, 1, 3] {
                        out.dec(sch, "event_only", name, parts[j], &mut segs[j]);
                    }
                }
            }
            // 4. rejected writes (guard fires, ROLLBACK)
            if want("reject") {
                measure_rejects(&env, &world, if full { 20_000 } else { samples }, &mut out);
            }
            // 5. reads
            if want("read") {
                measure_reads(&env, &mut out);
            }
            // 6. batched ceiling: 100 ops per transaction. NOT what the API contract allows; informational only.
            for (i, (k, op, var)) in ALL.iter().enumerate() {
                if !want("batch") {
                    break;
                }
                let budget = Duration::from_secs_f64(if full { full_budget } else { 3600.0 });
                let mut v = measure_batch(
                    &env,
                    &world,
                    *k,
                    i as u64,
                    (samples / 100).min(300),
                    100,
                    budget,
                );
                out.lat("batch100-informational", op, var, &mut v, None);
            }
            // 7. open
            if want("open") && (size == sizes[0] || cfg != Cfg::Mem) {
                measure_open(cfg, &dir, &base_file, &mut out);
            }
        }
        rm(&base_file);
        rm(&format!("{dir}/work.db"));
        rm(&format!("{dir}/open.db"));
    }
}
