use super::*;
use rusqlite::Connection;
#[test]
fn indexed_user_text_is_scrubbed() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    fs::create_dir(&root).unwrap();
    let key = "sk-ant-api03-123456789012345678901234567890";
    fs::write(root.join("note.txt"), key).unwrap();
    let registry = Registry::new(data.clone());
    registry
        .add(crate::AddRequest {
            root,
            scope: "global".into(),
            id: Some("test".into()),
            include: vec![],
            exclude: vec![],
        })
        .unwrap();
    registry.index("test").unwrap();
    let db = Connection::open(data.join("libraries/test/library.db")).unwrap();
    let text: String = db
        .query_row("SELECT text FROM chunks", [], |row| row.get(0))
        .unwrap();
    assert!(!text.contains(key));
    db.execute("UPDATE chunks SET text=?1", [key]).unwrap();
    db.execute("UPDATE files SET mtime_ns=0", []).unwrap();
    registry.index("test").unwrap();
    let text: String = db
        .query_row("SELECT text FROM chunks", [], |row| row.get(0))
        .unwrap();
    assert!(!text.contains(key), "reindex must clean retained chunks");
}
#[cfg(unix)]
#[test]
fn unreadable_entries_are_skipped_not_fatal() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("good.txt"), "findable text\n").unwrap();
    let locked = root.join("locked");
    fs::create_dir(&locked).unwrap();
    fs::write(locked.join("secret.txt"), "unreadable text\n").unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let registry = Registry::new(data.clone());
    registry
        .add(crate::AddRequest {
            root: root.clone(),
            scope: "global".into(),
            id: Some("test".into()),
            include: vec![],
            exclude: vec![],
        })
        .unwrap();
    let result = registry.index("test").unwrap();
    fs::write(data.join("red-list.txt"), "locked\n").unwrap();
    let protected = registry.index("test").unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(result.files_changed, 1);
    assert!(
        result
            .skipped
            .iter()
            .any(|skip| skip.to_string().contains("locked")),
        "skipped"
    );
    assert!(protected.skipped.contains(&json!({
        "path": "locked", "reason": crate::skips::RED_LISTED
    })));
    let db = Connection::open(data.join("libraries/test/library.db")).unwrap();
    let text: String = db
        .query_row("SELECT text FROM chunks", [], |row| row.get(0))
        .unwrap();
    assert!(text.contains("findable text"), "{text}");
}

#[test]
fn lost_folder_names_its_path() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("note.txt"), "gone soon\n").unwrap();
    let registry = Registry::new(data.clone());
    registry
        .add(crate::AddRequest {
            root: root.clone(),
            scope: "global".into(),
            id: Some("test".into()),
            include: vec![],
            exclude: vec![],
        })
        .unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    let result = registry.index("test").unwrap();
    // The lost folder is named, not an empty path.
    assert!(
        result.skipped.iter().any(|skip| {
            skip.get("path").and_then(|path| path.as_str()) == Some(root.to_str().unwrap())
        }),
        "the lost folder is named: {:?}",
        result.skipped
    );
}

#[cfg(target_os = "linux")]
#[test]
fn safelib_document_reader_refuses_private_bytes_without_the_walker() {
    use std::io::Write as _;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&data).unwrap();
    fs::write(data.join("red-list.txt"), "hidden.pdf\nhidden.txt\n").unwrap();
    let protection = ExclusionEngine::compile(&ExclusionConfig {
        data_dir: Some(data),
        ..Default::default()
    })
    .unwrap();
    // Bypass the walker's name filter so the open-handle check must refuse
    // the read even when the worker was handed a private path.
    for path in ["hidden.pdf", "hidden.txt"] {
        let mut file = fs::File::create(root.join(path)).unwrap();
        file.write_all(b"private document").unwrap();
        file.set_times(fs::FileTimes::new().set_accessed(UNIX_EPOCH))
            .unwrap();
        assert_eq!(
            read_document(&protection, &root, path).unwrap_err(),
            crate::skips::RED_LISTED
        );
        assert_eq!(file.metadata().unwrap().accessed().unwrap(), UNIX_EPOCH);
    }
}

#[test]
fn concurrent_index_does_not_interrupt_writer() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    fs::create_dir(&root).unwrap();
    for n in 0..3 {
        fs::write(root.join(format!("{n}.md")), format!("# title {n}\ntext\n")).unwrap();
    }
    let writer = Registry::new(data.clone());
    let contender = Registry::new(data.clone());
    writer
        .add(crate::AddRequest {
            root,
            scope: "global".into(),
            id: Some("test".into()),
            include: Vec::new(),
            exclude: Vec::new(),
        })
        .unwrap();
    let result = writer
        .index_with_before_commit("test", || {
            assert_eq!(
                std::thread::spawn(move || contender.index("test").err().unwrap().code)
                    .join()
                    .unwrap(),
                ErrorCode::Conflict
            );
        })
        .unwrap();
    assert_eq!(result.files_changed, 3);
    assert_eq!(result.chunks_added, 3);
    let db = Connection::open(data.join("libraries/test/library.db")).unwrap();
    let chunks: i64 = db
        .query_row("SELECT count(*) FROM chunks", [], |row| row.get(0))
        .unwrap();
    assert_eq!(chunks, 3);
}

fn simple_tokenize(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase())
        .collect()
}

#[test]
fn fts5_only_reindex_drops_tantivy_completeness_marker() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    fs::create_dir(&root).unwrap();
    fs::create_dir_all(data.join("config")).unwrap();
    fs::write(root.join("a.md"), "alphatoken").unwrap();
    let registry = Registry::new(data.clone());
    registry
        .add(crate::AddRequest {
            root: root.clone(),
            scope: "global".into(),
            id: Some("test".into()),
            include: Vec::new(),
            exclude: Vec::new(),
        })
        .unwrap();
    let fts = crate::keyword::Fts5Backend::new(simple_tokenize);
    fs::write(
        data.join("config/find.json"),
        r#"{"keyword_backend":"tantivy"}"#,
    )
    .unwrap();
    registry
        .index_with_backends("test", Some(&fts), None, true)
        .unwrap();
    let db_path = data.join("libraries/test/library.db");
    let count_tantivy_part = |db: &Connection| -> i64 {
        db.query_row(
            "SELECT count(*) FROM schema_parts WHERE part='keyword-tantivy:1'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(count_tantivy_part(&Connection::open(&db_path).unwrap()), 1);
    // Edit in place, then re-index with FTS5 only: the marker must go so
    // find cannot trust the stale Tantivy index.
    fs::write(root.join("a.md"), "gammatoken").unwrap();
    fs::write(
        data.join("config/find.json"),
        r#"{"keyword_backend":"fts5"}"#,
    )
    .unwrap();
    registry
        .index_with_backends("test", Some(&fts), None, true)
        .unwrap();
    assert_eq!(count_tantivy_part(&Connection::open(&db_path).unwrap()), 0);
}

#[test]
fn media_files_are_stream_hashed_and_indexed_by_stem() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("clip.png"), vec![0u8; 2_000_000]).unwrap();
    fs::write(root.join("note.md"), "hello").unwrap();
    let registry = Registry::new(data.clone());
    registry
        .add(crate::AddRequest {
            root,
            scope: "global".into(),
            id: Some("test".into()),
            include: Vec::new(),
            exclude: Vec::new(),
        })
        .unwrap();
    let result = registry.index("test").unwrap();
    assert_eq!(result.files_scanned, 2);
    let db = Connection::open(data.join("libraries/test/library.db")).unwrap();
    let stem: String = db
        .query_row("SELECT text FROM chunks WHERE path='clip.png'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(stem, "clip");
}

#[test]
fn crlf_front_matter_keeps_source_position() {
    let (body, first, front) = front_matter("---\r\ntitle: A\r\n---\r\nbody\r\n");
    assert_eq!(body, "body\r\n");
    assert_eq!(first, 4);
    assert_eq!(front["title"], "A");
}

/// Editors on Windows often save UTF-8 with a byte-order mark. The mark is an encoding
/// signature, not text: front matter and a heading on the first line must still be read,
/// and no chunk may carry the mark.
#[test]
fn utf8_byte_order_mark_is_not_document_text() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    fs::create_dir(&root).unwrap();
    let guide_source = "\u{feff}---\r\ntitle: Guide\r\n---\r\n# Start\r\nfirst words\r\n";
    let notes_source = "\u{feff}plain notes\r\n";
    // A U+FEFF inside the text is a character of the text, not an encoding signature.
    let inner_source = "inner \u{feff}mark\r\n";
    fs::write(root.join("guide.md"), guide_source).unwrap();
    fs::write(root.join("notes.txt"), notes_source).unwrap();
    fs::write(root.join("inner.txt"), inner_source).unwrap();
    let registry = Registry::new(data.clone());
    registry
        .add(crate::AddRequest {
            root,
            scope: "global".into(),
            id: Some("test".into()),
            include: Vec::new(),
            exclude: Vec::new(),
        })
        .unwrap();
    registry.index("test").unwrap();
    let db = Connection::open(data.join("libraries/test/library.db")).unwrap();
    let mut query = db
        .prepare("SELECT path, heading_path, line_start, text, meta FROM chunks ORDER BY path, ord")
        .unwrap();
    let rows = query
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
            ))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert!(
        rows.iter()
            .filter(|(path, ..)| path != "inner.txt")
            .all(|(_, _, _, text, _)| !text.contains('\u{feff}')),
        "a chunk kept the byte-order mark: {rows:?}"
    );
    let inner = rows
        .iter()
        .find(|(path, ..)| path == "inner.txt")
        .expect("inner.txt chunk");
    assert_eq!(inner.3, inner_source, "an inner U+FEFF is text: {inner:?}");
    // Positions count from the first byte after the three-byte mark (EF BB BF): the notes
    // chunk is the file from byte 3, and the guide chunk starts at the byte right after the
    // front matter, on the line that byte is on.
    assert_eq!(&notes_source.as_bytes()[..3], b"\xef\xbb\xbf");
    let notes = rows
        .iter()
        .find(|(path, ..)| path == "notes.txt")
        .expect("notes.txt chunk");
    assert_eq!(
        notes.3.as_bytes(),
        &notes_source.as_bytes()[3..],
        "{notes:?}"
    );
    assert_eq!(notes.2, 1, "{notes:?}");
    let heading_offset = guide_source.find("# Start").unwrap();
    assert_eq!(heading_offset, 3 + "---\r\ntitle: Guide\r\n---\r\n".len());
    let guide_rows: Vec<_> = rows
        .iter()
        .filter(|(path, ..)| path == "guide.md")
        .collect();
    assert_eq!(
        guide_rows[0].3.as_bytes(),
        &guide_source.as_bytes()[heading_offset..],
        "{guide_rows:?}"
    );
    assert_eq!(
        guide_rows[0].2 as usize,
        guide_source[..heading_offset].matches('\n').count() + 1,
        "{guide_rows:?}"
    );
    let guide = rows
        .iter()
        .find(|(path, ..)| path == "guide.md")
        .expect("guide.md chunk");
    assert_eq!(
        guide.1, "Start",
        "first-line heading after the mark: {guide:?}"
    );
    assert_eq!(guide.2, 4, "front matter after the mark: {guide:?}");
    assert!(
        guide.4.contains("Guide"),
        "front matter metadata: {guide:?}"
    );
    let notes = rows
        .iter()
        .find(|(path, ..)| path == "notes.txt")
        .expect("notes.txt chunk");
    assert!(notes.3.starts_with("plain notes"), "{notes:?}");
}

#[cfg(feature = "pdf")]
#[test]
fn pdf_read_timeout_drops_the_previous_documents_pages() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    let data = tmp.path().join("data");
    fs::create_dir(&root).unwrap();
    let file = root.join("report.pdf");
    // The parser fixture emits one complete page before its injected fault.
    fs::write(&file, b"%PDF-1.4\n%test-panic").unwrap();
    let registry = Registry::new(data.clone());
    registry
        .add(crate::AddRequest {
            root,
            scope: "global".into(),
            id: Some("test".into()),
            include: vec![],
            exclude: vec![],
        })
        .unwrap();
    registry.index("test").unwrap();
    assert_eq!(chunk_paths(&data), ["report.pdf"]);

    fs::write(&file, b"%PDF-1.4\nchanged").unwrap();
    let report = registry
        .with_pdf_timeout(Duration::ZERO)
        .index("test")
        .unwrap()
        .json();
    assert_eq!(
        report["skipped"][0]["reason"], "timeout:page>=1",
        "{report}"
    );
    assert!(chunk_paths(&data).is_empty());
}

#[cfg(not(feature = "pdf"))]
#[test]
fn pdf_disabled_skips_ingest_without_deleting_existing_rows() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("new.pdf"), b"%PDF-1.4\n").unwrap();
    fs::write(root.join("old.pdf"), b"%PDF-1.4\n").unwrap();
    fs::write(root.join("note.txt"), "indexed").unwrap();
    let registry = Registry::new(data.clone());
    registry
        .add(crate::AddRequest {
            root,
            scope: "global".into(),
            id: Some("test".into()),
            include: vec![],
            exclude: vec![],
        })
        .unwrap();
    registry.index("test").unwrap();
    let db = Connection::open(data.join("libraries/test/library.db")).unwrap();
    db.execute("INSERT INTO files VALUES ('old.pdf','hash',1,1)", [])
        .unwrap();

    let result = registry.index("test").unwrap().json();
    let skipped = result["skipped"].as_array().unwrap();
    assert_eq!(skipped.len(), 2);
    for path in ["new.pdf", "old.pdf"] {
        assert!(skipped.contains(&json!({
            "path":path,"reason":"pdf support disabled in this build"
        })));
    }
    assert_eq!(result["files_deleted"], 0);
    let mut query = db.prepare("SELECT path FROM files ORDER BY path").unwrap();
    let paths = query
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(paths, ["note.txt", "old.pdf"]);
}

use crate::keyword::{Fts5Backend, KeywordHit, KeywordSync, Tokenize};
use crate::search::{FindMode, FindScope, HybridFindRequest};

fn keyword_find(registry: &Registry, backend: &Fts5Backend, query: &str) -> Vec<String> {
    let req = HybridFindRequest {
        query: query.into(),
        scope: FindScope::Global,
        libraries: vec!["test".into()],
        project: None,
        k: 10,
        byte_budget: 8000,
        mode: FindMode::Keyword,
    };
    registry
        .hybrid_find(backend, None, None, &req)
        .unwrap()
        .hits
        .iter()
        .map(|h| h.path.clone())
        .collect()
}

/// A backend whose post-commit sync stops dead, like a process killed
/// between the chunk commit and the keyword sync.
struct PanicSyncBackend;

impl KeywordBackend for PanicSyncBackend {
    fn sync_tx(
        &self,
        _conn: &wefton_storage::st_store::LibraryTransaction<'_>,
    ) -> rusqlite::Result<KeywordSync> {
        panic!("simulated stop during keyword sync");
    }

    fn search(
        &self,
        conn: &Connection,
        query: &str,
        limit: usize,
    ) -> rusqlite::Result<Vec<KeywordHit>> {
        Fts5Backend::new(simple_tokenize).search(conn, query, limit)
    }

    fn tokenize_fn(&self) -> Option<Tokenize> {
        Some(simple_tokenize)
    }
}

#[test]
fn missing_keyword_table_keeps_search_complete_after_commit() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("a.md"), "# A\nfirsttoken\n").unwrap();
    fs::write(root.join("b.md"), "# B\nuntouchedtoken\n").unwrap();
    let registry = Registry::new(data.clone());
    registry
        .add(crate::AddRequest {
            root: root.clone(),
            scope: "global".into(),
            id: Some("test".into()),
            include: vec![],
            exclude: vec![],
        })
        .unwrap();
    let fts = Fts5Backend::new(simple_tokenize);
    registry
        .index_with_backends("test", Some(&fts), None, true)
        .unwrap();
    let db = Connection::open(data.join("libraries/test/library.db")).unwrap();
    db.execute_batch("DROP TABLE chunks_fts;").unwrap();
    drop(db);
    fs::write(root.join("a.md"), "# A\nchangedtoken\n").unwrap();
    let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        registry.index_with_backends("test", Some(&PanicSyncBackend), None, true)
    }));
    assert!(stopped.is_err());
    assert_eq!(keyword_find(&registry, &fts, "untouchedtoken"), ["b.md"]);
    assert_eq!(keyword_find(&registry, &fts, "changedtoken"), ["a.md"]);
    registry
        .index_with_backends("test", Some(&fts), None, true)
        .unwrap();
    assert_eq!(keyword_find(&registry, &fts, "untouchedtoken"), ["b.md"]);
}

#[test]
fn keyword_rows_commit_with_chunks_despite_sync_crash() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("a.md"), "# A\nfirsttoken here\n").unwrap();
    let registry = Registry::new(data.clone());
    registry
        .add(crate::AddRequest {
            root: root.clone(),
            scope: "global".into(),
            id: Some("test".into()),
            include: vec![],
            exclude: vec![],
        })
        .unwrap();
    let fts = Fts5Backend::new(simple_tokenize);
    registry
        .index_with_backends("test", Some(&fts), None, true)
        .unwrap();
    assert_eq!(keyword_find(&registry, &fts, "firsttoken"), ["a.md"]);
    // Change the file, then stop between the chunk commit and the sync.
    fs::write(root.join("a.md"), "# A\nsecondtoken here\n").unwrap();
    let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        registry.index_with_backends("test", Some(&PanicSyncBackend), None, true)
    }));
    assert!(crashed.is_err(), "the sync crash must unwind");
    // The committed chunks are findable with no repair run in between.
    assert_eq!(
        keyword_find(&registry, &fts, "secondtoken"),
        ["a.md"],
        "a stop after the commit must not leave an indexed file unfindable"
    );
}

#[test]
fn old_keyword_gap_repaired_at_next_write() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("a.md"), "# A\ngaptoken here\n").unwrap();
    let registry = Registry::new(data.clone());
    registry
        .add(crate::AddRequest {
            root: root.clone(),
            scope: "global".into(),
            id: Some("test".into()),
            include: vec![],
            exclude: vec![],
        })
        .unwrap();
    let fts = Fts5Backend::new(simple_tokenize);
    registry
        .index_with_backends("test", Some(&fts), None, true)
        .unwrap();
    // The gap of an older run: the chunk stays, its FTS row goes.
    let db_path = data.join("libraries/test/library.db");
    let db = Connection::open(&db_path).unwrap();
    let chunks: i64 = db
        .query_row("SELECT count(*) FROM chunks", [], |r| r.get(0))
        .unwrap();
    db.execute("DELETE FROM chunks_fts", []).unwrap();
    drop(db);
    assert_eq!(
        crate::keyword::fts_gap_counts_at(&db_path),
        Some((chunks as u64, 0)),
        "doctor sees the gap"
    );
    // Nothing changed on disk, yet the next write repairs the gap, once.
    let repaired = registry
        .index_with_backends("test", Some(&fts), None, true)
        .unwrap();
    assert!(
        repaired.keyword_added > 0,
        "the repair run reports its repaired rows"
    );
    assert_eq!(crate::keyword::fts_gap_counts_at(&db_path), Some((0, 0)));
    assert_eq!(keyword_find(&registry, &fts, "gaptoken"), ["a.md"]);
    let quiet = registry
        .index_with_backends("test", Some(&fts), None, true)
        .unwrap();
    assert_eq!(quiet.keyword_added, 0, "repaired once, quiet after");
    assert_eq!(quiet.keyword_removed, 0);
}

#[test]
fn tantivy_run_reports_fts_sync_failure() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("a.md"), "# A\nfailtoken here\n").unwrap();
    let registry = Registry::new(data.clone());
    registry
        .add(crate::AddRequest {
            root: root.clone(),
            scope: "global".into(),
            id: Some("test".into()),
            include: vec![],
            exclude: vec![],
        })
        .unwrap();
    let fts = Fts5Backend::new(simple_tokenize);
    registry
        .index_with_backends("test", Some(&fts), None, true)
        .unwrap();
    // Break the FTS table so the repair sync fails: the run must say so
    // instead of dropping the error and reporting success.
    let db = Connection::open(data.join("libraries/test/library.db")).unwrap();
    db.execute_batch("DROP TABLE chunks_fts; CREATE TABLE chunks_fts(id INTEGER PRIMARY KEY);")
        .unwrap();
    drop(db);
    fs::create_dir_all(data.join("config")).unwrap();
    fs::write(
        data.join("config/find.json"),
        r#"{"keyword_backend":"tantivy"}"#,
    )
    .unwrap();
    let result = registry.index_with_backends("test", Some(&fts), None, true);
    assert!(
        result.is_err(),
        "a failed FTS repair must fail the run instead of being dropped"
    );
}

#[test]
fn stop_before_commit_rolls_back_chunks_and_index() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("a.md"), "# A\nbeforetoken here\n").unwrap();
    let registry = Registry::new(data.clone());
    registry
        .add(crate::AddRequest {
            root: root.clone(),
            scope: "global".into(),
            id: Some("test".into()),
            include: vec![],
            exclude: vec![],
        })
        .unwrap();
    let fts = Fts5Backend::new(simple_tokenize);
    registry
        .index_with_backends("test", Some(&fts), None, true)
        .unwrap();
    fs::write(root.join("a.md"), "# A\naftertoken here\n").unwrap();
    let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        registry.index_with_before_commit("test", || panic!("simulated stop before commit"))
    }));
    assert!(stopped.is_err(), "the stop must unwind");
    // Old content intact in chunks and index alike; new content nowhere.
    assert_eq!(keyword_find(&registry, &fts, "beforetoken"), ["a.md"]);
    assert!(
        keyword_find(&registry, &fts, "aftertoken").is_empty(),
        "uncommitted chunks must not be findable"
    );
}
#[test]
fn write_minimum_refuses_reindex_but_reads_go_on() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("note.txt"), "hello\n").unwrap();
    let registry = Registry::new(data.clone());
    registry
        .add(crate::AddRequest {
            root,
            scope: "global".into(),
            id: Some("test".into()),
            include: vec![],
            exclude: vec![],
        })
        .unwrap();
    registry.index("test").unwrap();
    // The library database carries the store marks from its first write.
    let db = Connection::open(data.join("libraries/test/library.db")).unwrap();
    let marks: i64 = db
        .query_row("SELECT COUNT(*) FROM store_meta", [], |row| row.get(0))
        .unwrap();
    assert_eq!(marks, 6);
    // A newer wefton raised the write minimum.
    db.execute(
        "UPDATE store_meta SET value = '2' WHERE key = 'format_write_min'",
        [],
    )
    .unwrap();
    drop(db);
    let refused = match registry.index("test") {
        Ok(_) => panic!("reindex on a write-minimum library must refuse"),
        Err(refused) => refused,
    };
    assert_eq!(
        refused.details.get("reason"),
        Some(&JsonValue::String("schema_write_too_new".to_string())),
        "{}",
        refused.message
    );
}

/// A library root plus a data dir whose `red-list.txt` names one bare file
/// and one absolute path; `note.md` stays indexable.
fn safelib_red_fixture() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("note.md"), "public SAFELIB-PUBLIC note\n").unwrap();
    fs::write(
        root.join("customer-data.csv"),
        "AUDSAFE-LIB-REDLIST-MARKER secret customer record\n",
    )
    .unwrap();
    fs::write(
        root.join("abs-red.md"),
        "SAFELIB-ABSRED secret by absolute path\n",
    )
    .unwrap();
    fs::write(
        root.join("my-credentials.md"),
        "SAFELIB-CRED secret by file name\n",
    )
    .unwrap();
    fs::write(root.join(".env.md"), "SAFELIB-ENV secret by file name\n").unwrap();
    // Hidden files never reach classification. Keep two visible secret names.
    fs::write(root.join("credentials.csv"), "SAFELIB-CRED CSV\n").unwrap();
    fs::create_dir(&data).unwrap();
    fs::write(
        data.join("red-list.txt"),
        format!("customer-data.csv\n{}\n", root.join("abs-red.md").display()),
    )
    .unwrap();
    (temp, root, data)
}

fn safelib_add(registry: &Registry, root: std::path::PathBuf) {
    registry
        .add(crate::AddRequest {
            root,
            scope: "global".into(),
            id: Some("test".into()),
            include: vec!["**/*.md".into(), "**/*.csv".into()],
            exclude: vec![],
        })
        .unwrap();
}

fn chunk_paths(data: &std::path::Path) -> Vec<String> {
    let db = Connection::open(data.join("libraries/test/library.db")).unwrap();
    let mut paths: Vec<String> = db
        .prepare("SELECT DISTINCT path FROM chunks ORDER BY path")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    paths.sort();
    paths
}

/// The person's red list and secret file names hold for the
/// library too. Red-listed and secret-named files are refused before they
/// are opened, and counted by reason without their names.
#[test]
fn red_listed_and_secret_files_are_not_indexed() {
    let (_temp, root, data) = safelib_red_fixture();
    let registry = Registry::new(data.clone());
    safelib_add(&registry, root);
    let result = registry.index("test").unwrap();
    assert_eq!(chunk_paths(&data), vec!["note.md".to_string()]);
    let json = result.json();
    assert_eq!(json["skip_counts"]["red_listed"], 2, "{json}");
    assert_eq!(json["skip_counts"]["secret_name"], 2, "{json}");
    // The count line never carries names.
    let counts = json["skip_counts"].to_string();
    assert!(!counts.contains("customer-data"), "{counts}");
    assert!(!counts.contains("abs-red"), "{counts}");
}

/// A link out of the library root is never followed, and the
/// refusal is counted by reason.
#[test]
fn symlink_outside_root_is_not_indexed() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("note.md"), "public SAFELIB-PUBLIC note\n").unwrap();
    #[cfg(unix)]
    {
        let outside = temp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("secret.md"), "SAFELIB-LINK-ESCAPE outside\n").unwrap();
        std::os::unix::fs::symlink(outside.join("secret.md"), root.join("abs-link.md")).unwrap();
        std::os::unix::fs::symlink("../outside/secret.md", root.join("rel-link.md")).unwrap();
    }
    let registry = Registry::new(data.clone());
    safelib_add(&registry, root);
    let result = registry.index("test").unwrap();
    assert_eq!(chunk_paths(&data), vec!["note.md".to_string()]);
    let db = Connection::open(data.join("libraries/test/library.db")).unwrap();
    let leaked: i64 = db
        .query_row(
            "SELECT count(*) FROM chunks WHERE text LIKE '%SAFELIB-LINK-ESCAPE%'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(leaked, 0);
    let json = result.json();
    #[cfg(unix)]
    assert_eq!(json["skip_counts"]["symlink"], 2, "{json}");
    #[cfg(not(unix))]
    assert_eq!(json["skip_counts"]["symlink"], 0, "{json}");
}

/// A file the library already holds loses its rows at the next
/// index run once the person's list names it.
#[test]
fn indexed_red_listed_file_is_purged_on_reindex() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("note.md"), "public SAFELIB-PUBLIC note\n").unwrap();
    fs::write(root.join("victim.md"), "SAFELIB-VICTIM soon red-listed\n").unwrap();
    let registry = Registry::new(data.clone());
    safelib_add(&registry, root.clone());
    registry.index("test").unwrap();
    assert_eq!(
        chunk_paths(&data),
        vec!["note.md".to_string(), "victim.md".to_string()]
    );
    fs::write(data.join("red-list.txt"), "victim.md\n").unwrap();
    let result = registry.index("test").unwrap();
    assert_eq!(chunk_paths(&data), vec!["note.md".to_string()]);
    let db = Connection::open(data.join("libraries/test/library.db")).unwrap();
    let files: i64 = db
        .query_row(
            "SELECT count(*) FROM files WHERE path='victim.md'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(files, 0);
    assert_eq!(result.json()["skip_counts"]["red_listed"], 1);
}

/// `find` filters against the list as it stands now, so a file
/// loses its hits at once when the list changes, before any reindex.
#[test]
fn find_filters_newly_red_listed_without_reindex() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("note.md"), "public SAFELIB-PUBLIC note\n").unwrap();
    fs::write(root.join("victim.md"), "SAFELIB-VICTIM soon red-listed\n").unwrap();
    let registry = Registry::new(data.clone());
    safelib_add(&registry, root);
    let fts = crate::keyword::Fts5Backend::new(simple_tokenize);
    registry
        .index_with_backends("test", Some(&fts), None, true)
        .unwrap();
    let find = |registry: &Registry| {
        registry
            .hybrid_find(
                &fts,
                None,
                None,
                &crate::search::HybridFindRequest::new("SAFELIB-VICTIM"),
            )
            .unwrap()
    };
    assert!(find(&registry).hits.iter().any(|h| h.path == "victim.md"));
    fs::write(data.join("red-list.txt"), "victim.md\n").unwrap();
    assert!(
        find(&registry).hits.iter().all(|h| h.path != "victim.md"),
        "newly red-listed hits must vanish before any reindex"
    );
}

/// `status` counts the refused files by reason and never names
/// them in the count line.
#[test]
fn status_reports_skip_counts_without_names() {
    let (_temp, root, data) = safelib_red_fixture();
    let registry = Registry::new(data.clone());
    safelib_add(&registry, root);
    registry.index("test").unwrap();
    let status = registry
        .status(&crate::query::StatusRequest {
            library: Some("test".into()),
            project: None,
            show_skipped: false,
        })
        .unwrap();
    let lib = &status["libraries"][0];
    assert_eq!(lib["skip_counts"]["red_listed"], 2, "{status}");
    assert_eq!(lib["skip_counts"]["secret_name"], 2, "{status}");
    assert!(
        lib.get("skipped").is_none(),
        "names need the flag: {status}"
    );
}

/// A listed folder used as the root, a root below it, and a
/// linked root all index nothing.
#[test]
fn red_listed_root_parent_and_symlink_root_index_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let tax = temp.path().join("tax-2025");
    fs::create_dir_all(tax.join("q1")).unwrap();
    fs::write(tax.join("return.md"), "RV2-TAX-ROOT secret\n").unwrap();
    fs::write(tax.join("q1/ledger.md"), "RV2-TAX-CHILD secret\n").unwrap();
    fs::write(data.join("red-list.txt"), format!("{}\n", tax.display())).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&tax, temp.path().join("sym-tax")).unwrap();
    let roots: Vec<std::path::PathBuf> = vec![
        tax.clone(),
        tax.join("q1"),
        #[cfg(unix)]
        temp.path().join("sym-tax"),
    ];
    for (n, root) in roots.into_iter().enumerate() {
        let registry = Registry::new(data.clone());
        let id = format!("lib{n}");
        registry
            .add(crate::AddRequest {
                root,
                scope: "global".into(),
                id: Some(id.clone()),
                include: vec![],
                exclude: vec![],
            })
            .unwrap();
        let result = registry.index(&id).unwrap();
        assert_eq!(result.files_changed, 0, "root case {n}");
        assert!(result.skip_counts.red_listed >= 1, "root case {n}");
        registry.remove(&id).unwrap();
    }
}

/// After a file became protected and the index ran, its
/// words are in no file of the library folder, by either index door.
#[test]
fn purge_leaves_no_word_in_library_folder() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("note.md"), "public note\n").unwrap();
    fs::write(root.join("victim.md"), "RV2UNIQUE98765 secret\n").unwrap();
    let registry = Registry::new(data.clone());
    safelib_add(&registry, root);
    let fts = crate::keyword::Fts5Backend::new(simple_tokenize);
    registry
        .index_with_backends("test", Some(&fts), None, true)
        .unwrap();
    fs::write(data.join("red-list.txt"), "victim.md\n").unwrap();
    // The plain door (no keyword backend) must purge as fully.
    registry.index("test").unwrap();
    let lib_dir = data.join("libraries/test");
    let mut stack = vec![lib_dir.clone()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let bytes = fs::read(&path).unwrap();
                assert!(
                    !bytes
                        .windows(b"RV2UNIQUE98765".len())
                        .any(|w| w == b"RV2UNIQUE98765"),
                    "purged word survives in {}",
                    path.display()
                );
            }
        }
    }
    let find = registry
        .hybrid_find(
            &fts,
            None,
            None,
            &crate::search::HybridFindRequest::new("RV2UNIQUE98765"),
        )
        .unwrap();
    assert!(find.hits.is_empty(), "purged file must not be found");
}

/// Every file under the library folder that still holds the word.
fn files_holding_word(lib_dir: &Path, word: &str) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![lib_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else if fs::read(&path)
                .unwrap()
                .windows(word.len())
                .any(|w| w == word.as_bytes())
            {
                found.push(path);
            }
        }
    }
    found
}

fn pending_purge_stands(data: &Path) -> bool {
    let db = Connection::open(data.join("libraries/test/library.db")).unwrap();
    db.query_row(
        "SELECT count(*) FROM schema_parts WHERE part='pending-purge:1'",
        [],
        |r| r.get::<_, i64>(0),
    )
    .unwrap()
        > 0
}

/// Build a library whose victim was indexed into Tantivy from the
/// start (the find config stands before the first index, and the
/// word is searched in lower case, as Tantivy stores it), then
/// listed. A reader holding the log makes the physical purge fail
/// after the deletion commit, so the mark stands with the word
/// still on disk. Returns the registry, the data, and the reader
/// that must be dropped before a retry can finish.
fn blocked_tantivy_pending(
    word: &str,
) -> (tempfile::TempDir, Registry, std::path::PathBuf, Connection) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("note.md"), "public note\n").unwrap();
    fs::write(root.join("victim.md"), format!("{word} secret\n")).unwrap();
    fs::create_dir_all(data.join("config")).unwrap();
    fs::write(
        data.join("config/find.json"),
        r#"{"keyword_backend":"tantivy"}"#,
    )
    .unwrap();
    let registry = Registry::new(data.clone());
    safelib_add(&registry, root.clone());
    let fts = crate::keyword::Fts5Backend::new(simple_tokenize);
    registry
        .index_with_backends("test", Some(&fts), None, true)
        .unwrap();
    let lower = word.to_lowercase();
    assert!(
        !files_holding_word(&data.join("libraries/test"), &lower).is_empty(),
        "the word starts inside the keyword folder"
    );
    fs::write(data.join("red-list.txt"), "victim.md\n").unwrap();
    let mut reader = Connection::open(data.join("libraries/test/library.db")).unwrap();
    let read_tx = reader.transaction().unwrap();
    let _: i64 = read_tx
        .query_row("SELECT count(*) FROM chunks", [], |r| r.get(0))
        .unwrap();
    // Leak the read transaction into the returned connection's
    // lifetime by keeping both alive in the caller: the transaction
    // is forgotten, the connection returned. The busy checkpoint it
    // causes is the failure under test.
    std::mem::forget(read_tx);
    let fts = crate::keyword::Fts5Backend::new(simple_tokenize);
    let failed = registry.index_with_backends("test", Some(&fts), None, true);
    assert!(failed.is_err(), "a busy checkpoint must fail the purge");
    assert!(pending_purge_stands(&data), "the mark survives the failure");
    assert!(
        !files_holding_word(&data.join("libraries/test"), word).is_empty(),
        "the word is still on disk before the retry"
    );
    (temp, registry, data, reader)
}

/// A purge builds a new keyword index and switches it
/// in; the next index — which deletes nothing — finishes a failed
/// cleanup, and no file holds the word in either case afterwards.
#[test]
fn pending_purge_tantivy_failure_finished_by_next_index() {
    let word = "PENDIDX12345";
    let (_temp, registry, data, reader) = blocked_tantivy_pending(word);
    drop(reader);
    let fts = crate::keyword::Fts5Backend::new(simple_tokenize);
    let result = registry
        .index_with_backends("test", Some(&fts), None, true)
        .unwrap();
    assert_eq!(result.files_deleted, 0, "the retry deletes nothing new");
    assert!(!pending_purge_stands(&data), "the mark is taken away");
    for form in [word, "pendidx12345"] {
        assert!(
            files_holding_word(&data.join("libraries/test"), form).is_empty(),
            "no file holds the purged word ({form}) after the retry"
        );
    }
    assert!(!data.join("libraries/test/tantivy.old").exists());
    assert!(!data.join("libraries/test/tantivy.building").exists());
}

/// The same pending cleanup is finished by a find,
/// which looks at the mark first.
#[test]
fn pending_purge_tantivy_failure_finished_by_find() {
    let word = "PENDFIND12345";
    let (_temp, registry, data, reader) = blocked_tantivy_pending(word);
    drop(reader);
    let fts = crate::keyword::Fts5Backend::new(simple_tokenize);
    let find = registry
        .hybrid_find(
            &fts,
            None,
            None,
            &crate::search::HybridFindRequest::new(word),
        )
        .unwrap();
    assert!(find.hits.is_empty(), "the purged file is never found");
    assert!(!pending_purge_stands(&data), "find took the mark away");
    for form in [word, "pendfind12345"] {
        assert!(
            files_holding_word(&data.join("libraries/test"), form).is_empty(),
            "no file holds the purged word ({form}) after find"
        );
    }
}

/// A file indexed into Tantivy, then listed and
/// re-indexed, leaves no file holding its word: the keyword index
/// is rebuilt from what remains, not marked in place.
#[test]
fn purge_rebuilds_tantivy_and_leaves_no_word() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("note.md"), "public note\n").unwrap();
    fs::write(root.join("victim.md"), "purgetantivysentinel991 secret\n").unwrap();
    fs::create_dir_all(data.join("config")).unwrap();
    fs::write(
        data.join("config/find.json"),
        r#"{"keyword_backend":"tantivy"}"#,
    )
    .unwrap();
    let registry = Registry::new(data.clone());
    safelib_add(&registry, root);
    let fts = crate::keyword::Fts5Backend::new(simple_tokenize);
    registry
        .index_with_backends("test", Some(&fts), None, true)
        .unwrap();
    assert!(
        !files_holding_word(&data.join("libraries/test"), "purgetantivysentinel991").is_empty(),
        "the word starts inside the keyword folder"
    );
    fs::write(data.join("red-list.txt"), "victim.md\n").unwrap();
    let result = registry
        .index_with_backends("test", Some(&fts), None, true)
        .unwrap();
    assert_eq!(result.files_deleted, 1);
    assert!(!pending_purge_stands(&data));
    assert!(
        files_holding_word(&data.join("libraries/test"), "purgetantivysentinel991").is_empty(),
        "no file holds the purged word after the rebuild"
    );
    assert!(
        data.join("libraries/test/tantivy").is_dir(),
        "the new index stands"
    );
}

/// A plain index with no keyword backend removes the
/// old keyword folder too, and only then clears the mark.
#[test]
fn purge_without_keyword_backend_removes_tantivy_folder() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("note.md"), "public note\n").unwrap();
    fs::write(root.join("victim.md"), "purgenobackend991 secret\n").unwrap();
    fs::create_dir_all(data.join("config")).unwrap();
    fs::write(
        data.join("config/find.json"),
        r#"{"keyword_backend":"tantivy"}"#,
    )
    .unwrap();
    let registry = Registry::new(data.clone());
    safelib_add(&registry, root);
    let fts = crate::keyword::Fts5Backend::new(simple_tokenize);
    registry
        .index_with_backends("test", Some(&fts), None, true)
        .unwrap();
    assert!(data.join("libraries/test/tantivy").is_dir());
    fs::write(data.join("red-list.txt"), "victim.md\n").unwrap();
    registry.index("test").unwrap();
    assert!(!pending_purge_stands(&data));
    assert!(
        !data.join("libraries/test/tantivy").exists(),
        "the old folder is gone"
    );
    assert!(
        files_holding_word(&data.join("libraries/test"), "purgenobackend991").is_empty(),
        "no file holds the purged word"
    );
}

/// The child entry for the kill test: with no env it does nothing;
/// as a started child it indexes the prepared library and waits at
/// the named purge point to be ended with SIGKILL.
#[test]
fn purge_pause_child_entry() {
    let Some(data) = std::env::var_os("WEFTON_SAFELIB_KILL_DATA") else {
        eprintln!("SKIP: only runs as a child of its parent test");
        return;
    };
    let data = std::path::PathBuf::from(data);
    let registry = Registry::new(data);
    let fts = crate::keyword::Fts5Backend::new(simple_tokenize);
    registry
        .index_with_backends("test", Some(&fts), None, true)
        .unwrap();
}

/// The started program is ended with SIGKILL at three
/// points of the purge (before the switch, after it, and before
/// the removal); one more run finishes each time, and then no file
/// of the library folder holds the purged word.
#[test]
fn purge_survives_sigkill_at_three_points() {
    for point in ["before-switch", "after-switch", "before-removal"] {
        let word = format!("kill{point}991").replace('-', "");
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        let data = temp.path().join("data");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("note.md"), "public note\n").unwrap();
        fs::write(root.join("victim.md"), format!("{word} secret\n")).unwrap();
        fs::create_dir_all(data.join("config")).unwrap();
        fs::write(
            data.join("config/find.json"),
            r#"{"keyword_backend":"tantivy"}"#,
        )
        .unwrap();
        let registry = Registry::new(data.clone());
        safelib_add(&registry, root);
        let fts = crate::keyword::Fts5Backend::new(simple_tokenize);
        registry
            .index_with_backends("test", Some(&fts), None, true)
            .unwrap();
        let lower = word.to_lowercase();
        assert!(
            !files_holding_word(&data.join("libraries/test"), &lower).is_empty(),
            "{point}: the word starts in the keyword folder"
        );
        fs::write(data.join("red-list.txt"), "victim.md\n").unwrap();
        let lib_dir = data.join("libraries/test");
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg("ingest::tests::purge_pause_child_entry")
            .arg("--nocapture")
            .env("WEFTON_SAFELIB_KILL_DATA", &data)
            .env("WEFTON_SAFELIB_PURGE_PAUSE_AT", point)
            .spawn()
            .unwrap();
        // Wait for the child itself to reach the point, then end it
        // with SIGKILL (Child::kill) — only a process this test
        // started, with its own id.
        let marker = lib_dir.join(format!("purge-pause-{point}"));
        let deadline = Instant::now() + Duration::from_secs(120);
        while !marker.exists() {
            assert!(
                Instant::now() < deadline,
                "{point}: child never reached the point"
            );
            if let Some(status) = child.try_wait().unwrap() {
                panic!("{point}: child ended early with {status}");
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let child_id = child.id();
        assert!(child_id > 1, "only the started child is ended");
        child.kill().unwrap();
        let status = child.wait().unwrap();
        assert!(!status.success(), "{point}: the child was ended");
        assert!(
            pending_purge_stands(&data),
            "{point}: the mark stands after the kill"
        );
        assert!(
            !files_holding_word(&lib_dir, &lower).is_empty()
                || !files_holding_word(&lib_dir, &word).is_empty(),
            "{point}: the word is still on disk before one more run"
        );
        // One more run finishes it.
        let fts = crate::keyword::Fts5Backend::new(simple_tokenize);
        registry
            .index_with_backends("test", Some(&fts), None, true)
            .unwrap();
        assert!(
            !pending_purge_stands(&data),
            "{point}: the mark is taken away"
        );
        for form in [&word, &lower] {
            assert!(
                files_holding_word(&lib_dir, form).is_empty(),
                "{point}: no file holds the purged word ({form}) after one more run"
            );
        }
        assert!(
            !lib_dir.join("tantivy.old").exists(),
            "{point}: no old folder left"
        );
        assert!(
            !lib_dir.join("tantivy.building").exists(),
            "{point}: no building folder left"
        );
        let _ = fs::remove_file(&marker);
    }
}

/// A reader holding the log makes the checkpoint
/// busy; the index says so and keeps the mark. Once the reader
/// closes, a find finishes the cleanup.
#[test]
fn pending_purge_busy_checkpoint_finished_after_reader_closes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("note.md"), "public note\n").unwrap();
    fs::write(root.join("victim.md"), "PENDBUSY12345 secret\n").unwrap();
    let registry = Registry::new(data.clone());
    safelib_add(&registry, root);
    registry.index("test").unwrap();
    fs::write(data.join("red-list.txt"), "victim.md\n").unwrap();
    let mut reader = Connection::open(data.join("libraries/test/library.db")).unwrap();
    let read_tx = reader.transaction().unwrap();
    let _: i64 = read_tx
        .query_row("SELECT count(*) FROM chunks", [], |r| r.get(0))
        .unwrap();
    let failed = registry.index("test");
    assert!(failed.is_err(), "a busy checkpoint is an explicit failure");
    assert!(
        pending_purge_stands(&data),
        "the mark survives the busy checkpoint"
    );
    assert!(
        !files_holding_word(&data.join("libraries/test"), "PENDBUSY12345").is_empty(),
        "the word is still on disk while the reader holds the log"
    );
    drop(read_tx);
    drop(reader);
    let fts = crate::keyword::Fts5Backend::new(simple_tokenize);
    let find = registry
        .hybrid_find(
            &fts,
            None,
            None,
            &crate::search::HybridFindRequest::new("PENDBUSY12345"),
        )
        .unwrap();
    assert!(find.hits.is_empty());
    assert!(!pending_purge_stands(&data), "the mark is taken away");
    assert!(
        files_holding_word(&data.join("libraries/test"), "PENDBUSY12345").is_empty(),
        "no file holds the purged word after the reader closed"
    );
}

/// An index ended before the commit (a kill at
/// that step) rolls the deletion and its mark back together; the
/// file stays searchable until a whole run completes.
#[test]
fn pending_purge_rolls_back_with_the_deletion() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("victim.md"), "PENDROLL12345 secret\n").unwrap();
    let registry = Registry::new(data.clone());
    safelib_add(&registry, root);
    registry.index("test").unwrap();
    fs::write(data.join("red-list.txt"), "victim.md\n").unwrap();
    let killed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = registry.index_with_before_commit("test", || panic!("ended before commit"));
    }));
    assert!(killed.is_err(), "the ended run unwinds");
    assert!(!pending_purge_stands(&data), "no mark without the commit");
    // Find would withhold the listed file at read time either way, so
    // the rows themselves prove the rollback.
    let db = Connection::open(data.join("libraries/test/library.db")).unwrap();
    let rows: i64 = db
        .query_row(
            "SELECT count(*) FROM chunks WHERE text LIKE '%PENDROLL12345%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(rows > 0, "the rolled-back deletion left its rows in place");
    drop(db);
    registry.index("test").unwrap();
    assert!(
        files_holding_word(&data.join("libraries/test"), "PENDROLL12345").is_empty(),
        "a whole run leaves no file holding the word"
    );
}

/// Broken files count and are named without any flag;
/// only protected names wait for `--show-skipped`.
#[test]
fn honest_skips_are_counted_and_named() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("good.md"), "good\n").unwrap();
    fs::write(root.join("bad.txt"), [0xff, 0xfe, 0x00]).unwrap();
    fs::write(root.join("broken.docx"), "not a zip archive").unwrap();
    let registry = Registry::new(data.clone());
    registry
        .add(crate::AddRequest {
            root,
            scope: "global".into(),
            id: Some("test".into()),
            include: vec![],
            exclude: vec![],
        })
        .unwrap();
    let result = registry.index("test").unwrap();
    assert!(
        result.skip_counts.total() >= 2,
        "counts: {:?}",
        result.skip_counts
    );
    let status = registry
        .status(&crate::query::StatusRequest {
            library: Some("test".into()),
            project: None,
            show_skipped: false,
        })
        .unwrap();
    let lib = &status["libraries"][0];
    assert!(
        lib["skip_counts"]["total_skipped"].as_u64().unwrap() >= 2,
        "{status}"
    );
    let names: Vec<&str> = lib["skipped"]
        .as_array()
        .expect("broken names are shown without the flag")
        .iter()
        .filter_map(|row| row["path"].as_str())
        .collect();
    assert!(names.contains(&"bad.txt"), "{status}");
    assert!(names.contains(&"broken.docx"), "{status}");
}

#[test]
fn index_lock_file_is_owner_only() {
    let temp = tempfile::tempdir().unwrap();
    let _held = acquire_index_lock(temp.path(), "lib1", Duration::from_secs(5)).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::symlink_metadata(temp.path().join("index.lock"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
}

#[test]
fn hidden_and_secret_names_are_never_indexed() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("note.txt"), "findable text\n").unwrap();
    // Hidden, as the code map skips: never walked, never indexed.
    fs::write(root.join(".env"), "SECRET=top\n").unwrap();
    fs::create_dir(root.join(".hidden-dir")).unwrap();
    fs::write(root.join(".hidden-dir/x.txt"), "hidden text\n").unwrap();
    // Secret names, by the one list the code map uses: walked but skipped.
    // Includable extensions on purpose, so they reach the secret check
    // instead of falling out at the include filter.
    fs::write(root.join("id_rsa.txt"), "key\n").unwrap();
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(root.join("sub/credentials.md"), "{}\n").unwrap();
    let registry = Registry::new(data.clone());
    registry
        .add(crate::AddRequest {
            root,
            scope: "global".into(),
            id: Some("test".into()),
            include: vec![],
            exclude: vec![],
        })
        .unwrap();
    let result = registry.index("test").unwrap();
    // The core red list takes precedence over the filename pattern.
    for (path, reason) in [
        ("id_rsa.txt", "red_listed"),
        ("sub/credentials.md", "secret_name"),
    ] {
        assert!(
            result
                .skipped
                .contains(&json!({"path":path,"reason":reason})),
            "{:?}",
            result.skipped
        );
    }
    let db = Connection::open(data.join("libraries/test/library.db")).unwrap();
    let mut paths: Vec<String> = db
        .prepare("SELECT path FROM files")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    paths.sort();
    assert_eq!(paths, vec!["note.txt".to_string()], "{paths:?}");
    // A secret indexed before this rule is purged by the next reindex.
    db.execute(
        "INSERT INTO files(path, content_hash, size, mtime_ns) VALUES('.env','x',1,1)",
        [],
    )
    .unwrap();
    db.execute(
        "INSERT INTO chunks(path, ord, heading_path, line_start, line_end, content_hash, text) VALUES('.env',0,'',1,1,'x','SECRET=top')",
        [],
    )
    .unwrap();
    drop(db);
    registry.index("test").unwrap();
    let db = Connection::open(data.join("libraries/test/library.db")).unwrap();
    let left: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM files WHERE path = '.env'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(left, 0);
}
