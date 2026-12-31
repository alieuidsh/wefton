#![allow(missing_docs)]
use rusqlite::{Connection, params};
use wefton_library::keyword::{Fts5Backend, KeywordBackend, KeywordHit};

const DDL: &str = "
CREATE TABLE schema_parts(part TEXT PRIMARY KEY);
CREATE TABLE files(path TEXT PRIMARY KEY, content_hash TEXT NOT NULL, size INTEGER NOT NULL, mtime_ns INTEGER NOT NULL);
CREATE TABLE chunks(id INTEGER PRIMARY KEY, path TEXT NOT NULL REFERENCES files(path) ON DELETE CASCADE, ord INTEGER NOT NULL,
         heading_path TEXT NOT NULL, line_start INTEGER NOT NULL, line_end INTEGER NOT NULL,
         content_hash TEXT NOT NULL, text TEXT NOT NULL, meta TEXT NOT NULL DEFAULT '{}', UNIQUE(path, ord));
";

fn test_tokenize(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase())
        .collect()
}

fn backend() -> Fts5Backend {
    Fts5Backend::new(test_tokenize)
}

struct TempDb {
    conn: Connection,
    _dir: tempfile::TempDir,
}

impl TempDb {
    fn open(test: &str) -> Self {
        let dir = tempfile::Builder::new()
            .prefix(&format!("wefton-udb3-{test}-"))
            .tempdir()
            .unwrap();
        let conn = Connection::open(dir.path().join("library.db")).unwrap();
        conn.execute_batch(DDL).unwrap();
        Self { conn, _dir: dir }
    }

    fn add_chunk(&self, id: i64, path: &str, ord: i64, heading: &str, text: &str) {
        let lines = text.lines().count().max(1) as i64;
        self.conn
            .execute(
                "INSERT OR IGNORE INTO files(path, content_hash, size, mtime_ns) VALUES (?1, 'h', 1, 0)",
                params![path],
            )
            .unwrap();
        self.conn
            .execute(
                "INSERT INTO chunks(id, path, ord, heading_path, line_start, line_end, content_hash, text)
                 VALUES (?1, ?2, ?3, ?4, 1, ?5, 'h', ?6)",
                params![id, path, ord, heading, lines, text],
            )
            .unwrap();
    }

    fn sync(&self) -> wefton_library::keyword::KeywordSync {
        backend().sync(&writer(&self.conn)).unwrap()
    }

    fn search(&self, query: &str) -> Vec<KeywordHit> {
        backend().search(&self.conn, query, 10).unwrap()
    }
}

#[test]
fn english_query_matches_case_insensitively() {
    let db = TempDb::open("en-case");
    db.add_chunk(1, "a.md", 0, "Animals", "The Quick Brown Fox jumps.");
    db.sync();
    assert_eq!(db.search("quick").len(), 1);
    assert_eq!(db.search("QUICK").len(), 1);
}

#[test]
fn special_chars_cause_no_syntax_error() {
    let db = TempDb::open("special");
    db.add_chunk(1, "s.md", 0, "", "and logic with stars");
    db.sync();
    let _ = backend().search(&db.conn, "\" and * and ( )", 10).unwrap();
    let _ = backend().search(&db.conn, "*", 10).unwrap();
}

#[test]
fn empty_and_whitespace_queries_return_empty() {
    let db = TempDb::open("empty");
    db.add_chunk(1, "e.md", 0, "", "some content here");
    db.sync();
    assert!(db.search("").is_empty());
    assert!(db.search("   \n\t  ").is_empty());
}

#[test]
fn deleted_chunk_has_no_hit_after_sync() {
    let db = TempDb::open("delete");
    db.add_chunk(1, "d.md", 0, "", "uniqueword alpha beta");
    db.sync();
    assert_eq!(db.search("uniqueword").len(), 1);
    db.conn
        .execute("DELETE FROM chunks WHERE id = 1", [])
        .unwrap();
    db.sync();
    assert!(db.search("uniqueword").is_empty());
}

#[test]
fn changed_text_arrives_as_new_id() {
    let db = TempDb::open("change");
    db.add_chunk(1, "m.md", 0, "", "alpha bravo old text");
    db.sync();
    assert_eq!(db.search("alpha").len(), 1);
    db.conn
        .execute("DELETE FROM chunks WHERE id = 1", [])
        .unwrap();
    db.add_chunk(2, "m.md", 0, "", "charlie delta new text");
    db.sync();
    assert!(db.search("alpha").is_empty());
    let hits = db.search("charlie");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].chunk_id, 2);
}

#[test]
fn second_sync_reports_zero_changes() {
    let db = TempDb::open("idempotent");
    db.add_chunk(1, "i.md", 0, "", "idempotent content here");
    let first = db.sync();
    assert_eq!((first.added, first.removed), (1, 0));
    let second = db.sync();
    assert_eq!((second.added, second.removed), (0, 0));
}

#[test]
fn schema_part_is_recorded() {
    let db = TempDb::open("schema");
    db.add_chunk(1, "p.md", 0, "", "schema check body");
    db.sync();
    let part: String = db
        .conn
        .query_row(
            "SELECT part FROM schema_parts WHERE part = 'keyword-fts5:1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(part, "keyword-fts5:1");
}

#[test]
fn heading_tokens_are_indexed() {
    let db = TempDb::open("heading");
    db.add_chunk(1, "h.md", 0, "Zebra Notes", "unrelated body words here");
    db.sync();
    let hits = db.search("zebra");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].chunk_id, 1);
}

#[test]
fn review_long_heading_only() {
    let db = TempDb::open("review-heading");
    db.add_chunk(1, "h.md", 0, "needle", &"x".repeat(300));
    db.sync();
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

#[test]
fn filename_exact_query_hits_owner_note() {
    let db = TempDb::open("filename-exact");
    // Owner body is Chinese and contains none of the English filename tokens.
    db.add_chunk(
        1,
        "docs/NETWORK-PERMISSIONS-OWNER-2026-12-21.md",
        0,
        "連網權限",
        "連網 權限 派工員 決定 記錄",
    );
    db.add_chunk(
        2,
        "docs/other.md",
        0,
        "Other",
        "unrelated english body text",
    );
    db.sync();
    let hits = db.search("NETWORK-PERMISSIONS-OWNER");
    assert_eq!(hits.len(), 1, "filename query must hit owner: {hits:?}");
    assert_eq!(hits[0].chunk_id, 1);
    assert_eq!(hits[0].path, "docs/NETWORK-PERMISSIONS-OWNER-2026-12-21.md");
}

#[test]
fn filename_partial_query_hits_owner_note() {
    let db = TempDb::open("filename-partial");
    db.add_chunk(
        1,
        "design/COMPETITOR-T3-ORCA-PASEO-2026-12-13.md",
        0,
        "競品比較",
        "競品 比較 內容 說明",
    );
    db.add_chunk(2, "design/other.md", 0, "Other", "unrelated body");
    db.sync();
    let hits = db.search("competitor");
    assert_eq!(hits.len(), 1, "partial filename query must hit: {hits:?}");
    assert_eq!(hits[0].chunk_id, 1);
}

#[test]
fn filename_owner_outranks_quoter() {
    let db = TempDb::open("filename-owner-vs-quoter");
    db.add_chunk(
        1,
        "design/COMPETITOR-T3-ORCA-PASEO-2026-12-13.md",
        0,
        "競品比較",
        "競品 比較 內容",
    );
    // Quoter merely quotes the file name once in its body.
    db.add_chunk(
        2,
        "design/plan.md",
        0,
        "Plan",
        "see COMPETITOR-T3-ORCA-PASEO-2026-12-13.md for details and comparison notes",
    );
    db.sync();
    let hits = db.search("competitor");
    assert!(hits.len() >= 2, "both must hit: {hits:?}");
    assert_eq!(hits[0].chunk_id, 1, "owner must outrank quoter: {hits:?}");
}

#[test]
fn filename_substring_query_hits_owner_note() {
    let db = TempDb::open("filename-substring");
    db.add_chunk(
        1,
        "design/COMPETITOR-T3-ORCA-PASEO-2026-12-13.md",
        0,
        "競品比較",
        "競品 比較 內容 說明",
    );
    db.add_chunk(2, "design/other.md", 0, "Other", "unrelated body");
    db.sync();
    let hits = db.search("compet");
    assert_eq!(hits.len(), 1, "substring filename query must hit: {hits:?}");
    assert_eq!(hits[0].chunk_id, 1);
}

#[test]
fn filename_owner_outranks_long_owner_against_short_quoter() {
    let db = TempDb::open("filename-long-owner");
    let long_body = std::iter::repeat_n("filler", 1000)
        .collect::<Vec<_>>()
        .join(" ");
    db.add_chunk(1, "docs/TARGET-NOTE.md", 0, "Owner", &long_body);
    db.add_chunk(2, "docs/plan.md", 0, "Plan", "target note short");
    db.sync();
    let hits = db.search("TARGET-NOTE.md");
    assert!(hits.len() >= 2, "both must hit: {hits:?}");
    assert_eq!(
        hits[0].chunk_id, 1,
        "long owner must outrank short quoter: {hits:?}"
    );
}

#[test]
fn title_tokens_searchable_from_later_and_preamble_chunks() {
    let db = TempDb::open("title-all-chunks");
    db.add_chunk(1, "docs/doc.md", 0, "", "preamble intro words");
    db.add_chunk(2, "docs/doc.md", 1, "Zebra Title", "first body alphaone");
    db.add_chunk(3, "docs/doc.md", 2, "Later Section", "later body betatwo");
    db.sync();
    let hits = db.search("zebra");
    let ids: Vec<i64> = hits.iter().map(|h| h.chunk_id).collect();
    assert!(
        ids.contains(&1),
        "preamble chunk must carry title: {hits:?}"
    );
    assert!(
        ids.contains(&3),
        "later H1 chunk must carry first title: {hits:?}"
    );
}

#[test]
fn scores_order_higher_better() {
    let db = TempDb::open("scores");
    db.add_chunk(1, "many.md", 0, "", "rust rust rust rust rust");
    db.add_chunk(2, "once.md", 0, "", "rust once");
    db.sync();
    let hits = backend().search(&db.conn, "rust", 10).unwrap();
    assert_eq!(hits.len(), 2);
    assert!(hits[0].score >= hits[1].score);
    assert_eq!(hits[0].chunk_id, 1);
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
