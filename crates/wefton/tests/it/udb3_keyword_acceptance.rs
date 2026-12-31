//! ACCEPTANCE:
#![cfg(target_os = "linux")]
use rusqlite::{Connection, params};
use wefton::library_command::keyword_backend;
use wefton_library::keyword::KeywordBackend;

const DDL: &str = "
CREATE TABLE schema_parts(part TEXT PRIMARY KEY);
CREATE TABLE files(path TEXT PRIMARY KEY, content_hash TEXT NOT NULL, size INTEGER NOT NULL, mtime_ns INTEGER NOT NULL);
CREATE TABLE chunks(id INTEGER PRIMARY KEY, path TEXT NOT NULL REFERENCES files(path) ON DELETE CASCADE, ord INTEGER NOT NULL,
         heading_path TEXT NOT NULL, line_start INTEGER NOT NULL, line_end INTEGER NOT NULL,
         content_hash TEXT NOT NULL, text TEXT NOT NULL, meta TEXT NOT NULL DEFAULT '{}', UNIQUE(path, ord));
";

struct SeedDb {
    conn: Connection,
    _dir: tempfile::TempDir,
}

impl SeedDb {
    fn open(test: &str) -> Self {
        let dir = tempfile::Builder::new()
            .prefix(&format!("wefton-udb3-acceptance-{test}-"))
            .tempdir()
            .unwrap();
        let conn = Connection::open(dir.path().join("library.db")).unwrap();
        conn.execute_batch(DDL).unwrap();
        Self { conn, _dir: dir }
    }

    fn add_chunk(&self, id: i64, path: &str, ord: i64, heading: &str, text: &str) {
        self.conn
            .execute(
                "INSERT OR IGNORE INTO files(path, content_hash, size, mtime_ns) VALUES (?1, 'h', 1, 0)",
                params![path],
            )
            .unwrap();
        self.conn
            .execute(
                "INSERT INTO chunks(id, path, ord, heading_path, line_start, line_end, content_hash, text)
                 VALUES (?1, ?2, ?3, ?4, 1, 2, 'h', ?5)",
                params![id, path, ord, heading, text],
            )
            .unwrap();
    }
}

#[test]
fn production_entry_sync_search_roundtrip() {
    let db = SeedDb::open("roundtrip");
    db.add_chunk(1, "a.md", 0, "Intro", "The quick brown fox uses FTS search");
    db.add_chunk(2, "b.md", 0, "索引指南", "全文索引系統支援繁體中文查詢");
    db.add_chunk(3, "c.md", 0, "Wide", "line with ＦＴＳ fullwidth token");
    let backend = keyword_backend();
    let first = backend.sync(&writer(&db.conn)).unwrap();
    assert_eq!((first.added, first.removed), (3, 0));
    let second = backend.sync(&writer(&db.conn)).unwrap();
    assert_eq!((second.added, second.removed), (0, 0));
    let hits = backend.search(&db.conn, "fts", 10).unwrap();
    assert!(hits.iter().any(|h| h.chunk_id == 1));
    assert!(hits.iter().any(|h| h.chunk_id == 3));
    let cjk = backend.search(&db.conn, "索引", 10).unwrap();
    assert!(cjk.iter().any(|h| h.chunk_id == 2));
    assert!(backend.search(&db.conn, "   ", 10).unwrap().is_empty());
    for hit in hits.iter().chain(cjk.iter()) {
        assert!(hit.snippet.len() <= 240);
        assert!(!hit.snippet.is_empty());
    }
}

#[test]
fn production_entry_delete_sync_drops_hits() {
    let db = SeedDb::open("delete");
    db.add_chunk(1, "a.md", 0, "Gone", "ephemeral needle phrase");
    let backend = keyword_backend();
    assert_eq!(backend.sync(&writer(&db.conn)).unwrap().added, 1);
    assert_eq!(backend.search(&db.conn, "needle", 10).unwrap().len(), 1);
    db.conn
        .execute("DELETE FROM chunks WHERE id = 1", [])
        .unwrap();
    let resync = backend.sync(&writer(&db.conn)).unwrap();
    assert_eq!(resync.removed, 1);
    assert!(backend.search(&db.conn, "needle", 10).unwrap().is_empty());
}

fn writer(conn: &Connection) -> wefton_storage::st_store::LibraryDb {
    let path = std::path::Path::new(conn.path().unwrap());
    assert_eq!(path.file_name().unwrap(), "library.db");
    wefton_storage::st_store::open_library_db_write(
        path.parent().unwrap(),
        std::time::Duration::from_secs(2),
        false,
    )
    .unwrap()
    .unwrap()
}
