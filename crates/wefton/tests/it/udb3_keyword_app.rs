#![allow(missing_docs)]
use rusqlite::{Connection, params};
use wefton::library_command::keyword_backend;
use wefton_library::keyword::{KeywordBackend, KeywordHit};

const DDL: &str = "
CREATE TABLE schema_parts(part TEXT PRIMARY KEY);
CREATE TABLE files(path TEXT PRIMARY KEY, content_hash TEXT NOT NULL, size INTEGER NOT NULL, mtime_ns INTEGER NOT NULL);
CREATE TABLE chunks(id INTEGER PRIMARY KEY, path TEXT NOT NULL REFERENCES files(path) ON DELETE CASCADE, ord INTEGER NOT NULL,
         heading_path TEXT NOT NULL, line_start INTEGER NOT NULL, line_end INTEGER NOT NULL,
         content_hash TEXT NOT NULL, text TEXT NOT NULL, meta TEXT NOT NULL DEFAULT '{}', UNIQUE(path, ord));
";

struct TempDb {
    conn: Connection,
    _dir: tempfile::TempDir,
}

impl TempDb {
    fn open(test: &str) -> Self {
        let dir = tempfile::Builder::new()
            .prefix(&format!("wefton-udb3-app-{test}-"))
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

    fn search(&self, query: &str) -> Vec<KeywordHit> {
        keyword_backend().search(&self.conn, query, 10).unwrap()
    }
}

#[test]
fn zh_tw_two_char_query_hits() {
    let db = TempDb::open("zh-tw");
    db.add_chunk(1, "c.md", 0, "", "這是全文索引系統測試");
    keyword_backend().sync(&writer(&db.conn)).unwrap();
    let hits = db.search("索引");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].chunk_id, 1);
}

#[test]
fn every_cjk_bigram_of_200_char_fixture_is_found() {
    let fixture: String = (0..200)
        .map(|i| char::from_u32(0x4e00 + (i * 37) % 20_902).unwrap())
        .collect();
    assert_eq!(fixture.chars().count(), 200);
    let db = TempDb::open("cjk-recall");
    db.add_chunk(1, "long.md", 0, "", &fixture);
    keyword_backend().sync(&writer(&db.conn)).unwrap();
    let chars: Vec<char> = fixture.chars().collect();
    let mut found = 0usize;
    for pair in chars.windows(2) {
        let query: String = pair.iter().collect();
        if !db.search(&query).is_empty() {
            found += 1;
        }
    }
    let recall = found as f64 / 199.0;
    assert!(recall >= 0.95, "recall {recall} < 0.95 ({found}/199)");
}

#[test]
fn fullwidth_query_matches_halfwidth_text() {
    let db = TempDb::open("fullwidth");
    db.add_chunk(1, "f.md", 0, "", "The FTS engine is fast.");
    keyword_backend().sync(&writer(&db.conn)).unwrap();
    assert_eq!(db.search("ＦＴＳ").len(), 1);
}

#[test]
fn snippet_on_cjk_text_is_valid_and_contains_term() {
    let db = TempDb::open("snippet");
    db.add_chunk(1, "n.md", 0, "", "第一行\n第二行全文索引系統\n第三行內容");
    keyword_backend().sync(&writer(&db.conn)).unwrap();
    let hits = db.search("索引");
    assert_eq!(hits.len(), 1);
    let snippet = &hits[0].snippet;
    assert!(!snippet.is_empty());
    assert!(
        snippet.len() <= 240,
        "snippet too long: {} bytes",
        snippet.len()
    );
    assert!(snippet.contains("索引"), "snippet missing term: {snippet}");
}

#[test]
fn review_long_normalized_match() {
    let db = TempDb::open("review-norm");
    db.add_chunk(1, "r.md", 0, "", &("x".repeat(300) + "ＦＴＳ"));
    keyword_backend().sync(&writer(&db.conn)).unwrap();
    let hits = db.search("fts");
    assert_eq!(hits.len(), 1);
    let snippet = &hits[0].snippet;
    assert!(
        snippet.len() <= 240,
        "snippet too long: {} bytes",
        snippet.len()
    );
    assert!(
        snippet.contains("ＦＴＳ"),
        "snippet omits the matched term: {snippet}"
    );
}

#[test]
fn review_long_decomposed_match() {
    let db = TempDb::open("review-decomposed");
    db.add_chunk(1, "r.md", 0, "", &("x".repeat(300) + " café"));
    keyword_backend().sync(&writer(&db.conn)).unwrap();
    let hits = db.search("café");
    assert_eq!(hits.len(), 1);
    let snippet = &hits[0].snippet;
    assert!(
        snippet.len() <= 240,
        "snippet too long: {} bytes",
        snippet.len()
    );
    assert!(
        snippet.contains("café"),
        "snippet omits the matched term: {snippet}"
    );
}

#[test]
fn review_long_heading_only() {
    let db = TempDb::open("review-heading");
    db.add_chunk(1, "h.md", 0, "needle", &"x".repeat(300));
    keyword_backend().sync(&writer(&db.conn)).unwrap();
    let hits = db.search("needle");
    assert_eq!(hits.len(), 1);
    let snippet = &hits[0].snippet;
    assert!(
        !snippet.is_empty(),
        "heading-only hit must return an excerpt"
    );
    assert!(
        snippet.len() <= 240,
        "snippet too long: {} bytes",
        snippet.len()
    );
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
