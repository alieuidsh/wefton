//! The meaning model on a slow or small machine: the short timed
//! trial, the words-only search that never waits, and the index that
//! pauses when memory is short.
use rusqlite::{Connection, params};
use std::sync::Arc;
use std::time::Duration;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_library::embed::{
    EmbedKind, Embedder, MEANING_TRIAL_BUDGET_SECS, MeaningTrial, PAUSE_BELOW_AVAILABLE_MB,
    apply_slow_trial, available_memory_mb, cached_default_ort_present, embed_missing_pausable,
    memory_pause, run_meaning_trial,
};
use wefton_library::parts;

fn err(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: message.to_string(),
        details: Default::default(),
    }
}

struct FastEmbedder;

impl Embedder for FastEmbedder {
    fn embed(&self, texts: &[&str], _kind: EmbedKind) -> Result<Vec<Vec<f32>>, WeftonError> {
        Ok(texts.iter().map(|_| vec![0.1f32; 4]).collect())
    }
}

struct SlowEmbedder {
    delay: Duration,
}

impl Embedder for SlowEmbedder {
    fn embed(&self, texts: &[&str], _kind: EmbedKind) -> Result<Vec<Vec<f32>>, WeftonError> {
        std::thread::sleep(self.delay);
        Ok(texts.iter().map(|_| vec![0.1f32; 4]).collect())
    }
}

struct BrokenEmbedder;

impl Embedder for BrokenEmbedder {
    fn embed(&self, _texts: &[&str], _kind: EmbedKind) -> Result<Vec<Vec<f32>>, WeftonError> {
        Err(err("session gone"))
    }
}

#[test]
fn trial_verdicts_fast_slow_and_broken() {
    assert_eq!(
        run_meaning_trial(
            Arc::new(FastEmbedder),
            Duration::from_secs(MEANING_TRIAL_BUDGET_SECS)
        ),
        MeaningTrial::Fast
    );
    assert_eq!(
        run_meaning_trial(
            Arc::new(SlowEmbedder {
                delay: Duration::from_millis(50)
            }),
            Duration::ZERO
        ),
        MeaningTrial::Slow { secs: 0 }
    );
    assert_eq!(
        run_meaning_trial(
            Arc::new(BrokenEmbedder),
            Duration::from_secs(MEANING_TRIAL_BUDGET_SECS)
        ),
        MeaningTrial::Broken
    );
}

#[test]
fn slow_trial_switches_meaning_off_with_the_retry_command() {
    let tmp = tempfile::tempdir().unwrap();
    parts::set_meaning(tmp.path(), true).unwrap();
    let line = apply_slow_trial(tmp.path(), MeaningTrial::Slow { secs: 61 }).unwrap();
    assert_eq!(parts::meaning(tmp.path()), Some(false));
    assert!(line.contains("too slow"), "{line}");
    assert!(
        line.contains("wefton settings set search.meaning on"),
        "{line}"
    );
    assert!(!line.contains('\n'), "{line}");
}

#[test]
fn fast_or_broken_trial_switches_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    parts::set_meaning(tmp.path(), true).unwrap();
    assert_eq!(apply_slow_trial(tmp.path(), MeaningTrial::Fast), None);
    assert_eq!(apply_slow_trial(tmp.path(), MeaningTrial::Broken), None);
    assert_eq!(parts::meaning(tmp.path()), Some(true));
}

#[test]
fn memory_pause_marks_short_memory_only() {
    assert!(memory_pause(Some(PAUSE_BELOW_AVAILABLE_MB - 1)));
    assert!(!memory_pause(Some(PAUSE_BELOW_AVAILABLE_MB)));
    assert!(!memory_pause(Some(u64::MAX)));
    assert!(!memory_pause(None));
    // The real reader runs; on machines with memory it says so.
    let _ = available_memory_mb();
}

const DDL: &str = "
PRAGMA foreign_keys=ON;
CREATE TABLE schema_parts(part TEXT PRIMARY KEY);
CREATE TABLE files(path TEXT PRIMARY KEY, content_hash TEXT NOT NULL, size INTEGER NOT NULL, mtime_ns INTEGER NOT NULL);
CREATE TABLE chunks(
    id INTEGER PRIMARY KEY,
    path TEXT NOT NULL REFERENCES files(path) ON DELETE CASCADE,
    ord INTEGER NOT NULL,
    heading_path TEXT NOT NULL,
    line_start INTEGER NOT NULL,
    line_end INTEGER NOT NULL,
    content_hash TEXT NOT NULL,
    text TEXT NOT NULL,
    meta TEXT NOT NULL DEFAULT '{}',
    UNIQUE(path, ord)
);
";

fn open_db(path: &std::path::Path) -> Connection {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(DDL).unwrap();
    conn
}

fn insert_chunk(conn: &Connection, id: i64, path: &str, ord: i64, text: &str) {
    conn.execute(
        "INSERT OR IGNORE INTO files(path, content_hash, size, mtime_ns) VALUES (?1, 'h', 1, 0)",
        params![path],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO chunks(id, path, ord, heading_path, line_start, line_end, content_hash, text) \
         VALUES (?1, ?2, ?3, 'H', 1, 2, 'h', ?4)",
        params![id, path, ord, text],
    )
    .unwrap();
}

fn writer(conn: &Connection) -> wefton_storage::st_store::LibraryDb {
    let path = std::path::Path::new(conn.path().unwrap());
    wefton_storage::st_store::open_library_db_write(
        path.parent().unwrap(),
        Duration::from_secs(2),
        false,
    )
    .unwrap()
    .unwrap()
}

#[test]
fn index_pauses_when_memory_is_short_and_the_next_run_finishes_it() {
    let tmp = tempfile::tempdir().unwrap();
    let conn = open_db(&tmp.path().join("library.db"));
    for i in 1..=20 {
        insert_chunk(&conn, i, "doc.md", i, &format!("chunk text number {i}"));
    }
    let emb = FastEmbedder;
    // Memory short: nothing embedded, everything remaining, paused.
    let paused = embed_missing_pausable(&writer(&conn), &emb, usize::MAX, &|| Some(100)).unwrap();
    assert!(paused.paused);
    assert_eq!(paused.embedded, 0);
    assert_eq!(paused.remaining, 20);
    // Memory back: the next run finishes it, every batch committed.
    let done =
        embed_missing_pausable(&writer(&conn), &emb, usize::MAX, &|| Some(u64::MAX)).unwrap();
    assert!(!done.paused);
    assert_eq!(done.embedded, 20);
    assert_eq!(done.remaining, 0);
    // Nothing to do: no pause, no work.
    let idle = embed_missing_pausable(&writer(&conn), &emb, usize::MAX, &|| Some(100)).unwrap();
    assert!(!idle.paused);
    assert_eq!(idle.embedded, 0);
    assert_eq!(idle.remaining, 0);
}

#[test]
fn search_with_missing_parts_answers_without_the_model() {
    // Switched on but nothing downloaded: the search path loads
    // nothing and downloads nothing, so the caller answers by words.
    let tmp = tempfile::tempdir().unwrap();
    parts::set_meaning(tmp.path(), true).unwrap();
    assert!(!parts::text_bundle_present(tmp.path()));
    assert!(cached_default_ort_present(tmp.path()).is_none());
}

#[test]
fn break_trial_does_not_wait_past_budget() {
    // The trial is "one short timed trial" with a 60 s
    // budget. run_meaning_trial() blocks for the whole embed and only then
    // compares elapsed > budget, so a hanging model hangs `library index`
    // without bound instead of tripping the budget.
    let slow = SlowEmbedder {
        delay: Duration::from_secs(2),
    };
    let start = std::time::Instant::now();
    let verdict = run_meaning_trial(Arc::new(slow), Duration::from_millis(100));
    let elapsed = start.elapsed();
    assert!(
        matches!(verdict, MeaningTrial::Slow { .. }),
        "2 s embed over 100 ms budget must be Slow, got {verdict:?}"
    );
    assert!(
        elapsed < Duration::from_secs(1),
        "trial with 100 ms budget waited {elapsed:?} for a 2 s embed"
    );
}

#[test]
fn deadline_stops_the_running_trial() {
    use std::sync::{Mutex, mpsc};
    struct Cancellable {
        stop: mpsc::Sender<()>,
        recv: Mutex<mpsc::Receiver<()>>,
        stopped: mpsc::Sender<()>,
    }
    impl Embedder for Cancellable {
        fn cancel_trial(&self) {
            let _ = self.stop.send(());
        }
        fn embed(&self, _: &[&str], _: EmbedKind) -> Result<Vec<Vec<f32>>, WeftonError> {
            if self
                .recv
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(3))
                .is_ok()
            {
                let _ = self.stopped.send(());
            }
            Err(err("cancelled"))
        }
    }
    let (stop, recv) = mpsc::channel();
    let (stopped, done) = mpsc::channel();
    let model = Arc::new(Cancellable {
        stop,
        recv: Mutex::new(recv),
        stopped,
    });
    assert!(matches!(
        run_meaning_trial(model, Duration::from_millis(100)),
        MeaningTrial::Slow { .. }
    ));
    done.recv_timeout(Duration::from_secs(1))
        .expect("the model received cancellation");
}

#[test]
fn break_slow_trial_reason_survives_a_kill_before_print() {
    // Apply_slow_trial() flips meaning off and
    // returns the slow line for the caller to print. A kill between the
    // write and the print leaves meaning off with no reason: the next run
    // says plain "off" and the retry command is lost. The reason must be
    // persisted with the flip, not only printed.
    let tmp = tempfile::tempdir().unwrap();
    parts::set_meaning(tmp.path(), true).unwrap();
    let line = apply_slow_trial(tmp.path(), MeaningTrial::Slow { secs: 61 }).unwrap();
    assert!(line.contains("too slow"), "{line}");
    drop(line); // the kill: the printed line never reaches the person
    let (_, choice) = wefton_library::embed::production_embedder(tmp.path());
    assert!(
        choice
            .notice
            .unwrap()
            .contains("wefton settings set search.meaning on")
    );
    assert_eq!(parts::meaning(tmp.path()), Some(false));
    let raw = std::fs::read_to_string(tmp.path().join("config").join("embed.json")).unwrap();
    assert!(
        raw.contains("too slow") && raw.contains("wefton settings set search.meaning on"),
        "slow reason must persist beside the off flip, got: {raw}"
    );
    parts::set_meaning(tmp.path(), true).unwrap();
    let raw = std::fs::read_to_string(tmp.path().join("config/embed.json")).unwrap();
    assert!(!raw.contains("slowTrial"));
}

#[test]
fn break_wiki_config_read_is_bounded_and_rejects_links() {
    // WikiConfig::load reads wiki.json
    // with unbounded read_to_string through is_file (follows links), while
    // every sibling read (embed.json 1 MiB, context.json 64 KiB, receipts)
    // is bounded and link-safe. A huge file OOMs; a link reads outside.
    use wefton_library::wiki::WikiConfig;
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    std::fs::create_dir_all(data.join("config")).unwrap();
    // A link must not be followed.
    let outside = tmp.path().join("outside.json");
    std::fs::write(&outside, r#"{"enabled":true}"#).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, data.join("config").join("wiki.json")).unwrap();
    #[cfg(unix)]
    {
        let loaded = WikiConfig::load(&data);
        assert!(
            loaded.is_err(),
            "linked wiki.json must be refused, got {loaded:?}"
        );
    }
    // A huge file must be refused by size, not read whole.
    let big = tmp.path().join("bigdata");
    std::fs::create_dir_all(big.join("config")).unwrap();
    let mut huge = String::from(r#"{"enabled":true,"pad":""#);
    huge.push_str(&"x".repeat(3 * 1024 * 1024));
    huge.push_str(r#""}"#);
    std::fs::write(big.join("config").join("wiki.json"), huge).unwrap();
    let loaded = WikiConfig::load(&big);
    assert!(
        loaded.is_err(),
        "3 MiB wiki.json must be refused by size, got {loaded:?}"
    );
    if let Err(e) = loaded {
        assert!(
            e.message.contains("exceed")
                || e.message.contains("too large")
                || e.message.contains("1 MiB"),
            "size refusal must say size, got: {}",
            e.message
        );
    }
}

#[test]
fn meaning_off_releases_only_its_own_warm_model() {
    use wefton_library::embed::{clear_default_embedder_for_test, set_default_embedder_for_test};
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let model = Arc::new(FastEmbedder);
    let weak = Arc::downgrade(&model);
    set_default_embedder_for_test(first.path(), model);
    set_default_embedder_for_test(second.path(), Arc::new(FastEmbedder));
    assert!(cached_default_ort_present(first.path()).is_some());
    parts::set_meaning(first.path(), false).unwrap();
    assert!(weak.upgrade().is_none());
    assert!(cached_default_ort_present(second.path()).is_some());
    // Another process can also have switched this directory off.
    let model = Arc::new(FastEmbedder);
    let weak = Arc::downgrade(&model);
    set_default_embedder_for_test(first.path(), model);
    assert!(cached_default_ort_present(first.path()).is_none());
    assert!(weak.upgrade().is_none());
    clear_default_embedder_for_test(Some(second.path()));
}

#[test]
fn slow_trial_releases_the_warm_model() {
    let tmp = tempfile::tempdir().unwrap();
    let model = Arc::new(FastEmbedder);
    let weak = Arc::downgrade(&model);
    wefton_library::embed::set_default_embedder_for_test(tmp.path(), model);
    apply_slow_trial(tmp.path(), MeaningTrial::Slow { secs: 61 }).unwrap();
    assert!(weak.upgrade().is_none());
}

#[cfg(windows)]
#[test]
fn windows_indexing_reads_available_physical_memory() {
    assert!(available_memory_mb().is_some());
}
