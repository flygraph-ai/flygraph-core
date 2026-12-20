use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};

use flygraph_core::{EventId, GraphStore, StoreError, Uuid};
use rusqlite::Connection;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir =
            env::temp_dir().join(format!("flygraph-open-existing-{}-{n}", std::process::id()));
        fs::create_dir_all(&dir).expect("temp dir");
        TempDir(dir)
    }

    fn db(&self) -> PathBuf {
        self.0.join("graph.db")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = restore_tree(&self.0);
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn restore_tree(path: &Path) -> std::io::Result<()> {
    if !path.exists() {
        return Ok(());
    }
    let mut perm = fs::metadata(path)?.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        perm.set_mode(0o755);
    }
    fs::set_permissions(path, perm)?;
    if path.is_dir() {
        for entry in fs::read_dir(path)? {
            restore_tree(&entry?.path())?;
        }
    }
    Ok(())
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    PathBuf::from(format!("{}{suffix}", path.display()))
}

fn listing(dir: &Path) -> BTreeSet<String> {
    fs::read_dir(dir)
        .expect("read dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect()
}

fn seed(path: &Path) -> GraphStore {
    let mut store = GraphStore::open(path).expect("open");
    store.add_kind(1, "node").expect("kind");
    store
        .record_node(1, "a", "node", Some("alpha"))
        .expect("node");
    store
}

fn reads(store: &GraphStore) -> (i64, Vec<String>, usize, usize, Vec<u8>) {
    let events = store.events_after(EventId(0), u32::MAX).expect("events");
    (
        store.last_recorded_at().expect("clock"),
        store.vocabulary().expect("vocabulary").kinds,
        store.active_nodes().expect("nodes").len(),
        events.len(),
        format!("{events:?}").into_bytes(),
    )
}

fn assert_untouched(path: &Path, before: Option<&[u8]>, names: &BTreeSet<String>, dir: &Path) {
    match before {
        Some(bytes) => assert_eq!(fs::read(path).expect("bytes"), bytes),
        None => assert!(!path.exists()),
    }
    assert!(!sidecar(path, "-wal").exists());
    assert!(!sidecar(path, "-shm").exists());
    assert_eq!(listing(dir), *names);
}

fn refuse(path: &Path, dir: &Path) -> StoreError {
    let before = fs::read(path).ok();
    let names = listing(dir);
    let error = GraphStore::open_existing(path).expect_err("must refuse");
    assert_untouched(path, before.as_deref(), &names, dir);
    error
}

#[test]
fn missing_file_and_missing_parent_are_not_found_and_create_nothing() {
    let dir = TempDir::new();
    let missing = dir.db();
    let names = listing(&dir.0);
    let error = GraphStore::open_existing(&missing).expect_err("missing");
    assert_eq!(
        error,
        StoreError::NotFound("NOT_FOUND: database file does not exist".into())
    );
    assert_untouched(&missing, None, &names, &dir.0);

    let nested = dir.0.join("no-such-dir").join("graph.db");
    let error = GraphStore::open_existing(&nested).expect_err("missing parent");
    assert_eq!(
        error,
        StoreError::NotFound("NOT_FOUND: database file does not exist".into())
    );
    assert!(!dir.0.join("no-such-dir").exists());
    assert_eq!(listing(&dir.0), names);
}

#[test]
fn directory_path_is_storage_and_creates_nothing() {
    let dir = TempDir::new();
    let names = listing(&dir.0);
    let error = GraphStore::open_existing(&dir.0).expect_err("directory");
    assert!(matches!(error, StoreError::Storage(_)), "{error:?}");
    assert_eq!(listing(&dir.0), names);
    assert!(!sidecar(&dir.0, "-wal").exists());
    assert!(!sidecar(&dir.0, "-shm").exists());
}

#[test]
fn empty_file_is_storage_before_sqlite_and_creates_no_sidecars() {
    let dir = TempDir::new();
    let path = dir.db();
    fs::write(&path, []).expect("empty");
    let error = refuse(&path, &dir.0);
    assert_eq!(
        error,
        StoreError::Storage("STORAGE: database file is empty".into())
    );
}

#[test]
fn truncated_header_bytes_are_refused_without_mutation() {
    let dir = TempDir::new();
    for len in [1usize, 2, 16, 50, 99] {
        let path = dir.0.join(format!("short-{len}.db"));
        fs::write(&path, vec![0x5A_u8; len]).expect("truncated");
        let error = refuse(&path, &dir.0);
        assert!(matches!(error, StoreError::Storage(_)), "{error:?}");
        assert!(error.to_string().contains("truncated"), "{error}");
    }
}

#[test]
fn blank_sqlite_file_waits_then_fails_without_init() {
    let dir = TempDir::new();
    let path = dir.db();
    let conn = Connection::open(&path).expect("blank sqlite");
    conn.execute_batch("VACUUM").expect("materialize");
    drop(conn);
    let before = fs::read(&path).expect("bytes");
    assert!(before.len() >= 100);
    let start = Instant::now();
    let error = refuse(&path, &dir.0);
    assert!(matches!(error, StoreError::Storage(_)), "{error:?}");
    assert!(start.elapsed() >= Duration::from_secs(4), "too fast");
    assert_eq!(fs::read(&path).expect("bytes"), before);
}

#[test]
fn foreign_corrupt_and_other_format_files_fail_immediately() {
    let dir = TempDir::new();
    let foreign = dir.0.join("foreign.db");
    Connection::open(&foreign)
        .expect("foreign")
        .execute_batch("CREATE TABLE t (x)")
        .expect("schema");
    let error = refuse(&foreign, &dir.0);
    assert!(matches!(error, StoreError::Storage(_)), "{error:?}");

    let junk = dir.0.join("junk.db");
    fs::write(&junk, [0x5A_u8; 4096]).expect("junk");
    let error = refuse(&junk, &dir.0);
    assert!(matches!(error, StoreError::Storage(_)), "{error:?}");

    let stamped = dir.db();
    let store = seed(&stamped);
    drop(store);
    let conn = Connection::open(&stamped).expect("raw");
    conn.pragma_update(None, "user_version", 6)
        .expect("restamp");
    let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
    drop(conn);
    let _ = fs::remove_file(sidecar(&stamped, "-wal"));
    let _ = fs::remove_file(sidecar(&stamped, "-shm"));
    let error = refuse(&stamped, &dir.0);
    assert!(matches!(error, StoreError::Storage(_)), "{error:?}");
}

#[test]
fn valid_format_seven_matches_open() {
    let dir = TempDir::new();
    let path = dir.db();
    let written = {
        let store = seed(&path);
        reads(&store)
    };
    let opened = GraphStore::open(&path).expect("open");
    let existing = GraphStore::open_existing(&path).expect("open_existing");
    assert_eq!(reads(&opened), written);
    assert_eq!(reads(&existing), written);
    assert_eq!(reads(&opened), reads(&existing));
}

#[test]
fn concurrent_open_and_open_existing_share_one_store() {
    let dir = TempDir::new();
    let path = dir.db();
    drop(seed(&path));
    let start = Arc::new(Barrier::new(4));
    thread::scope(|scope| {
        for use_existing in [false, true, false, true] {
            let start = Arc::clone(&start);
            let path = path.clone();
            scope.spawn(move || {
                start.wait();
                let store = if use_existing {
                    GraphStore::open_existing(&path).expect("open_existing")
                } else {
                    GraphStore::open(&path).expect("open")
                };
                assert_eq!(store.active_nodes().expect("nodes").len(), 1);
                assert_eq!(store.last_recorded_at().expect("clock"), 1);
            });
        }
    });
}

#[test]
fn open_existing_retries_until_a_concurrent_open_finishes() {
    let dir = TempDir::new();
    let path = dir.db();
    let start = Arc::new(Barrier::new(2));
    thread::scope(|scope| {
        let writer_start = Arc::clone(&start);
        let writer_path = path.clone();
        scope.spawn(move || {
            writer_start.wait();
            let mut store = GraphStore::open(&writer_path).expect("open");
            store.add_kind(1, "node").expect("kind");
        });
        let reader_start = Arc::clone(&start);
        let reader_path = path.clone();
        scope.spawn(move || {
            reader_start.wait();
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                match GraphStore::open_existing(&reader_path) {
                    Ok(store) => {
                        let _ = store.vocabulary().expect("vocabulary");
                        return;
                    }
                    Err(StoreError::NotFound(_)) | Err(StoreError::Storage(_))
                        if Instant::now() < deadline =>
                    {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("open_existing: {error:?}"),
                }
            }
        });
    });
    let store = GraphStore::open_existing(&path).expect("ready");
    assert_eq!(store.vocabulary().expect("vocabulary").version, 2);
}

#[cfg(unix)]
fn euid() -> u32 {
    let text = fs::read_to_string("/proc/self/status").unwrap_or_default();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Uid:")
            && let Some(value) = rest.split_whitespace().nth(1)
        {
            return value.parse().unwrap_or(1);
        }
    }
    1
}

#[cfg(unix)]
fn chmod(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let mut perm = fs::metadata(path).expect("meta").permissions();
    perm.set_mode(mode);
    fs::set_permissions(path, perm).expect("chmod");
}

#[cfg(unix)]
fn checkpoint_store(path: &Path) {
    let conn = Connection::open(path).expect("checkpoint");
    let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
    drop(conn);
    let _ = fs::remove_file(sidecar(path, "-wal"));
    let _ = fs::remove_file(sidecar(path, "-shm"));
}

#[cfg(unix)]
fn assert_readonly_storage(path: &Path) {
    let error = GraphStore::open_existing(path).expect_err("read-only");
    assert!(matches!(error, StoreError::Storage(_)), "{error:?}");
    assert!(!matches!(error, StoreError::NotFound(_)));
}

#[cfg(unix)]
#[test]
fn read_only_file_and_directory_are_storage() {
    if euid() == 0 {
        return;
    }
    let dir = TempDir::new();
    let path = dir.db();
    drop(seed(&path));
    checkpoint_store(&path);
    let before = fs::read(&path).expect("bytes");
    chmod(&path, 0o444);
    assert_readonly_storage(&path);
    assert_eq!(fs::read(&path).expect("bytes"), before);
    assert!(!sidecar(&path, "-wal").exists());
    assert!(!sidecar(&path, "-shm").exists());
    chmod(&path, 0o644);

    let nested = dir.0.join("locked");
    fs::create_dir_all(&nested).expect("nested");
    let nested_db = nested.join("graph.db");
    fs::copy(&path, &nested_db).expect("copy");
    chmod(&nested, 0o555);
    assert_readonly_storage(&nested_db);
    chmod(&nested, 0o755);
}

#[test]
fn open_still_creates_a_missing_file() {
    let dir = TempDir::new();
    let path = dir.0.join(format!("{}.db", Uuid::new_v4()));
    let store = GraphStore::open(&path).expect("open creates");
    assert!(path.exists());
    drop(store);
    let existing = GraphStore::open_existing(&path).expect("open_existing");
    assert_eq!(existing.last_recorded_at().expect("clock"), 0);
}
